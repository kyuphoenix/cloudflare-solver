//! WARP 出口：把 WireGuard 协议**转成**本地 HTTP/SOCKS 代理，只给「默认浏览器」用。
//!
//! 为什么不是自己实现 WireGuard：密码学一律不自研。这里改成
//! 「内置成熟的 sing-box（用户态 gVisor 网络栈）」，由它完成
//!   WireGuard 握手 ↔ 本地 mixed（HTTP + SOCKS5）代理
//! 的协议转换。整条链路**不需要 TUN 网卡、不需要 NET_ADMIN**，容器以普通权限即可运行，
//! 也不会影响「代理浏览器」走客户端自带的代理。
//!
//! 生命周期：
//!   1. 读 `WARP_STATE`（默认 `./warp-state.json`）里的账号/密钥；
//!   2. 没有就先用 `sing-box generate wg-keypair` 生成密钥，再向 Cloudflare 匿名
//!      注册一个 WARP 账号（`api.cloudflareclient.com/v0a2158/reg`，走 curl，无需 TLS 依赖），
//!      把结果写回 WARP_STATE，之后重启直接复用；
//!   3. 生成 sing-box 配置（userspace 栈），拉起 `sing-box run`，等本地代理端口就绪，
//!      再**探活一次**（真的能过流量、顺便拿出口 IP）；探活不过就重试，连续失败到
//!      第 4 次换一个全新账号重新注册，5 次都失败直接返回错误退出（不带死隧道运行）；
//!   4. 运行期看门狗盯着子进程，挂了自动拉起；
//!   5. 进程退出时杀掉子进程。
//!
//! 生效范围（重要）：
//!   * 只替换「无自带代理的请求」的出口（默认浏览器 / 单浏览器串行模式下的直连分支）；
//!   * 启用 WARP 时 `DEFAULT_PROXY` **被忽略**（WARP 优先）；
//!   * 自带 `proxy` 的请求仍然走各自的代理浏览器，完全不受影响。

use crate::proxy::ProxyConfig;
use crate::server::json;
use std::env;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_API: &str = "https://api.cloudflareclient.com/v0a2158/reg";
const DEFAULT_ENDPOINT: &str = "engage.cloudflareclient.com:2408";
const DEFAULT_MTU: u16 = 1280;
const DEFAULT_LOG_LEVEL: &str = "warn";
/// 匿名注册返回的 `config.client_id` 是 3 字节保留位的 base64，WARP 用它做多客户端分流。
const RESERVED_LEN: usize = 3;

/// 是否启用 WARP 出口（`WARP=1`，兼容 `WARP_EXIT=1`）。
pub fn enabled() -> bool {
    env_flag("WARP") || env_flag("WARP_EXIT")
}

