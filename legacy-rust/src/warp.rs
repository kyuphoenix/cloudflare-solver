//! WARP 出口：把 Cloudflare WARP 隧道**转成**本地 HTTP 代理，只给「默认浏览器」用。
//!
//! 隧道交给 [usque](https://github.com/Diniboy1123/usque)：WARP 官方客户端的开源重实现，
//! 走 MASQUE（RFC 9484 CONNECT-IP over QUIC/HTTP3）而不是 WireGuard 包格式。整条链路
//! **不需要 TUN 网卡、不需要 NET_ADMIN**，容器以普通权限即可运行，也不会影响
//! 「代理浏览器」走客户端自带的代理。
//!
//! 我们只保留三件必须自己做的事：
//!   1. **账号**：没有配置文件时跑一次 `usque register`（匿名注册 + 设备 enroll），
//!      结果写 `WARP_CONFIG`（默认 `./warp-config.json`），之后重启直接复用；
//!   2. **进程**：拉起 `usque l4-http-proxy`（TCP-only 的 HTTP CONNECT 代理，比完整
//!      http-proxy 模式少一套用户态网络栈），等本地端口就绪；
//!   3. **探活**：必须真的从隧道里取到出口 IP —— 只验本地 CONNECT 200 会被死隧道骗过
//!      （本地代理秒回 200，数据其实出不去）。连续失败到第 4 次换一个全新账号重注册，
//!      5 次都失败直接报错退出（不允许带着死隧道运行）；运行期看门狗盯着子进程。
//!
//! 为什么不自己实现 WireGuard 注册：那条路要自己拼 `/reg` 请求、从 `client_id` 里解出
//! reserved 三字节、再拼出合法的 WireGuard 配置；reserved 在部分 POP 上还必须精确匹配，
//! 维护成本远高于「用一份成熟的实现」。详见 `docs/architecture.md`。
//!
//! 生效范围（重要）：
//!   * 只替换「无自带代理的请求」的出口（默认浏览器）；
//!   * 启用 WARP 时 `DEFAULT_PROXY` **被忽略**（WARP 优先）；
//!   * 自带 `proxy` 的请求仍然走各自的代理浏览器，完全不受影响。

use crate::proxy::ProxyConfig;
use std::env;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_DEVICE_NAME: &str = "cloudflare-solver";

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

fn env_non_empty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 运行中的 WARP 出口。Drop 时会杀掉 usque 子进程。
pub struct WarpExit {
    proxy: ProxyConfig,
    config_path: PathBuf,
    runtime: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    /// 看门狗线程句柄（仅在 stop 时 join，避免阻塞进程退出）
    watchdog: Option<thread::JoinHandle<()>>,
}

impl WarpExit {
    /// 本地 HTTP 代理的地址，给默认浏览器当代理用。
    pub fn proxy(&self) -> ProxyConfig {
        self.proxy.clone()
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// 启 WARP：读/注册账号 → 起 usque → 等端口就绪 → 探出口 IP。
    pub fn start(probe_timeout: Duration) -> Result<Self, String> {
        let bin = find_usque_binary()?;
        println!("[WARP] usque: {}", bin);

        let config_path = config_path();
        if config_usable(&config_path) {
            println!("[WARP] 复用已有配置：{}", config_path.display());
        } else {
            register(&bin, &config_path)?;
            println!(
                "[WARP] 已匿名注册 WARP 账号，配置写入 {}",
                config_path.display()
            );
        }

        // 「端口就绪」不等于「隧道能用」：QUIC 握手失败时本地代理照样立刻 accept，
        // 现象是所有连接在 establishment 阶段超时。这种情况必须重试，最后换新账号。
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
                register(&bin, &config_path)?;
                println!(
                    "[WARP] 已重新匿名注册 WARP 账号，配置写入 {}",
                    config_path.display()
                );
            }

            let port = free_local_port()?;
            let child = spawn_proxy(&bin, &config_path, port)?;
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

            // 严格探活：必须真的从隧道里取到出口 IP。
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

        let watchdog = start_watchdog(
            Arc::clone(&runtime),
            Arc::clone(&stopped),
            bin,
            config_path.clone(),
            proxy.port,
        );

        Ok(Self {
            proxy,
            config_path,
            runtime,
            stopped,
            watchdog: Some(watchdog),
        })
    }

