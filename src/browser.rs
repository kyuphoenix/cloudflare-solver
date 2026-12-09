use crate::server::json;
use crate::server::json::Value;
use crate::proxy::{LocalProxyBridge, ProxyConfig};
use crate::ws::WebSocket;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct ChromeWorker {
    pub(crate) process: Option<Child>,
    pub(crate) port: Option<u16>,
    pub(crate) user_data_dir: Option<PathBuf>,
    pub(crate) cdp: Option<DevTools>,
    // connection scoped to the browser target, not a page; used for Target.* calls
    pub(crate) browser_cdp: Option<DevTools>,
    pub(crate) browser_product: Option<String>,
    pub(crate) timeout: Duration,
    pub(crate) headless: bool,
    pub current_proxy: Option<ProxyConfig>,
    // 非 None = 「常驻代理浏览器」：Chrome 固定指向该外置桥地址，换上游在桥内完成，
    // 不触发重启（启动旗标里的 --proxy-server 永不变）。
    pub(crate) proxy_server_override: Option<String>,
    // 当前启动身份（fixed proxy / bridge 地址），用于变更检测。
    pub(crate) current_ident: Option<String>,
    // local listener that fronts proxies chrome can't speak to directly (auth/socks)
    proxy_bridge: Option<LocalProxyBridge>,
}

pub(crate) struct TabHandle {
    pub(crate) browser_context_id: String,
    pub(crate) target_id: String,
    pub(crate) ws_url: String,
    // 这个 tab 的 context 专用代理桥。带凭据的 http 代理在这里转成 127.0.0.1 上
    // 的无鉴权代理，Chrome 才不会弹代理认证（否则页面永远加载不完，CDP 读超时）。
    // 必须活到 tab 销毁为止，否则连接会被桥的 Drop 掐断。
    #[allow(dead_code)] // 只为「活到 tab 销毁」而持有，不读它的值
    pub(crate) proxy_bridge: Option<LocalProxyBridge>,
}

