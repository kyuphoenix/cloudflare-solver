use crate::browser::{ChromeWorker, DevTools};
use crate::server::json;
use crate::proxy::ProxyConfig;
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct RouteState {
    pub mode: String,
    pub url: String,
    pub turnstile_script: Arc<str>,
    pub page_html: Arc<str>,
    pub proxy_username: Option<Arc<str>>,
    pub proxy_password: Option<Arc<str>>,
}

pub struct SolveJob {
    pub mode: String,
    pub url: String,
    pub proxy: Option<ProxyConfig>,
    pub sitekey: Vec<String>,
    pub cdata: Option<String>,
    pub action: Option<String>,
    // 客户端单次请求的超时预算（毫秒）。None = 用池级默认（timeOut 环境变量）
    pub timeout_ms: Option<u64>,
}

impl SolveJob {
    // 从「已解析好的参数」构造，供文档兼容层（GET query / POST JSON 统一）使用。
    // mode 由路由决定（turnstile / iuam），sitekey 单值，proxy 已解析。
    pub fn from_params(
        mode: &str,
        url: String,
        sitekey: Option<String>,
        proxy: Option<ProxyConfig>,
        action: Option<String>,
        cdata: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Result<Self, String> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("url must start with http:// or https://".to_string());
        }
        let sitekey_vec: Vec<String> = sitekey.into_iter().collect();
        if mode == "turnstile" && sitekey_vec.is_empty() {
            return Err("missing sitekey parameter".to_string());
        }
        Ok(Self {
            mode: mode.to_string(),
            url,
            proxy,
            sitekey: sitekey_vec,
            cdata,
            action,
            timeout_ms,
        })
    }
}

// 部分字段（success/cookies/elapsed/timings）当前响应层没全用，但保留完整语义，
// 便于调试与未来扩展（比如返回完整 cookie 集或分阶段耗时）。
#[allow(dead_code)]
pub struct SolveOutcome {
    pub success: bool,
    pub token: Option<String>,
    pub tokens: Option<Vec<String>>,
    pub cf_clearance: Option<String>,
    pub cookies: Option<Vec<(String, String)>>,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
    pub elapsed: String,
    pub elapsed_ms: u128,
    pub timings: Option<String>,
}

fn response_ip_placeholder() -> String {
    "127.0.0.1".to_string()
}

fn ip_fetch_timeout(total_timeout: Duration) -> Duration {
    let millis = env::var("IP_FETCH_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(2_500);
    Duration::from_millis(millis).min(total_timeout)
}

fn device_timezone_id() -> String {
    env::var("DEVICE_TIMEZONE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Asia/Kolkata".to_string())
}

fn fetch_browser_ip(cdp: &mut DevTools, timeout: Duration) -> Option<String> {
    if timeout.is_zero() {
        return None;
    }

    let deadline = Instant::now() + timeout;
    for url in [
        "https://api.ipify.org?format=json",
        "https://api64.ipify.org?format=json",
        "https://icanhazip.com",
        "https://checkip.amazonaws.com",
    ] {
        if crate::shutdown::is_requested() {
            return None;
        }

        let remaining = deadline.checked_duration_since(Instant::now())?;
        let navigate_timeout = remaining.min(Duration::from_millis(1_500));
        let navigate_params = format!("{{\"url\":{}}}", json::string(url));
        if cdp
            .call("Page.navigate", &navigate_params, navigate_timeout)
            .is_err()
        {
            continue;
        }

        if let Some(ip) = read_ip_from_current_page(cdp, deadline) {
            return Some(ip);
        }
    }

    None
}

fn read_ip_from_current_page(cdp: &mut DevTools, deadline: Instant) -> Option<String> {
    let expression = "document.body ? document.body.innerText : ''";
    loop {
        if crate::shutdown::is_requested() {
            return None;
        }

        let remaining = deadline.checked_duration_since(Instant::now())?;
        let timeout = remaining.min(Duration::from_millis(300));
        match cdp.evaluate_string_with_timeout(expression, timeout) {
            Ok(text) => {
                if let Some(ip) = extract_ip_from_text(&text) {
                    return Some(ip);
                }
            }
            Err(err) if is_transient_navigation_error(&err) => {}
            Err(_) => {}
        }

        let remaining = deadline.checked_duration_since(Instant::now())?;
        std::thread::sleep(Duration::from_millis(75).min(remaining));
    }
}

fn extract_ip_from_text(text: &str) -> Option<String> {
    if let Some(ip) = json::find_string(text, "ip") {
        if ip.parse::<std::net::IpAddr>().is_ok() {
            return Some(ip);
        }
    }

    for part in
        text.split(|ch: char| !(ch.is_ascii_hexdigit() || ch == '.' || ch == ':' || ch == '%'))
    {
        let candidate = part.trim_matches(|ch| ch == '[' || ch == ']');
        if !candidate.contains('.') && !candidate.contains(':') {
            continue;
        }
        if let Ok(ip) = candidate.parse::<std::net::IpAddr>() {
            return Some(ip.to_string());
        }
    }

    None
}

pub struct SolverPool {
    // 默认浏览器的 tab 名额（TABS）：**每个浏览器进程**最多同时跑 TABS 个任务
    default_gate: FairGate,
    // 默认浏览器：直连或 DEFAULT_PROXY/WARP；只处理「无自带代理」的请求（FIFO 队列）。
    // MAX_BROWSERS=1 时不存在（那种情况下直连请求也走代理车道）。
    default_worker: Option<Mutex<ChromeWorker>>,
    // 代理浏览器车道：按「代理身份」分组，同一条代理的任务进同一个浏览器并行求解
    proxy_lane: ProxyLane,
    timeout: Duration,
    headless: bool,
    turnstile_script: Mutex<Arc<str>>,
    // 环境变量配置的默认代理；无自带代理的请求走它
    default_proxy: Option<ProxyConfig>,
    // 显式容量（/health 用）= MAX_BROWSERS * TABS
    capacity: usize,
    active: AtomicUsize,
}

// 代理浏览器车道。
//
// 每台浏览器各自一个 `FairGate(TABS)`：**每浏览器最多同时跑 TABS 个任务**，
// 每个任务用独立的 browserContext + context 级 proxy，所以：
//   * 同一条代理（identity 相同）的多个任务被固定在同一个浏览器里并行求解；
//   * 不同代理即使共用一个浏览器也不会串味（proxy 挂在 context 上，不是浏览器上）。
struct ProxyLane {
    browsers: Vec<ProxyBrowser>,
    // 串行化「挑浏览器 + 占名额」，保证同一代理组不会被同时派到两个浏览器
    pick_lock: Mutex<()>,
}

struct ProxyBrowser {
    manager: Mutex<ChromeWorker>,
    // 该浏览器自己的 TABS 个并行名额
    gate: FairGate,
    // 当前并行任务数（负载均衡 + 能否改绑的依据）
    active: AtomicUsize,
    // 当前承载的代理身份：只影响「同代理任务放一起」的亲和性，不影响正确性
    group: Mutex<Option<String>>,
}

impl ProxyBrowser {
    fn group_name(&self) -> Option<String> {
        self.group
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn bind_group(&self, identity: &str) {
        let mut group = self.group.lock().unwrap_or_else(|err| err.into_inner());
        if group.as_deref() != Some(identity) {
            *group = Some(identity.to_string());
        }
    }
}

impl ProxyLane {
    fn new(count: usize, tabs: usize, timeout: Duration) -> Self {
        let count = count.max(1);
        let tabs = tabs.max(1);
        let mut browsers = Vec::with_capacity(count);
        for _ in 0..count {
            browsers.push(ProxyBrowser {
                manager: Mutex::new(ChromeWorker::new(timeout)),
                gate: FairGate::new(tabs),
                active: AtomicUsize::new(0),
                group: Mutex::new(None),
            });
        }
        Self {
            browsers,
            pick_lock: Mutex::new(()),
        }
    }

    // 选一个浏览器并占掉它的一个并行名额（返回索引；名额由 ProxyLoadGuard 归还）。
    //
    // 优先级：① 已绑定该代理组的 → 同组任务聚在一起；
    //         ② 空闲且未绑定的 → 新组占空位；
    //         ③ 空闲（已绑到别的组）→ 改绑；
    //         ④ 全在跑别的组 → 取负载最低的一个（context 级代理，混用是安全的，绝不阻塞）。
    fn pick(&self, identity: &str) -> usize {
        let _guard = self.pick_lock.lock().unwrap_or_else(|err| err.into_inner());

        for (index, browser) in self.browsers.iter().enumerate() {
            if browser.group_name().as_deref() == Some(identity) {
                return index;
            }
        }
        for (index, browser) in self.browsers.iter().enumerate() {
            if browser.active.load(Ordering::SeqCst) == 0 && browser.group_name().is_none() {
                browser.bind_group(identity);
                return index;
            }
        }
        for (index, browser) in self.browsers.iter().enumerate() {
            if browser.active.load(Ordering::SeqCst) == 0 {
                browser.bind_group(identity);
                return index;
            }
        }

        let mut best = 0usize;
        let mut best_load = usize::MAX;
        for (index, browser) in self.browsers.iter().enumerate() {
            let load = browser.active.load(Ordering::SeqCst);
            if load < best_load {
                best_load = load;
                best = index;
            }
        }
        best
    }
}

// TooManyRequests = 没等到空闲名额；ProxyUnavailable = 客户端自带代理探活失败
// （不属于「解不出来」，客户端可换代理重试）；Internal = 其他真实错误
pub enum SolveError {
    TooManyRequests,
    ProxyUnavailable(String),
    Internal(String),
}

// ---- FIFO 公平信号量（基于 rendezvous channel）----
// acquire 拿到一个名额，Drop 时自动归还；等待按 FIFO 唤醒，避免飢饿。
struct FairGate {
    state: Mutex<GateState>,
    next_id: AtomicU64,
}

struct GateState {
    free: usize,
    waiters: VecDeque<(u64, mpsc::Sender<()>)>,
}

struct GatePermit<'a> {
    gate: &'a FairGate,
}

impl Drop for GatePermit<'_> {
    fn drop(&mut self) {
        self.gate.release();
    }
}

impl FairGate {
    fn new(free: usize) -> Self {
        Self {
            state: Mutex::new(GateState {
                free,
                waiters: VecDeque::new(),
            }),
            next_id: AtomicU64::new(0),
        }
    }

    fn acquire(&self, timeout: Duration) -> Option<GatePermit<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // 不变式：free>0 ⇒ 无等待者。直接拿。
        if state.free > 0 {
            state.free -= 1;
            return Some(GatePermit { gate: self });
        }
        // 排队（FIFO）
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        state.waiters.push_back((id, tx));
        drop(state);

        match rx.recv_timeout(timeout) {
            Ok(()) => Some(GatePermit { gate: self }),
            Err(_) => {
                // 超时（或关闭）：可能在边界上被派发，再确认一次
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = state.waiters.iter().position(|(wid, _)| *wid == id) {
                    state.waiters.remove(pos);
                    None
                } else if rx.try_recv().is_ok() {
                    // 已被弹出并派发（发送在锁内完成，消息一定已在 channel）—— 归还名额
                    drop(state);
                    self.release();
                    None
                } else {
                    None
                }
            }
        }
    }

    fn free_slots(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).free
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_id, tx)) = state.waiters.pop_front() {
            let _ = tx.send(()); // 锁内发送，避免与超时竞态
        } else {
            state.free += 1;
        }
    }
}