fn env_flag(name: &str) -> bool {
    match env::var(name) {
        Ok(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

/// 一次解析/注册出来的 WARP 账号与对端信息。
#[derive(Clone, Debug)]
pub struct WarpState {
    pub private_key: String,
    pub peer_public_key: String,
    pub endpoint_host: String,
    pub endpoint_port: u16,
    pub reserved: Vec<u8>,
    pub v4: String,
    pub v6: String,
    pub account_id: String,
}

impl WarpState {
    pub fn to_json(&self) -> String {
        let reserved = self
            .reserved
            .iter()
            .map(|byte| byte.to_string())
            .collect::<Vec<_>>()
            .join(",");
        json::object(&[
            ("private_key", json::string(&self.private_key)),
            ("peer_public_key", json::string(&self.peer_public_key)),
            ("endpoint_host", json::string(&self.endpoint_host)),
            ("endpoint_port", self.endpoint_port.to_string()),
            ("reserved", format!("[{}]", reserved)),
            ("v4", json::string(&self.v4)),
            ("v6", json::string(&self.v6)),
            ("account_id", json::string(&self.account_id)),
        ])
    }

    fn from_json(text: &str) -> Result<Self, String> {
        let value = json::parse(text)?;
        let string_field = |name: &str| -> Result<String, String> {
            value
                .get(name)
                .and_then(|item| item.as_str())
                .map(|item| item.to_string())
                .ok_or_else(|| format!("warp state 缺少字段 {}", name))
        };
        let endpoint_port = value
            .get("endpoint_port")
            .and_then(|item| item.as_u64())
            .ok_or_else(|| "warp state 缺少字段 endpoint_port".to_string())?;
        let reserved = value
            .get("reserved")
            .and_then(|item| item.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_u64())
                    .map(|item| item as u8)
                    .collect::<Vec<u8>>()
            })
            .unwrap_or_default();
        Ok(Self {
            private_key: string_field("private_key")?,
            peer_public_key: string_field("peer_public_key")?,
            endpoint_host: string_field("endpoint_host")?,
            endpoint_port: endpoint_port as u16,
            reserved,
            v4: string_field("v4")?,
            v6: value
                .get("v6")
                .and_then(|item| item.as_str())
                .unwrap_or_default()
                .to_string(),
            account_id: value
                .get("account_id")
                .and_then(|item| item.as_str())
                .unwrap_or_default()
                .to_string(),
        })
    }
}

/// 运行中的 WARP 出口。Drop 时会杀掉 sing-box 子进程。
pub struct WarpExit {
    proxy: ProxyConfig,
    state_path: PathBuf,
    runtime: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    /// 看门狗线程句柄（仅在 stop 时 join，避免阻塞进程退出）
    watchdog: Option<thread::JoinHandle<()>>,
}

impl WarpExit {
    /// 本地 mixed 代理（HTTP + SOCKS5）的地址，给默认浏览器当代理用。
    pub fn proxy(&self) -> ProxyConfig {
        self.proxy.clone()
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    /// 启 WARP：读/注册账号 → 起 sing-box → 等端口就绪 → 探出口 IP。
    pub fn start(probe_timeout: Duration) -> Result<Self, String> {
        let bin = find_sing_box_binary()?;
        println!("[WARP] sing-box: {}", bin);

        let state_path = state_path();
        let mut state = match load_state(&state_path) {
            Ok(Some(state)) => {
                println!(
                    "[WARP] 复用已有配置：{}（endpoint={}:{}）",
                    state_path.display(),
                    state.endpoint_host,
                    state.endpoint_port
                );
                state
            }
            Ok(None) => {
                let state = register_account(&bin, &state_path)?;
                println!(
                    "[WARP] 已匿名注册 WARP 账号 {}，配置写入 {}",
                    if state.account_id.is_empty() {
                        "<unknown>"
                    } else {
                        &state.account_id
                    },
                    state_path.display()
                );
                state
            }
            Err(err) => return Err(err),
        };

        let config_path = state_path.with_file_name("sing-box-warp.json");
        if let Some(parent) = config_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("failed to create {}: {}", parent.display(), err))?;
            }
        }

        // 「端口就绪」不等于「隧道能用」：复用账号时偶尔会碰上 CF 侧旧会话还没释放
        // （UDP 握手没人应答），现象是本地代理秒回 CONNECT 200，但所有连接在
        // establishment 阶段超时。这种情况必须重试，最后换一个全新账号。
        const MAX_TRIES: u8 = 5;
        const RE_REGISTER_AT: u8 = 4;

        let mut last_detail = String::new();
        let mut started: Option<(Arc<Mutex<Option<Child>>>, ProxyConfig)> = None;

        for attempt in 1..=MAX_TRIES {
            if attempt == RE_REGISTER_AT {
                println!(
                    "[WARP] 连续 {} 次探活失败，换一个全新账号重新注册…",
                    attempt - 1
                );
                let fresh = register_account(&bin, &state_path)?;
                println!(
                    "[WARP] 已重新匿名注册 WARP 账号 {}，配置写入 {}",
                    if fresh.account_id.is_empty() {
                        "<unknown>"
                    } else {
                        &fresh.account_id
                    },
                    state_path.display()
                );
                state = fresh;
            }

            let port = free_local_port()?;
            let config = build_sing_box_config(&state, port);
            write_atomic(&config_path, &config)?;

            let child = spawn_sing_box(&bin, &config_path)?;
            let runtime = Arc::new(Mutex::new(Some(child)));
            let proxy = ProxyConfig {
                scheme: "http".to_string(),
                host: "127.0.0.1".to_string(),
                port,
                username: None,
                password: None,
            };

            if let Err(err) = wait_ready(&runtime, port, Duration::from_secs(20)) {
                last_detail = err;
                stop_child(&runtime);
                thread::sleep(Duration::from_secs(1));
                continue;
            }

            // 严格探活：必须真的从隧道里取到出口 IP。只验 CONNECT 隧道会被死隧道骗过
            // （本地代理秒回 200，但数据出不去）。
            let probe = crate::proxy::probe_proxy_strict(&proxy, probe_timeout);
            if probe.ok {
                started = Some((Arc::clone(&runtime), proxy));
                if let Some(ip) = probe.exit_ip.as_deref() {
                    println!("[WARP] 出口已就绪 127.0.0.1:{}  exit_ip={}", port, ip);
                } else {
                    println!("[WARP] 出口已就绪 127.0.0.1:{}（未取到出口 IP）", port);
                }
                break;
            }

            last_detail = probe.detail;
            eprintln!(
                "[WARP] 第 {}/{} 次探活未通过（{}），1 秒后重试…",
                attempt, MAX_TRIES, last_detail
            );
            stop_child(&runtime);
            thread::sleep(Duration::from_secs(1));
        }

        let (runtime, proxy) = match started {
            Some(value) => value,
            None => {
                return Err(format!(
                    "WARP 出口连续 {} 次（含换新账号重注册）都无法承载真实流量，最后一次：{}",
                    MAX_TRIES, last_detail
                ))
            }
        };
        let stopped = Arc::new(AtomicBool::new(false));

        let watchdog = start_watchdog(Arc::clone(&runtime), Arc::clone(&stopped), bin, config_path);

        Ok(Self {
            proxy,
            state_path,
            runtime,
            stopped,
            watchdog: Some(watchdog),
        })
    }

    /// 停 WARP：置停止标志 → 杀子进程 → join 看门狗。
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        stop_child(&self.runtime);
    }
}

