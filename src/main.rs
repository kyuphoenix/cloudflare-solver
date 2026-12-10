mod browser;
mod solver;
mod fingerprint;
mod server;
mod tasks;
mod proxy;
mod warp;
mod trace;
mod ws;
mod tui;

use std::env;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const TURNSTILE_UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// 总预算。打桩模式很快（命中即返回），但真页面模式要走完
/// 导航 → 提交表单 → 等挂件 → 多轮点击 → 等 CF 判定，实测一次干净通过需要 15~25s，
/// 29s 只剩 4s 余量，任一环节碰上网络抖动就直接超时。
/// TURNSTILE_PAGE_MODE=real 时把默认值放宽到 90s；显式设置 timeOut 仍然覆盖它。
fn default_timeout_ms() -> usize {
    let real = std::env::var("TURNSTILE_PAGE_MODE")
        .map(|value| value.eq_ignore_ascii_case("real"))
        .unwrap_or(false);
    if real { 90_000 } else { 29_000 }
}

fn main() {
    let port = env_usize("PORT", 3000) as u16;
    // 最大浏览器数：默认浏览器 1 个 + (MAX_BROWSERS-1) 个代理浏览器；
    // MAX_BROWSERS=1 = 没有默认浏览器，所有请求都走代理车道（按代理分组并行）。
    // 默认 2。兼容旧变量 BROWSERS 作为别名。
    let max_browsers = env_usize("MAX_BROWSERS", 0);
    let max_browsers = if max_browsers == 0 {
        env_usize("BROWSERS", 2)
    } else {
        max_browsers
    }
    .clamp(1, 16);
    // TABS = **每个浏览器进程**的最大同时求解任务数，默认 4；
    // 总并发上限 = MAX_BROWSERS * TABS（= /health 的 capacity）。
    let tabs = env_usize("TABS", 4).clamp(1, 50);
    let timeout = Duration::from_millis(env_usize("timeOut", default_timeout_ms()) as u64);
    let headless = should_run_headless();
    // 默认代理：DEFAULT_PROXY 非空时，无自带代理的请求走它（默认浏览器）
    let mut default_proxy = resolve_default_proxy();

    // WARP 出口：交给 usque（MASQUE over QUIC）转成本地 HTTP 代理，只接管「无自带代理」的请求。
    // 启用后 DEFAULT_PROXY 被忽略（WARP 优先）；自带代理的请求仍走代理浏览器，不受影响。
    let warp_exit = if warp::enabled() {
        if default_proxy.is_some() {
            println!("[WARP] 已启用 WARP 出口，DEFAULT_PROXY 被忽略");
        }
        match warp::WarpExit::start(Duration::from_secs(15)) {
            Ok(exit) => {
                println!("[WARP] 配置文件：{}", exit.config_path().display());
                default_proxy = Some(exit.proxy());
                Some(exit)
            }
            Err(err) => {
                eprintln!("[Fatal] WARP 出口启动失败：{}", err);
                eprintln!("[Fatal] 已启用 WARP 但无法建立出口，拒绝以错误出口继续运行");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    tui::banner(port, max_browsers, tabs);

    // empty fallback lets the service still boot if the fetch fails
    let turnstile_script = solver::fetch_turnstile_script().unwrap_or_else(|err| {
        eprintln!(
            "[Warning] Failed to dynamically fetch Turnstile script: {}. Falling back to empty script.",
            err
        );
        String::new()
    });
    let turnstile_script = Arc::<str>::from(turnstile_script.as_str());

    let service = match solver::SolverPool::new(
        timeout,
        max_browsers,
        tabs,
        headless,
        turnstile_script,
        default_proxy,
    ) {
        Ok(pool) => Arc::new(pool),
        Err(err) => {
            eprintln!("[Fatal] Failed to create SolverPool: {}", err);
            std::process::exit(1);
        }
    };

    // ctrl-c / sigterm -> set the flag so worker loops tear down cleanly
    if let Err(err) = shutdown::install() {
        eprintln!("[Warning] Failed to install shutdown handler: {}", err);
    }

    start_browser_prewarm(Arc::clone(&service));
    start_turnstile_updater(Arc::clone(&service));

    if let Err(err) = server::serve(port, Arc::clone(&service)) {
        panic!("HTTP server failed: {}", err);
    }

    service.shutdown();
    if let Some(exit) = warp_exit.as_ref() {
        exit.shutdown();
    }
}

// 从 DEFAULT_PROXY 环境变量解析默认代理（http/https/socks4/socks5）。
// 空值 = 不启用。解析失败打警告并忽略（不阻断启动）。
fn resolve_default_proxy() -> Option<crate::proxy::ProxyConfig> {
    let raw = env::var("DEFAULT_PROXY").ok()?;
    let spec = raw.trim();
    if spec.is_empty() {
        return None;
    }
    match crate::proxy::parse_proxy_string(spec) {
        Ok(config) => {
            println!("[System] 默认代理已启用：{}", config.chrome_proxy_server());
            Some(config)
        }
        Err(err) => {
            eprintln!("[Warning] DEFAULT_PROXY 解析失败，已忽略：{}", err);
            None
        }
    }
}

fn env_usize(name: &str, default_value: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default_value)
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

fn should_run_headless() -> bool {
    // 默认 **有头**。
    //
    // 实测（tools/test-sites/RESULTS-matrix.md）：同一批 sitekey、同一条出口 IP、
    // 轮转交错执行，headless 合计 0/15 拿到 token，headed 合计 15/15。
    // headless 下挂件会直接走到 render,error / render,before-interactive，
    // CF 不签 token —— 也就是说无头本身就是一个强自动化信号。
    //
    // 容器里没有显示器：镜像的 entrypoint 会在 HEADLESS=0 时自动起 Xvfb；
    // 确实想走无头的（比如省内存）显式设 HEADLESS=1 即可。
    match env::var("headless").ok().or_else(|| env::var("HEADLESS").ok()) {
        Some(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => false,
    }
}

fn start_browser_prewarm(service: Arc<solver::SolverPool>) {
    if !env_bool("PREWARM_BROWSER", true) {
        return;
    }

    thread::spawn(move || {
        if let Err(err) = service.prewarm(should_run_headless()) {
            eprintln!("[Warning] Browser prewarm failed: {}", err);
        }
    });
}

fn start_turnstile_updater(service: Arc<solver::SolverPool>) {
    thread::spawn(move || {
        while !shutdown::is_requested() {
            sleep_until_update_or_shutdown(TURNSTILE_UPDATE_INTERVAL);
            if shutdown::is_requested() {
                break;
            }

            match solver::fetch_turnstile_script() {
                Ok(script) => service.set_turnstile_script(Arc::<str>::from(script.as_str())),
                Err(err) => eprintln!("[Updater] Update failed: {}", err),
            }
        }
    });
}

// sleep in 1s chunks so a shutdown request doesn't wait out the full interval
fn sleep_until_update_or_shutdown(duration: Duration) {
    let mut slept = Duration::ZERO;
    while slept < duration && !shutdown::is_requested() {
        let remaining = duration.saturating_sub(slept);
        let step = remaining.min(Duration::from_secs(1));
        thread::sleep(step);
        slept += step;
    }
}

mod base64 {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        let mut i = 0;

        while i < input.len() {
            let b0 = input[i];
            let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
            let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };

            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0b0000_0011) << 4) | (b1 >> 4)) as usize] as char);

            if i + 1 < input.len() {
                out.push(TABLE[(((b1 & 0b0000_1111) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }

            if i + 2 < input.len() {
                out.push(TABLE[(b2 & 0b0011_1111) as usize] as char);
            } else {
                out.push('=');
            }

            i += 3;
        }

        out
    }
}

mod shutdown {
    use std::sync::atomic::{AtomicBool, Ordering};

    static SHUTDOWN: AtomicBool = AtomicBool::new(false);

    pub fn install() -> Result<(), String> {
        platform::install()
    }

    pub fn is_requested() -> bool {
        SHUTDOWN.load(Ordering::SeqCst)
    }

    fn request_shutdown() {
        SHUTDOWN.store(true, Ordering::SeqCst);
    }

    #[cfg(windows)]
    mod platform {
        use super::request_shutdown;

        const CTRL_C_EVENT: u32 = 0;
        const CTRL_BREAK_EVENT: u32 = 1;
        const CTRL_CLOSE_EVENT: u32 = 2;
        const CTRL_LOGOFF_EVENT: u32 = 5;
        const CTRL_SHUTDOWN_EVENT: u32 = 6;

        type HandlerRoutine = unsafe extern "system" fn(u32) -> i32;

        #[link(name = "Kernel32")]
        extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<HandlerRoutine>, add: i32) -> i32;
        }

        pub fn install() -> Result<(), String> {
            let ok = unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
            if ok == 0 {
                Err("SetConsoleCtrlHandler failed".to_string())
            } else {
                Ok(())
            }
        }

        unsafe extern "system" fn handler(ctrl_type: u32) -> i32 {
            match ctrl_type {
                // returning 1 = we handled it; otherwise the default handler kills us
                CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
                | CTRL_SHUTDOWN_EVENT => {
                    request_shutdown();
                    1
                }
                _ => 0,
            }
        }
    }

    // unix: catch sigint/sigterm via raw signal()
    #[cfg(unix)]
    mod platform {
        use super::request_shutdown;

        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;

        type SignalHandler = extern "C" fn(i32);

        extern "C" {
            fn signal(signum: i32, handler: SignalHandler) -> SignalHandler;
        }

        pub fn install() -> Result<(), String> {
            unsafe {
                signal(SIGINT, handler);
                signal(SIGTERM, handler);
            }
            Ok(())
        }

        extern "C" fn handler(_: i32) {
            request_shutdown();
        }
    }

    #[cfg(not(any(unix, windows)))]
    mod platform {
        pub fn install() -> Result<(), String> {
            Ok(())
        }
    }
}