    /// 停 WARP：置停止标志 → 杀子进程。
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

/// usque 自己的配置文件（JSON：private_key / endpoints / access_token / ipv4 / ipv6）。
///
/// `WARP_CONFIG` 是正式名字；`WARP_STATE` 保留为兼容旧部署的别名。
fn config_path() -> PathBuf {
    env_non_empty("WARP_CONFIG")
        .or_else(|| env_non_empty("WARP_STATE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("warp-config.json"))
}

/// 配置文件在不在、像不像一份可用的 usque 配置。
fn config_usable(path: &Path) -> bool {
    match fs::read_to_string(path) {
        Ok(text) => text.contains("private_key") || text.contains("access_token"),
        Err(_) => false,
    }
}

/// 找一个可用的 usque：先看 `USQUE_BIN`，再看 PATH，最后看镜像里固定的 /app/usque。
fn find_usque_binary() -> Result<String, String> {
    let mut candidates = Vec::new();
    if let Some(value) = env_non_empty("USQUE_BIN") {
        candidates.push(value);
    }
    candidates.push("usque".to_string());
    candidates.push("/app/usque".to_string());
    candidates.push("/usr/local/bin/usque".to_string());

    for candidate in &candidates {
        // 用 `--help` 而不是 `version` 做探测：version 子命令在缺配置时会以非 0 退出。
        match Command::new(candidate)
            .arg("--help")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) if status.success() => return Ok(candidate.clone()),
            _ => continue,
        }
    }

    Err(format!(
        "WARP 已启用但找不到可用的 usque（试过 {:?}）。\
         镜像自带 /app/usque；本地运行请设置 USQUE_BIN 或把 usque 放进 PATH",
        candidates
    ))
}

/// 匿名注册一个 WARP 账号并 enroll 设备密钥（不需要邮箱/密码，也不需要交互：
/// `-a` 直接接受 ToS）。先写临时文件，成功才落盘，避免半份配置把下次启动带沟里。
fn register(bin: &str, config_path: &Path) -> Result<(), String> {
    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {}", parent.display(), err))?;
        }
    }
    let tmp = config_path.with_extension("registering");
    let _ = fs::remove_file(&tmp);

    let name = env_non_empty("WARP_DEVICE_NAME").unwrap_or_else(|| DEFAULT_DEVICE_NAME.to_string());
    println!("[WARP] 未找到可用配置，正在用 usque 匿名注册 WARP 账号…");
    let output = Command::new(bin)
        .args([
            "register",
            "-c",
            &tmp.display().to_string(),
            "-a",
            "-n",
            &name,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("failed to run `{} register`: {}", bin, err))?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp);
        let detail = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Err(format!(
            "`{} register` 失败（{}）：{}",
            bin,
            output.status,
            tail(&detail, 400)
        ));
    }
    if !config_usable(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "`{} register` 报告成功但没有写出可用的配置（{}）",
            bin,
            tmp.display()
        ));
    }
    fs::rename(&tmp, config_path).map_err(|err| {
        format!(
            "failed to move {} -> {}: {}",
            tmp.display(),
            config_path.display(),
            err
        )
    })
}

fn tail(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    let chars = trimmed.chars().count();
    if chars <= max {
        return trimmed.to_string();
    }
    trimmed.chars().skip(chars - max).collect()
}

fn free_local_port() -> Result<u16, String> {
    if let Some(value) = env_non_empty("WARP_PORT") {
        if let Ok(port) = value.parse::<u16>() {
            if port > 0 {
                return Ok(port);
            }
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|err| format!("failed to pick a local port: {}", err))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("failed to read local port: {}", err))?;
    let port = port.port();
    drop(listener);
    Ok(port)
}

/// `l4-http-proxy`：HTTP CONNECT 代理，直连 HTTP/3 CONNECT 流，免掉完整 http-proxy 模式的
/// 用户态网络栈（我们只代理 TCP：Chrome 的 `--proxy-server` 本来就只走 CONNECT）。
fn spawn_proxy(bin: &str, config_path: &Path, port: u16) -> Result<Child, String> {
    let mut command = Command::new(bin);
    command.args([
        "l4-http-proxy",
        "-c",
        &config_path.display().to_string(),
        "-b",
        "127.0.0.1",
        "-p",
        &port.to_string(),
        // 连 MASQUE 端点用的 UDP 端口（见 connect_port）
        "-P",
        &connect_port().to_string(),
    ]);
    // 只连 IPv6 出口的 MASQUE 端点（默认走 IPv4）：双栈漂移时用来钉死线路。
    if env_flag("WARP_IPV6") {
        command.arg("-6");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|err| format!("failed to spawn usque: {}", err))
}