impl Drop for WarpExit {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.watchdog.take() {
            let _ = handle.join();
        }
    }
}

fn state_path() -> PathBuf {
    match env::var("WARP_STATE") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => PathBuf::from("warp-state.json"),
    }
}

fn load_state(path: &Path) -> Result<Option<WarpState>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {}", path.display(), err))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    match WarpState::from_json(&text) {
        Ok(state) => Ok(Some(state)),
        Err(err) => {
            eprintln!(
                "[WARP] {} 解析失败（{}），将重新匿名注册",
                path.display(),
                err
            );
            Ok(None)
        }
    }
}

/// 找一个可用的 sing-box：先看 `SING_BOX_BIN`，再看 PATH，最后看镜像里固定的 /app/sing-box。
fn find_sing_box_binary() -> Result<String, String> {
    let mut candidates = Vec::new();
    if let Ok(value) = env::var("SING_BOX_BIN") {
        if !value.trim().is_empty() {
            candidates.push(value.trim().to_string());
        }
    }
    candidates.push("sing-box".to_string());
    candidates.push("/app/sing-box".to_string());
    candidates.push("/usr/local/bin/sing-box".to_string());

    for candidate in &candidates {
        match Command::new(candidate)
            .arg("version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) if status.success() => return Ok(candidate.clone()),
            _ => continue,
        }
    }

    Err(format!(
        "WARP 已启用但找不到可用的 sing-box（试过 {:?}）。\
         镜像自带 /app/sing-box；本地运行请设置 SING_BOX_BIN 或把 sing-box 放进 PATH",
        candidates
    ))
}