impl ChromeWorker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            process: None,
            port: None,
            user_data_dir: None,
            cdp: None,
            browser_cdp: None,
            browser_product: None,
            timeout,
            headless: false,
            current_proxy: None,
            proxy_server_override: None,
            current_ident: None,
            proxy_bridge: None,
        }
    }

    pub(crate) fn ensure_started(
        &mut self,
        headless: bool,
        proxy: Option<ProxyConfig>,
    ) -> Result<(), String> {
        // proxy/headless 烧进启动旗标，变了就整体重启。
        // proxy_server_override（常驻代理浏览器）= Chrome 永远指向外置桥地址，
        // 换上游在桥内完成，绝不触发重启。
        let ident: Option<String> = match &self.proxy_server_override {
            Some(server) => Some(format!("bridge|{}", server)),
            None => proxy.as_ref().map(|config| config.identity()),
        };
        let headless_changed = self.process.is_some() && self.headless != headless;
        let ident_changed = self.process.is_some() && self.current_ident != ident;
        if self.proxy_server_override.is_none() {
            self.current_proxy = proxy;
        }
        self.headless = headless;

        if let Some(process) = self.process.as_mut() {
            if ident_changed || headless_changed {
                if env::var("DEBUG").is_ok() {
                    println!("[Browser] Browser config changed. Restarting Chrome...");
                }
                let _ = process.kill();
                let _ = process.wait();
                self.process = None;
                self.port = None;
                self.cdp = None;
                self.browser_cdp = None;
                self.browser_product = None;
                self.proxy_bridge = None;
                if let Some(dir) = self.user_data_dir.take() {
                    let _ = fs::remove_dir_all(dir);
                }
            } else {
                match process.try_wait() {
                    Ok(None) => return Ok(()),
                    Ok(Some(status)) => {
                        eprintln!("[Browser] previous Chrome exited: {}", status);
                        self.process = None;
                        self.port = None;
                        self.cdp = None;
                self.browser_cdp = None;
                self.browser_product = None;
                        self.proxy_bridge = None;
                    }
                    Err(err) => {
                        eprintln!("[Browser] failed to inspect Chrome process: {}", err);
                        self.process = None;
                        self.port = None;
                        self.cdp = None;
                self.browser_cdp = None;
                self.browser_product = None;
                        self.proxy_bridge = None;
                    }
                }
            }
        }

        self.proxy_bridge = None;

        let chrome = find_chrome_executable()?;
        // catching the arch mismatch up front beats waiting out a devtools timeout
        if let Some(hint) = arch_mismatch_hint(&chrome) {
            return Err(hint);
        }
        let port = free_port()?;
        // unique profile dir per process+port so parallel workers don't collide
        let user_data_dir =
            env::temp_dir().join(format!("tsolver-{}-{}", std::process::id(), port));
        fs::create_dir_all(&user_data_dir)
            .map_err(|err| format!("failed to create user data dir: {}", err))?;

        let disabled_features = concat!(
            "Translate,",
            "BackForwardCache,",
            "AcceptCHFrame,",
            "MediaRouter,",
            "OptimizationHints,",
            "RenderDocument,",
            "PartitionAllocSchedulerLoopQuarantineTaskControlledPurge,",
            "ProcessPerSiteUpToMainFrameThreshold,",
            "IsolateSandboxedIframes,",
            "IsolateOrigins,",
            "site-per-process"
        );
        let enabled_features =
            "PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns";

        // 极简旗标：按「用户日常用 Chrome」来配 —— 不关 GPU、不动站点隔离、不加一堆
        // --disable-*。这些旗标本来就是为了在 Linux 容器里跑，但它们**叠加起来**会是一个
        // 很强的自动化信号（实测：同一批 sitekey、同一出口 IP，完整旗标集下 Turnstile
        // 从「静默签 token」变成「要求交互」）。
        //
        // 默认行为：real 页面模式自动开；其余模式用 TURNSTILE_MINIMAL_FLAGS=1 单独打开。
        // 拆分这两个开关的目的就是能单变量测「桩路径 + 极简旗标」。
        let real_page_mode = std::env::var("TURNSTILE_PAGE_MODE")
            .map(|value| value.eq_ignore_ascii_case("real"))
            .unwrap_or(false);
        let minimal_flags_env = std::env::var("TURNSTILE_MINIMAL_FLAGS")
            .map(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        // 默认极简：实测完整旗标集会让 Turnstile 从「静默签 token」变成「要求交互」。
        // 需要旧行为设 TURNSTILE_FULL_FLAGS=1。
        let full_flags = std::env::var("TURNSTILE_FULL_FLAGS")
            .map(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let clean_profile = !full_flags || real_page_mode || minimal_flags_env;

        let mut args = vec![
            "--allow-pre-commit-input".to_string(),
            "--disable-background-networking".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--disable-backgrounding-occluded-windows".to_string(),
            "--disable-breakpad".to_string(),
            "--disable-client-side-phishing-detection".to_string(),
            "--disable-component-extensions-with-background-pages".to_string(),
            "--disable-crash-reporter".to_string(),
            "--disable-default-apps".to_string(),
            "--disable-dev-shm-usage".to_string(),
            "--disable-hang-monitor".to_string(),
            "--disable-infobars".to_string(),
            "--disable-ipc-flooding-protection".to_string(),
            "--disable-prompt-on-repost".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            // 注意：**不要**加 --disable-renderer-accessibility。
            // IUAM 新流程靠 Accessibility.getFullAXTree 拿页面标题和 CF 挂件
            // iframe 的坐标（挂件在闭源 shadow DOM 里，DOM 域看不到），
            // 关掉无障碍树就什么都拿不到了。
            "--disable-search-engine-choice-screen".to_string(),
            "--disable-sync".to_string(),
            "--export-tagged-pdf".to_string(),
            "--force-color-profile=srgb".to_string(),
            "--generate-pdf-document-outline".to_string(),
            "--metrics-recording-only".to_string(),
            "--no-default-browser-check".to_string(),
            "--no-first-run".to_string(),
            "--no-pings".to_string(),
            "--disable-domain-reliability".to_string(),
            "--password-store=basic".to_string(),
            "--use-mock-keychain".to_string(),
            format!("--disable-features={}", disabled_features),
            format!("--enable-features={}", enabled_features),
        ];

        if headless {
            args.push("--headless=new".to_string());
            args.push("--hide-scrollbars".to_string());
            args.push("--mute-audio".to_string());
            // headless 默认对外报 `(pointer: coarse)` / `(hover: none)`：
            // 一个有鼠标点击行为却「没有指针能力」的浏览器，是 Turnstile 最爱的
            // 机器人特征之一（headless vs headed 差分实测，见 docs §23）。
            // Blink 枚举值：PointerType none=1 coarse=2 fine=4；HoverType none=1 hover=2。
            if patch_headless_tells() {
                args.push(
                    "--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2"
                        .to_string(),
                );
            }
        }

        args.push("--disable-extensions".to_string());
        args.push("about:blank".to_string());

        // 这几个是无条件追加的（real 模式也有）。其中
        // --disable-blink-features=AutomationControlled 是经典的可检测信号：
        // 它会让 navigator.webdriver 的取值路径和真实 Chrome 不同。
        // 独立探针一个都不加，所以留一个开关用来分离变量。
        // 默认**不追加**（实测反而更好）：
        //   real 模式：靶站 A 5.4→5.8s（持平）、B 16.7→4.0s（快 4 倍）
        //   桩模式：这组旗标 + CDP 覆盖叠加会让真 sitekey 拿不到 token
        // 其中 --disable-blink-features=AutomationControlled 与 --hide-scrollbars
        // 都是经典可检测信号（后者让 clientWidth == innerWidth）。
        // 需要旧行为（比如要走自签证书的 MITM 代理）设 TURNSTILE_EXTRA_FLAGS=1。
        let extra_flags = std::env::var("TURNSTILE_EXTRA_FLAGS")
            .map(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let no_extra_flags = !extra_flags;
        if !no_extra_flags {
            args.extend([
                "--disable-blink-features=AutomationControlled".to_string(),
                "--ignore-certificate-errors".to_string(),
                "--ignore-certificate-errors-spki-list".to_string(),
                "--hide-scrollbars".to_string(),
                "--disable-notifications".to_string(),
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
                "--webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
            ]);
        }

        if !clean_profile {
            args.extend([
                "--disable-site-isolation-trials".to_string(),
                "--disable-gpu".to_string(),
                "--disable-accelerated-2d-canvas".to_string(),
                "--enforce-webrtc-ip-permission-check".to_string(),
            ]);
        } else {
            // 窗口尺寸必须显式固定。不传 --window-size 时，Chrome 会用显示服务器的
            // 默认大小（WSLg 上 1265x1580，Xvfb 上又另一个值），随后
            // Browser.setWindowBounds 又把它改成 1380x1000，两边互相拉扯，窗口在两个
            // 尺寸之间反复跳变。每一次 resize 都会让 Turnstile 挂件重新初始化，把已经
            // 累积起来的点击状态打回 unsolved。
            // 注意：Chrome 的旗标格式是 WIDTH,HEIGHT（逗号），写成 1380x1000 会被静默忽略。
            let window = std::env::var("TURNSTILE_REAL_WINDOW")
                .unwrap_or_else(|_| "1380x1000".to_string())
                .replace('x', ",")
                .replace('X', ",");
            args.push(format!("--window-size={}", window));
        }

        // 沙箱相关的旗标只有 Linux 需要；Windows 上带 --no-sandbox 会弹安全提示。
        // 容器里通常以 root 运行，没有 --no-sandbox 时 Chrome 直接拒绝启动
        // （"Running as root without --no-sandbox is not supported"），
        // 所以这一组在 real 模式下也必须保留。
        if cfg!(target_os = "linux") {
            args.push("--no-sandbox".to_string());
            args.push("--no-zygote".to_string());
        }

        // 代理来源二选一：
        //   * proxy_server_override = Some(桥地址)：常驻代理浏览器，Chrome 固定指向外置桥，
        //     桥的上游可热替换，永不因换代理重启；桥的生命周期由池持有，这里不 own。
        //   * 否则按 self.current_proxy 现算 proxy-server（带凭据/socks 走自建桥，自 own）。
        let mut proxy_bridge = None;
        if let Some(server) = self.proxy_server_override.clone() {
            args.push(format!("--proxy-server={}", server));
        } else if let Some(ref proxy) = self.current_proxy {
            let proxy_server = if proxy.requires_bridge() {
                let bridge = LocalProxyBridge::start(proxy.clone(), self.timeout)?;
                let server = bridge.chrome_proxy_server();
                proxy_bridge = Some(bridge);
                server
            } else {
                proxy.chrome_proxy_server()
            };
            args.push(format!("--proxy-server={}", proxy_server));
        }

        args.push(format!("--remote-debugging-port={}", port));
        args.push(format!("--user-data-dir={}", user_data_dir.display()));

        if std::env::var("DEBUG").is_ok() {
            println!("[Browser] Launching {}", chrome.display());
        }
        let mut child = Command::new(&chrome)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                format!(
                    "failed to launch Chrome '{}': {} (set CHROME_BIN to a browser built for this architecture)",
                    chrome.display(),
                    err
                )
            })?;

        match wait_for_version(port, self.timeout) {
            Ok(()) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(err);
            }
        };
        self.proxy_bridge = proxy_bridge;
        self.process = Some(child);
        self.port = Some(port);
        self.user_data_dir = Some(user_data_dir);
        self.cdp = None;
        self.browser_cdp = None;
        self.browser_product = None;
        self.current_ident = ident;
        Ok(())
    }

    /// 让本浏览器指向一个外置的、上游可热替换的本地桥，并启动/复用它。
    /// 换上游只需调用桥的 set_upstream()，不会重启 Chrome。
    pub(crate) fn ensure_started_via_bridge(
        &mut self,
        headless: bool,
        bridge: &Arc<LocalProxyBridge>,
    ) -> Result<(), String> {
        self.proxy_server_override = Some(bridge.chrome_proxy_server());
        self.ensure_started(headless, None)
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(process) = self.process.as_mut() {
            let _ = process.kill();
            let _ = process.wait();
        }
        self.process = None;
        self.port = None;
        self.cdp = None;
        self.browser_cdp = None;
        self.browser_product = None;
        self.proxy_bridge = None;
        self.current_proxy = None;
        self.current_ident = None;
        self.proxy_server_override = None;

        if let Some(dir) = self.user_data_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    pub(crate) fn browser_product_cached(&mut self) -> Option<String> {
        if self.browser_product.is_none() {
            if let Some(port) = self.port {
                self.browser_product = browser_product(port, self.timeout).ok();
            }
        }
        self.browser_product.clone()
    }

    pub(crate) fn ensure_browser_cdp(&mut self) -> Result<(), String> {
        if self.browser_cdp.is_some() {
            return Ok(());
        }
        let port = self
            .port
            .ok_or_else(|| "browser not started (no port)".to_string())?;
        let ws = browser_ws_url(port, self.timeout)?;
        self.browser_cdp = Some(DevTools::connect(&ws, self.timeout, self.headless)?);
        Ok(())
    }

    pub(crate) fn create_context_page(
        &mut self,
        proxy: Option<&ProxyConfig>,
    ) -> Result<TabHandle, String> {
        self.ensure_browser_cdp()?;
        let port = self
            .port
            .ok_or_else(|| "browser not started (no port)".to_string())?;
        let timeout = self.timeout;
        let cdp = self
            .browser_cdp
            .as_mut()
            .ok_or_else(|| "browser CDP not available".to_string())?;

        let mut proxy_bridge = None;
        let ctx_params = match proxy {
            Some(proxy) => {
                let server = if proxy.requires_bridge() {
                    let bridge = LocalProxyBridge::start(proxy.clone(), self.timeout)?;
                    let server = bridge.chrome_proxy_server();
                    proxy_bridge = Some(bridge);
                    server
                } else {
                    proxy.chrome_proxy_server()
                };
                format!("{{\"proxyServer\":{}}}", json::string(&server))
            }
            None => "{}".to_string(),
        };
        let resp = cdp.call("Target.createBrowserContext", &ctx_params, timeout)?;
        let browser_context_id = json::find_string(&resp, "result.browserContextId")
            .ok_or_else(|| format!("createBrowserContext returned no id: {}", resp))?;

        let target_params = format!(
            "{{\"url\":\"about:blank\",\"browserContextId\":{}}}",
            json::string(&browser_context_id)
        );
        let resp = cdp.call("Target.createTarget", &target_params, timeout)?;
        let target_id = json::find_string(&resp, "result.targetId")
            .ok_or_else(|| format!("createTarget returned no targetId: {}", resp))?;

        let ws_url = format!("ws://127.0.0.1:{}/devtools/page/{}", port, target_id);
        Ok(TabHandle {
            browser_context_id,
            target_id,
            ws_url,
            proxy_bridge,
        })
    }

    pub(crate) fn dispose_context_page(&mut self, page: &TabHandle) {
        if let Some(cdp) = self.browser_cdp.as_mut() {
            let timeout = Duration::from_secs(3);
            let _ = cdp.call(
                "Target.closeTarget",
                &format!("{{\"targetId\":{}}}", json::string(&page.target_id)),
                timeout,
            );
            let _ = cdp.call(
                "Target.disposeBrowserContext",
                &format!(
                    "{{\"browserContextId\":{}}}",
                    json::string(&page.browser_context_id)
                ),
                timeout,
            );
        }
    }
}