/// 连 Cloudflare MASQUE 端点用的 UDP 端口：`WARP_CONNECT_PORT`，默认 443（usque 的默认值）。
///
/// 有的网络只放行个别 UDP 端口。实测一例：UDP/443 和 2408 握手都超时
/// （usque 日志 `timeout: no recent network activity`，启动自检表现为本地端口起来了却取不到出口 IP），
/// 换成 4500 立刻就通。
fn connect_port() -> u16 {
    env_non_empty("WARP_CONNECT_PORT")
        .and_then(|value| parse_connect_port(&value))
        .unwrap_or(443)
}

fn parse_connect_port(raw: &str) -> Option<u16> {
    raw.trim().parse::<u16>().ok().filter(|port| *port > 0)
}

/// 等本地代理端口可连；子进程提前退出就立即报错（带上退出码）。
fn wait_ready(
    runtime: &Arc<Mutex<Option<Child>>>,
    port: u16,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let addr = format!("127.0.0.1:{}", port);
    loop {
        if let Ok(mut guard) = runtime.lock() {
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => return Err(format!("usque 启动后立即退出（{}）", status)),
                    Ok(None) => {}
                    Err(err) => return Err(format!("failed to poll usque: {}", err)),
                },
                None => return Err("usque 子进程未启动".to_string()),
            }
        }
        let socket = addr
            .parse()
            .map_err(|err| format!("bad local port: {}", err))?;
        if TcpStream::connect_timeout(&socket, Duration::from_millis(300)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("usque 本地代理端口 {} 在 {:?} 内没有就绪", port, timeout));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn start_watchdog(
    runtime: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    bin: String,
    config_path: PathBuf,
    port: u16,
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
                eprintln!("[WARP] usque 已退出（{}），正在重启…", status);
                let _ = child.wait();
                // 端口沿用上一次的（usque 无状态，重启后重新握手即可）。
                match spawn_proxy(&bin, &config_path, port) {
                    Ok(new_child) => {
                        *guard = Some(new_child);
                        eprintln!("[WARP] usque 已重启（127.0.0.1:{}）", port);
                    }
                    Err(err) => {
                        eprintln!("[WARP] usque 重启失败：{}", err);
                        *guard = None;
                        return;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("[WARP] 无法检查 usque 状态：{}", err),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_defaults_and_alias() {
        std::env::remove_var("WARP_CONFIG");
        std::env::remove_var("WARP_STATE");
        assert_eq!(config_path(), PathBuf::from("warp-config.json"));
        std::env::set_var("WARP_STATE", " /tmp/old.json ");
        assert_eq!(config_path(), PathBuf::from("/tmp/old.json"));
        std::env::remove_var("WARP_STATE");
    }

    #[test]
    fn config_usable_rejects_empty_and_garbage() {
        let dir = std::env::temp_dir().join("warp-config-test");
        let _ = fs::create_dir_all(&dir);
        let empty = dir.join("empty.json");
        fs::write(&empty, "  \n").unwrap();
        assert!(!config_usable(&empty));
        let garbage = dir.join("garbage.json");
        fs::write(&garbage, "{\"error\":\"rate limited\"}").unwrap();
        assert!(!config_usable(&garbage));
        let good = dir.join("good.json");
        fs::write(&good, "{\"private_key\":\"x\",\"access_token\":\"y\"}").unwrap();
        assert!(config_usable(&good));
        assert!(!config_usable(&dir.join("missing.json")));
    }

    #[test]
    fn tail_keeps_last_chars() {
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("abcdef", 3), "def");
    }

    #[test]
    fn connect_port_accepts_only_nonzero_u16() {
        assert_eq!(parse_connect_port("4500"), Some(4500));
        assert_eq!(parse_connect_port(" 2408 "), Some(2408));
        assert_eq!(parse_connect_port("0"), None);
        assert_eq!(parse_connect_port("70000"), None);
        assert_eq!(parse_connect_port("https"), None);
    }
}