/// 用 sing-box 自带的命令生成 WireGuard 密钥对（不自研密码学）。
fn generate_keypair(bin: &str) -> Result<(String, String), String> {
    let output = Command::new(bin)
        .args(["generate", "wg-keypair"])
        .output()
        .map_err(|err| format!("failed to run `{} generate wg-keypair`: {}", bin, err))?;
    if !output.status.success() {
        return Err(format!(
            "`{} generate wg-keypair` failed: {}",
            bin,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut private_key = None;
    let mut public_key = None;
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(rest) = line
            .strip_prefix("PrivateKey:")
            .or_else(|| line.strip_prefix("PrivateKey :"))
        {
            private_key = Some(rest.trim().to_string());
        } else if let Some(rest) = line
            .strip_prefix("PublicKey:")
            .or_else(|| line.strip_prefix("PublicKey :"))
        {
            public_key = Some(rest.trim().to_string());
        }
    }
    match (private_key, public_key) {
        (Some(private_key), Some(public_key)) => Ok((private_key, public_key)),
        _ => Err(format!("无法解析 wg-keypair 输出：{}", stdout.trim())),
    }
}

/// 匿名注册一个 WARP 账号（不需要邮箱/密码）。走 curl：只在启动时跑一次，
/// 不值得为它引一套额外的 TLS 调用层。
fn register_account(bin: &str, state_path: &Path) -> Result<WarpState, String> {
    let (private_key, public_key) = generate_keypair(bin)?;
    let api = env::var("WARP_API")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API.to_string());

    let body = json::object(&[
        ("key", json::string(&public_key)),
        ("install_id", json::string("")),
        ("fcm_token", json::string("")),
        ("tos", json::string(&utc_timestamp())),
        ("model", json::string("PC")),
        ("serial_number", json::string("")),
        ("locale", json::string("en_US")),
    ]);
    let body_path = state_path.with_file_name("warp-register.json");
    if let Some(parent) = body_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {}", parent.display(), err))?;
        }
    }
    fs::write(&body_path, body)
        .map_err(|err| format!("failed to write {}: {}", body_path.display(), err))?;

    println!("[WARP] 未找到已有配置，正在匿名注册 WARP 账号…");
    let output = Command::new("curl")
        .args([
            "-sS",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--retry-all-errors",
            "--connect-timeout",
            "15",
            "--max-time",
            "60",
            "-X",
            "POST",
            &api,
            "-H",
            "Content-Type: application/json",
            "-H",
            "User-Agent: okhttp/3.12.1",
            "-H",
            "CF-Client-Version: a-6.11-2223",
            "--data-binary",
            &format!("@{}", body_path.display()),
        ])
        .output()
        .map_err(|err| format!("failed to execute curl: {}", err))?;
    let _ = fs::remove_file(&body_path);

    if !output.status.success() {
        return Err(format!(
            "WARP 匿名注册失败（{}）：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let state = parse_registration(&text, private_key)?;

    write_atomic(state_path, &format!("{}\n", state.to_json()))?;
    Ok(state)
}

/// 解析 `/reg` 响应：peer 公钥/endpoint 来自 `config.peers[0]`，
/// 内网地址来自 `config.interface.addresses.{v4,v6}`，
/// reserved 来自 `config.client_id`（3 字节 base64）。
fn parse_registration(text: &str, private_key: String) -> Result<WarpState, String> {
    let value = json::parse(text).map_err(|err| format!("WARP 注册响应不是合法 JSON：{}", err))?;
    let config = value
        .get("config")
        .ok_or_else(|| "WARP 注册响应缺少 config".to_string())?;
    let peer = config
        .get("peers")
        .and_then(|item| item.as_array())
        .and_then(|items| items.first())
        .ok_or_else(|| "WARP 注册响应缺少 config.peers[0]".to_string())?;
    let peer_public_key = peer
        .get("public_key")
        .and_then(|item| item.as_str())
        .ok_or_else(|| "WARP 注册响应缺少 peers[0].public_key".to_string())?
        .to_string();

    let endpoint = peer
        .get("endpoint")
        .and_then(|item| item.get("host"))
        .and_then(|item| item.as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(DEFAULT_ENDPOINT)
        .to_string();
    let (endpoint_host, endpoint_port) = split_host_port(&endpoint)?;

    let addresses = config.get("interface").and_then(|item| item.get("addresses"));
    let v4 = addresses
        .and_then(|item| item.get("v4"))
        .and_then(|item| item.as_str())
        .unwrap_or("172.16.0.2")
        .to_string();
    let v6 = addresses
        .and_then(|item| item.get("v6"))
        .and_then(|item| item.as_str())
        .unwrap_or_default()
        .to_string();

    let reserved = config
        .get("client_id")
        .and_then(|item| item.as_str())
        .map(|value| base64_decode(value).unwrap_or_default())
        .unwrap_or_default();
    if reserved.len() < RESERVED_LEN {
        return Err("WARP 注册响应的 client_id 无法解出 reserved 三字节".to_string());
    }

    let account_id = value
        .get("config")
        .and_then(|item| item.get("id"))
        .or_else(|| value.get("id"))
        .and_then(|item| item.as_str())
        .unwrap_or_default()
        .to_string();

    Ok(WarpState {
        private_key,
        peer_public_key,
        endpoint_host,
        endpoint_port,
        reserved: reserved[..RESERVED_LEN].to_vec(),
        v4,
        v6,
        account_id,
    })
}

fn split_host_port(value: &str) -> Result<(String, u16), String> {
    let trimmed = value.trim();
    // [v6]:port
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, port)) = rest.split_once("]:") {
            return Ok((
                host.to_string(),
                port.parse::<u16>()
                    .map_err(|err| format!("bad endpoint port '{}': {}", port, err))?,
            ));
        }
    }
    match trimmed.rsplit_once(':') {
        Some((host, port)) => Ok((
            host.to_string(),
            port.parse::<u16>()
                .map_err(|err| format!("bad endpoint port '{}': {}", port, err))?,
        )),
        None => Ok((trimmed.to_string(), 2408)),
    }
}