impl Drop for ChromeWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// hand-rolled CDP client over one websocket. sends commands with a monotonic id
// and matches replies by that id; fetch-interception events that arrive mid-wait
// are handled inline instead of being treated as our response.
pub(crate) struct DevTools {
    pub(crate) ws: WebSocket,
    pub(crate) next_id: u64,
    // set while Fetch is enabled; lets the read loop dispatch paused requests
    pub(crate) interception_state: Option<crate::solver::RouteState>,
    // proxies we've already sent creds for, so we don't loop on authRequired
    pub(crate) attempted_authentications: Vec<String>,
    pub(crate) headless: bool,
    // 虚拟指针：人类化轨迹的起点必须继承上一次落点（每次都从同一个固定点
    // 「传送」过去，在 CF 的 pointermove 遥测里是显眼的机器特征）
    pub(crate) pointer: Option<(f64, f64)>,
    // xorshift64* 状态，给轨迹的抖动/弓形/overshoot 用
    pub(crate) rng: u64,
}

/// `TURNSTILE_HEADLESS_TELLS` 开关（默认关）。
/// 
/// 打开后修补 headless 与 headed 的差异：UA 里的 `HeadlessChrome`、`screen` 的
/// 800x600、以及 `(pointer: fine)` / `(hover: hover)`（对应下面的 --blink-settings）。
pub(crate) fn patch_headless_tells() -> bool {
    std::env::var("TURNSTILE_HEADLESS_TELLS")
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            value != "0" && value != "off" && value != "false"
        })
        .unwrap_or(false)
}