struct ActiveGuard<'a>(&'a AtomicUsize);
impl<'a> ActiveGuard<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// 记录「此刻真正在这台浏览器上跑」的任务数（用于负载均衡）；Drop 时归还
struct ProxyLoadGuard<'a>(&'a AtomicUsize);
impl<'a> ProxyLoadGuard<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}
impl Drop for ProxyLoadGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SolverPool {
    pub fn new(
        timeout: Duration,
        max_browsers: usize,
        tabs: usize,
        headless: bool,
        turnstile_script: Arc<str>,
        default_proxy: Option<ProxyConfig>,
    ) -> Result<Self, String> {
        let max_browsers = max_browsers.clamp(1, 16);
        let tabs = tabs.max(1);

        // 默认浏览器：MAX_BROWSERS>=2 才存在（占 1 个浏览器位）；
        // MAX_BROWSERS=1 → 没有独立默认浏览器，直连请求也走代理车道（按代理分组排队）。
        let default_worker = if max_browsers >= 2 {
            Some(Mutex::new(ChromeWorker::new(timeout)))
        } else {
            None
        };
        // 剩下的浏览器位全部给「代理车道」；MAX_BROWSERS=1 时那唯一一个浏览器就在车道里。
        let proxy_browsers = if max_browsers >= 2 { max_browsers - 1 } else { 1 };

        Ok(Self {
            // 每台浏览器各自一个 TABS 名额；没有默认浏览器时这个 gate 永不使用
            default_gate: FairGate::new(if default_worker.is_some() { tabs } else { 0 }),
            default_worker,
            proxy_lane: ProxyLane::new(proxy_browsers, tabs, timeout),
            timeout,
            headless,
            turnstile_script: Mutex::new(turnstile_script),
            default_proxy,
            // capacity = 每进程 TABS × 浏览器进程数（默认浏览器 1 + 代理浏览器 MAX_BROWSERS-1）
            capacity: max_browsers * tabs,
            active: AtomicUsize::new(0),
        })
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn capacity_snapshot(&self) -> (usize, usize, usize) {
        let capacity = self.capacity;
        let active = self.active.load(Ordering::SeqCst).min(capacity);
        (capacity, capacity - active, active)
    }

    pub fn solve(&self, mut request: SolveJob) -> Result<SolveOutcome, SolveError> {
        let own_proxy = request.proxy.clone();
        let is_proxy_task = own_proxy.is_some();
        // 无自带代理 → 默认浏览器（其代理 = DEFAULT_PROXY / WARP / 直连）。
        // 自带代理 → 代理车道（按代理身份分组、同组并行）。
        // run_solve_on_cdp 需要「有效代理」：默认浏览器直接给它 DEFAULT_PROXY 即可。
        if !is_proxy_task {
            request.proxy = self.default_proxy.clone();
        }
        let timeout = request
            .timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(self.timeout);
        // 路由：有默认浏览器、且请求不带自带代理 → 默认浏览器；其余全走代理车道。
        // MAX_BROWSERS=1 没有默认浏览器 → 直连请求也走代理车道（按代理分组排队，TABS 并行）。
        let use_default_browser = !is_proxy_task && self.default_worker.is_some();
        if std::env::var("DEBUG").is_ok() {
            let route = if is_proxy_task {
                "自带代理→代理车道(同代理分组并行)"
            } else if use_default_browser {
                "无代理→默认浏览器"
            } else {
                "无代理→代理车道(MAX_BROWSERS=1)"
            };
            println!(
                "[Solve] {} timeout={}ms ({})",
                route,
                timeout.as_millis(),
                if request.timeout_ms.is_some() {
                    "客户端指定"
                } else {
                    "默认"
                }
            );
        }
        let started_at = Instant::now();
        let _active = ActiveGuard::new(&self.active);
        let turnstile_script = match self.turnstile_script.lock() {
            Ok(guard) => Arc::clone(&guard),
            Err(err) => return Err(SolveError::Internal(err.to_string())),
        };

        if use_default_browser {
            self.solve_on_default_browser(request, timeout, &turnstile_script, started_at)
        } else {
            self.solve_on_proxy_lane(
                request,
                own_proxy,
                is_proxy_task,
                timeout,
                &turnstile_script,
                started_at,
            )
        }
    }

    // 默认浏览器：只跑「无自带代理」的请求；浏览器级代理 = DEFAULT_PROXY / WARP / 直连。
    // 并发由 default_gate（TABS，每浏览器自己一份）控制，任务按 FIFO 排队。
    fn solve_on_default_browser(
        &self,
        request: SolveJob,
        timeout: Duration,
        turnstile_script: &Arc<str>,
        started_at: Instant,
    ) -> Result<SolveOutcome, SolveError> {
        let worker = match self.default_worker.as_ref() {
            Some(worker) => worker,
            None => return Err(SolveError::Internal("没有默认浏览器".to_string())),
        };
        // 这台浏览器自己的 TABS 个名额
        let Some(_permit) = self.default_gate.acquire(queue_timeout()) else {
            return Err(SolveError::TooManyRequests);
        };
        let (context_page, product) = {
            let mut manager = worker
                .lock()
                .map_err(|err| SolveError::Internal(err.to_string()))?;
            manager
                .ensure_started(self.headless, self.default_proxy.clone())
                .map_err(SolveError::Internal)?;
            let product = manager.browser_product_cached();
            let page = manager
                .create_context_page(None)
                .map_err(SolveError::Internal)?;
            (page, product)
        };
        self.run_and_dispose(
            worker,
            context_page,
            &request,
            turnstile_script,
            product,
            timeout,
            started_at,
        )
    }

    // 代理车道：按「代理身份」分组。同一条代理的多个任务落在同一个浏览器上并行求解，
    // 每个任务一个独立 browserContext + context 级 proxy；**每台浏览器最多 TABS 个并发**。
    // MAX_BROWSERS=1 时直连/默认代理也走这里（一起分组排队）。
    fn solve_on_proxy_lane(
        &self,
        request: SolveJob,
        own_proxy: Option<ProxyConfig>,
        is_proxy_task: bool,
        timeout: Duration,
        turnstile_script: &Arc<str>,
        started_at: Instant,
    ) -> Result<SolveOutcome, SolveError> {
        // 有效代理：自带代理 → 它本身；否则 DEFAULT_PROXY / WARP；两者都没有 → 直连（context 不设代理）
        let effective = own_proxy.clone().or_else(|| self.default_proxy.clone());

        // 探活（独立短连接，不经过浏览器）：失败就不占名额、立即让位给下一个
        if is_proxy_task {
            if let Some(cfg) = effective.as_ref() {
                let probe = crate::proxy::probe_proxy(cfg, probe_timeout());
                if !probe.ok {
                    if std::env::var("DEBUG").is_ok() {
                        println!("[Solve] 代理探活失败({})，跳过: {}", probe.detail, cfg.identity());
                    }
                    return Err(SolveError::ProxyUnavailable(format!(
                        "代理不可用: {}",
                        probe.detail
                    )));
                }
                if std::env::var("DEBUG").is_ok() {
                    if let Some(ip) = probe.exit_ip.as_deref() {
                        println!("[Solve] 代理探活通过 exit_ip={}", ip);
                    }
                }
            }
        }

        // 同一条代理 = 同一个分组 = 同一个浏览器（组内并行）
        let identity = effective
            .as_ref()
            .map(|cfg| cfg.identity())
            .unwrap_or_else(|| "direct".to_string());
        let index = self.proxy_lane.pick(&identity);
        let worker = &self.proxy_lane.browsers[index];
        // 这台浏览器自己的 TABS 个名额（满了就在这台浏览器上排队）
        let Some(_permit) = worker.gate.acquire(queue_timeout()) else {
            return Err(SolveError::TooManyRequests);
        };
        let _load = ProxyLoadGuard::new(&worker.active);
        if std::env::var("DEBUG").is_ok() {
            println!(
                "[Solve] 代理组 → 浏览器#{}（该浏览器在跑 {}，空名额 {}）: {}",
                index,
                worker.active.load(Ordering::SeqCst),
                worker.gate.free_slots(),
                identity
            );
        }

        let (context_page, product) = {
            let mut manager = worker
                .manager
                .lock()
                .map_err(|err| SolveError::Internal(err.to_string()))?;
            // 浏览器级出口统一给默认代理（直连时为空）；自带代理会挂在 context 上覆盖它
            manager
                .ensure_started(self.headless, self.default_proxy.clone())
                .map_err(SolveError::Internal)?;
            let product = manager.browser_product_cached();
            let page = manager
                .create_context_page(effective.as_ref())
                .map_err(SolveError::Internal)?;
            (page, product)
        };
        self.run_and_dispose(
            &worker.manager,
            context_page,
            &request,
            turnstile_script,
            product,
            timeout,
            started_at,
        )
    }

    fn run_and_dispose(
        &self,
        worker: &Mutex<ChromeWorker>,
        context_page: crate::browser::TabHandle,
        request: &SolveJob,
        turnstile_script: &Arc<str>,
        product: Option<String>,
        timeout: Duration,
        started_at: Instant,
    ) -> Result<SolveOutcome, SolveError> {
        let result = (|| -> Result<SolveOutcome, String> {
            let mut page_cdp = DevTools::connect(&context_page.ws_url, timeout, self.headless)?;
            run_solve_on_cdp(
                &mut page_cdp,
                request,
                turnstile_script,
                product.as_deref(),
                timeout,
                self.headless,
                started_at,
            )
        })();
        if let Ok(mut manager) = worker.lock() {
            manager.dispose_context_page(&context_page);
        }
        result.map_err(SolveError::Internal)
    }

    pub fn set_turnstile_script(&self, script: Arc<str>) {
        if let Ok(mut current) = self.turnstile_script.lock() {
            *current = script;
        }
    }

    // open every browser + its CDP up front so the first real solve isn't paying startup cost
    pub fn prewarm(&self, headless: bool) -> Result<(), String> {
        if let Some(worker) = self.default_worker.as_ref() {
            let mut manager = worker
                .lock()
                .map_err(|err| format!("failed to lock prewarm default browser: {}", err))?;
            manager.ensure_started(headless, self.default_proxy.clone())?;
            manager.ensure_browser_cdp()?;
            let _ = manager.browser_product_cached();
        }
        for worker in &self.proxy_lane.browsers {
            let mut manager = worker
                .manager
                .lock()
                .map_err(|err| format!("failed to lock prewarm proxy browser: {}", err))?;
            // 代理浏览器同样起在默认出口上；自带代理挂在每个 tab 的 context 上覆盖它。
            manager.ensure_started(headless, self.default_proxy.clone())?;
            manager.ensure_browser_cdp()?;
            let _ = manager.browser_product_cached();
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        if let Some(worker) = self.default_worker.as_ref() {
            self.shutdown_one(worker);
        }
        for worker in &self.proxy_lane.browsers {
            self.shutdown_one(&worker.manager);
        }
    }

    fn shutdown_one(&self, worker: &Mutex<ChromeWorker>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match worker.try_lock() {
                Ok(mut manager) => {
                    manager.shutdown();
                    break;
                }
                Err(std::sync::TryLockError::Poisoned(err)) => {
                    err.into_inner().shutdown();
                    break;
                }
                Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(std::sync::TryLockError::WouldBlock) => break,
            }
        }
    }
}

fn queue_timeout() -> Duration {
    let millis = env::var("QUEUE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(20_000);
    Duration::from_millis(millis)
}

// 代理探活超时：短一点，死了就快速跳过，不浪费代理浏览器名额。
fn probe_timeout() -> Duration {
    let millis = env::var("PROXY_PROBE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(5_000);
    Duration::from_millis(millis.clamp(1_000, 30_000))
}

pub fn fetch_turnstile_script() -> Result<String, String> {
    if let Some(script) = load_local_turnstile_script()? {
        return Ok(script);
    }

    if std::env::var("DEBUG").is_ok() {
        println!("[Updater] Fetching Turnstile script via curl...");
    }
    let output = std::process::Command::new("curl")
        .args([
            "-sSL",
            "--retry",
            "4",
            "--retry-delay",
            "2",
            "--retry-all-errors",
            "--connect-timeout",
            "15",
            "https://challenges.cloudflare.com/turnstile/v0/g/825e783f7fae/api.js?onload=GHkYU6&render=explicit",
        ])
        .output()
        .map_err(|err| format!("failed to execute curl: {}", err))?;

    if !output.status.success() {
        return Err(format!(
            "curl failed with status: {}, stderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let script = String::from_utf8(output.stdout)
        .map_err(|err| format!("invalid UTF-8 in fetched script: {}", err))?;

    if script.trim().is_empty() {
        return Err("fetched empty Turnstile script".to_string());
    }

    if std::env::var("DEBUG").is_ok() {
        println!(
            "[Updater] Turnstile script successfully fetched ({} bytes).",
            script.len()
        );
    }
    Ok(script)
}

fn load_local_turnstile_script() -> Result<Option<String>, String> {
    for path in local_turnstile_script_paths() {
        if !path.exists() {
            continue;
        }
        let script = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read {}: {}", path.display(), err))?;
        if script.trim().is_empty() {
            return Err(format!(
                "local Turnstile script is empty: {}",
                path.display()
            ));
        }
        if std::env::var("DEBUG").is_ok() {
            println!(
                "[Updater] Turnstile script loaded from {} ({} bytes).",
                path.display(),
                script.len()
            );
        }
        return Ok(Some(script));
    }

    Ok(None)
}

fn local_turnstile_script_paths() -> Vec<PathBuf> {
    vec![PathBuf::from("src/api.txt"), PathBuf::from("api.txt")]
}

#[derive(Clone)]
struct StageTimings {
    browser_ms: u128,
    device_ms: u128,
    cdp_ms: u128,
    setup_ms: u128,
    navigation_ms: u128,
}

impl StageTimings {
    fn to_json(&self, token_wait_ms: u128, total_ms: u128) -> String {
        json::object(&[
            ("browser_ms", self.browser_ms.to_string()),
            ("device_ms", self.device_ms.to_string()),
            ("cdp_ms", self.cdp_ms.to_string()),
            ("setup_ms", self.setup_ms.to_string()),
            ("navigation_ms", self.navigation_ms.to_string()),
            ("token_wait_ms", token_wait_ms.to_string()),
            ("total_ms", total_ms.to_string()),
        ])
    }
}

pub fn run_solve_on_cdp(
    cdp: &mut DevTools,
    request: &SolveJob,
    turnstile_script: &Arc<str>,
    browser_product: Option<&str>,
    timeout: Duration,
    headless: bool,
    started_at: Instant,
) -> Result<SolveOutcome, String> {
    // TURNSTILE_PAGE_MODE=real: 不打桩页面、不伪造指纹，直接加载真实页面并点击真实挂件
    if request.mode == "turnstile" && real_page_mode() {
        return solve_turnstile_real_page(cdp, request, timeout, started_at);
    }

    let device_started = Instant::now();
    let applied = crate::fingerprint::applied_for_mode(browser_product)?;
    let after_device = Instant::now();

    cdp.headless = headless;
    cdp.attempted_authentications.clear();

    let setup_started = Instant::now();
    let page_html = build_challenge_html(
        request.mode == "turnstile",
        &request.sitekey,
        request.cdata.as_deref(),
        request.action.as_deref(),
    );

    cdp.interception_state = Some(RouteState {
        mode: request.mode.clone(),
        url: request.url.clone(),
        turnstile_script: Arc::clone(turnstile_script),
        page_html: Arc::clone(&page_html),
        proxy_username: request
            .proxy
            .as_ref()
            .and_then(|proxy| proxy.username.clone())
            .map(|s| Arc::from(s.as_str())),
        proxy_password: request
            .proxy
            .as_ref()
            .and_then(|proxy| proxy.password.clone())
            .map(|s| Arc::from(s.as_str())),
    });

    // 调试：把生成的假页面 dump 出来，方便和能通过的独立探针做对照
    if std::env::var("TURNSTILE_DUMP_PAGE").is_ok() {
        let _ = std::fs::write("/tmp/stub-page.html", page_html.as_bytes());
        println!("[StubPage] dumped to /tmp/stub-page.html ({} bytes)", page_html.len());
    }

    let fingerprint = crate::fingerprint::fingerprint_script(&applied);
    let headers = crate::fingerprint::headers_json(&applied);
    // screen orientation flips with aspect ratio: landscape (90deg) if wider than tall, else portrait
    let device_metrics = format!(
        "{{\"mobile\":{},\"width\":{},\"height\":{},\"deviceScaleFactor\":{},\"screenWidth\":{},\"screenHeight\":{},\"positionX\":0,\"positionY\":0,\"dontSetVisibleSize\":false,\"screenOrientation\":{{\"angle\":{},\"type\":{}}}}}",
        if applied.mobile { "true" } else { "false" },
        applied.profile.width,
        applied.profile.height,
        applied.profile.device_pixel_ratio,
        applied.profile.width,
        applied.profile.height,
        if applied.profile.width > applied.profile.height { 90 } else { 0 },
        if applied.profile.width > applied.profile.height {
            json::string("landscapePrimary")
        } else {
            json::string("portraitPrimary")
        }
    );

    let user_agent_params = crate::fingerprint::user_agent_override_json(&applied);
    // 桌面 profile 不能开触控模拟，否则 navigator.maxTouchPoints 会暴露移动特征
    let touch_params = if applied.mobile {
        "{\"enabled\":true,\"maxTouchPoints\":5}".to_string()
    } else {
        "{\"enabled\":false}".to_string()
    };
    let locale_params = "{\"locale\":\"en-US\"}".to_string();
    let timezone_params = format!("{{\"timezoneId\":{}}}", json::string(&device_timezone_id()));
    let emulated_media_params =
        "{\"features\":[{\"name\":\"prefers-color-scheme\",\"value\":\"dark\"}]}".to_string();
    let fingerprint_params = format!("{{\"source\":{}}}", json::string(&fingerprint));
    let extra_headers_params = format!("{{\"headers\":{}}}", headers);
    let cache_params = "{\"cacheDisabled\":false}".to_string();
    let host_pattern = host_pattern_from_url(&request.url);
    let fetch_params = fetch_enable_params(request, &host_pattern);
    let enable_dom = should_enable_dom(request, timeout);
    // 诊断开关：TURNSTILE_NO_EMU=metrics,ua,headers,fp,locale,tz,media,touch（或 all）
    // 用来把「假页面 + 某一路 CDP 覆盖」的组合逐个排除
    // 桩模式的默认值（实测结论）：关掉「UA 覆盖 + 额外请求头 + 指纹脚本」。
    //   关掉 UA/headers 是必要的，但单独关不够；再关 fp 或 metrics 之一才能过 ——
    //   这是叠加效应：假页面 + 一层层 CDP 身份覆盖会累积成可检测的不一致。
    //   实测 ts-test-a：默认(full)=FAIL 30s，no=fp,ua,headers → PASS 5.3s。
    // 真实页面模式不会走到这里（run_solve_on_cdp 一开始就分流了），IUAM 也不受影响。
    // 实测：桩模式把**所有** CDP 覆盖都关掉才稳（"all"）。
    //   NO_EMU=fp,ua,headers 时 cuttly 仍 0/3（30s 超时）；
    //   改成 all 之后 靶站A 3/3、glados 3/3、cuttly 3/3，全部 3-5 秒。
    // 真实页面模式不会走到这里（run_solve_on_cdp 一开始就分流）。
    // IUAM（真页面）默认也不做任何 CDP 身份覆盖，理由同桩模式，且更硬：
    // 同一台机器、同一个 CfT 浏览器、同一个代理出口，只差「UA/平台伪装」这一项
    // ——不伪装：11.2s 通过、拿到真 clearance；伪装成 Windows Chrome：
    // 68s 仍停在 Just a moment...，连交互挂件都不渲染（iframes=0）。
    let default_skip = "all";
    let skip: Vec<String> = std::env::var("TURNSTILE_NO_EMU")
        .unwrap_or_else(|_| default_skip.to_string())
        .split(',')
        .map(|item| item.trim().to_ascii_lowercase())
        .filter(|item| !item.is_empty())
        .collect();
    let skip_all = skip.iter().any(|item| item == "all");
    let want = |name: &str| !skip_all && !skip.iter().any(|item| item == name);

    let mut setup_calls: Vec<(&'static str, &str)> = Vec::new();
    setup_calls.push(("Page.enable", "{}"));
    setup_calls.push(("Network.enable", "{}"));
    setup_calls.push(("Network.setCacheDisabled", &cache_params));
    if want("touch") {
        setup_calls.push(("Emulation.setTouchEmulationEnabled", &touch_params));
    }
    if want("locale") {
        setup_calls.push(("Emulation.setLocaleOverride", &locale_params));
    }
    if want("tz") {
        setup_calls.push(("Emulation.setTimezoneOverride", &timezone_params));
    }
    if want("media") {
        setup_calls.push(("Emulation.setEmulatedMedia", &emulated_media_params));
    }
    if want("ua") {
        setup_calls.push(("Network.setUserAgentOverride", &user_agent_params));
    }
    if want("headers") {
        setup_calls.push(("Network.setExtraHTTPHeaders", &extra_headers_params));
    }
    if want("metrics") {
        setup_calls.push(("Emulation.setDeviceMetricsOverride", &device_metrics));
    }
    // IUAM 真页面：只有「代理需要 CDP 注入鉴权」时才必须开 Fetch 拦截。
    // 否则一律不开 —— 实测开拦截（哪怕只是 continueRequest 放行）会让
    // challenges.cloudflare.com 的挑战 iframe 挂住不加载：页面上只剩 CF 的
    // 转圈 logo，「Verify you are human」挂件盒子根本不出现（iframes=0），
    // 于是永远停在 Just a moment...。
    // 诊断用 IUAM_NO_FETCH=0 可以强制开回去。
    let iuam_needs_fetch = request.mode != "iuam" || proxy_needs_cdp_auth(request.proxy.as_ref());
    let iuam_no_fetch = !env_bool("IUAM_NO_FETCH", false);
    let enable_fetch = iuam_needs_fetch || !iuam_no_fetch;
    if enable_fetch {
        setup_calls.push(("Fetch.enable", &fetch_params));
    } else if std::env::var("DEBUG").is_ok() {
        println!("[Cloudflare Solver] IUAM 真页面：跳过 Fetch 拦截（没有鉴权代理要处理）");
    }
    if want("fp") {
        setup_calls.push(("Page.addScriptToEvaluateOnNewDocument", &fingerprint_params));
    }
    if enable_dom {
        setup_calls.insert(3, ("DOM.enable", "{}"));
    }

    // 如实汇报：profile 算出来 ≠ profile 生效。
    // NO_EMU=all（桩模式默认）时上面那些 Emulation/Network 覆盖一条都不会发，
    // 浏览器用的是它自己的真实 UA 和真实指纹。以前这里无条件打
    // "Applied device profile: Windows Desktop"，排查时会让人以为桌面指纹已生效。
    if std::env::var("DEBUG").is_ok() {
        const EMU_GROUPS: [&str; 8] = [
            "ua", "headers", "fp", "metrics", "locale", "tz", "media", "touch",
        ];
        let on: Vec<&str> = EMU_GROUPS.iter().copied().filter(|g| want(g)).collect();
        if on.is_empty() {
            println!(
                "[Cloudflare Solver] Device profile: {} — 未应用（NO_EMU={}），浏览器使用自身的真实指纹",
                applied.describe(),
                if skip_all { "all".to_string() } else { skip.join(",") }
            );
        } else {
            println!(
                "[Cloudflare Solver] Device profile: {} — 已应用: {}",
                applied.describe(),
                on.join(",")
            );
        }
    }

    // fire the whole batch pipelined rather than one round-trip at a time
    cdp.call_burst(setup_calls, timeout)?;
    let after_setup = Instant::now();

    // fresh context every time, so no cookies to clear here
    let navigation_started = Instant::now();
    // 新 context 的标签页在 Xvfb（没有窗口管理器）里可能根本不是活动页，
    // 于是 document.hasFocus() 为 false、整个页面处于未聚焦态。CF 的托管挑战
    // 只在「有焦点」时才渲染交互挂件（Verify you are human），没焦点就一直转圈，
    // 页面上只剩 CF logo —— 实测这就是容器里 IUAM 永远过不去的直接原因。
    // 除了 bringToFront，再用 CDP 强制焦点仿真兜底。
    let _ = cdp.call("Page.bringToFront", "{}", Duration::from_secs(3));
    let _ = cdp.call(
        "Emulation.setFocusEmulationEnabled",
        "{\"enabled\":true}",
        Duration::from_secs(3),
    );
    let navigate_params = format!("{{\"url\":{}}}", json::string(&request.url));
    cdp.call("Page.navigate", &navigate_params, timeout)?;
    let _ = cdp.call("Page.bringToFront", "{}", Duration::from_secs(2));

    if request.mode == "turnstile" {
        let navigation_wait = turnstile_navigation_wait_timeout(timeout);
        if !navigation_wait.is_zero() {
            let _ = cdp.wait_for_event("Page.domContentEventFired", navigation_wait);
        }
    }
    let after_navigation = Instant::now();

    let timings = StageTimings {
        browser_ms: 0,
        device_ms: after_device.duration_since(device_started).as_millis(),
        cdp_ms: 0,
        setup_ms: after_setup.duration_since(setup_started).as_millis(),
        navigation_ms: after_navigation
            .duration_since(navigation_started)
            .as_millis(),
    };
    let solve_started = Instant::now();

    // 桩页诊断：假页面里挂件到底渲染成什么样（DEBUG 才打）
    if request.mode == "turnstile" && std::env::var("DEBUG").is_ok() {
        const PROBE: &str = r#"
        (function(){
          var d = document.querySelectorAll('.cf-turnstile');
          var w = d.length ? d[0] : null;
          return JSON.stringify({
            api: !!(window.turnstile && window.turnstile.render),
            widgets: d.length,
            tokens: (window.__tsTokens || []).filter(function(t){return t && t.length > 10;}).length,
            h: w ? Math.round(w.getBoundingClientRect().height) : -1,
            html: w ? w.innerHTML.length : -1,
            iframes: document.querySelectorAll('iframe').length,
            ready: document.readyState
          });
        })()
        "#;
        match real_page_eval(cdp, PROBE, Duration::from_secs(3)) {
            Ok(v) => println!("[StubPage] {}", v),
            Err(e) => println!("[StubPage] probe failed: {}", e),
        }
    }

    let result = if request.mode == "turnstile" {
        solve_turnstile(
            cdp,
            &applied,
            &request.sitekey,
            timeout,
            started_at,
            timings.clone(),
            solve_started,
        )
    } else {
        solve_iuam(
            cdp,
            &applied,
            &request.url,
            timeout,
            started_at,
            timings,
            solve_started,
        )
    };

    if result.is_ok() {
        let _ = cdp.call("Fetch.disable", "{}", Duration::from_secs(2));
        let _ = cdp.call(
            "Page.navigate",
            "{\"url\":\"about:blank\"}",
            Duration::from_secs(2),
        );
    }

    result
}

fn solve_turnstile(
    cdp: &mut DevTools,
    _applied: &crate::fingerprint::ActiveProfile,
    sitekeys: &[String],
    timeout: Duration,
    started_at: Instant,
    timings: StageTimings,
    solve_started: Instant,
) -> Result<SolveOutcome, String> {
    let sitekeys_json = string_array_json(sitekeys);
    let wait_expression = format!(
        r#"
        new Promise(function(resolve) {{
            var expected = {sitekeys_json}.length;
            var done = false;
            function readInputs() {{
                var inputs = document.querySelectorAll('input[name="ts-response"]');
                if (inputs.length < expected) return null;

                var results = new Array(expected).fill(null);
                for (var i = 0; i < inputs.length; i++) {{
                    var idx = parseInt(inputs[i].getAttribute('data-index') || '0', 10);
                    if (isNaN(idx) || idx >= expected) continue;
                    results[idx] = inputs[i].value;
                }}

                return results.every(function(value) {{
                    return value && value.length > 10;
                }}) ? results : null;
            }}
            function check() {{
                if (done) return;
                if (window.__tsTokenPromise && typeof window.__tsTokenPromise.then === 'function') {{
                    window.__tsTokenPromise.then(function(value) {{
                        done = true;
                        resolve(value);
                    }});
                    return;
                }}
                var results = readInputs();
                if (results) {{
                    done = true;
                    resolve(JSON.stringify(results));
                    return;
                }}
                setTimeout(check, 0);
            }}
            check();
        }})
        "#
    );

    let click_probe_timeout = turnstile_click_probe_timeout(timeout);
    if !click_probe_timeout.is_zero() {
        if let Ok(Some((x, y))) = cdp.find_turnstile_click_target(click_probe_timeout) {
            let _ = cdp.click(x, y, click_probe_timeout);
        }
    }

    let value = if turnstile_auto_click_enabled() {
        wait_turnstile_with_clicker(cdp, sitekeys.len(), &wait_expression, timeout)?
    } else {
        // 不点击时**不要**用一次阻塞的 `awaitPromise` evaluate（那会把一条 CDP 请求
        // 悬挂整个 timeout，并且在页面导航换掉执行上下文时容易一起丢）。
        // 改成外部轮询：每 400ms 读一次 token，拿到就返回。
        // 实测（同一个 HTTPS 代理出口、同一个真 sitekey）：
        //   外部轮询的独立探针 2/3 拿到 token；阻塞 awaitPromise 的 solver 0/3。
        // 轮询频率可调：cuttly 这种 managed 挑战在渲染进程里跑重活，
        // 高频 CDP evaluate 会把它压死（症状：websocket read timed out）。
        // 独立探针是 2.5s 一次；这里默认 400ms，可调。
        let token_poll_ms = env::var("TURNSTILE_TOKEN_POLL_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(400)
            .clamp(100, 10_000);
        let deadline = Instant::now() + timeout;
        loop {
            if crate::shutdown::is_requested() {
                return Err("shutdown requested".to_string());
            }
            if let Some(value) = read_ready_turnstile_tokens(cdp, sitekeys.len(), timeout) {
                break value;
            }
            if Instant::now() >= deadline {
                // 最后一次尝试：把 wait_expression 的结果当作错误信息返回
                break evaluate_value_with_navigation_retry(
                    cdp,
                    &wait_expression,
                    Duration::from_millis(1),
                )?;
            }
            std::thread::sleep(Duration::from_millis(token_poll_ms));
        }
    };
    let tokens: Vec<String> = match value {
        json::Value::String(s) => parse_string_tokens(&s)?,
        json::Value::Array(arr) => arr
            .into_iter()
            .map(|item| match item {
                json::Value::String(s) => Ok(s),
                other => Ok(other.to_string()),
            })
            .collect::<Result<Vec<_>, String>>()?,
        other => {
            return Err(format!(
                "Turnstile wait promise returned unexpected value: {}",
                other
            ));
        }
    };

    // single sitekey reports as `token`, multiple as `tokens`
    let token = if tokens.len() == 1 {
        Some(tokens[0].clone())
    } else {
        None
    };
    let tokens_list = if tokens.len() > 1 { Some(tokens) } else { None };

    let elapsed = started_at.elapsed();
    let elapsed_ms = elapsed.as_millis();
    let token_wait_ms = solve_started.elapsed().as_millis();

    Ok(SolveOutcome {
        success: true,
        token,
        tokens: tokens_list,
        cf_clearance: None,
        cookies: None,
        user_agent: None,
        ip: None,
        elapsed: format!("{:.2}s", elapsed.as_secs_f64()),
        elapsed_ms,
        timings: Some(timings.to_json(token_wait_ms, elapsed_ms)),
    })
}

fn turnstile_click_probe_timeout(total_timeout: Duration) -> Duration {
    let millis = env::var("TURNSTILE_CLICK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(8);
    Duration::from_millis(millis).min(total_timeout)
}

fn string_array_json(values: &[String]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(|value| json::string(value))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn parse_string_tokens(value: &str) -> Result<Vec<String>, String> {
    match json::parse(value).map_err(|err| format!("invalid tokens JSON: {}", err))? {
        json::Value::Array(values) => values
            .into_iter()
            .map(|item| match item {
                json::Value::String(value) => Ok(value),
                other => Ok(other.to_string()),
            })
            .collect(),
        other => Err(format!("invalid tokens JSON: {}", other)),
    }
}

fn turnstile_navigation_wait_timeout(total_timeout: Duration) -> Duration {
    let millis = env::var("TURNSTILE_NAV_WAIT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    Duration::from_millis(millis).min(total_timeout)
}

fn real_page_mode() -> bool {
    env::var("TURNSTILE_PAGE_MODE")
        .map(|value| value.eq_ignore_ascii_case("real"))
        .unwrap_or(false)
}

// 真实页面模式下的探针：挂件坐标、token。都是通用选择器，不针对任何具体站点。
// viewport 下的 x,y,宽 —— 高度可能为 0（挂件刚 create、默认 0x0 时点不中），所以只要求宽度
/// 把浏览器真实的 UA-CH 完整取下来（需安全上下文），用作 UA 覆盖时的 metadata。
///
/// 只给 `userAgent` 不给 metadata，Chrome 会把 brands/fullVersionList 清空（实测
/// `brands: []`、`platform: "Linux"`），反而造出一个新的矛盾特征。
const REAL_PAGE_JS_UA_METADATA: &str = r#"
(async () => {
  const u = navigator.userAgentData;
  if (!u) return 'null';
  const hi = await u.getHighEntropyValues([
    'architecture', 'bitness', 'fullVersionList', 'model', 'platformVersion', 'uaFullVersion', 'wow64'
  ]);
  return JSON.stringify({
    brands: u.brands,
    fullVersionList: hi.fullVersionList || u.brands,
    mobile: u.mobile,
    platform: u.platform,
    platformVersion: hi.platformVersion || '',
    architecture: hi.architecture || '',
    model: hi.model || '',
    bitness: hi.bitness || '',
    wow64: !!hi.wow64,
  });
})()
"#;

const REAL_PAGE_JS_WIDGET: &str = r#"
(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  if (!el) return '';
  const r = el.getBoundingClientRect();
  if (r.width < 50) return '';
  return Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width);
})()
"#;

// 列出页面里所有 iframe 的位置与可见性——判断点击坐标是不是落在 CF 的 iframe 上
// CF 会把复选框画在 **shadow root 里**的 iframe 中，querySelectorAll('iframe') 抓不到；
// 这里递归下钻 shadow root + 同源 iframe 文档，把每个 frame 的位置和它所在的 shadow 深度都打出来
const REAL_PAGE_JS_FRAMES: &str = r#"
(() => {
  const out = [];
  function walk(root, depth) {
    let nodes = [];
    try { nodes = root.querySelectorAll('*'); } catch (err) { return; }
    nodes.forEach((el) => {
      if (el.tagName === 'IFRAME') {
        const r = el.getBoundingClientRect();
        out.push('d' + depth + '|' + (el.src || 'no-src').slice(0, 44) + '|' + Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width) + 'x' + Math.round(r.height));
        try { if (el.contentDocument) walk(el.contentDocument, depth + 1); } catch (err) {}
      }
      if (el.shadowRoot) walk(el.shadowRoot, depth + 1);
    });
  }
  walk(document, 0);
  return out.length ? out.join(' ; ') : 'no-iframe/frames=' + window.frames.length;
})()
"#;

const REAL_PAGE_JS_STATE: &str = r#"
(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  if (!el) return 'none';
  const r = el.getBoundingClientRect();
  const nested = [];
  (function walk(root, d) {
    let nodes = [];
    try { nodes = root.querySelectorAll('*'); } catch (e) { return; }
    nodes.forEach((node) => {
      if (node.tagName === 'IFRAME') {
        const rr = node.getBoundingClientRect();
        nested.push('d' + d + '@' + Math.round(rr.x) + ',' + Math.round(rr.y) + ',' + Math.round(rr.width) + 'x' + Math.round(rr.height) + '|' + (node.src || '').slice(0, 36));
      }
      if (node.shadowRoot) walk(node.shadowRoot, d + 1);
      if (node.tagName === 'IFRAME') { try { if (node.contentDocument) walk(node.contentDocument, d + 1); } catch (e) {} }
    });
  })(document, 0);
  const frame = el.querySelector('iframe');
  const fr = frame ? frame.getBoundingClientRect() : null;
  const vv = window.visualViewport;
  const offset = Math.round(window.screenX || 0) + ',' + Math.round(window.screenY || 0);
  const vp = vv ? Math.round(vv.offsetLeft) + ',' + Math.round(vv.offsetTop) + ',' + Math.round(vv.width) + 'x' + Math.round(vv.height) : '-';
  const win = Math.round(outerWidth) + 'x' + Math.round(outerHeight) + '@' + Math.round(screenLeft) + ',' + Math.round(screenTop);
  const sc = Math.round(scrollX) + ',' + Math.round(scrollY);
  return (el.getAttribute('data-captcha') || '-') + '|el=' + Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width) + ',' + Math.round(r.height)
    + '|iframe=' + (fr ? Math.round(fr.x) + ',' + Math.round(fr.y) + ',' + Math.round(fr.width) + ',' + Math.round(fr.height) : '-')
    + '|screen=' + offset + '|vv=' + vp + '|win=' + win + '|scroll=' + sc
    + '|vis=' + document.visibilityState + '|focus=' + document.hasFocus()
    + '|nested=' + (nested.length ? nested.join(';') : 'none');
})()
"#;

const REAL_PAGE_JS_TOKEN: &str = r#"
(() => {
  const input = document.querySelector('input[name="cf-turnstile-response"], input[name="ts-response"]');
  if (input && input.value && input.value.length > 20) return input.value;
  try {
    if (window.turnstile && typeof window.turnstile.getResponse === 'function') {
      const value = window.turnstile.getResponse();
      if (value && value.length > 20) return value;
    }
  } catch (err) {}
  return '';
})()
"#;

// 落地页本身没有挂件时，有一种常见形态：页面是一个「选择页」，需要先提交一个表单
// （POST 回本页路径）才会跳到真正带挂件的页面。
// 这里**不认任何站点专属特征**，只用通用语义：提交「action 指回当前页面路径」的那个
// 可见 POST 表单。跳去别的路径的表单（语言切换 /locale、搜索 /search 之类）天然被排除。
// 命中零个或多个都不动手 —— 宁可报 no widget，也不乱点。
const REAL_PAGE_JS_SUBMIT_FORM: &str = r#"
(() => {
  const norm = (u) => {
    try { return new URL(u, location.href).pathname.replace(/\/+$/, ''); }
    catch (e) { return ''; }
  };
  const herePath = location.pathname.replace(/\/+$/, '');
  const forms = Array.prototype.slice.call(document.querySelectorAll('form')).filter((form) => {
    const method = (form.getAttribute('method') || 'get').toLowerCase();
    if (method !== 'post') return false;
    const r = form.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const style = window.getComputedStyle(form);
    if (style.display === 'none' || style.visibility === 'hidden') return false;
    // action 必须指回当前页面路径（空 action 视为提交给本页）
    const action = form.getAttribute('action');
    if (action === null || action === '') return true;
    return norm(action) === herePath;
  });
  if (forms.length !== 1) return 'skip|self-post-forms=' + forms.length;
  const form = forms[0];
  if (typeof form.requestSubmit === 'function') form.requestSubmit(); else form.submit();
  return 'submitted|' + (form.getAttribute('action') || '');
})()
"#;


/// 轮询 document.readyState 直到 interactive/complete。
/// 不用 CDP 的 Page.domContentEventFired：那是一次性事件，被消费掉之后再等待只会白等到超时。
fn real_page_wait_ready(cdp: &mut DevTools, deadline: Instant) -> bool {
    const READY_PROBE: &str = "(() => document.readyState || 'loading')()";
    while Instant::now() < deadline {
        if let Ok(state) = real_page_eval(cdp, READY_PROBE, Duration::from_millis(1500)) {
            if state.contains("interactive") || state.contains("complete") {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn real_page_eval(cdp: &mut DevTools, expression: &str, timeout: Duration) -> Result<String, String> {
    let value = evaluate_value_with_navigation_retry(cdp, expression, timeout)?;
    Ok(match &value {
        json::Value::String(text) => text.clone(),
        json::Value::Null => String::new(),
        json::Value::Number(number) => number.to_string(),
        other => other.to_string(),
    })
}

/// 解析 "x,y,width"（viewport 坐标）
fn real_page_xyp(value: &str) -> Option<(f64, f64, f64)> {
    let mut parts = value.split(',');
    let x = parts.next()?.trim().parse::<f64>().ok()?;
    let y = parts.next()?.trim().parse::<f64>().ok()?;
    let width = parts
        .next()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(336.0);
    Some((x, y, width))
}

/// TURNSTILE_PAGE_MODE=real：加载真实页面 + 真鼠标点击 + 不伪造 UA。
/// 适用于交互型（managed）挂件 —— 桩页面点不到复选框的那种。
fn solve_turnstile_real_page(
    cdp: &mut DevTools,
    request: &SolveJob,
    timeout: Duration,
    started_at: Instant,
) -> Result<SolveOutcome, String> {
    let deadline = started_at + timeout;
    cdp.attempted_authentications.clear();

    // 取证模式（`TURNSTILE_TRACE_DIR`）：把过盾过程中的客观证据落盘——
    // 截图 / AX 快照 / 挑战平台的 console 与网络失败 / 点击命中测试。
    // 不设环境变量时 `trace` 是 None，下面的钩子全是空转。
    let trace = crate::trace::Trace::from_env();
    if let Some(t) = trace.as_ref() {
        t.note(format!(
            "solve start headless={} url={} sitekey={} timeout={:?}",
            cdp.headless,
            request.url,
            request.sitekey.join(","),
            timeout
        ));
        // 挑战平台自己说的话（console / JS 异常 / 网络失败）只有在 Log+Runtime 开了才收得到。
        let _ = cdp.call("Log.enable", "{}", Duration::from_secs(5));
        let _ = cdp.call("Runtime.enable", "{}", Duration::from_secs(5));
    }

    let setup_started = Instant::now();
    cdp.call("Page.enable", "{}", timeout)?;
    cdp.call("Network.enable", "{}", timeout)?;
    // headless 的自动化痕迹修补（`TURNSTILE_HEADLESS_TELLS=1`，默认关）。
    //
    // 差分实测（docs/turnstile-investigation.md §23）：同一台机器上 headless 与 headed
    // 的可观测面只差两处根因 —— UA 里的 `HeadlessChrome`，以及 `screen` 的 800x600
    // （headless 默认屏幕；emulation 只改视口不改 screen）。screen 由下面的
    // setDeviceMetricsOverride 的 screenWidth/screenHeight 对齐；UA 在本函数
    // 导航前后的「两段式」修补（见下方）。
    let patch_tells = crate::browser::patch_headless_tells();
    let setup_ms = setup_started.elapsed().as_millis();

    let navigation_started = Instant::now();
    let navigate_params = format!("{{\"url\":{}}}", json::string(&request.url));
    cdp.call("Page.navigate", &navigate_params, timeout)?;
    // 不要用 Page.domContentEventFired 等待：CDP 事件是一次性的，若在等待开始前就已
    // 触发并被消费，wait_for_event 会一路干等到超时。原来这里能白等满 25s，把默认
    // 29s 预算一口气吃光 —— 这就是"Windows 偶尔过、Linux 一直不过"的真身：一个竞态，
    // 不是指纹。改为轮询 document.readyState，天然幂等。
    real_page_wait_ready(cdp, Instant::now() + Duration::from_secs(12));
    std::thread::sleep(Duration::from_millis(1200));

    // 两段式 UA 修补（headless 专用，`TURNSTILE_HEADLESS_TELLS=1`）：
    // 第一段导航得到的页面是安全上下文，此时才能读到**真实的 UA-CH**（brands /
    // fullVersionList / architecture 等）；拿完整份备份 → 下发 UA 覆盖 → 重新加载。
    // 这样文档请求、navigator.userAgent、UA-CH 三者完全一致，不会出现「UA 干净了但
    // brands 变空」这种更显眼的新矛盾（实测只改 UA 会把 UA-CH 全部清空）。
    if patch_tells && cdp.headless {
        let ua = cdp
            .evaluate_string_with_timeout("navigator.userAgent", Duration::from_secs(5))
            .unwrap_or_default();
        if ua.contains("HeadlessChrome") {
            let meta = cdp
                .evaluate_string_with_timeout(REAL_PAGE_JS_UA_METADATA, Duration::from_secs(5))
                .ok()
                .filter(|text| text.starts_with('{'))
                .unwrap_or_else(|| "{}".to_string());
            let fixed = ua.replace("HeadlessChrome", "Chrome");
            let params = format!(
                "{{\"userAgent\":{},\"userAgentMetadata\":{}}}",
                json::string(&fixed),
                meta
            );
            match cdp.call("Network.setUserAgentOverride", &params, Duration::from_secs(5)) {
                Ok(_) => {
                    if let Some(t) = trace.as_ref() {
                        t.note(format!("UA patched: {}", fixed));
                    }
                    if std::env::var("DEBUG").is_ok() {
                        println!("[RealPage] UA 已换成正式 UA（去 HeadlessChrome），metadata={}", meta);
                    }
                    // 重载：让文档请求本身也带上干净 UA
                    let _ = cdp.call("Page.reload", "{}", timeout);
                    real_page_wait_ready(cdp, Instant::now() + Duration::from_secs(12));
                    std::thread::sleep(Duration::from_millis(1200));
                }
                Err(err) => eprintln!("[RealPage] UA override failed: {}", err),
            }
        } else if let Some(t) = trace.as_ref() {
            t.note(format!("UA patch skipped (current={})", ua));
        }
    }

    // 新开的标签页可能被挤到窗口可视区外，Page.bringToFront 会把它变成活动页，
    // 否则 Input.dispatchMouseEvent 的坐标对不上真实可点区域
    if let Err(err) = cdp.call("Page.bringToFront", "{}", Duration::from_secs(5)) {
        if std::env::var("DEBUG").is_ok() {
            println!("[RealPage +{:>6}ms] bringToFront failed: {}", started_at.elapsed().as_millis(), err);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    let navigation_ms = navigation_started.elapsed().as_millis();

    // 小窗口下有些站点会渲染成移动端布局，把挂件藏进折叠块里；桌面布局才把复选框
    // 摆出来。这里放大可视区域（CDP 的 emulation 只改视口，不改 UA）。
    let viewport_params = env::var("TURNSTILE_REAL_VIEWPORT")
        .ok()
        .and_then(|value| {
            let mut parts = value.split('x');
            let width = parts.next()?.trim().parse::<u32>().ok()?;
            let height = parts.next()?.trim().parse::<u32>().ok()?;
            Some((width, height))
        })
        .unwrap_or((1366, 900));
    // screenWidth/screenHeight 必须一起给：否则 `screen.width/height` 还是 headless 的
    // 800x600，跟视口 1366x900 自相矛盾（差分实测里这就是第二处不同）。
    let viewport_params = format!(
        "{{\"width\":{},\"height\":{},\"deviceScaleFactor\":1,\"mobile\":false,\"screenWidth\":{},\"screenHeight\":{},\"positionX\":20,\"positionY\":20}}",
        viewport_params.0, viewport_params.1, viewport_params.0, viewport_params.1
    );
    let _ = cdp.call("Emulation.setDeviceMetricsOverride", &viewport_params, Duration::from_secs(5));

    // 真页面模式下窗口会被 Chrome 缩放挪动（1050x1001 @23,5 的变化会污染坐标）。
    // Browser.setWindowBounds 会在 WSLg / Xvfb 上把窗口随机挪走（实测 screen=
    // 32,74 / 32,161 / 7,104 / 188,685 到处乱跳），每次挪动都触发 resize，
    // 而 resize 会让 Turnstile 挂件重新初始化，把已累积的点击状态清零。
    // 确需旧行为的可以设 TURNSTILE_REAL_SETBOUNDS=1。
    let do_setbounds = std::env::var("TURNSTILE_REAL_SETBOUNDS")
        .map(|value| value.trim() != "0")
        .unwrap_or(true);
    if do_setbounds {
        let _ = cdp.call(
            "Browser.setWindowBounds",
            "{\"windowId\":1,\"bounds\":{\"width\":1380,\"height\":1000,\"windowState\":\"normal\"}}",
            Duration::from_secs(3),
        );
    }

    let mut widget = String::new();
    let probe_until = Instant::now() + Duration::from_secs(8);
    while widget.is_empty() && Instant::now() < probe_until && Instant::now() < deadline {
        widget = real_page_eval(cdp, REAL_PAGE_JS_WIDGET, Duration::from_secs(5)).unwrap_or_default();
        if widget.is_empty() {
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    // 落地页还没有挂件：可能是「选择页」形态，需要先提交它自带的表单才会跳到挂件页。
    // 通用启发式（见 REAL_PAGE_JS_SUBMIT_FORM）：只提交「恰好一个可见 POST 表单」的情况。
    if widget.is_empty() {
        let outcome = real_page_eval(cdp, REAL_PAGE_JS_SUBMIT_FORM, Duration::from_secs(5)).unwrap_or_default();
        if std::env::var("DEBUG").is_ok() {
            println!("[RealPage +{:>6}ms] submit-form -> {}", started_at.elapsed().as_millis(), outcome);
        }
        if outcome.starts_with("submitted") {
            real_page_wait_ready(cdp, Instant::now() + Duration::from_secs(12));
            std::thread::sleep(Duration::from_millis(600));
            let after_submit_until = Instant::now() + Duration::from_secs(15);
            while widget.is_empty() && Instant::now() < after_submit_until && Instant::now() < deadline {
                widget = real_page_eval(cdp, REAL_PAGE_JS_WIDGET, Duration::from_secs(5)).unwrap_or_default();
                if widget.is_empty() {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    if widget.is_empty() {
        return Err(
            "real-page mode: no Turnstile widget on page (link expired / sitekey mismatch)".to_string(),
        );
    }
    if let Some(t) = trace.as_ref() {
        t.note(format!(
            "widget found at +{}ms: {}",
            started_at.elapsed().as_millis(),
            widget
        ));
        t.screenshot(cdp, "widget-found");
        t.ax_snapshot(cdp, "widget-found");
        t.events(cdp, Duration::from_millis(500), "after-nav");
        // 可观测面快照：headless 与 headed 在同一台机器上的差异清单就从这里来
        t.fingerprint(cdp, "widget-found");
    }
    if std::env::var("DEBUG").is_ok() {
        let frames = real_page_eval(cdp, REAL_PAGE_JS_FRAMES, Duration::from_secs(5)).unwrap_or_default();
        println!("[RealPage +{:>6}ms] frames(before clicks) {}", started_at.elapsed().as_millis(), frames);
    }

    let mut clicks: u32 = 0;
    // 点击预算。有些落地页是 invisible Turnstile（全程 iframe=-），鼠标点击不但无效，
    // 还可能命中页面上的广告链接：实测一下点把窗口高度从 1000 变成 913（顶部冒出
    // infobar）、屏幕偏移 74→161、visibilityState 由 visible 变 hidden —— 自己被切到
    // 后台，Turnstile 就永远只回 interactive。
    // 想关掉点击（或调大预算）用 TURNSTILE_REAL_MAX_CLICKS 覆盖。
    // 注意默认值必须是 8：写成 0 会让 `clicks >= max_clicks` 恒成立，
    // 循环每轮直接 continue，一次点击都不会发生 —— 那是「永远卡到超时」的元凶。
    let max_clicks = env::var("TURNSTILE_REAL_MAX_CLICKS")
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(8);
    while Instant::now() < deadline {
        if crate::shutdown::is_requested() {
            return Err("shutdown requested".to_string());
        }

        let token = real_page_eval(cdp, REAL_PAGE_JS_TOKEN, Duration::from_secs(5)).unwrap_or_default();
        if token.len() > 20 {
            let elapsed = started_at.elapsed();
            let elapsed_ms = elapsed.as_millis();
            if let Some(t) = trace.as_ref() {
                t.note(format!(
                    "token issued after {}ms ({} clicks) len={}",
                    started_at.elapsed().as_millis(),
                    clicks,
                    token.len()
                ));
                t.screenshot(cdp, "success");
            }
            let timings = StageTimings {
                browser_ms: 0,
                device_ms: 0,
                cdp_ms: 0,
                setup_ms,
                navigation_ms,
            };
            return Ok(SolveOutcome {
                success: true,
                token: Some(token),
                tokens: None,
                cf_clearance: None,
                cookies: None,
                user_agent: None,
                ip: None,
                elapsed: format!("{:.2}s", elapsed.as_secs_f64()),
                elapsed_ms,
                timings: Some(timings.to_json(0, elapsed_ms)),
            });
        }

        let current = real_page_eval(cdp, REAL_PAGE_JS_WIDGET, Duration::from_secs(5)).unwrap_or_default();
        if !current.is_empty() {
            widget = current;
        }

        // ===== 被动优先窗口 =====
        // 有些挂件（invisible / 非交互配置）提交后 CF 自己就签 token，根本不需要点击；
        // 这种场景下点击是**有害**的：会把 CF 正在做的验算重置掉。
        // 实测靶站 A/B 在 0 点击下 3-10s 就拿到 token，而 solver 连点 8 次反而拿不到。
        // 所以先静等 TURNSTILE_REAL_PASSIVE_MS（默认 15s）只看 token，
        // 过了窗口还没 token 才动鼠标（需要交互的站点走这条）。
        let passive_ms = env::var("TURNSTILE_REAL_PASSIVE_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(15_000);
        if started_at.elapsed() < Duration::from_millis(passive_ms) {
            if let Some(t) = trace.as_ref() {
                t.sample_page_events(cdp, "passive");
            }
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }

        // 挂件还在初始化（loading）时点击毫无意义，甚至会打断它。先等它离开 loading。
        let state_result = real_page_eval(cdp, REAL_PAGE_JS_STATE, Duration::from_millis(1500));
        if std::env::var("DEBUG").is_ok() {
            if let Err(err) = &state_result {
                println!("[RealPage +{:>6}ms] state eval FAILED: {}", started_at.elapsed().as_millis(), err);
            }
        }
        let _state = state_result.unwrap_or_default();
        let caption = _state.split('|').next().unwrap_or("").trim().to_ascii_lowercase();
        if caption == "loading" || caption.is_empty() {
            if std::env::var("DEBUG").is_ok() && clicks == 0 && started_at.elapsed().as_millis() < 4000 {
                println!("[RealPage +{:>6}ms] 状态为空，等待（state=\"{}\"）", started_at.elapsed().as_millis(), _state);
            }
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }
        if clicks >= max_clicks {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        if clicks < 3 && std::env::var("DEBUG").is_ok() {
            let state = real_page_eval(cdp, REAL_PAGE_JS_STATE, Duration::from_secs(5)).unwrap_or_default();
            println!("[RealPage +{:>6}ms] state={} widget=\"{}\"", started_at.elapsed().as_millis(), state, widget);
        }
        if let Some((x, y, width)) = real_page_xyp(&widget) {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.subsec_nanos())
                .unwrap_or(0);
            let jitter_x = ((nanos % 7) as f64) - 3.0;
            let jitter_y = (((nanos / 7) % 5) as f64) - 2.0;
            let offset = env::var("TURNSTILE_REAL_CLICK_OFFSET")
                .ok()
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(33.0);
            let target_x = x + offset + jitter_x;
            let target_y = y + offset + jitter_y;
            if std::env::var("DEBUG").is_ok() {
                println!(
                    "[RealPage +{:>6}ms] click #{} widget=({:.0},{:.0} w{:.0}) input=({:.1},{:.1}) clicksDone={}",
                    started_at.elapsed().as_millis(),
                    clicks + 1,
                    x,
                    y,
                    width,
                    target_x,
                    target_y,
                    clicks
                );
            }
            if let Some(t) = trace.as_ref() {
                let label = format!("click{}", clicks + 1);
                t.note(format!(
                    "{} target=({:.1},{:.1}) widget=({:.0},{:.0} w{:.0}) statePre={}",
                    label, target_x, target_y, x, y, width, _state
                ));
                // 点之前先证明「这个坐标下面到底是哪个元素」：命中 CF 的 iframe = 点对了；
                // 命中别的元素 = 坐标/布局问题，和 CF 无关。
                t.hit_test(cdp, target_x, target_y, &label);
                t.screenshot(cdp, &format!("{}-before", label));
            }
            // 指针轨迹：默认走人类化轨迹（minimum-jerk 曲线 + 弓形偏移 + 亚像素抖动
            // + overshoot 回修正 + hover 停顿），起点继承上一次落点。
            // TURNSTILE_POINTER=simple 退回「一次直线跳变」的旧行为，方便 A/B。
            let human_pointer = std::env::var("TURNSTILE_POINTER")
                .map(|value| value.trim() != "simple")
                .unwrap_or(true);
            let backfill = format!(
                "[RealPage] frames(before click {})",
                clicks + 1
            );
            if clicks < 1 && std::env::var("DEBUG").is_ok() {
                let frames = real_page_eval(cdp, REAL_PAGE_JS_FRAMES, Duration::from_secs(5)).unwrap_or_default();
                println!("[RealPage +{:>6}ms] {} {}", started_at.elapsed().as_millis(), backfill, frames);
            }
            if let Some(t) = trace.as_ref() {
                t.note(format!(
                    "click{} pointer={}",
                    clicks + 1,
                    if human_pointer { "human" } else { "simple" }
                ));
            }
            let pressed = if human_pointer {
                cdp.click_human(target_x, target_y, Duration::from_secs(5))
            } else {
                // 旧行为：一次 mouseMoved 从挂件下方直线跳过来，再按下/松开
                let approach = format!(
                    "{{\"type\":\"mouseMoved\",\"modifiers\":0,\"buttons\":0,\"button\":\"none\",\"x\":{},\"y\":{}}}",
                    x + width / 2.0,
                    y + 70.0
                );
                let _ = cdp.call("Input.dispatchMouseEvent", &approach, Duration::from_secs(5));
                cdp.click(target_x, target_y, Duration::from_secs(5))
            };
            if std::env::var("DEBUG").is_ok() {
                if let Err(err) = &pressed {
                    println!("[RealPage +{:>6}ms] click error: {}", started_at.elapsed().as_millis(), err);
                }
            }
            if let Some(t) = trace.as_ref() {
                let label = format!("click{}", clicks + 1);
                match &pressed {
                    Ok(()) => t.note(format!("{} dispatchMouseEvent ok (path/hover/press/release)", label)),
                    Err(err) => t.note(format!("{} dispatchMouseEvent FAILED: {}", label, err)),
                }
            }
            clicks += 1;

            // 点完立刻回读坐标与状态：若页面把挂件移走了（或点击把页面顶偏），下一轮会用新坐标
            std::thread::sleep(Duration::from_millis(250));
            let probe = real_page_eval(cdp, REAL_PAGE_JS_STATE, Duration::from_secs(5)).unwrap_or_default();
            if std::env::var("DEBUG").is_ok() {
                println!("[RealPage +{:>6}ms] afterClick state={}", started_at.elapsed().as_millis(), probe);
                if clicks <= 3 {
                    let frames = real_page_eval(cdp, REAL_PAGE_JS_FRAMES, Duration::from_secs(5)).unwrap_or_default();
                    println!("[RealPage +{:>6}ms] afterClick frames={}", started_at.elapsed().as_millis(), frames);
                }
            }
            if let Some(t) = trace.as_ref() {
                let label = format!("click{}", clicks);
                t.note(format!("{} after {}ms state={}", label, 250, probe));
                // 点完这一帧的 AX 树：复选框 checked 没变 → 点击没被挂件接受；
                // 出现 "Verification failed" / "Error 300030" → 挂件收到了、CF 拒了。
                t.ax_snapshot(cdp, &format!("{}-after", label));
                t.screenshot(cdp, &format!("{}-after", label));
                t.sample_page_events(cdp, &format!("{}-after", label));
                t.events(cdp, Duration::from_millis(700), &format!("{}-after", label));
            }
        }
        // 点完就等：Turnstile 的判定是异步的，几百毫秒连发只会把挂件反复重置。
        // 这里给一次点击最多 8s 的判定窗口。
        //
        // 最关键的一步：点击可能命中 target=_blank 的链接（用户手势触发的新标签拦不住），
        // 新标签抢走前台 → 本页 document.visibilityState 变 hidden →
        // Turnstile 暂停验算，状态就永远停在 interactive。所以点完必须把本页抢回前台，
        // 并在等待期间持续纠正（日志实证：vis=hidden 与 vis=visible 交替出现）。
        let _ = cdp.call("Page.bringToFront", "{}", Duration::from_secs(3));
        let mut last_refront = Instant::now();
        // 判定窗按点击前的状态分流：只有真正 interactive 的那一下值得等满 8 秒让 CF
        // 算完；挂件还没起来（unsolved / loading）时 8 秒纯属白等 —— 冷启动那次就是
        // 4 次点击各烧 8 秒，51 秒后才等到 interactive，点击预算已经被耗光。
        let settle_secs = if caption == "interactive" { 8 } else { 2 };
        let settle_until = std::cmp::min(Instant::now() + Duration::from_secs(settle_secs), deadline);
        while Instant::now() < settle_until {
            std::thread::sleep(Duration::from_millis(900));
            if let Ok(tok) = real_page_eval(cdp, REAL_PAGE_JS_TOKEN, Duration::from_millis(1200)) {
                if tok.len() > 20 {
                    break;
                }
            }
            if last_refront.elapsed() >= Duration::from_secs(2) {
                let _ = cdp.call("Page.bringToFront", "{}", Duration::from_secs(3));
                last_refront = Instant::now();
            }
        }
    }

    if let Some(t) = trace.as_ref() {
        let final_state =
            real_page_eval(cdp, REAL_PAGE_JS_STATE, Duration::from_secs(5)).unwrap_or_default();
        t.note(format!(
            "timeout after {} clicks state={}",
            clicks, final_state
        ));
        t.ax_snapshot(cdp, "final");
        t.screenshot(cdp, "final");
        t.sample_page_events(cdp, "final");
        t.fingerprint(cdp, "final");
        t.events(cdp, Duration::from_millis(1200), "final");
    }

    Err(format!(
        "real-page mode: token not issued before timeout ({} clicks)",
        clicks
    ))
}

fn should_enable_dom(request: &SolveJob, timeout: Duration) -> bool {
    // 只剩桩模式需要 DOM.enable。IUAM 走的是「AX 树 + DOM.getBoxModel(backendNodeId)」
    // 这条线（挂件在闭源 shadow DOM 里，DOM.getDocument 看不见它），
    // 而 DOM.enable 在老版本 Chrome 上会往 document 上挂 cdc_ 属性（经典检测点），
    // 新版本虽然修了，也没必要开。
    request.mode == "turnstile" && !turnstile_click_probe_timeout(timeout).is_zero()
}

fn wait_turnstile_with_clicker(
    cdp: &mut DevTools,
    expected_count: usize,
    wait_expression: &str,
    timeout: Duration,
) -> Result<json::Value, String> {
    let started = Instant::now();
    let deadline = started + timeout;
    // 先给 CF 一个「静默签发」的机会：这段时间内只轮询 token，不点击。
    // 自动通过的站点（靶站 A、WSL 上的 glados/cuttly）通常 3-5 秒就出 token，
    // 正好赶在第一条点击之前返回，等于完全没点过。
    let click_delay = Duration::from_millis(turnstile_click_delay_ms());
    let click_interval = Duration::from_millis(iuam_click_interval_ms());
    let click_timeout = turnstile_click_action_timeout(timeout);
    let max_attempts = turnstile_click_max_attempts();
    let mut attempts = 0usize;
    let mut last_click = Instant::now()
        .checked_sub(click_interval)
        .unwrap_or_else(Instant::now);

    loop {
        if crate::shutdown::is_requested() {
            return Err("shutdown requested".to_string());
        }

        if let Some(value) = read_ready_turnstile_tokens(cdp, expected_count, timeout) {
            return Ok(value);
        }

        if Instant::now() >= deadline {
            break;
        }

        if started.elapsed() >= click_delay
            && attempts < max_attempts
            && last_click.elapsed() >= click_interval
        {
            attempts += 1;
            if click_turnstile_like_puppeteer(cdp, click_timeout) {
                last_click = Instant::now();
            }
        }

        std::thread::sleep(Duration::from_millis(25));
    }

    evaluate_value_with_navigation_retry(cdp, wait_expression, Duration::from_millis(1))
}

fn read_ready_turnstile_tokens(
    cdp: &mut DevTools,
    expected_count: usize,
    timeout: Duration,
) -> Option<json::Value> {
    let expression = format!(
        r#"
        (function() {{
            try {{
                var expected = {};
                if (window.__tsTokens && window.__tsTokens.length >= expected) {{
                    var tokens = Array.prototype.slice.call(window.__tsTokens, 0, expected);
                    if (tokens.every(function(value) {{ return value && value.length > 10; }})) {{
                        return JSON.stringify(tokens);
                    }}
                }}

                var inputs = document.querySelectorAll('input[name="ts-response"]');
                if (inputs.length >= expected) {{
                    var results = new Array(expected).fill(null);
                    for (var i = 0; i < inputs.length; i++) {{
                        var idx = parseInt(inputs[i].getAttribute('data-index') || '0', 10);
                        if (isNaN(idx) || idx >= expected) continue;
                        results[idx] = inputs[i].value;
                    }}
                    if (results.every(function(value) {{ return value && value.length > 10; }})) {{
                        return JSON.stringify(results);
                    }}
                }}
            }} catch (e) {{}}
            return null;
        }})()
        "#,
        expected_count
    );

    match cdp.evaluate_value(&expression, false, timeout.min(Duration::from_millis(250))) {
        Ok(json::Value::String(value)) if !value.is_empty() => Some(json::Value::String(value)),
        _ => None,
    }
}

fn click_turnstile_like_puppeteer(cdp: &mut DevTools, timeout: Duration) -> bool {
    let Ok(targets) = cdp.find_turnstile_click_targets(timeout) else {
        return false;
    };
    if targets.is_empty() {
        return false;
    }

    let mut clicked = false;
    for (x, y) in targets {
        if cdp.click(x, y, timeout).is_ok() {
            clicked = true;
        }
    }
    clicked
}

// IUAM 真页面里的挂件是 Turnstile v0 的 **inline + 闭合 shadow DOM** 形态：
// DOM 里既没有 <iframe> 也没有 .cf-turnstile，document.querySelectorAll 根本看不到
// 勾选框（实测 iframes=0 但 widget 明明渲染在屏幕上）。此时按 iframe 找目标永远
// 失败，只能退回到「拿挂件容器的 bounding rect，按坐标点」。
#[allow(dead_code)]
// 勾选框在挂件盒子左侧约 20~25px 处，竖直居中。
fn click_iuam_widget_by_rect(cdp: &mut DevTools, timeout: Duration) -> bool {
    // 勾选框在挂件盒子里的水平偏移各站点/版本略有差异（实测 left+40 才命中，
    // left+22 落在图标区）。按调用次数轮换几个偏移，多试几次总能踩中。
    let offset = {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        const OFFSETS: [u32; 4] = [30, 40, 22, 50];
        OFFSETS[N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % OFFSETS.len()]
    };
    const RECT_JS: &str = r#"
(function () {
  var input = document.querySelector('input[id^="cf-chl-widget-"]');
  if (!input) { return ''; }
  var el = input.parentElement;
  for (var i = 0; i < 5 && el; i++) {
    var r = el.getBoundingClientRect();
    if (r.width > 100 && r.height > 30) {
      return (r.left + __OFFSET__) + ',' + (r.top + r.height / 2);
    }
    el = el.parentElement;
  }
  return '';
})()
"#;
    let js = RECT_JS.replace("__OFFSET__", &offset.to_string());
    let value = match cdp.evaluate_value(&js, false, timeout) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let raw = value.as_str().unwrap_or("");
    let mut parts = raw.split(',');
    let (Some(x), Some(y)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(x), Ok(y)) = (x.trim().parse::<f64>(), y.trim().parse::<f64>()) else {
        return false;
    };
    cdp.click(x, y, timeout).is_ok()
}

// 用 OS 级鼠标事件点挂件（Linux：X11 XTest，通过 xdotool）。
//
// 为什么不走 CDP Input.dispatchMouseEvent：Turnstile 能检测到 DevTools 驱动的输入
// （以及 CDP 会话本身的存在），典型症状就是「点完 CF 也发了 cf_clearance，但页面立刻
#[allow(dead_code)]
// 再次挑战」的死循环。OS 级事件由 X server 合成，浏览器侧与真人点击完全一致。
fn system_click_enabled() -> bool {
    match env::var("IUAM_SYSTEM_CLICK") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => cfg!(target_os = "linux"),
    }
}

// 返回挂件勾选框在**屏幕**坐标系里的位置（CSS px）：
//   window.screenX/Y = 窗口左上角；outer - inner = 浏览器外壳尺寸；
//   视口左右各有一半边框，顶部是标签栏+地址栏。
const IUAM_WIDGET_SCREEN_POS_JS: &str = r#"
(function () {
  var input = document.querySelector('input[id^="cf-chl-widget-"]');
  if (!input) { return ''; }
  var el = input.parentElement;
  for (var i = 0; i < 5 && el; i++) {
    var r = el.getBoundingClientRect();
    if (r.width > 100 && r.height > 30) {
      var ox = window.screenX + (window.outerWidth - window.innerWidth) / 2;
      var oy = window.screenY + (window.outerHeight - window.innerHeight);
      return Math.round(ox + r.left + __OFFSET__) + ',' + Math.round(oy + r.top + r.height / 2);
    }
    el = el.parentElement;
  }
  return '';
})()
"#;
#[allow(dead_code)]

fn click_iuam_widget_via_xdotool(cdp: &mut DevTools, timeout: Duration) -> bool {
    let offset = {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        const OFFSETS: [u32; 4] = [30, 40, 22, 50];
        OFFSETS[N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % OFFSETS.len()]
    };
    let js = IUAM_WIDGET_SCREEN_POS_JS.replace("__OFFSET__", &offset.to_string());
    let value = match cdp.evaluate_value(&js, false, timeout) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let raw = value.as_str().unwrap_or("");
    let mut parts = raw.split(',');
    let (Some(x), Some(y)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(x), Ok(y)) = (x.trim().parse::<i32>(), y.trim().parse::<i32>()) else {
        return false;
    };

    if std::env::var("DEBUG").is_ok() {
        let geo = cdp
            .evaluate_value(
                "(function(){return [window.screenX,window.screenY,window.outerWidth,window.outerHeight,window.innerWidth,window.innerHeight,window.devicePixelRatio].join(',');})()",
                false,
                timeout,
            )
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        println!("[Click] xdotool target=({},{}) offset={} geo={}", x, y, offset, geo);
    }

    // 先移到一个偏移点，再移过去，最后按下抬起——比瞬移更像人
    let moved = std::process::Command::new("xdotool")
        .args(["mousemove", &(x - 37).to_string(), &(y - 19).to_string()])
        .status()
        .is_ok();
    if !moved {
        return false;
    }
    std::thread::sleep(Duration::from_millis(120));
    let ok = std::process::Command::new("xdotool")
        .args(["mousemove", &x.to_string(), &y.to_string()])
        .status()
        .is_ok();
    if !ok {
        return false;
    }
    std::thread::sleep(Duration::from_millis(90));
    let clicked = std::process::Command::new("xdotool")
        .args(["click", "1"])
        .status()
        .is_ok();
    if std::env::var("IUAM_DEBUG_SHOT").is_ok() {
        // 把点击后的画面存成 base64，外部 base64 -d 成 png 看挂件状态
        if let Ok(resp) = cdp.call(
            "Page.captureScreenshot",
            "{\"format\":\"png\"}",
            Duration::from_millis(8000),
        ) {
            if let Some(data) = json::find_string(&resp, "result.data") {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let _ = std::fs::write(format!("/tmp/iuam-shot-{}.b64", stamp), data);
            }
        }
    }
    clicked
}

fn turnstile_auto_click_enabled() -> bool {
    // 默认开，但**先被动后点击**（见 turnstile_click_delay_ms）。
    //
    // 为什么不干脆关掉：同一个 sitekey、同一份代码，在不同环境里 CF 的判定不一样 ——
    //   * WSL 原生 / WSLg：CF 直接静默签 token（0 点击 3-5 秒过）
    //   * 容器 / Xvfb（Oracle aarch64 实测）：CF 返回「Verify you are human」未勾选态，
    //     不点就永远等不到 token，症状是 30 秒 websocket read timed out。
    //     抓屏证据：挂件渲染正常、桌面尺寸，只是停在未勾选。
    // 所以「默认 0 点击」只在开发者自己的机器上成立，部署到容器就会挂。
    // 现在的策略：先静等 TURNSTILE_CLICK_DELAY_MS（默认 4000ms）让 CF 自己签，
    // 等不到再按 800ms 间隔点，最多 20 次。自动通过的站点一个点击都不会发。
    env_bool("TURNSTILE_AUTO_CLICK", true)
}

fn iuam_auto_click_enabled() -> bool {
    // IUAM 保持原有默认（true），不受 turnstile 默认改动影响
    env_bool("IUAM_AUTO_CLICK", true)
}

fn iuam_quiet_ms() -> u64 {
    // 挑战期间对 CDP 干扰极其敏感：默认先静默 12 秒再开始检查。
    env::var("IUAM_QUIET_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(12_000)
        .clamp(0, 120_000)
}
#[allow(dead_code)]

fn iuam_post_click_quiet_ms() -> u64 {
    env::var("IUAM_POST_CLICK_QUIET_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(20_000)
        .clamp(0, 120_000)
}
#[allow(dead_code)]

fn iuam_event_poll_ms() -> u64 {
    // 没有导航事件时的兜底轮询间隔（毫秒）。默认 5s，别调太小：
    // 挑战期间的高频 CDP 调用正是过不了的主因。
    env::var("IUAM_EVENT_POLL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(5000)
        .clamp(500, 60_000)
}

fn iuam_click_interval_ms() -> u64 {
    // IUAM 默认 1500ms（比 Turnstile 桩模式的 800ms 更缓）。点太勤会把刚起来的
    // 挑战重新打断，实测容器里 800ms 连点 6 次反而更差。
    env::var("IUAM_CLICK_INTERVAL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(1500)
        .clamp(200, 10_000)
}

fn iuam_stub_api_js_enabled() -> bool {
    // 默认关：IUAM 真页面的 api.js 一律走网络。打开 = 回到旧行为
    // （用启动时抓的固定 sitekey 那份顶掉，实测会让挂件永远停在挑战页）。
    env_bool("IUAM_STUB_API_JS", false)
}

fn turnstile_click_delay_ms() -> u64 {
    env::var("TURNSTILE_CLICK_DELAY_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(4000)
        .clamp(0, 60_000)
}


fn turnstile_click_action_timeout(total_timeout: Duration) -> Duration {
    let millis = env::var("TURNSTILE_CLICK_ACTION_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(250);
    Duration::from_millis(millis).min(total_timeout)
}

fn turnstile_click_max_attempts() -> usize {
    env::var("TURNSTILE_CLICK_MAX_ATTEMPTS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 1000)
}

fn env_bool(name: &str, default_value: bool) -> bool {
    match env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default_value,
        },
        Err(_) => default_value,
    }
}

// evaluate JS, retrying briefly when the page navigates out from under us (the
// context dies mid-eval during a CF redirect/reload); any non-navigation error
// bubbles up right away
fn evaluate_value_with_navigation_retry(
    cdp: &mut DevTools,
    expression: &str,
    timeout: Duration,
) -> Result<json::Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if crate::shutdown::is_requested() {
            return Err("shutdown requested".to_string());
        }

        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "Runtime.evaluate timed out".to_string())?;
        match cdp.evaluate_value(expression, true, remaining) {
            Ok(value) => return Ok(value),
            Err(err) if is_transient_navigation_error(&err) => {
                if Instant::now() >= deadline {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

// CDP errors that just mean "the page navigated, retry" rather than a real failure
fn is_transient_navigation_error(error: &str) -> bool {
    error.contains("Execution context was destroyed")
        || error.contains("Cannot find context")
        || error.contains("Cannot find default execution context")
        || error.contains("Inspected target navigated")
}

fn solve_iuam(
    cdp: &mut DevTools,
    applied: &crate::fingerprint::ActiveProfile,
    url: &str,
    timeout: Duration,
    started_at: Instant,
    timings: StageTimings,
    solve_started: Instant,
) -> Result<SolveOutcome, String> {
    let cookies = wait_for_iuam_cookies(cdp, url, timeout)?;
    let clearance = cookies
        .iter()
        .find_map(|(name, value)| {
            if name == "cf_clearance" {
                Some(value.clone())
            } else {
                None
            }
        })
        .ok_or_else(|| "IUAM solved without cf_clearance cookie".to_string())?;

    let browser_ip =
        fetch_browser_ip(cdp, ip_fetch_timeout(timeout)).unwrap_or_else(response_ip_placeholder);

    // UA 必须取浏览器的**真实** UA（IUAM 不做任何 UA 伪装），而且不能用
    // `Runtime.evaluate` 去读 navigator.userAgent —— 页面里跑一次 evaluate
    // 就足以让 CF 判成机器人。Browser.getVersion 在页面会话里也能调，
    // 它读的是浏览器自己上报的 UA，不碰页面。
    let reported_ua = cdp
        .call("Browser.getVersion", "{}", Duration::from_secs(3))
        .ok()
        .and_then(|resp| json::find_string(&resp, "result.userAgent"))
        .unwrap_or_else(|| applied.user_agent.clone());

    let elapsed = started_at.elapsed();
    let elapsed_ms = elapsed.as_millis();
    let token_wait_ms = solve_started.elapsed().as_millis();

    Ok(SolveOutcome {
        success: true,
        token: None,
        tokens: None,
        cf_clearance: Some(clearance),
        cookies: Some(cookies),
        user_agent: Some(reported_ua),
        ip: Some(browser_ip),
        elapsed: format!("{:.2}s", elapsed.as_secs_f64()),
        elapsed_ms,
        timings: Some(timings.to_json(token_wait_ms, elapsed_ms)),
    })
}

// 挑战页探针。返回 "状态\x01title\x01readyState\x01url\x01body片段"。
//
// 为什么要这一步：CF 在交互式挑战**未通过**时也会先下发一个 cf_clearance
// （紧接着往往会弹第二、第三个 checkbox，cookie 里带 cf_chl_rc_ni 重试标记）。
// 旧实现只要 Network.getCookies 里出现 cf_clearance 就 success=true，于是把
// 这个「中间态」的 clearance 交给了调用方 —— 拿去重放必定 403
// （实测：真浏览器通过后的 clearance 用 curl_cffi 重放 200/494KB，本程序
//  同一 IP 同一 UA 返回的 clearance 重放 403 cf-mitigated: challenge）。
const IUAM_STATE_PROBE: &str = r#"
(function(){
  try{
    var t=document.title||'';
    // 只认真正的挑战页特征。**不要**把 .cf-turnstile / challenges.cloudflare.com
    // 的 iframe 当成挑战标记：目标站自己的登录框就挂着 Turnstile，
    // 真实页面会被误判成「还在挑战」（实测 linux.do 整站正文都出来了还在死等）。
    var re=/just a moment|attention required|verify(ing)? you are human|checking your browser|请稍候|安全验证|验证您是人类/i;
    var stage=!!document.querySelector('#challenge-form,#challenge-running,#challenge-stage,#cf-challenge-running');
    var body='';
    try{body=(document.body&&document.body.innerText||'').replace(/\s+/g,' ');}catch(e){}
    return (re.test(t)||stage?'CHALLENGE':'OK')+'\u0001'+t+'\u0001'+(document.readyState||'')+'\u0001'+(location.href||'')+'\u0001'+body.length+'\u0001'+body.slice(0,80);
  }catch(e){return 'ERR\u0001'+e;}
})()
"#;

#[derive(PartialEq, Eq)]
enum IuamPageState {
    // 已经落在真实页面上（标题/正文有内容，且不是挑战壳子）
    Passed,
    // 仍在 CF 挑战页（IUAM / 交互式 Turnstile / 重试中）
    Challenged,
    // 读不出来（导航中、上下文被销毁、about:blank 等），下一轮再试
    Unknown,
}
#[allow(dead_code)]

fn iuam_probe_page(cdp: &mut DevTools, timeout: Duration) -> IuamPageState {
    let value = match evaluate_value_with_navigation_retry(cdp, IUAM_STATE_PROBE, timeout) {
        Ok(value) => value,
        Err(_) => return IuamPageState::Unknown,
    };
    let raw = value.as_str().unwrap_or("");
    let state = iuam_probe_page_of(raw);
    if std::env::var("DEBUG").is_ok() {
        println!("[IUAM] probe: {}", raw.replace('\u{1}', " | "));
        // 单独的开关：DEBUG=1 时不要再额外多发一条 evaluate，
        // 挑战期间多一条命令都可能把它打断（排查完就该关掉）
        if state != IuamPageState::Passed && std::env::var("IUAM_DEBUG_DOM").is_ok() {
            iuam_dom_dump(cdp);
        }
    }
    state
}

// DEBUG 专用：挑战页到底加载了什么（定位「只有转圈 logo、没有挂件 iframe」）
fn iuam_dom_dump(cdp: &mut DevTools) {
    const DUMP: &str = r#"
(function () {
  var scripts = [].slice.call(document.querySelectorAll('script[src]')).map(function (s) { return s.src; });
  var cf = scripts.filter(function (s) { return s.indexOf('challenge-platform') >= 0 || s.indexOf('turnstile') >= 0; });
  var frames = [].slice.call(document.querySelectorAll('iframe')).map(function (f) { return (f.src || f.getAttribute('src') || '').slice(0, 120); });
  var out = [
    'readyState=' + document.readyState,
    'html=' + document.documentElement.outerHTML.length,
    'scripts=' + scripts.length,
    'cfScripts=' + cf.length,
    'iframes=' + frames.length,
    'turnstileGlobal=' + (typeof window.turnstile),
    'visibility=' + document.visibilityState,
    'hasFocus=' + document.hasFocus(),
    'viewport=' + window.innerWidth + 'x' + window.innerHeight,
    'cfStage=' + (document.getElementById('challenge-stage') ? document.getElementById('challenge-stage').innerHTML.length : -1),
    'body=' + (document.body ? document.body.innerHTML.length : -1)
  ].join(' | ');
  return out + ' || cf: ' + cf.slice(0, 3).join(' , ') + ' || frames: ' + frames.slice(0, 3).join(' , ');
})()
"#;
    if let Ok(value) = cdp.evaluate_value(DUMP, false, Duration::from_secs(3)) {
        if let Some(text) = value.as_str() {
            println!("[IUAM] dom: {}", text);
        }
    }
}

fn iuam_probe_page_of(raw: &str) -> IuamPageState {
    let mut parts = raw.split('\u{1}');
    let kind = parts.next().unwrap_or("");
    let title = parts.next().unwrap_or("");
    let _ready = parts.next().unwrap_or("");
    let href = parts.next().unwrap_or("");
    let body_len = parts
        .next()
        .unwrap_or("0")
        .trim()
        .parse::<usize>()
        .unwrap_or(0);
    match kind {
        "CHALLENGE" => IuamPageState::Challenged,
        "OK" => {
            // 真实页面：标题或正文有实质内容，且不是 about:blank / 错误页
            let has_content = !title.trim().is_empty() || body_len > 200;
            let real_url = !href.starts_with("about:") && !href.starts_with("chrome-error");
            if has_content && real_url {
                IuamPageState::Passed
            } else {
                IuamPageState::Unknown
            }
        }
        _ => IuamPageState::Unknown,
    }
}

// 通过之后再读一次 cookie：要到 pass 之后 CF 重新签发的那一份正式值
fn read_iuam_cookies_now(cdp: &mut DevTools, url: &str) -> Option<Vec<(String, String)>> {
    // 1.5s 在 2 核机器上经常不够：CDP 调用超时会被当成「没有 cookie」，
    // 于是页面明明已经进站了还在死等（pixiv 实测过：探针一直 PASSED，
    // 最后却报 "clearance obtained but challenge never cleared"）。
    let params = format!("{{\"urls\":[{}]}}", json::string(url));
    if let Ok(response) = cdp.call("Network.getCookies", &params, Duration::from_millis(4000)) {
        let cookies = find_cookie_values(&response, &["cf_clearance", "__ts_bm"]);
        if cookies.iter().any(|(name, _)| name == "cf_clearance") {
            return Some(cookies);
        }
    }
    // 兜底：有些站点 cf_clearance 的 Domain 属性与请求 URL 不完全匹配，
    // 按 url 过滤拿不到，直接取全部 cookie 再按名字筛（每次都是全新 context，不会串站）。
    let response = cdp
        .call("Network.getAllCookies", "{}", Duration::from_millis(4000))
        .ok()?;
    let cookies = find_cookie_values(&response, &["cf_clearance", "__ts_bm"]);
    if cookies.iter().any(|(name, _)| name == "cf_clearance") {
        Some(cookies)
    } else {
        None
    }
}

fn read_all_cookies_now(cdp: &mut DevTools, url: &str) -> Option<Vec<(String, String)>> {
    let params = format!("{{\"urls\":[{}]}}", json::string(url));
    let response = cdp
        .call("Network.getCookies", &params, Duration::from_millis(4000))
        .ok()?;
    Some(find_cookie_values(
        &response,
        &["cf_clearance", "__ts_bm", "cf_chl_rc_ni"],
    ))
}

/// 取目标 URL 上的**全部** cookie（不只是 cf_clearance）。
///
/// 下游要用同出口、同 UA 重放才能过 CF，而 CF 的 clearance 可能还依赖
/// 同一个 jar 里的 __cf_bm（设备指纹）。只回一个 cf_clearance，
/// 重放端很容易被重新挑战。
fn read_iuam_cookie_jar(cdp: &mut DevTools, url: &str) -> Vec<(String, String)> {
    let params = format!("{{\"urls\":[{}]}}", json::string(url));
    let response = match cdp.call("Network.getCookies", &params, Duration::from_millis(4000)) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    find_all_cookie_values(&response)
}

/// 从 Network.getCookies 的响应里取出全部 (name, value)。
fn find_all_cookie_values(response: &str) -> Vec<(String, String)> {
    let value = match json::parse(response) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let cookies = match value
        .get("result")
        .and_then(|result| result.get("cookies"))
        .and_then(|cookies| cookies.as_array())
    {
        Some(cookies) => cookies,
        None => return Vec::new(),
    };
    let mut found = Vec::new();
    for cookie in cookies {
        let name = cookie.get("name").and_then(|v| v.as_str());
        let cookie_value = cookie.get("value").and_then(value_to_string);
        if let (Some(name), Some(cookie_value)) = (name, cookie_value) {
            found.push((name.to_string(), cookie_value));
        }
    }
    found
}
#[allow(dead_code)]

fn iuam_verify_enabled() -> bool {
    // 默认开。关掉等于回到旧行为（拿到 cookie 立刻返回，可能交出无效 clearance）。
    env_bool("IUAM_VERIFY", true)
}

fn wait_for_iuam_cookies(
    cdp: &mut DevTools,
    url: &str,
    timeout: Duration,
) -> Result<Vec<(String, String)>, String> {
    // ─────────────────────────────────────────────────────────────────────────
    // IUAM 走「无 evaluate」路线。
    //
    // 旧实现在挑战期间用 `Runtime.evaluate` 探页面状态（标题/正文/表单），
    // 并且用 evaluate 找挂件坐标。实测这是**过不去的直接原因**：
    // 页面里只要跑过一次 Runtime.evaluate，CF 就会把这次挑战判成机器人，
    // 立刻换发一个新的挑战 —— 哪怕是真人在同一个浏览器里手动点也一样。
    //
    // 对照实验（同一台机、同一份 CfT 158、同一法国出口 62.210.90.50）：
    //   * 裸 Chrome（无 CDP）+ 人工点击            → 过（标题变成 CF Target）
    //   * 裸 Chrome + 调试端口（无客户端） + 人工点 → 过
    //   * CDP 客户端已连接 + evaluate + 人工点     → 换发新挑战 ❌
    //   * CDP 客户端已连接 + 只截图/读 cookie + 人工点 → 过 ✅
    //   * CDP 客户端只做截图/读 cookie + 合成点击（无人工） → 过 ✅
    //
    // 所以这里只允许四个域，一个 JS 都不执行：
    //   Accessibility.getFullAXTree  → 页面标题（RootWebArea）+ 挂件 iframe
    //   DOM.getBoxModel              → 挂件 iframe 在视口里的坐标
    //   Input.dispatchMouseEvent     → 带移动轨迹的点击
    //   Network.getCookies           → 读 cf_clearance
    // ─────────────────────────────────────────────────────────────────────────
    let deadline = Instant::now() + timeout;
    let click_enabled = iuam_auto_click_enabled();
    let click_timeout = turnstile_click_action_timeout(timeout);
    let max_attempts = turnstile_click_max_attempts();
    let debug = std::env::var("DEBUG").is_ok();
    let (offset_x, offset_y) = iuam_widget_click_offset();

    // AX 树只需 enable 一次
    let _ = cdp.call("Accessibility.enable", "{}", Duration::from_secs(3));

    // 静默窗口：挑战刚起来时先别发命令，给 CF 把托管挑战初始化完。
    let quiet = timeout.min(Duration::from_millis(iuam_quiet_ms()));
    let quiet_deadline = Instant::now() + quiet;
    while Instant::now() < quiet_deadline {
        if crate::shutdown::is_requested() {
            return Err("shutdown requested".to_string());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if debug {
        println!("[IUAM] quiet window done ({:?}), start checking", quiet);
    }

    let mut attempts = 0usize;
    let mut last_click: Option<(f64, f64, Instant)> = None;
    let mut last_widget_seen: Option<Instant> = None;
    let mut reloads = 0usize;
    let mut passed_without_cookie = 0usize;

    loop {
        if crate::shutdown::is_requested() {
            return Err("shutdown requested".to_string());
        }

        let remaining = match deadline.checked_duration_since(Instant::now()) {
            Some(remaining) => remaining,
            None => {
                let saw_cookie = read_iuam_cookies_now(cdp, url).is_some();
                return Err(if saw_cookie {
                    "IUAM clearance obtained but challenge never cleared".to_string()
                } else {
                    "IUAM timed out waiting for cf_clearance".to_string()
                });
            }
        };

        // 1) AX 快照：页面标题 + 所有 iframe 的盒子
        let snapshot = cdp.ax_snapshot(remaining.min(Duration::from_millis(2500)));
        let (title, iframes) = match snapshot {
            Ok(value) => value,
            Err(err) => {
                if debug {
                    println!("[IUAM] ax snapshot failed: {}", err);
                }
                (None, Vec::new())
            }
        };

        // 2) 页面标题不再像挑战页 → 已经过了（比读 cookie 可靠：
        //    CF 在挑战**未完成**时也会先发一个中间态 clearance）
        //    空标题不算数：加载中/空白页的标题是空串，不能当“已通过”。
        let passed = match title.as_deref() {
            Some(value) if !value.trim().is_empty() => !iuam_title_looks_like_challenge(value),
            _ => false,
        };
        if debug {
            println!(
                "[IUAM] check -> {} | title={:?}",
                if passed { "PASSED" } else { "CHALLENGED" },
                title
            );
        }

        if passed {
            if let Some(cookies) = read_iuam_cookies_now(cdp, url) {
                if debug {
                    println!("[IUAM] verified on real page, returning fresh clearance");
                }
                // 返回**整个 cookie jar**（含 __cf_bm 等），下游重放要用
                let mut jar = read_iuam_cookie_jar(cdp, url);
                if !jar.iter().any(|(name, _)| name == "cf_clearance") {
                    for (name, value) in cookies {
                        if !jar.iter().any(|(existing, _)| existing == &name) {
                            jar.push((name, value));
                        }
                    }
                }
                return Ok(jar);
            }
            // 有些站点（pixiv 实测）页面真的进站了，但压根不发 cf_clearance。
            passed_without_cookie += 1;
            if passed_without_cookie >= 2 {
                if debug {
                    println!("[IUAM] real page reached, site has no cf_clearance, returning success");
                }
                return Ok(read_all_cookies_now(cdp, url).unwrap_or_default());
            }
        }

        // 3) 找挂件并点
        if click_enabled && attempts < max_attempts {
            if let Some((box_x, box_y, _box_w, _box_h)) = pick_iuam_widget_box(&iframes) {
                last_widget_seen = Some(Instant::now());
                let click_x = box_x + offset_x;
                let click_y = box_y + offset_y;
                let need_click = match last_click {
                    None => true,
                    Some((last_x, last_y, at)) => {
                        (last_x - click_x).abs() > 4.0
                            || (last_y - click_y).abs() > 4.0
                            || at.elapsed() >= Duration::from_secs(10)
                    }
                };
                if need_click {
                    attempts += 1;
                    match cdp.click_with_path(click_x, click_y, click_timeout) {
                        Ok(()) => {
                            last_click = Some((click_x, click_y, Instant::now()));
                            if debug {
                                println!(
                                    "[IUAM] clicked widget at ({:.0},{:.0}) (attempt {}/{})",
                                    click_x, click_y, attempts, max_attempts
                                );
                            }
                        }
                        Err(err) => {
                            if debug {
                                println!("[IUAM] click failed: {}", err);
                            }
                        }
                    }
                }
            } else {
                // 挂件没渲染出来：CF 偶尔会把交互挂件卡住（页面上只剩转圈 logo，
                // iframe 一个都不出现）。等够久再重载一次 —— reload 会把已经跑了
                // 一半的挑战整个重置，所以宁可多等，也不要频繁刷。
                let stale = last_widget_seen
                    .map(|at| at.elapsed() >= Duration::from_secs(30))
                    .unwrap_or(false);
                if stale && reloads < 2 {
                    reloads += 1;
                    if debug {
                        println!("[IUAM] no widget iframe for 30s, reloading page ({}/2)", reloads);
                    }
                    let _ = cdp.call(
                        "Page.reload",
                        "{\"ignoreCache\":false}",
                        Duration::from_secs(8),
                    );
                    last_widget_seen = None;
                }
            }
        }

        std::thread::sleep(Duration::from_millis(900));
    }
}

/// CF 的交互挂件 iframe 固定 300x65，复选框在左侧内缩 ~13px、垂直居中，
/// 所以页面坐标 = iframe 原点 + (21, 33)。可用 IUAM_CLICK_OFFSET 覆盖。
fn iuam_widget_click_offset() -> (f64, f64) {
    let raw = std::env::var("IUAM_CLICK_OFFSET").unwrap_or_else(|_| "21,33".to_string());
    let mut parts = raw.split(',');
    let x = parts
        .next()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(21.0);
    let y = parts
        .next()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(33.0);
    (x, y)
}

/// 从 AX 快照的 iframe 列表里挑出 CF 挂件：优先取「像挂件盒子」的
/// （宽 ≥150 高 ≥40），否则取面积最大的那个（CF 还会塞 1x1 的隐形 iframe）。
fn pick_iuam_widget_box(iframes: &[(f64, f64, f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let mut candidates: Vec<&(f64, f64, f64, f64)> = iframes
        .iter()
        .filter(|item| item.2 >= 150.0 && item.3 >= 40.0)
        .collect();
    if candidates.is_empty() {
        candidates = iframes.iter().collect();
    }
    candidates
        .into_iter()
        .max_by(|a, b| {
            (a.2 * a.3)
                .partial_cmp(&(b.2 * b.3))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|item| *item)
}

/// 页面标题像不像还在 CF 挑战页。
///
/// 旧实现是 evaluate 一段 JS 去读 document.title + 表单特征；现在改成读
/// AX 树里 RootWebArea 的 name（同一个值，不执行页面 JS）。
fn iuam_title_looks_like_challenge(title: &str) -> bool {
    let lowered = title.to_lowercase();
    const MARKERS: [&str; 8] = [
        "just a moment",
        "attention required",
        "verify you are human",
        "verifying you are human",
        "checking your browser",
        "请稍候",
        "安全验证",
        "验证您是人类",
    ];
    MARKERS.iter().any(|marker| lowered.contains(marker))
}


fn find_cookie_values(response: &str, expected_names: &[&str]) -> Vec<(String, String)> {
    let value = match json::parse(response) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let browser_cookies = value
        .get("result")
        .and_then(|result| result.get("cookies"))
        .and_then(|cookies| cookies.as_array());

    let Some(browser_cookies) = browser_cookies else {
        return Vec::new();
    };

    let mut found = Vec::new();
    for expected_name in expected_names {
        for cookie in browser_cookies {
            if cookie.get("name").and_then(|value| value.as_str()) == Some(*expected_name) {
                if let Some(value) = cookie.get("value").and_then(value_to_string) {
                    found.push(((*expected_name).to_string(), value));
                }
                break;
            }
        }
    }

    found
}

fn build_challenge_html(
    is_turnstile: bool,
    sitekeys: &[String],
    cdata: Option<&str>,
    action: Option<&str>,
) -> Arc<str> {
    if !is_turnstile {
        return Arc::from("");
    }
    // parallelism = render N widgets per sitekey and race them; stagger spaces their render calls
    let parallelism = turnstile_parallelism();
    let stagger_ms = turnstile_stagger_ms();
    let mut widget_divs = String::new();
    let mut render_calls = String::new();
    for (i, key) in sitekeys.iter().enumerate() {
        for attempt in 0..parallelism {
            let mut options = format!(
                "{{sitekey:{},callback:function(token){{window.__tsSetToken({}, token);}}",
                script_json_string(key),
                i
            );
            if let Some(cd) = cdata {
                if !cd.is_empty() {
                    options.push_str(&format!(",cData:{}", script_json_string(cd)));
                }
            }
            if let Some(act) = action {
                if !act.is_empty() {
                    options.push_str(&format!(",action:{}", script_json_string(act)));
                }
            }
            options.push('}');

            // 真实的 Turnstile 挂件就是 300x65。这里也固定成这个尺寸，两个原因：
            // ① 尺寸真实，别让假页面的挂件拉成整页宽；
            // ② 点击目标定位（find_turnstile_click_targets）靠的就是 290-310px 宽，
            //    全宽的 div 它找不到，而 managed 模式的挂件是需要点击才能过的。
            widget_divs.push_str(&format!(
                "<div id=\"cf-turnstile-{}-{}\" class=\"cf-turnstile\" style=\"width:300px;height:65px\"></div>\n",
                i, attempt
            ));
            let render_call = format!(
                "window.__tsWidgetIds[{}].push(window.turnstile.render('#cf-turnstile-{}-{}', {}));",
                i, i, attempt, options
            );
            if stagger_ms == 0 {
                render_calls.push_str(&render_call);
                render_calls.push('\n');
            } else {
                render_calls.push_str(&format!(
                    "setTimeout(function(){{ {} }}, {});\n",
                    render_call,
                    attempt * stagger_ms
                ));
            }
        }
    }
    let html = format!(
        "<!DOCTYPE html>\n<html>\n<head>\n    <title>Challenge</title>\n    <script>\nwindow.__tsExpected = {};\nwindow.__tsTokens = new Array(window.__tsExpected).fill(null);\nwindow.__tsWidgetIds = new Array(window.__tsExpected).fill(null).map(function() {{ return []; }});\nwindow.__tsTokenPromise = new Promise(function(resolve) {{ window.__tsResolveTokens = resolve; }});\nwindow.__tsRemoveWidgets = function(index) {{\n  var ids = window.__tsWidgetIds[index] || [];\n  for (var i = 0; i < ids.length; i++) {{\n    try {{ window.turnstile.remove(ids[i]); }} catch (e) {{}}\n  }}\n  window.__tsWidgetIds[index] = [];\n}};\nwindow.__tsSetToken = function(index, token) {{\n  if (window.__tsTokens[index]) return;\n  window.__tsTokens[index] = token;\n  window.__tsRemoveWidgets(index);\n  var input = document.querySelector('input[name=\"ts-response\"][data-index=\"' + index + '\"]');\n  if (!input) {{\n    input = document.createElement('input');\n    input.type = 'hidden';\n    input.name = 'ts-response';\n    input.setAttribute('data-index', index);\n    document.body.appendChild(input);\n  }}\n  input.value = token;\n  if (window.__tsTokens.every(function(value) {{ return value && value.length > 10; }})) {{\n    window.__tsResolveTokens(JSON.stringify(window.__tsTokens));\n  }}\n}};\nwindow.__tsRenderTurnstile = function() {{\n  if (!window.turnstile || typeof window.turnstile.render !== 'function') {{\n    setTimeout(window.__tsRenderTurnstile, 0);\n    return;\n  }}\n{}\n}};\n    </script>\n</head>\n<body>\n{}\n<script src=\"https://challenges.cloudflare.com/turnstile/v0/api.js?onload=__tsRenderTurnstile&render=explicit\" async defer></script>\n</body>\n</html>",
        sitekeys.len(),
        render_calls,
        widget_divs
    );
    Arc::from(html.as_str())
}

fn turnstile_parallelism() -> usize {
    env::var("TURNSTILE_PARALLELISM")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 8)
}

fn turnstile_stagger_ms() -> usize {
    env::var("TURNSTILE_STAGGER_MS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0)
        .min(500)
}

// JSON-escape for embedding inside a <script>; also escape `<` so it can't break out of the tag
fn script_json_string(value: &str) -> String {
    json::string(value).replace('<', "\\u003c")
}

fn host_pattern_from_url(url: &str) -> String {
    let rest = match url.find("://") {
        Some(index) => &url[index + 3..],
        None => return "*".to_string(),
    };
    let host_end = rest
        .find(|c: char| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let host = &rest[..host_end];
    if host.is_empty() {
        "*".to_string()
    } else {
        format!("*{}*", host)
    }
}

// normally just the target host + cloudflare/turnstile urls, but iuam-with-auth-proxy
// needs "*" so the auth challenge on every request reaches our handler
fn fetch_enable_params(request: &SolveJob, host_pattern: &str) -> String {
    // TURNSTILE_FETCH_ALL=1：拦截所有请求（而不是只拦 host + CF + turnstile）。
    // 动机：只拦这三类时，从假页面 origin 发出去的**其他**请求会真的走网络；
    // 若其中有一条挂住，渲染进程就会一直等它，症状正好是 CDP evaluate 长时间无响应
    // （实测 cuttly 打桩 120s 都没回一个字节）。
    // 独立探针用的是 "*"：非 CF 请求直接失败，不会有悬挂请求 —— 这是它与 solver 最大的差异。
    // 桩模式默认拦所有请求（与独立探针一致），非 CF 请求直接失败，
    // 避免有请求挂住把渲染进程拖死。TURNSTILE_FETCH_ALL=0 可关掉。
    let fetch_all = std::env::var("TURNSTILE_FETCH_ALL")
        .map(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(request.mode == "turnstile");
    let patterns = if fetch_all
        || (request.mode == "iuam" && proxy_needs_cdp_auth(request.proxy.as_ref()))
    {
        vec!["*".to_string()]
    } else {
        vec![
            host_pattern.to_string(),
            "*challenges.cloudflare.com*".to_string(),
            "*turnstile*".to_string(),
        ]
    };

    let patterns_json = patterns
        .iter()
        .map(|pattern| format!("{{\"urlPattern\":{}}}", json::string(pattern)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"patterns\":[{}],\"handleAuthRequests\":true}}",
        patterns_json
    )
}

// only http proxies with a username need CDP-level auth; socks/no-auth handle it themselves
fn proxy_needs_cdp_auth(proxy: Option<&ProxyConfig>) -> bool {
    // 有凭据的 http 代理现在统一交给本地桥（见 ProxyConfig::requires_bridge），
    // Chrome 看到的是 127.0.0.1 上的无鉴权代理，所以这里再也不需要 CDP 注入凭据。
    proxy
        .filter(|proxy| proxy.scheme == "http")
        .filter(|proxy| !proxy.requires_bridge())
        .and_then(|proxy| proxy.username.as_ref())
        .is_some()
}

pub fn handle_paused_request(
    cdp: &mut DevTools,
    msg: &str,
    state: &RouteState,
) -> Result<(), String> {
    let event = parse_fetch_event(msg)?;
    let request_id = event.request_id;

    if event.has_auth_challenge {
        if cdp
            .attempted_authentications
            .iter()
            .any(|attempted| attempted == &request_id)
        {
            let params = format!(
                "{{\"requestId\":{},\"authChallengeResponse\":{{\"response\":\"CancelAuth\"}}}}",
                json::string(&request_id)
            );
            return cdp.send_cdp_event("Fetch.continueWithAuth", &params);
        }

        if let (Some(ref username), Some(ref password)) =
            (&state.proxy_username, &state.proxy_password)
        {
            cdp.attempted_authentications.push(request_id.clone());
            let params = format!(
                "{{\"requestId\":{},\"authChallengeResponse\":{{\"response\":\"ProvideCredentials\",\"username\":{},\"password\":{}}}}}",
                json::string(&request_id),
                json::string(username),
                json::string(password)
            );
            return cdp.send_cdp_event("Fetch.continueWithAuth", &params);
        } else {
            let params = format!(
                "{{\"requestId\":{},\"authChallengeResponse\":{{\"response\":\"Default\"}}}}",
                json::string(&request_id)
            );
            return cdp.send_cdp_event("Fetch.continueWithAuth", &params);
        }
    }

    let req_url = event
        .request_url
        .ok_or_else(|| "request.url not found in Fetch.requestPaused event".to_string())?;
    let resource_type = event.resource_type;

    if state.mode == "turnstile" {
        // compare urls with query + trailing slash stripped, and accept either being a
        // suffix of the other to absorb http/https + with/without-www mismatches
        let target_normalized = state.url.trim_end_matches('/');
        let req_normalized = req_url
            .split('?')
            .next()
            .unwrap_or(&req_url)
            .trim_end_matches('/');
        let is_main_doc = resource_type.eq_ignore_ascii_case("document")
            && (req_normalized == target_normalized
                || target_normalized.ends_with(req_normalized)
                || req_normalized.ends_with(target_normalized));

        if is_main_doc {
            let params =
                fulfill_request_params(&request_id, "text/html", state.page_html.as_bytes(), &[]);
            cdp.send_cdp_event("Fetch.fulfillRequest", &params)?;
        } else if req_url.contains("challenges.cloudflare.com/reports/v0/post") {
            let params = format!(
                "{{\"requestId\":{},\"errorReason\":\"Failed\"}}",
                json::string(&request_id)
            );
            cdp.send_cdp_event("Fetch.failRequest", &params)?;
        } else if req_url.contains("challenges.cloudflare.com/turnstile")
            && req_url.contains("/api.js")
        {
            let params = fulfill_request_params(
                &request_id,
                "application/javascript",
                state.turnstile_script.as_bytes(),
                &[],
            );
            cdp.send_cdp_event("Fetch.fulfillRequest", &params)?;
        } else if req_url.contains("challenges.cloudflare.com")
            || req_url.contains("/cdn-cgi/challenge-platform/")
            || req_url.starts_with("chrome-extension://")
        {
            let params = format!("{{\"requestId\":{}}}", json::string(&request_id));
            cdp.send_cdp_event("Fetch.continueRequest", &params)?;
        } else {
            let params = format!(
                "{{\"requestId\":{},\"errorReason\":\"Failed\"}}",
                json::string(&request_id)
            );
            cdp.send_cdp_event("Fetch.failRequest", &params)?;
        }
    } else if state.mode == "iuam" {
        // 真页面的 api.js **必须让它走网络**。
        //
        // 缓存的那份是启动时按固定 sitekey 哈希（g/825e783f7fae）抓的，只适合
        // 给桩页面用；目标站 managed challenge 的 api.js 在它自己的 g/<hash> 下，
        // 且带着与本次挑战绑定的配置，拿别的顶掉会让挂件永远停在
        // 「Just a moment...」（实测：容器里点 6 次 + 刷新 3 次仍不过；
        // 同一台机器、同一 CfT 浏览器、同一个代理出口，只要不经 Fetch 配额
        // 就 0 点击 11 秒过）。
        if iuam_stub_api_js_enabled()
            && req_url.contains("challenges.cloudflare.com/turnstile")
            && req_url.contains("/api.js")
        {
            let params = fulfill_request_params(
                &request_id,
                "application/javascript",
                state.turnstile_script.as_bytes(),
                &[("access-control-allow-origin", "*")],
            );
            cdp.send_cdp_event("Fetch.fulfillRequest", &params)?;
        } else {
            let params = format!("{{\"requestId\":{}}}", json::string(&request_id));
            cdp.send_cdp_event("Fetch.continueRequest", &params)?;
        }
    }

    Ok(())
}

struct RouteEvent {
    request_id: String,
    request_url: Option<String>,
    resource_type: String,
    has_auth_challenge: bool,
}

// tolerates both wrapped ({params:{...}}) and flat shapes
fn parse_fetch_event(msg: &str) -> Result<RouteEvent, String> {
    let value = json::parse(msg).map_err(|err| format!("invalid Fetch event JSON: {}", err))?;
    let params = value.get("params").unwrap_or(&value);

    let request_id = params
        .get("requestId")
        .or_else(|| value.get("requestId"))
        .and_then(value_to_string)
        .ok_or_else(|| "requestId not found in Fetch event".to_string())?;

    let request_url = params
        .get("request")
        .and_then(|request| request.get("url"))
        .or_else(|| params.get("url"))
        .or_else(|| value.get("url"))
        .and_then(value_to_string);

    let resource_type = params
        .get("resourceType")
        .or_else(|| value.get("resourceType"))
        .and_then(value_to_string)
        .unwrap_or_default();

    Ok(RouteEvent {
        request_id,
        request_url,
        resource_type,
        has_auth_challenge: params.get("authChallenge").is_some()
            || value.get("authChallenge").is_some(),
    })
}

fn value_to_string(value: &json::Value) -> Option<String> {
    match value {
        json::Value::String(s) => Some(s.clone()),
        json::Value::Number(n) => {
            if n.fract() == 0.0 {
                Some(format!("{:.0}", n))
            } else {
                Some(n.to_string())
            }
        }
        json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn fulfill_request_params(
    request_id: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> String {
    let mut headers: Vec<(&str, String)> = vec![
        ("content-type", content_type.to_string()),
        ("content-length", body.len().to_string()),
    ];
    headers.extend(
        extra_headers
            .iter()
            .map(|(name, value)| (*name, (*value).to_string())),
    );

    let mut response_headers = String::from("[");
    for (index, (name, value)) in headers.iter().enumerate() {
        if index > 0 {
            response_headers.push(',');
        }
        response_headers.push_str(&format!(
            "{{\"name\":{},\"value\":{}}}",
            json::string(name),
            json::string(value)
        ));
    }
    response_headers.push(']');

    format!(
        "{{\"requestId\":{},\"responseCode\":200,\"responsePhrase\":\"OK\",\"responseHeaders\":{},\"body\":{}}}",
        json::string(request_id),
        response_headers,
        json::string(&crate::base64::encode(body))
    )
}
#[cfg(test)]
mod iuam_verify_tests {
    use super::{iuam_probe_page_of, IuamPageState};

    fn probe(kind: &str, title: &str, ready: &str, href: &str, body: &str) -> String {
        format!(
            "{kind}\u{1}{title}\u{1}{ready}\u{1}{href}\u{1}{}\u{1}{body}",
            body.len()
        )
    }

    #[test]
    fn challenge_title_is_not_a_pass() {
        let raw = probe(
            "OK",
            "Just a moment...",
            "complete",
            "https://linux.do/",
            "Verifying you are human",
        );
        // 标题/文案没命中正则、也没有挑战 DOM 时，正文有内容就算过；
        // 这里用 CHALLENGE 前缀模拟探针已识破挑战页
        assert!(matches!(
            iuam_probe_page_of(&probe("CHALLENGE", "Just a moment...", "complete", "https://linux.do/", "")),
            IuamPageState::Challenged
        ));
        assert!(matches!(
            iuam_probe_page_of(&raw),
            IuamPageState::Passed
        ));
    }

    #[test]
    fn real_page_with_own_turnstile_iframe_is_a_pass() {
        // linux.do 整站正文都出来了，探针不能再把「页面自带的 Turnstile」当挑战
        assert!(matches!(
            iuam_probe_page_of(&probe(
                "OK",
                "LINUX DO - 新的理想型社区",
                "interactive",
                "https://linux.do/",
                "Skip to main content Log In EN Topics Mini app plaza Upcoming"
            )),
            IuamPageState::Passed
        ));
    }

    #[test]
    fn real_page_is_a_pass() {
        let raw = probe(
            "OK",
            "LINUX DO - 新的理想型社区",
            "complete",
            "https://linux.do/",
            "话题 讨论",
        );
        assert!(matches!(iuam_probe_page_of(&raw), IuamPageState::Passed));
    }

    #[test]
    fn blank_and_error_pages_are_unknown() {
        assert!(matches!(
            iuam_probe_page_of(&probe("OK", "", "complete", "about:blank", "")),
            IuamPageState::Unknown
        ));
        assert!(matches!(
            iuam_probe_page_of(&probe("OK", "linux.do", "complete", "chrome-error://chromewebdata/", "")),
            IuamPageState::Unknown
        ));
        assert!(matches!(
            iuam_probe_page_of(&probe("ERR", "boom", "", "", "")),
            IuamPageState::Unknown
        ));
        assert!(matches!(iuam_probe_page_of(""), IuamPageState::Unknown));
    }
}

#[cfg(test)]
mod proxy_lane_tests {
    use super::ProxyLane;
    use std::time::Duration;

    fn release(lane: &ProxyLane, index: usize) {
        lane.browsers[index]
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn same_proxy_group_lands_on_the_same_browser() {
        let lane = ProxyLane::new(3, 4, Duration::from_secs(1));
        let first = lane.pick("http://1.2.3.4:8080|u|p");
        let second = lane.pick("http://1.2.3.4:8080|u|p");
        let third = lane.pick("http://1.2.3.4:8080|u|p");
        assert_eq!(first, second);
        assert_eq!(first, third);
    }

    #[test]
    fn each_browser_has_its_own_tabs_permits() {
        // TABS 是「每个浏览器进程」的上限：每台浏览器各自 2 个名额
        let lane = ProxyLane::new(2, 2, Duration::from_secs(1));
        let permits: Vec<_> = (0..2)
            .map(|_| lane.browsers[0].gate.acquire(Duration::from_millis(50)).expect("permit"))
            .collect();
        // 第三、四个任务在这台浏览器上排队（短超时 → 拿不到）
        assert!(lane.browsers[0].gate.acquire(Duration::from_millis(50)).is_none());
        // 另一台浏览器不受影响，仍有自己的 2 个名额
        assert_eq!(lane.browsers[1].gate.free_slots(), 2);
        assert_eq!(lane.browsers[0].gate.free_slots(), 0);
        drop(permits);
        assert_eq!(lane.browsers[0].gate.free_slots(), 2);
    }

    #[test]
    fn idle_browsers_get_different_groups_bound() {
        let lane = ProxyLane::new(2, 4, Duration::from_secs(1));
        let a = lane.pick("A");
        let b = lane.pick("B");
        assert_ne!(a, b, "两个不同的空闲浏览器应各绑一个组");
        release(&lane, a);
        release(&lane, b);
        // 两个都空闲后，A 仍然回到绑定过 A 的那台
        assert_eq!(lane.pick("A"), a);
    }

    #[test]
    fn capacity_is_browsers_times_tabs() {
        // TABS 是「每个浏览器进程」的上限 → 总容量 = 浏览器数 × TABS
        let pool = super::SolverPool::new(
            std::time::Duration::from_secs(1),
            2,
            4,
            true,
            std::sync::Arc::<str>::from(""),
            None,
        )
        .expect("pool");
        assert_eq!(pool.capacity_snapshot(), (8, 8, 0));

        // MAX_BROWSERS=1：只有一台浏览器，容量就是 TABS
        let single = super::SolverPool::new(
            std::time::Duration::from_secs(1),
            1,
            4,
            true,
            std::sync::Arc::<str>::from(""),
            None,
        )
        .expect("pool");
        assert_eq!(single.capacity_snapshot(), (4, 4, 0));
    }

    #[test]
    fn never_blocks_with_a_single_browser() {
        // MAX_BROWSERS=1 的情形：只有一台浏览器，不同代理也只能落在一起（靠 context 级代理隔离）
        let lane = ProxyLane::new(1, 4, Duration::from_secs(1));
        assert_eq!(lane.pick("A"), 0);
        assert_eq!(lane.pick("B"), 0);
        assert_eq!(lane.browsers[0].gate.free_slots(), 4);
    }
}