/// sing-box 配置：内网用户态栈（`system: false`）+ 只给本机用的 mixed 入站。
fn build_sing_box_config(state: &WarpState, port: u16) -> String {
    let log_level = env::var("WARP_LOG_LEVEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_LOG_LEVEL.to_string());
    let mtu = env::var("WARP_MTU")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_MTU)
        .clamp(576, 1500);

    let mut addresses = vec![format!("{}/32", state.v4)];
    if !state.v6.is_empty() {
        addresses.push(format!("{}/128", state.v6));
    }
    let addresses = addresses
        .iter()
        .map(|item| json::string(item))
        .collect::<Vec<_>>()
        .join(",");
    let reserved = state
        .reserved
        .iter()
        .map(|byte| byte.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let endpoint = json::object(&[
        ("type", json::string("wireguard")),
        ("tag", json::string("warp")),
        // false = 用户态 gVisor 栈：不建 TUN、不需要 NET_ADMIN
        ("system", "false".to_string()),
        ("address", format!("[{}]", addresses)),
        ("private_key", json::string(&state.private_key)),
        ("mtu", mtu.to_string()),
        (
            "peers",
            format!(
                "[{}]",
                json::object(&[
                    ("address", json::string(&state.endpoint_host)),
                    ("port", state.endpoint_port.to_string()),
                    ("public_key", json::string(&state.peer_public_key)),
                    ("reserved", format!("[{}]", reserved)),
                    (
                        "allowed_ips",
                        format!("[{},{}]", json::string("0.0.0.0/0"), json::string("::/0")),
                    ),
                ])
            ),
        ),
    ]);

    let config = json::object(&[
        (
            "log",
            json::object(&[("level", json::string(&log_level)), ("timestamp", "true".to_string())]),
        ),
        (
            "inbounds",
            format!(
                "[{}]",
                json::object(&[
                    ("type", json::string("mixed")),
                    ("tag", json::string("warp-in")),
                    ("listen", json::string("127.0.0.1")),
                    ("listen_port", port.to_string()),
                ])
            ),
        ),
        ("endpoints", format!("[{}]", endpoint)),
        (
            "outbounds",
            format!(
                "[{}]",
                json::object(&[
                    ("type", json::string("direct")),
                    ("tag", json::string("direct")),
                ])
            ),
        ),
        ("route", json::object(&[("final", json::string("warp"))])),
    ]);

    format!("{}\n", config)
}

fn free_local_port() -> Result<u16, String> {
    if let Ok(value) = env::var("WARP_PORT") {
        if let Ok(port) = value.trim().parse::<u16>() {
            if port > 0 {
                return Ok(port);
            }
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|err| format!("failed to pick a local port: {}", err))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("failed to read local port: {}", err))?
        .port();
    drop(listener);
    Ok(port)
}

fn spawn_sing_box(bin: &str, config_path: &Path) -> Result<Child, String> {
    let log_level = env::var("WARP_LOG_LEVEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_LOG_LEVEL.to_string());
    let child = Command::new(bin)
        .arg("run")
        .arg("-c")
        .arg(config_path)
        .env("LOG_LEVEL", log_level)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|err| format!("failed to spawn sing-box: {}", err))?;
    Ok(child)
}

/// 等本地代理端口可连；子进程提前退出就立即报错（带上退出码）。
fn wait_ready(runtime: &Arc<Mutex<Option<Child>>>, port: u16, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(mut guard) = runtime.lock() {
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        return Err(format!("sing-box 启动后立即退出（{}）", status));
                    }
                    Ok(None) => {}
                    Err(err) => return Err(format!("failed to poll sing-box: {}", err)),
                }
            } else {
                return Err("sing-box 子进程未启动".to_string());
            }
        }
        if TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", port)
                .parse()
                .map_err(|err| format!("bad local port: {}", err))?,
            Duration::from_millis(300),
        )
        .is_ok()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("sing-box 本地代理端口 {} 在 {:?} 内没有就绪", port, timeout));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn start_watchdog(
    runtime: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    bin: String,
    config_path: PathBuf,
) -> thread::JoinHandle<()> {
    thread::spawn(move || loop {
        for _ in 0..25 {
            if stopped.load(Ordering::SeqCst) || crate::shutdown::is_requested() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
        if stopped.load(Ordering::SeqCst) || crate::shutdown::is_requested() {
            return;
        }
        let Ok(mut guard) = runtime.lock() else {
            continue;
        };
        let Some(child) = guard.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                eprintln!("[WARP] sing-box 已退出（{}），正在重启…", status);
                let _ = child.wait();
                match spawn_sing_box(&bin, &config_path) {
                    Ok(new_child) => {
                        *guard = Some(new_child);
                        eprintln!("[WARP] sing-box 已重启");
                    }
                    Err(err) => {
                        eprintln!("[WARP] sing-box 重启失败：{}", err);
                        *guard = None;
                        return;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("[WARP] 无法检查 sing-box 状态：{}", err),
        }
    })
}

fn stop_child(runtime: &Arc<Mutex<Option<Child>>>) {
    let Ok(mut guard) = runtime.lock() else {
        return;
    };
    if let Some(mut child) = guard.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents).map_err(|err| format!("failed to write {}: {}", tmp.display(), err))?;
    fs::rename(&tmp, path).map_err(|err| {
        format!(
            "failed to move {} -> {}: {}",
            tmp.display(),
            path.display(),
            err
        )
    })
}

/// 极简 base64 解码：只用得到注册响应里的 3 字节 client_id。
fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    fn value_of(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' || byte.is_ascii_whitespace() {
            continue;
        }
        let value = value_of(byte).ok_or_else(|| format!("非法 base64 字符：{}", byte as char))?;
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

// 只用来拼注册请求里的 tos 字段，格式形如 2024-01-01T00:00:00.000Z。
fn utc_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let (year, month, day) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year,
        month,
        day,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        now.subsec_millis()
    )
}