impl DevTools {
    pub(crate) fn connect(url: &str, timeout: Duration, headless: bool) -> Result<Self, String> {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5DEECE66D)
            ^ (std::process::id() as u64) << 32
            | 1;
        Ok(Self {
            ws: WebSocket::connect(url, timeout)?,
            next_id: 1,
            interception_state: None,
            attempted_authentications: Vec::new(),
            headless,
            pointer: None,
            rng: seed,
        })
    }

    // swallow fetch-interception events: when Fetch is on they fly by constantly,
    // so handle them here and keep reading until we get something the caller
    // actually wants. caps each read at 60s so a long overall deadline still
    // wakes up periodically.
    fn read_message(&mut self, deadline: Instant) -> Result<String, String> {
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| "CDP read timed out".to_string())?;

            let timeout = if remaining > Duration::from_secs(60) {
                Duration::from_secs(60)
            } else {
                remaining
            };
            self.ws.set_read_timeout(timeout)?;

            let msg = self.ws.read_text()?;

            if is_fetch_interception_event(&msg) {
                let state_opt = self.interception_state.clone();
                if let Some(state) = state_opt {
                    let _ = crate::solver::handle_paused_request(self, &msg, &state);
                }
                continue;
            }
            return Ok(msg);
        }
    }

    pub(crate) fn send_cdp_event(&mut self, method: &str, params: &str) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = format!(
            "{{\"id\":{},\"method\":{},\"params\":{}}}",
            id,
            json::string(method),
            params
        );
        self.ws.send_text(&message)
    }

    pub(crate) fn call(
        &mut self,
        method: &str,
        params: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = format!(
            "{{\"id\":{},\"method\":{},\"params\":{}}}",
            id,
            json::string(method),
            params
        );
        self.ws.send_text(&message)?;

        let deadline = Instant::now() + timeout;
        loop {
            let response = self.read_message(deadline)?;
            if json::has_id(&response, id) {
                // a real CDP error is a top-level {"id":N,"error":{...}} object; match
                // the key exactly (not a bare "error" substring, which can appear
                // inside a result value)
                if response.contains("\"error\":") {
                    return Err(format!("CDP call failed for {}: {}", method, response));
                }
                return Ok(response);
            }
        }
    }

    // blast all commands out first, then count replies back. we don't care which
    // is which, only that each one answered.
    pub(crate) fn call_burst<'a, I>(&mut self, calls: I, timeout: Duration) -> Result<(), String>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        // remember exactly which ids we sent, so a stray event with a nested "id"
        // field can't be miscounted as one of our replies
        let mut pending: Vec<u64> = Vec::new();
        for (method, params) in calls {
            let id = self.next_id;
            self.next_id += 1;
            let message = format!(
                "{{\"id\":{},\"method\":{},\"params\":{}}}",
                id,
                json::string(method),
                params
            );
            self.ws.send_text(&message)?;
            pending.push(id);
        }

        let deadline = Instant::now() + timeout;
        while !pending.is_empty() {
            let response = self.read_message(deadline)?;
            if let Ok(value) = json::parse(&response) {
                if let Some(id) = value.get("id").and_then(|v| v.as_u64()) {
                    if let Some(pos) = pending.iter().position(|p| *p == id) {
                        pending.swap_remove(pos);
                    }
                }
            }
        }
        Ok(())
    }

    /// 在一段窗口内「收而不发」：把这段时间到达的事件都读出来，返回 (method, params)。
    ///
    /// 只给调试取证用（`TURNSTILE_TRACE_DIR`）：比如抓挑战平台自己的 console 报错
    /// 和网络失败 —— 那是「CF 主动拒绝」的直接证据，比看挂件状态更硬。
    pub(crate) fn drain_events(&mut self, window: Duration) -> Vec<(String, String)> {
        let deadline = Instant::now() + window;
        let mut out = Vec::new();
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let slice = std::cmp::min(deadline - now, Duration::from_millis(150));
            match self.read_message(now + slice) {
                Ok(message) => {
                    let Ok(value) = json::parse(&message) else {
                        continue;
                    };
                    let Some(method) = value.get("method").and_then(|item| item.as_str()) else {
                        continue;
                    };
                    let params = value
                        .get("params")
                        .map(|item| item.stringify())
                        .unwrap_or_default();
                    out.push((method.to_string(), params));
                    if out.len() >= 400 {
                        break;
                    }
                }
                // 小窗口读超时 = 这段时间没有更多事件
                Err(_) => break,
            }
        }
        out
    }

    pub(crate) fn wait_for_event(&mut self, method: &str, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let message = self.read_message(deadline)?;
            let Ok(value) = json::parse(&message) else {
                continue;
            };
            if value.get("method").and_then(|value| value.as_str()) == Some(method) {
                return Ok(());
            }
        }
    }

    pub(crate) fn evaluate_string_with_timeout(
        &mut self,
        expression: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let response = self.call(
            "Runtime.evaluate",
            &format!(
                "{{\"expression\":{},\"returnByValue\":true,\"awaitPromise\":true}}",
                json::string(expression)
            ),
            timeout,
        )?;
        json::find_string(&response, "result.result.value")
            .ok_or_else(|| format!("Runtime.evaluate did not return string value: {}", response))
    }

    pub(crate) fn evaluate_value(
        &mut self,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, String> {
        let params = format!(
            "{{\"expression\":{},\"returnByValue\":true,\"awaitPromise\":{}}}",
            json::string(expression),
            if await_promise { "true" } else { "false" }
        );
        let response = self.call("Runtime.evaluate", &params, timeout)?;
        let value: Value =
            json::parse(&response).map_err(|err| format!("invalid CDP response JSON: {}", err))?;
        let result = value
            .get("result")
            .ok_or_else(|| "Runtime.evaluate response missing result".to_string())?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(format!("Runtime.evaluate threw: {}", exception));
        }
        result
            .get("result")
            .ok_or_else(|| "Runtime.evaluate result missing value".to_string())?
            .get("value")
            .cloned()
            .ok_or_else(|| "Runtime.evaluate value missing".to_string())
    }

    // three separate Input.dispatchMouseEvent calls like a human pointer would
    // generate (move, press, hold, release)
    pub(crate) fn click(&mut self, x: f64, y: f64, timeout: Duration) -> Result<(), String> {
        let dbg = std::env::var("DEBUG").is_ok();
        let t0 = Instant::now();
        let move_params = format!(
            "{{\"type\":\"mouseMoved\",\"modifiers\":0,\"buttons\":0,\"button\":\"none\",\"x\":{},\"y\":{}}}",
            x, y
        );
        let r = self.call("Input.dispatchMouseEvent", &move_params, timeout);
        if dbg {
            println!("[Input +{:>6}ms] mouseMoved({},{}) -> {:?}", t0.elapsed().as_millis(), x, y, r.as_ref().err());
        }
        r?;

        let press_params = format!(
            "{{\"type\":\"mousePressed\",\"modifiers\":0,\"clickCount\":1,\"buttons\":1,\"button\":\"left\",\"x\":{},\"y\":{}}}",
            x, y
        );
        let r = self.call("Input.dispatchMouseEvent", &press_params, timeout);
        if dbg {
            println!("[Input +{:>6}ms] mousePressed -> {:?}", t0.elapsed().as_millis(), r.as_ref().err());
        }
        r?;

        // jittery press-to-release hold, 50-99ms, so the dwell time isn't a constant
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0);
        std::thread::sleep(Duration::from_millis(50 + (nanos % 50) as u64));

        let release_params = format!(
            "{{\"type\":\"mouseReleased\",\"modifiers\":0,\"clickCount\":1,\"buttons\":0,\"button\":\"left\",\"x\":{},\"y\":{}}}",
            x, y
        );
        let r = self.call("Input.dispatchMouseEvent", &release_params, timeout);
        if dbg {
            println!("[Input +{:>6}ms] mouseReleased -> {:?}", t0.elapsed().as_millis(), r.as_ref().err());
        }
        r?;

        self.pointer = Some((x, y));
        Ok(())
    }

    // ----------------------------------------------------------------
    // 人类化指针（minimum-jerk 轨迹）
    //
    // CF 的绕测会把指针轨迹当特征：跳过中间帧直接落在复选框上、每次点击都从同一个
    // 固定点↔传送“过去，都是自动化标记。人类手部移动可以用 minimum-jerk 速度剖面
    // 很好地近似（先加速、再减速到零），所以轨迹这么生成：
    //
    //   1. 起点 = 上一次的落点（首次在视口里随便一个位置）；
    //   2. 路径加一个垂直方向的弓形偏移（真实胳膊不是直线运动）；
    //   3. 每 ~16ms 一个采样点（≈60Hz，和真实 pointermove 一个量级），加亚像素抖动；
    //   4. 部分次数会 overshoot 几像素再回修正（落地振荡）；
    //   5. 按下前随机 hover 90~280ms（人不会一到就按）。

    fn rand_unit(&mut self) -> f64 {
        let mut x = if self.rng == 0 { 0x9E37_79B9_7F4A_7C15 } else { self.rng };
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        (v as f64) / ((1u64 << 53) as f64)
    }

    fn rand_range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.rand_unit() * (hi - lo)
    }

    fn pointer_now(&mut self) -> (f64, f64) {
        if let Some(p) = self.pointer {
            return p;
        }
        let p = (self.rand_range(120.0, 900.0), self.rand_range(120.0, 620.0));
        self.pointer = Some(p);
        p
    }

    /// 把指针按人类轨迹移到 `(x, y)`（不含按下/松开）。
    pub(crate) fn move_pointer_human(
        &mut self,
        x: f64,
        y: f64,
        timeout: Duration,
    ) -> Result<(), String> {
        let dbg = std::env::var("DEBUG").is_ok();
        let t0 = Instant::now();
        let (sx, sy) = self.pointer_now();
        let dx = x - sx;
        let dy = y - sy;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < 1.0 {
            // 已经在目标上：只做一个 ±1px 的微调，避免“零位移点击”这种非人类形状
            let px = x + self.rand_range(-1.0, 1.0);
            let py = y + self.rand_range(-1.0, 1.0);
            self.send_mouse_moved(px, py, timeout)?;
            self.pointer = Some((x, y));
            return Ok(());
        }

        // 人类完成 300px 左右的移动大约 300~500ms；按距离线性外推，再夹在 160~620ms
        let duration_ms = (110.0 + dist * 0.55).clamp(160.0, 620.0);
        // 距离很短时不该还有十几个采样点（2px 的位移人类顶多 3 个点）
        let steps = if dist < 20.0 {
            2 + (self.rand_unit() * 3.0) as u32
        } else {
            ((duration_ms / 16.0).round() as u32).clamp(8, 40)
        };
        // 弓形偏移：位移的 2%~6%，随机方向
        let bow = dist * self.rand_range(0.02, 0.06) * if self.rand_unit() < 0.5 { -1.0 } else { 1.0 };
        let nx = -dy / dist;
        let ny = dx / dist;
        // 约 30% 的次数冲到目标前方（位移的 3%~10%，封顶 12px），再回修正。
        // 短距离（<25px）不算 overshoot —— 2px 的位移冲 10px 出奇。
        let overshoot = if dist > 25.0 && self.rand_unit() < 0.30 {
            (dist * self.rand_range(0.03, 0.10)).min(12.0)
        } else {
            0.0
        };
        let ex = x + dx / dist * overshoot;
        let ey = y + dy / dist * overshoot;

        let step_sleep = Duration::from_millis((duration_ms / steps as f64).round() as u64);
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            // minimum-jerk: 10t³ - 15t⁴ + 6t⁵
            let s = 10.0 * t * t * t - 15.0 * t.powi(4) + 6.0 * t.powi(5);
            let bow_off = bow * (std::f64::consts::PI * t).sin();
            let px = sx + (ex - sx) * s + nx * bow_off + self.rand_range(-0.6, 0.6);
            let py = sy + (ey - sy) * s + ny * bow_off + self.rand_range(-0.6, 0.6);
            self.send_mouse_moved(px, py, timeout)?;
            std::thread::sleep(step_sleep);
        }

        // 回修正：overshoot 的补偿，误差逐次变小（落地振荡）
        if overshoot > 0.0 {
            let fixes = 2 + (self.rand_unit() * 3.0) as u32;
            for i in 1..=fixes {
                let k = i as f64 / (fixes + 1) as f64;
                let px = ex + (x - ex) * k + self.rand_range(-1.2, 1.2) * (1.0 - k);
                let py = ey + (y - ey) * k + self.rand_range(-1.2, 1.2) * (1.0 - k);
                self.send_mouse_moved(px, py, timeout)?;
                std::thread::sleep(Duration::from_millis(18 + (self.rand_unit() * 22.0) as u64));
            }
        }

        // 真正落在目标上（±0.7px，不要求像素级精确）
        let fx = x + self.rand_range(-0.7, 0.7);
        let fy = y + self.rand_range(-0.7, 0.7);
        self.send_mouse_moved(fx, fy, timeout)?;
        self.pointer = Some((x, y));
        if dbg {
            println!(
                "[Pointer +{:>6}ms] human path ({:.0},{:.0}) -> ({:.0},{:.0}) dist={:.0} steps={} bow={:.1} over={:.1}",
                t0.elapsed().as_millis(),
                sx,
                sy,
                x,
                y,
                dist,
                steps,
                bow,
                overshoot
            );
        }
        Ok(())
    }

    fn send_mouse_moved(&mut self, x: f64, y: f64, timeout: Duration) -> Result<(), String> {
        let params = format!(
            "{{\"type\":\"mouseMoved\",\"modifiers\":0,\"buttons\":0,\"button\":\"none\",\"x\":{:.1},\"y\":{:.1}}}",
            x, y
        );
        self.call("Input.dispatchMouseEvent", &params, timeout)?;
        Ok(())
    }

    /// 人类化点击：轨迹 + hover 停顿 + 抖动按压时长。
    pub(crate) fn click_human(&mut self, x: f64, y: f64, timeout: Duration) -> Result<(), String> {
        self.move_pointer_human(x, y, timeout)?;
        let hover = self.rand_range(90.0, 280.0);
        std::thread::sleep(Duration::from_millis(hover as u64));
        self.click(x, y, timeout)
    }

    /// AX 快照：页面标题（RootWebArea 的 name）+ 所有 iframe 的视口盒子。
    ///
    /// 为什么绕开 DOM 走 Accessibility：CF 的交互挂件 iframe 挂在**闭源**
    /// shadow DOM 里，`DOM.getDocument` / `DOM.querySelector` 根本看不到它；
    /// AX 树里却有（role=Iframe，name="Widget containing a Cloudflare security
    /// challenge"），并且能通过 `DOM.getBoxModel(backendNodeId)` 拿到它在
    /// 页面视口里的坐标。
    ///
    /// 为什么必须是 AX 而不是 evaluate：页面里只要跑过一次 `Runtime.evaluate`，
    /// CF 就会把这次挑战判成机器人并立刻换发一个新的挑战（实测：手动点击也过不了）。
    /// 所以 IUAM 全程只允许四个域 —— Accessibility / DOM.getBoxModel /
    /// Input / Network.getCookies，一个 JS 都不执行。
    pub(crate) fn ax_snapshot(
        &mut self,
        timeout: Duration,
    ) -> Result<(Option<String>, Vec<(f64, f64, f64, f64)>), String> {
        let resp = self.call("Accessibility.getFullAXTree", "{}", timeout)?;
        let value = json::parse(&resp)?;
        // CDP 响应外面还包着 {"id":..,"result":{..}}
        let nodes = value
            .get("result")
            .and_then(|result| result.get("nodes"))
            .and_then(|nodes| nodes.as_array());
        let Some(nodes) = nodes else {
            return Err(format!("Accessibility.getFullAXTree returned no nodes: {}", resp));
        };
        let mut title: Option<String> = None;
        let mut iframes: Vec<(f64, f64, f64, f64)> = Vec::new();

        for node in nodes {
            let role = node
                .get("role")
                .and_then(|v| v.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let name = node
                .get("name")
                .and_then(|v| v.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            if role == "RootWebArea" && title.is_none() {
                title = Some(name.to_string());
            }
            if role != "Iframe" {
                continue;
            }
            let Some(backend_id) = node.get("backendDOMNodeId").and_then(|v| v.as_u64()) else {
                continue;
            };
            let params = format!("{{\"backendNodeId\":{}}}", backend_id);
            let Ok(model) = self.call("DOM.getBoxModel", &params, timeout) else {
                continue;
            };
            let Ok(parsed) = json::parse(&model) else {
                continue;
            };
            let Some(quad) = parsed
                .get("result")
                .and_then(|result| result.get("model"))
                .and_then(|model| model.get("content"))
                .and_then(|content| content.as_array())
            else {
                continue;
            };
            if quad.len() < 8 {
                continue;
            }
            let mut xs: Vec<f64> = Vec::new();
            let mut ys: Vec<f64> = Vec::new();
            for (index, item) in quad.iter().enumerate() {
                let Some(number) = item.as_f64() else { continue };
                if index % 2 == 0 {
                    xs.push(number);
                } else {
                    ys.push(number);
                }
            }
            if xs.len() < 2 || ys.len() < 2 {
                continue;
            }
            let min_x = xs.iter().cloned().fold(f64::INFINITY, f64::min);
            let max_x = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let min_y = ys.iter().cloned().fold(f64::INFINITY, f64::min);
            let max_y = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            iframes.push((min_x, min_y, max_x - min_x, max_y - min_y));
        }

        Ok((title, iframes))
    }

    /// 带移动轨迹的点击。
    ///
    /// CF 的遥测会记录指针轨迹，「凭空冒出来的一次点击」本身就是自动化特征。
    /// 先从目标左下方 150x80 处分 16 步移过来，再按下/松开（press 时长带抖动）。
    pub(crate) fn click_with_path(
        &mut self,
        x: f64,
        y: f64,
        timeout: Duration,
    ) -> Result<(), String> {
        let steps = 16;
        let start_x = x - 150.0;
        let start_y = y + 80.0;
        for step in 1..=steps {
            let ratio = step as f64 / steps as f64;
            let point_x = start_x + (x - start_x) * ratio;
            let point_y = start_y + (y - start_y) * ratio;
            let params = format!(
                "{{\"type\":\"mouseMoved\",\"modifiers\":0,\"buttons\":0,\"button\":\"none\",\"x\":{:.1},\"y\":{:.1}}}",
                point_x, point_y
            );
            self.call("Input.dispatchMouseEvent", &params, timeout)?;
            std::thread::sleep(Duration::from_millis(18 + (step % 3) * 6));
        }
        self.click(x, y, timeout)
    }

    pub(crate) fn find_turnstile_click_target(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<(f64, f64)>, String> {
        let root_resp = self.call("DOM.getDocument", "{}", timeout)?;
        let root_id = json::find_number(&root_resp, "nodeId")
            .ok_or_else(|| format!("DOM.getDocument did not return nodeId: {}", root_resp))?
            as i64;

        let iframe_query = format!(
            "{{\"nodeId\":{},\"selector\":{}}}",
            root_id,
            json::string("iframe[src*=\"challenges.cloudflare.com\"]")
        );
        let iframe_resp = self.call("DOM.querySelector", &iframe_query, timeout)?;
        let iframe_id = match json::find_number(&iframe_resp, "nodeId") {
            Some(value) => value as i64,
            None => {
                let alt_query = format!(
                    "{{\"nodeId\":{},\"selector\":{}}}",
                    root_id,
                    json::string("input[name=\"cf-turnstile-response\"]")
                );
                let alt_resp = self.call("DOM.querySelector", &alt_query, timeout)?;
                match json::find_number(&alt_resp, "nodeId") {
                    Some(value) => value as i64,
                    None => return Ok(None),
                }
            }
        };

        let model_params = format!("{{\"nodeId\":{}}}", iframe_id);
        let model_resp = self.call("DOM.getBoxModel", &model_params, timeout)?;
        let model: Value = json::parse(&model_resp)
            .map_err(|err| format!("invalid DOM.getBoxModel JSON: {}", err))?;
        // box model gives a quad as a flat [x1,y1,x2,y2,x3,y3,x4,y4]; we only
        // need the first 3 corners to recover the bounding min/max in each axis
        let content = model
            .get("model")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
            .ok_or_else(|| "DOM.getBoxModel did not return content quad".to_string())?;
        if content.len() < 6 {
            return Ok(None);
        }
        let mut xs = [0f64; 3];
        let mut ys = [0f64; 3];
        for (i, item) in content[..6].iter().enumerate() {
            let value = item
                .as_f64()
                .ok_or_else(|| "DOM.getBoxModel content quad value is not a number".to_string())?;
            if i % 2 == 0 {
                xs[i / 2] = value;
            } else {
                ys[i / 2] = value;
            }
        }
        let (min_x, max_x) = xs
            .iter()
            .copied()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let (min_y, max_y) = ys
            .iter()
            .copied()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let cx = (min_x + max_x) / 2.0;
        let cy = (min_y + max_y) / 2.0;
        if !cx.is_finite() || !cy.is_finite() {
            return Ok(None);
        }
        Ok(Some((cx + 30.0, cy)))
    }

    pub(crate) fn find_turnstile_click_targets(
        &mut self,
        timeout: Duration,
    ) -> Result<Vec<(f64, f64)>, String> {
        // 挂件不一定在主文档里：Turnstile 常把 widget 塞进 #cf-chl-widget-* 的
        // shadow root（含 Chrome 的 fakeShadowRoot）。只查 document 会漏掉
        // 「第二个 checkbox」——正是容器里「拿到 clearance 却永远不过」的形态。
        let expression = r#"
            (function() {
                var out = [];
                var seen = {};
                function pushRect(rect) {
                    if (!rect || rect.width < 20 || rect.height < 10) return;
                    var x = Math.round(rect.x + 30);
                    var y = Math.round(rect.y + rect.height / 2);
                    var key = x + ':' + y;
                    if (seen[key]) return;
                    seen[key] = 1;
                    out.push({x: x, y: y});
                }
                function isWidget(el) {
                    var tag = (el.tagName || '').toLowerCase();
                    var id = el.id || '';
                    if (/^cf-chl-widget/i.test(id)) return true;
                    if (tag === 'iframe') {
                        var src = (el.getAttribute && el.getAttribute('src')) || '';
                        return /challenges\.cloudflare\.com|turnstile|cf-chl-widget/i.test(src + ' ' + id);
                    }
                    var cls = el.className;
                    if (typeof cls === 'string' && /cf-turnstile/i.test(cls)) return true;
                    return false;
                }
                function scan(root, depth) {
                    if (!root || depth > 6) return;
                    var all = [];
                    try { all = root.querySelectorAll('*'); } catch (e) { return; }
                    for (var i = 0; i < all.length; i++) {
                        var el = all[i];
                        try {
                            if (isWidget(el)) {
                                var r = el.getBoundingClientRect();
                                if (r.width > 10 && r.height > 10) pushRect(r);
                            }
                        } catch (e) {}
                        try { if (el.shadowRoot) scan(el.shadowRoot, depth + 1); } catch (e) {}
                        try { if (el.fakeShadowRoot) scan(el.fakeShadowRoot, depth + 1); } catch (e) {}
                    }
                }
                scan(document, 0);

                if (out.length <= 0) {
                    var responses = document.querySelectorAll('[name="cf-turnstile-response"]');
                    for (var k = 0; k < responses.length; k++) {
                        try {
                            var parent = responses[k].parentElement;
                            if (parent) pushRect(parent.getBoundingClientRect());
                        } catch (e) {}
                    }
                }
                if (out.length <= 0) {
                    var divs = document.querySelectorAll('div');
                    for (var j = 0; j < divs.length; j++) {
                        try {
                            var rect = divs[j].getBoundingClientRect();
                            var css = window.getComputedStyle(divs[j]);
                            if (css.margin === '0px' && css.padding === '0px' && rect.width > 290 && rect.width <= 310) {
                                pushRect(rect);
                            }
                        } catch (e) {}
                    }
                }
                if (out.length <= 0) {
                    var frames = document.querySelectorAll('iframe[src*="challenges.cloudflare.com"]');
                    for (var m = 0; m < frames.length; m++) {
                        try { pushRect(frames[m].getBoundingClientRect()); } catch (e) {}
                    }
                }

                return out;
            })()
        "#;
        let value = self.evaluate_value(expression, false, timeout)?;
        let Some(items) = value.as_array() else {
            return Ok(Vec::new());
        };

        let mut targets = Vec::new();
        for item in items {
            let Some(x) = item.get("x").and_then(|value| value.as_f64()) else {
                continue;
            };
            let Some(y) = item.get("y").and_then(|value| value.as_f64()) else {
                continue;
            };
            if x.is_finite() && y.is_finite() {
                targets.push((x, y));
            }
        }
        if std::env::var("DEBUG").is_ok() {
            println!("[Click] targets: {:?}", targets);
        }
        Ok(targets)
    }
}

fn is_fetch_interception_event(input: &str) -> bool {
    let Ok(value) = json::parse(input) else {
        return false;
    };
    matches!(
        value.get("method").and_then(|method| method.as_str()),
        Some("Fetch.requestPaused" | "Fetch.authRequired")
    )
}

pub(crate) fn browser_product(port: u16, timeout: Duration) -> Result<String, String> {
    let body = devtools_http_request("GET", port, "/json/version", timeout)?;
    parse_browser_product(&body)
}

pub(crate) fn browser_ws_url(port: u16, timeout: Duration) -> Result<String, String> {
    let body = devtools_http_request("GET", port, "/json/version", timeout)?;
    let value: Value =
        json::parse(&body).map_err(|err| format!("DevTools /json/version not JSON: {}", err))?;
    value
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("DevTools version missing webSocketDebuggerUrl: {}", body))
}

fn wait_for_version(port: u16, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;

    loop {
        match devtools_http_request("GET", port, "/json/version", Duration::from_secs(2)) {
            Ok(body) => return parse_version(&body),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(format!("Chrome DevTools did not become ready: {}", err));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn parse_version(body: &str) -> Result<(), String> {
    parse_browser_product(body).map(|_| ())
}

fn parse_browser_product(body: &str) -> Result<String, String> {
    let value: Value = json::parse(body)
        .map_err(|err| format!("DevTools /json/version response not JSON: {}", err))?;
    let browser = value
        .get("Browser")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("DevTools version response missing Browser: {}", body))?;
    if browser.trim().is_empty() {
        Err(format!(
            "DevTools version response missing browser name: {}",
            body
        ))
    } else {
        Ok(browser.to_string())
    }
}

// tiny blocking HTTP/1.1 client just for the devtools /json/* endpoints; copes
// with both content-length and chunked bodies
fn devtools_http_request(
    method: &str,
    port: u16,
    path: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|err| format!("DevTools HTTP connect failed: {}", err))?;
    stream
        .set_nodelay(true)
        .map_err(|err| format!("failed to set DevTools TCP_NODELAY: {}", err))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("failed to set DevTools read timeout: {}", err))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("failed to set DevTools write timeout: {}", err))?;

    let request = format!(
        "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        method, path, port
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("DevTools HTTP write failed: {}", err))?;

    let (head, body) = read_http_response(&mut stream)?;

    if !head.starts_with("HTTP/1.1 200")
        && !head.starts_with("HTTP/1.0 200")
        && !head.starts_with("HTTP/1.1 201")
        && !head.starts_with("HTTP/1.0 201")
    {
        return Err(format!(
            "DevTools HTTP request failed: {}",
            head.lines().next().unwrap_or(&head)
        ));
    }

    Ok(body)
}