// Howard Hinnant 的 days -> civil 算法（避免引入时间库）
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decode_three_bytes() {
        assert_eq!(base64_decode("aViV").unwrap(), vec![0x69, 0x58, 0x95]);
        assert_eq!(base64_decode("/w==").unwrap(), vec![0xff]);
    }

    #[test]
    fn split_host_port_variants() {
        assert_eq!(
            split_host_port("engage.cloudflareclient.com:2408").unwrap(),
            ("engage.cloudflareclient.com".to_string(), 2408)
        );
        assert_eq!(
            split_host_port("[2606:4700::1]:2408").unwrap(),
            ("2606:4700::1".to_string(), 2408)
        );
    }

    #[test]
    fn state_round_trip() {
        let state = WarpState {
            private_key: "k".to_string(),
            peer_public_key: "p".to_string(),
            endpoint_host: "engage.cloudflareclient.com".to_string(),
            endpoint_port: 2408,
            reserved: vec![1, 2, 3],
            v4: "172.16.0.2".to_string(),
            v6: "2606:4700::2".to_string(),
            account_id: "abc".to_string(),
        };
        let parsed = WarpState::from_json(&state.to_json()).unwrap();
        assert_eq!(parsed.private_key, state.private_key);
        assert_eq!(parsed.reserved, state.reserved);
        assert_eq!(parsed.endpoint_port, 2408);
        assert_eq!(parsed.v6, state.v6);
    }

    #[test]
    fn registration_json_is_parsed() {
        let body = r#"{"config":{"id":"acc-1","client_id":"aViV","peers":[{"public_key":"bmXO","endpoint":{"host":"engage.cloudflareclient.com:2408"}}],"interface":{"addresses":{"v4":"172.16.0.2","v6":"2606:4700:110::1"}}}}"#;
        let state = parse_registration(body, "priv".to_string()).unwrap();
        assert_eq!(state.peer_public_key, "bmXO");
        assert_eq!(state.endpoint_port, 2408);
        assert_eq!(state.v4, "172.16.0.2");
        assert_eq!(state.v6, "2606:4700:110::1");
        assert_eq!(state.reserved, vec![0x69, 0x58, 0x95]);
        assert_eq!(state.account_id, "acc-1");
    }

    #[test]
    fn config_uses_userspace_stack() {
        let state = WarpState {
            private_key: "priv".to_string(),
            peer_public_key: "pub".to_string(),
            endpoint_host: "engage.cloudflareclient.com".to_string(),
            endpoint_port: 2408,
            reserved: vec![1, 2, 3],
            v4: "172.16.0.2".to_string(),
            v6: String::new(),
            account_id: String::new(),
        };
        let config = build_sing_box_config(&state, 41080);
        assert!(config.contains("\"system\":false"), "{}", config);
        assert!(config.contains("\"listen_port\":41080"), "{}", config);
        assert!(config.contains("172.16.0.2/32"), "{}", config);
        assert!(config.contains("\"reserved\":[1,2,3]"), "{}", config);
        let parsed = json::parse(&config).expect("config should be valid JSON");
        assert!(parsed.get("endpoints").is_some());
    }
}