fn read_http_response(stream: &mut TcpStream) -> Result<(String, String), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;

    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("DevTools HTTP read failed: {}", err))?;
        if read == 0 {
            return Err("DevTools HTTP closed before headers".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = index + 4;
            break;
        }
        if buffer.len() > 1024 * 1024 {
            return Err("DevTools HTTP headers too large".to_string());
        }
    }

    let head = String::from_utf8_lossy(&buffer[..header_end - 4]).to_string();
    let lower_head = head.to_lowercase();

    // body framing: chunked, or content-length, or read-till-close as a last resort
    if lower_head.contains("transfer-encoding: chunked") {
        loop {
            if let Some(decoded) = try_decode_chunked(&buffer[header_end..])? {
                return String::from_utf8(decoded)
                    .map(|body| (head, body))
                    .map_err(|err| format!("DevTools HTTP body was not utf-8: {}", err));
            }
            let read = stream
                .read(&mut chunk)
                .map_err(|err| format!("DevTools HTTP chunked read failed: {}", err))?;
            if read == 0 {
                return Err("DevTools HTTP chunked body ended early".to_string());
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
    }

    if let Some(content_length) = content_length(&head) {
        while buffer.len() < header_end + content_length {
            let read = stream
                .read(&mut chunk)
                .map_err(|err| format!("DevTools HTTP body read failed: {}", err))?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let end = buffer.len().min(header_end + content_length);
        return String::from_utf8(buffer[header_end..end].to_vec())
            .map(|body| (head, body))
            .map_err(|err| format!("DevTools HTTP body was not utf-8: {}", err));
    }

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }

    String::from_utf8(buffer[header_end..].to_vec())
        .map(|body| (head, body))
        .map_err(|err| format!("DevTools HTTP body was not utf-8: {}", err))
}

fn content_length(head: &str) -> Option<usize> {
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            return value.trim().parse::<usize>().ok();
        }
    }
    None
}

// returns Ok(None) when we don't have all the bytes yet, so the caller knows to
// read more off the socket and try again
fn try_decode_chunked(input: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut cursor = 0usize;
    let mut out = Vec::new();

    loop {
        let Some(line_end) = find_bytes(&input[cursor..], b"\r\n") else {
            return Ok(None);
        };
        let size_line = String::from_utf8_lossy(&input[cursor..cursor + line_end]);
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|err| format!("bad chunk size '{}': {}", size_text, err))?;
        cursor += line_end + 2;

        if size == 0 {
            if input.len() >= cursor + 2 {
                return Ok(Some(out));
            }
            return Ok(None);
        }

        if input.len() < cursor + size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&input[cursor..cursor + size]);
        cursor += size + 2;
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// search order for a chrome/chromium/edge binary:
//   1. CHROME_BIN / CHROME_PATH env override
//   2. per-os install locations (gathered now, checked last)
//   3. a chrome/ folder shipped next to the binary
//   4. puppeteer's download cache under HOME
//   5. finally the os candidates from step 2
fn find_chrome_executable() -> Result<PathBuf, String> {
    for name in ["CHROME_BIN", "CHROME_PATH"] {
        if let Ok(value) = env::var(name) {
            let path = PathBuf::from(value);
            if path.exists() {
                return Ok(path);
            }
        }
    }

    // collect the usual install paths for this os; checked after bundled/cache
    // lookups below so a local copy takes precedence
    let mut candidates = Vec::new();

    if cfg!(target_os = "windows") {
        if let Ok(program_files) = env::var("ProgramFiles") {
            candidates
                .push(PathBuf::from(&program_files).join("Google/Chrome/Application/chrome.exe"));
            candidates.push(PathBuf::from(&program_files).join("Chromium/Application/chrome.exe"));
            candidates
                .push(PathBuf::from(&program_files).join("Microsoft/Edge/Application/msedge.exe"));
        }
        if let Ok(program_files_x86) = env::var("ProgramFiles(x86)") {
            candidates.push(
                PathBuf::from(&program_files_x86).join("Google/Chrome/Application/chrome.exe"),
            );
        }
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            candidates
                .push(PathBuf::from(&local_app_data).join("Google/Chrome/Application/chrome.exe"));
        }
    } else if cfg!(target_os = "macos") {
        candidates.push(PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ));
    } else {
        for path in [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
        ] {
            candidates.push(PathBuf::from(path));
        }
    }

    for local in ["chrome", "chromium", "rust/chrome", "../rust/chrome"] {
        let path = PathBuf::from(local);
        if path.exists() {
            if let Some(found) = find_named_executable(&path, 0) {
                return Ok(found);
            }
        }
    }

    if let Some(home) = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .ok()
        .map(PathBuf::from)
    {
        let puppeteer_cache = home.join(".cache").join("puppeteer");
        if puppeteer_cache.exists() {
            if let Some(found) = find_named_executable(&puppeteer_cache, 0) {
                return Ok(found);
            }
        }
    }

    for candidate in candidates {
        if candidate.exists() {
            return Ok(candidate);
        }
    }

    Err("No Chrome or Chromium executable found. Set CHROME_BIN to the browser path.".to_string())
}

// the container ships a native browser, so an x64 chrome inside an arm64 image (or
// the reverse) only surfaces as "Exec format error" or a devtools timeout. read the
// ELF header and say what is actually wrong. None means "nothing to report" — an
// unknown/unreadable format is left for the launcher to complain about.
fn arch_mismatch_hint(path: &Path) -> Option<String> {
    let mut header = [0u8; 20];
    let mut file = fs::File::open(path).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"\x7fELF" {
        return None;
    }
    // e_machine is a little-endian u16 at offset 18 for EI_DATA == 1 (chrome is always LE)
    if header[5] != 1 {
        return None;
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = if cfg!(target_arch = "x86_64") {
        62
    } else if cfg!(target_arch = "aarch64") {
        183
    } else if cfg!(target_arch = "arm") {
        40
    } else if cfg!(target_arch = "x86") {
        3
    } else {
        return None;
    };
    if machine == expected {
        return None;
    }
    let name = |value: u16| match value {
        3 => "x86 (32-bit)",
        40 => "arm (32-bit)",
        62 => "x86_64",
        183 => "aarch64 (arm64)",
        21 => "ppc64",
        22 => "s390x",
        _ => "unknown",
    };
    Some(format!(
        "Chrome at '{}' is built for {} but this program runs on {}. \
         rebuild the image for the host architecture (docker buildx build --platform linux/arm64 …) \
         or point CHROME_BIN at a matching browser.",
        path.display(),
        name(machine),
        name(expected)
    ))
}

// checks files in each dir before recursing so a top-level hit wins
fn find_named_executable(dir: &Path, depth: usize) -> Option<PathBuf> {
    if depth > 8 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let name = path.file_name()?.to_string_lossy().to_lowercase();
            if name == "chrome" || name == "chrome.exe" || name == "chromium" {
                return Some(path);
            }
        }
    }

    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_named_executable(&path, depth + 1) {
                return Some(found);
            }
        }
    }
    None
}

// (small race: it's freed when the listener drops, before chrome claims it)
fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|err| format!("failed to find free port: {}", err))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|err| format!("failed to read free port: {}", err))
}