use crate::base64;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme,
    StreamOwned,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxyConfig {
    pub fn chrome_proxy_server(&self) -> String {
        format!(
            "{}://{}:{}",
            self.scheme,
            display_host(&self.host),
            self.port
        )
    }

    // 什么时候需要本地桥？
    //   * socks：Chrome 的 --proxy-server 支持 socks，但不支持内联凭据；
    //   * 任何带 username 的代理：Chrome 不支持内联凭据（旧做法是 CDP Fetch 注入，
    //     但 Fetch 拦截会把整页 CF 挑战的 cross-origin iframe 一起拦死，见下）；
    //   * https:// 代理本身**不需要**桥：Chrome 原生支持 HTTPS 代理
    //     （--proxy-server=https://host:port），没有凭据就直接交给它。
    pub fn requires_bridge(&self) -> bool {
        self.username.is_some() || self.scheme.starts_with("socks")
    }

    /// 启动身份：用于「代理变了才重启」的变更检测。
    /// 只要 scheme/host/port/凭据有一项不同就算不同代理。
    pub fn identity(&self) -> String {
        format!(
            "{}://{}:{}|{}|{}",
            self.scheme,
            self.host,
            self.port,
            self.username.as_deref().unwrap_or(""),
            self.password.as_deref().unwrap_or("")
        )
    }
}

// 供 GET 查询参数（proxy=...）直接解析一个代理串
pub fn parse_proxy_string(spec: &str) -> Result<ProxyConfig, String> {
    parse_proxy_spec(spec)
}

fn parse_proxy_spec(spec: &str) -> Result<ProxyConfig, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("proxy cannot be empty".to_string());
    }

    let (scheme, rest) = match spec.find("://") {
        Some(index) => (&spec[..index], &spec[index + 3..]),
        None => ("http", spec),
    };

    let rest = rest
        .split_once('/')
        .map(|(authority, _)| authority)
        .unwrap_or(rest);

    let (credentials, authority) = match rest.rsplit_once('@') {
        Some((credentials, authority)) => (Some(credentials), authority),
        None => (None, rest),
    };

    let (host, port, inline_credentials) = parse_authority(authority)?;
    let mut config = parse_proxy_parts(scheme, &host, port)?;

    if let Some(credentials) = credentials.or(inline_credentials.as_deref()) {
        let (username, password) = split_credentials(credentials);
        config.username = Some(percent_decode(username));
        config.password = password.map(percent_decode);
    }

    Ok(config)
}

fn parse_proxy_parts(scheme: &str, host: &str, port: u16) -> Result<ProxyConfig, String> {
    let scheme = normalize_scheme(scheme)?;
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();

    if host.is_empty() {
        return Err("proxy host cannot be empty".to_string());
    }

    Ok(ProxyConfig {
        scheme,
        host,
        port,
        username: None,
        password: None,
    })
}

fn normalize_scheme(scheme: &str) -> Result<String, String> {
    match scheme.trim().to_ascii_lowercase().as_str() {
        "" | "http" => Ok("http".to_string()),
        "https" => Ok("https".to_string()),
        "socks" | "socks5" => Ok("socks5".to_string()),
        "socks4" => Ok("socks4".to_string()),
        other => Err(format!("unsupported proxy protocol '{}'", other)),
    }
}

fn parse_authority(authority: &str) -> Result<(String, u16, Option<String>), String> {
    if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| "invalid IPv6 proxy host".to_string())?;
        let host = authority[1..end].to_string();
        let rest = authority[end + 1..]
            .strip_prefix(':')
            .ok_or_else(|| "proxy URL must include a port after the IPv6 host".to_string())?;
        let port = parse_port(rest).ok_or_else(|| "proxy port is invalid".to_string())?;
        return Ok((host, port, None));
    }

    let parts = authority.split(':').collect::<Vec<_>>();
    if parts.len() >= 4 {
        let host = parts[0].to_string();
        let port = parse_port(parts[1]).ok_or_else(|| "proxy port is invalid".to_string())?;
        let credentials = parts[2..].join(":");
        return Ok((host, port, Some(credentials)));
    }

    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| "proxy URL must include host and port".to_string())?;
    let port = parse_port(port).ok_or_else(|| "proxy port is invalid".to_string())?;
    Ok((host.to_string(), port, None))
}

fn parse_port(value: &str) -> Option<u16> {
    let port = value.trim().parse::<u16>().ok()?;
    if port == 0 {
        None
    } else {
        Some(port)
    }
}

fn split_credentials(credentials: &str) -> (&str, Option<&str>) {
    match credentials.split_once(':') {
        Some((username, password)) => (username, Some(password)),
        None => (credentials, None),
    }
}

fn percent_decode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(hex) = u8::from_str_radix(&value[index + 1..index + 3], 16) {
                out.push(hex as char);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index] as char);
        index += 1;
    }

    out
}

fn display_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{}]", host)
    } else {
        host.to_string()
    }
}

// 桥的上游三态：Unset=还没设置（预热/空闲，拒接）；Direct=直连出去（不经代理）；
// Proxy=经指定上游代理。
#[derive(Clone)]
pub enum Upstream {
    Unset,
    Direct,
    Proxy(ProxyConfig),
}

// loopback proxy chrome connects to: speaks http-proxy to chrome and does the
// upstream hop (socks auth, proxy https, basic auth) chrome won't do itself
pub struct LocalProxyBridge {
    addr: SocketAddr,
    // 上游是**可热替换**的：浏览器常驻、--proxy-server 永远指向本桥地址，
    // 换上游（直连 / 某个代理）时只改这里，不用重启 Chrome。
    upstream: Arc<Mutex<Upstream>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LocalProxyBridge {
    pub fn start(upstream: ProxyConfig, timeout: Duration) -> Result<Self, String> {
        Self::launch(Upstream::Proxy(upstream), timeout)
    }

    /// 启动一个上游暂未设置（Unset）的桥：预热/空闲态拒接，等 set_upstream。
    pub fn start_unset(timeout: Duration) -> Result<Self, String> {
        Self::launch(Upstream::Unset, timeout)
    }

    fn launch(upstream: Upstream, timeout: Duration) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|err| format!("failed to bind local proxy bridge: {}", err))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| format!("failed to configure local proxy bridge: {}", err))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("failed to read local proxy bridge address: {}", err))?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = Arc::clone(&shutdown);
        let upstream = Arc::new(Mutex::new(upstream));
        let thread_upstream = Arc::clone(&upstream);

        let thread = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // 监听套接字是非阻塞的；在 Windows 上 accept 出来的连接会**继承**
                        // 非阻塞，于是第一次 read 直接返回 WSAEWOULDBLOCK(10035)，被当成
                        // 错误把连接掐掉，浏览器侧表现为 ERR_CONNECTION_RESET。
                        // 这里显式把每个客户端连接设回阻塞（读超时由 set_timeouts 负责）。
                        let _ = stream.set_nonblocking(false);
                        let shared = Arc::clone(&thread_upstream);
                        thread::spawn(move || {
                            // 每条连接在建立时读一次当前上游：所以换上游对已建立的隧道无影响。
                            let current = match shared.lock() {
                                Ok(guard) => guard.clone(),
                                Err(poisoned) => poisoned.into_inner().clone(),
                            };
                            if matches!(current, Upstream::Unset) {
                                // 上游还没设置（浏览器预热 / 空闲），直接拒绝，不阻塞
                                return;
                            }
                            if let Err(err) = handle_client(stream, current, timeout) {
                                eprintln!("[Proxy] {}", err);
                            }
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(err) => {
                        eprintln!("[Proxy] local bridge accept failed: {}", err);
                        break;
                    }
                }
            }
        });

        Ok(Self {
            addr,
            upstream,
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn chrome_proxy_server(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// 热替换上游（直连 / 代理）。对已建立的隧道无影响，只影响之后新建的连接。
    pub fn set_upstream(&self, upstream: Upstream) {
        match self.upstream.lock() {
            Ok(mut guard) => *guard = upstream,
            Err(poisoned) => *poisoned.into_inner() = upstream,
        }
    }
}

impl Drop for LocalProxyBridge {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // wake a blocked accept so it sees the flag and breaks
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 到上游代理的隧道句柄：明文 TCP 或 已握手完成的 TLS。
///
/// 为什么需要这一层：HTTPS(TLS) 代理要求先跟**代理本身**做 TLS 握手，再在
/// TLS 通道里发 `CONNECT`。裸 `TcpStream` 表达不了这个，所以统一成 `Conn`，
/// 桥的收发与探活都按 `Read + Write` 处理。
pub enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Conn {
    pub fn set_timeouts(&mut self, timeout: Duration) -> Result<(), String> {
        match self {
            Conn::Plain(stream) => set_timeouts(stream, timeout),
            // TLS 场景：超时必须在握手前设在裸 socket 上（见 wrap_tls），这里不重复设。
            Conn::Tls(stream) => set_timeouts(&mut stream.sock, timeout),
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.read(buf),
            Conn::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.write(buf),
            Conn::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(stream) => stream.flush(),
            Conn::Tls(stream) => stream.flush(),
        }
    }
}

fn tls_client_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    Arc::clone(CONFIG.get_or_init(|| {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // 显式指定 ring provider：不依赖全局默认 provider（未安装时 builder() 会 panic）
        #[allow(deprecated)] // 新版改名 ring::default_provider_v2 之类，这里刻意固定用 ring
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder =
            ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()
                .expect("ring provider supports default protocol versions");
        let config = if env_flag("PROXY_TLS_INSECURE") {
            // 脏代理常见自签/错位证书；显式开关才关校验，默认严格。
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerify))
                .with_no_client_auth()
        } else {
            builder
                .with_root_certificates(roots)
                .with_no_client_auth()
        };
        Arc::new(config)
    }))
}

fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

#[derive(Debug)]
struct NoVerify;

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

/// TLS 包装：超时先设在裸 socket 上，握手期间也生效。
fn wrap_tls(
    mut stream: TcpStream,
    host: &str,
    timeout: Duration,
) -> Result<StreamOwned<ClientConnection, TcpStream>, String> {
    set_timeouts(&mut stream, timeout)?;
    let server_name = match ServerName::try_from(host.to_string()) {
        Ok(name) => name,
        Err(_) => match host.parse::<std::net::IpAddr>() {
            Ok(ip) => ServerName::IpAddress(ip.into()),
            Err(_) => return Err(format!("invalid TLS proxy host '{}'", host)),
        },
    };
    let connection = ClientConnection::new(tls_client_config(), server_name)
        .map_err(|err| format!("failed to init TLS to proxy: {}", err))?;
    Ok(StreamOwned::new(connection, stream))
}

/// 连到上游代理本身（HTTP/HTTPS 都支持），HTTPS 会先做完 TLS 握手。
fn connect_plain_upstream(
    upstream: &ProxyConfig,
    timeout: Duration,
) -> Result<Conn, String> {
    let stream = TcpStream::connect((upstream.host.as_str(), upstream.port))
        .map_err(|err| format!("failed to connect upstream proxy: {}", err))?;
    if upstream.scheme == "https" {
        let tls = wrap_tls(stream, &upstream.host, timeout)?;
        Ok(Conn::Tls(Box::new(tls)))
    } else {
        let mut stream = stream;
        set_timeouts(&mut stream, timeout)?;
        Ok(Conn::Plain(stream))
    }
}

struct HttpHead {
    header: Vec<u8>,
    pending: Vec<u8>,
}

fn handle_client(
    mut client: TcpStream,
    upstream: Upstream,
    timeout: Duration,
) -> Result<(), String> {
    set_timeouts(&mut client, timeout)?;
    let head = read_http_head(&mut client)?;
    let header_text = String::from_utf8_lossy(&head.header);
    let request_line = header_text
        .lines()
        .next()
        .ok_or_else(|| "empty proxy request".to_string())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "proxy request missing method".to_string())?;
    let target = parts
        .next()
        .ok_or_else(|| "proxy request missing target".to_string())?;

    if method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(client, &upstream, target, &head.pending, timeout)
    } else {
        handle_http_request(client, &upstream, &header_text, &head.pending, timeout)
    }
}

// CONNECT: chrome does its own tls inside the tunnel, we never see it
fn handle_connect(
    mut client: TcpStream,
    upstream: &Upstream,
    target: &str,
    pending: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let (host, port) = parse_host_port_default(target, 443)?;
    if std::env::var("DEBUG").is_ok() && host.contains("cloudflare") {
        println!("[Proxy] CONNECT {}:{}", host, port);
    }
    let mut remote = match upstream {
        Upstream::Unset => return Err("upstream not set".to_string()),
        Upstream::Direct => {
            let mut stream = TcpStream::connect((host.as_str(), port))
                .map_err(|err| format!("failed to connect origin: {}", err))?;
            set_timeouts(&mut stream, timeout)?;
            Conn::Plain(stream)
        }
        Upstream::Proxy(cfg) => connect_to_target(cfg, &host, port, timeout)?,
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .map_err(|err| format!("failed to confirm CONNECT: {}", err))?;
    if !pending.is_empty() {
        remote
            .write_all(pending)
            .map_err(|err| format!("failed to forward buffered CONNECT bytes: {}", err))?;
    }
    tunnel(client, remote)
}

fn handle_http_request(
    client: TcpStream,
    upstream: &Upstream,
    header_text: &str,
    pending: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let (host, port, path) = target_from_request(header_text)?;
    let mut remote = match upstream {
        Upstream::Proxy(cfg) if cfg.scheme == "http" || cfg.scheme == "https" => {
            let mut conn = connect_plain_upstream(cfg, timeout)?;
            let header = rewrite_header_for_upstream_proxy(header_text, cfg)?;
            conn.write_all(header.as_bytes())
                .map_err(|err| format!("failed to write upstream proxy request: {}", err))?;
            conn
        }
        Upstream::Proxy(cfg) => {
            // socks: 连到 origin，改写成 origin-form
            let mut conn = connect_to_target(cfg, &host, port, timeout)?;
            let header = rewrite_header_for_origin(header_text, &path)?;
            conn.write_all(header.as_bytes())
                .map_err(|err| format!("failed to write proxied request: {}", err))?;
            conn
        }
        Upstream::Direct => {
            let mut stream = TcpStream::connect((host.as_str(), port))
                .map_err(|err| format!("failed to connect origin: {}", err))?;
            set_timeouts(&mut stream, timeout)?;
            let header = rewrite_header_for_origin(header_text, &path)?;
            stream
                .write_all(header.as_bytes())
                .map_err(|err| format!("failed to write proxied request: {}", err))?;
            Conn::Plain(stream)
        }
        Upstream::Unset => return Err("upstream not set".to_string()),
    };

    if !pending.is_empty() {
        remote
            .write_all(pending)
            .map_err(|err| format!("failed to forward buffered request bytes: {}", err))?;
    }
    tunnel(client, remote)
}

fn connect_to_target(
    upstream: &ProxyConfig,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Conn, String> {
    match upstream.scheme.as_str() {
        "http" | "https" => connect_via_http_proxy(upstream, host, port, timeout),
        "socks5" => connect_via_socks5(upstream, host, port, timeout),
        "socks4" => connect_via_socks4(upstream, host, port, timeout),
        other => Err(format!("unsupported proxy protocol '{}'", other)),
    }
}

// 代理探活结果
pub struct ProbeOutcome {
    pub ok: bool,
    pub exit_ip: Option<String>,
    pub detail: String,
}

/// 通过上游代理建立一次**独立短连接**探活（不经过浏览器、不占浏览器名额）。
///
/// 优先走明文 HTTP 到 api.ipify.org:80（既验证能连上，又能拿到出口 IP）；
/// 若该路径不行（部分代理不允许 CONNECT:80），退而只验一条到 CF 的 443 隧道。
/// 只用于“排除死代理”，不能保证“能过 CF”。
pub fn probe_proxy(proxy: &ProxyConfig, timeout: Duration) -> ProbeOutcome {
    // 1) 明文 HTTP GET，拿出口 IP
    if let Ok(mut stream) = connect_to_target(proxy, "api.ipify.org", 80, timeout) {
        let _ = stream.set_timeouts(timeout);
        let req = "GET / HTTP/1.1\r\nHost: api.ipify.org\r\nConnection: close\r\nUser-Agent: probe\r\n\r\n";
        if stream.write_all(req.as_bytes()).is_ok() {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > 8192 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&buf);
            let status_ok = text
                .lines()
                .next()
                .map(|line| line.contains(" 200"))
                .unwrap_or(false);
            if status_ok {
                let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
                let exit_ip = body
                    .lines()
                    .next()
                    .map(|line| line.trim().to_string())
                    .filter(|line| {
                        !line.is_empty()
                            && line
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_digit())
                                .unwrap_or(false)
                    });
                return ProbeOutcome {
                    ok: true,
                    exit_ip,
                    detail: "ok".to_string(),
                };
            }
        }
    }

    // 2) 退而只验一条到 Cloudflare 的 443 隧道（只建隧道，不发 TLS）
    match connect_to_target(proxy, "www.cloudflare.com", 443, timeout) {
        Ok(_stream) => ProbeOutcome {
            ok: true,
            exit_ip: None,
            detail: "tunnel ok".to_string(),
        },
        Err(err) => ProbeOutcome {
            ok: false,
            exit_ip: None,
            detail: err,
        },
    }
}

/// 严格探活：必须真的从隧道里**取到出口 IP** 才算通。
///
/// 为什么不能用 `probe_proxy`：它的兜底分支只验证「CONNECT 隧道建立」，
/// 而**死隧道**（WireGuard 握手没人应答）同样能秒回 `200 Connection established`，
/// 于是把坏出口判成好的。WARP 复用账号时实测踩过这个坑：判活通过，之后整个
/// 容器生命周期内所有请求都超时。
pub fn probe_proxy_strict(proxy: &ProxyConfig, timeout: Duration) -> ProbeOutcome {
    // 全部走明文 HTTP，不需要 TLS/依赖；任何一个端点取到 IP 就说明隧道真能过流量。
    const ENDPOINTS: [(&str, &str); 3] = [
        ("api.ipify.org", "/"),
        ("icanhazip.com", "/"),
        ("ifconfig.me", "/ip"),
    ];
    let mut detail = String::from("no endpoint answered");
    for (host, path) in ENDPOINTS {
        match fetch_plain_exit_ip(proxy, host, path, timeout) {
            Ok(ip) => {
                return ProbeOutcome {
                    ok: true,
                    exit_ip: Some(ip),
                    detail: format!("{} ok", host),
                }
            }
            Err(err) => detail = format!("{}: {}", host, err),
        }
    }
    ProbeOutcome {
        ok: false,
        exit_ip: None,
        detail,
    }
}

/// 过隧道发一条明文 HTTP GET，要求 200 且正文首行是 IP。
fn fetch_plain_exit_ip(
    proxy: &ProxyConfig,
    host: &str,
    path: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut stream = connect_to_target(proxy, host, 80, timeout)?;
    stream.set_timeouts(timeout)?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: probe\r\n\r\n",
        path, host
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("write failed: {}", err))?;

    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > 8192 {
                    break;
                }
            }
            Err(err) => {
                if buf.is_empty() {
                    return Err(format!("read failed: {}", err));
                }
                break;
            }
        }
    }

    let text = String::from_utf8_lossy(&buf);
    let status_ok = text
        .lines()
        .next()
        .map(|line| line.contains(" 200"))
        .unwrap_or(false);
    if !status_ok {
        return Err("non-200 response".to_string());
    }
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let ip = body
        .lines()
        .next()
        .map(|line| line.trim().to_string())
        .filter(|line| {
            !line.is_empty()
                && line
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
        })
        .ok_or_else(|| "no ip in body".to_string())?;
    Ok(ip)
}

fn connect_via_http_proxy(
    upstream: &ProxyConfig,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Conn, String> {
    // https 上游：先跟代理做 TLS 握手，再在 TLS 里发 CONNECT
    let mut stream = connect_plain_upstream(upstream, timeout)?;

    let mut request = format!(
        "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nProxy-Connection: keep-alive\r\n",
        display_host(host),
        port,
        display_host(host),
        port
    );
    if let Some(header) = proxy_authorization(upstream) {
        request.push_str(&header);
    }
    request.push_str("\r\n");

    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("failed to write upstream CONNECT: {}", err))?;

    let head = read_http_head(&mut stream)?;
    let status = String::from_utf8_lossy(&head.header)
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| "upstream proxy returned an invalid CONNECT response".to_string())?;

    if !(200..300).contains(&status) {
        return Err(format!(
            "upstream proxy CONNECT {}:{} failed with HTTP {}",
            display_host(host),
            port,
            status
        ));
    }

    Ok(stream)
}

// chrome can't do socks5-with-auth, so we speak the handshake by hand here
fn connect_via_socks5(
    upstream: &ProxyConfig,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Conn, String> {
    let mut stream = TcpStream::connect((upstream.host.as_str(), upstream.port))
        .map_err(|err| format!("failed to connect SOCKS5 proxy: {}", err))?;
    set_timeouts(&mut stream, timeout)?;

    if upstream.username.is_some() || upstream.password.is_some() {
        stream
            .write_all(&[0x05, 0x02, 0x00, 0x02])
            .map_err(|err| format!("failed to write SOCKS5 greeting: {}", err))?;
    } else {
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .map_err(|err| format!("failed to write SOCKS5 greeting: {}", err))?;
    }

    let mut greeting = [0u8; 2];
    stream
        .read_exact(&mut greeting)
        .map_err(|err| format!("failed to read SOCKS5 greeting: {}", err))?;
    if greeting[0] != 0x05 {
        return Err("SOCKS5 proxy returned an invalid version".to_string());
    }
    match greeting[1] {
        0x00 => {}
        0x02 => authenticate_socks5(&mut stream, upstream)?,
        0xff => return Err("SOCKS5 proxy rejected all auth methods".to_string()),
        method => {
            return Err(format!(
                "SOCKS5 proxy selected unsupported auth method {}",
                method
            ))
        }
    }

    let mut request = vec![0x05, 0x01, 0x00];
    append_socks_address(&mut request, host)?;
    request.extend_from_slice(&port.to_be_bytes());
    stream
        .write_all(&request)
        .map_err(|err| format!("failed to write SOCKS5 connect request: {}", err))?;

    let mut response = [0u8; 4];
    stream
        .read_exact(&mut response)
        .map_err(|err| format!("failed to read SOCKS5 connect response: {}", err))?;
    if response[0] != 0x05 {
        return Err("SOCKS5 proxy returned an invalid connect version".to_string());
    }
    if response[1] != 0x00 {
        return Err(format!("SOCKS5 connect failed with status {}", response[1]));
    }
    read_socks_bound_address(&mut stream, response[3])?;

    Ok(Conn::Plain(stream))
}

// user/password sub-negotiation, RFC 1929
fn authenticate_socks5(stream: &mut TcpStream, upstream: &ProxyConfig) -> Result<(), String> {
    let username = upstream.username.as_deref().unwrap_or("");
    let password = upstream.password.as_deref().unwrap_or("");
    if username.len() > u8::MAX as usize || password.len() > u8::MAX as usize {
        return Err("SOCKS5 username/password must be 255 bytes or fewer".to_string());
    }

    let mut auth = vec![0x01, username.len() as u8];
    auth.extend_from_slice(username.as_bytes());
    auth.push(password.len() as u8);
    auth.extend_from_slice(password.as_bytes());
    stream
        .write_all(&auth)
        .map_err(|err| format!("failed to write SOCKS5 credentials: {}", err))?;

    let mut response = [0u8; 2];
    stream
        .read_exact(&mut response)
        .map_err(|err| format!("failed to read SOCKS5 auth response: {}", err))?;
    if response != [0x01, 0x00] {
        return Err("SOCKS5 authentication failed".to_string());
    }

    Ok(())
}

fn append_socks_address(out: &mut Vec<u8>, host: &str) -> Result<(), String> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        out.push(0x01);
        out.extend_from_slice(&ip.octets());
    } else if let Ok(ip) = host.parse::<Ipv6Addr>() {
        out.push(0x04);
        out.extend_from_slice(&ip.octets());
    } else {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.len() > u8::MAX as usize {
            return Err("SOCKS5 destination host is too long".to_string());
        }
        out.push(0x03);
        out.push(host.len() as u8);
        out.extend_from_slice(host.as_bytes());
    }
    Ok(())
}

fn read_socks_bound_address(stream: &mut TcpStream, address_type: u8) -> Result<(), String> {
    let length = match address_type {
        0x01 => 4,
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .map_err(|err| format!("failed to read SOCKS5 bound domain length: {}", err))?;
            len[0] as usize
        }
        0x04 => 16,
        other => return Err(format!("SOCKS5 returned unknown address type {}", other)),
    };
    let mut skip = vec![0u8; length + 2];
    stream
        .read_exact(&mut skip)
        .map_err(|err| format!("failed to read SOCKS5 bound address: {}", err))
}

// socks4/socks4a: literal ipv4 sent normally, else the 4a trick (0.0.0.1 +
// trailing hostname) for the proxy to resolve. username only, no password.
fn connect_via_socks4(
    upstream: &ProxyConfig,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Conn, String> {
    let mut stream = TcpStream::connect((upstream.host.as_str(), upstream.port))
        .map_err(|err| format!("failed to connect SOCKS4 proxy: {}", err))?;
    set_timeouts(&mut stream, timeout)?;

    let ip = host.parse::<Ipv4Addr>().ok();
    let mut request = vec![0x04, 0x01];
    request.extend_from_slice(&port.to_be_bytes());
    request.extend_from_slice(&ip.unwrap_or(Ipv4Addr::new(0, 0, 0, 1)).octets());
    if let Some(username) = upstream.username.as_deref() {
        request.extend_from_slice(username.as_bytes());
    }
    request.push(0x00);
    if ip.is_none() {
        request.extend_from_slice(host.as_bytes());
        request.push(0x00);
    }

    stream
        .write_all(&request)
        .map_err(|err| format!("failed to write SOCKS4 connect request: {}", err))?;
    let mut response = [0u8; 8];
    stream
        .read_exact(&mut response)
        .map_err(|err| format!("failed to read SOCKS4 connect response: {}", err))?;
    if response[1] != 0x5a {
        return Err(format!("SOCKS4 connect failed with status {}", response[1]));
    }

    Ok(Conn::Plain(stream))
}

fn read_http_head<S: Read>(stream: &mut S) -> Result<HttpHead, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("failed to read proxy request: {}", err))?;
        if read == 0 {
            return Err("proxy connection closed before headers".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);

        if let Some(index) = find_bytes(&buffer, b"\r\n\r\n") {
            let header_end = index + 4;
            return Ok(HttpHead {
                header: buffer[..header_end].to_vec(),
                pending: buffer[header_end..].to_vec(),
            });
        }

        if buffer.len() > 1024 * 1024 {
            return Err("proxy request headers too large".to_string());
        }
    }
}

fn rewrite_header_for_upstream_proxy(
    header_text: &str,
    upstream: &ProxyConfig,
) -> Result<String, String> {
    let mut out = String::new();
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "proxy request missing request line".to_string())?;
    out.push_str(request_line);
    out.push_str("\r\n");

    for line in lines {
        if line.is_empty() {
            break;
        }
        if is_proxy_control_header(line) {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }

    if let Some(header) = proxy_authorization(upstream) {
        out.push_str(&header);
    }
    out.push_str("\r\n");
    Ok(out)
}

fn rewrite_header_for_origin(header_text: &str, path: &str) -> Result<String, String> {
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "proxy request missing request line".to_string())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "proxy request missing method".to_string())?;
    let _target = parts
        .next()
        .ok_or_else(|| "proxy request missing target".to_string())?;
    let version = parts
        .next()
        .ok_or_else(|| "proxy request missing HTTP version".to_string())?;

    let mut out = format!("{} {} {}\r\n", method, path, version);
    for line in lines {
        if line.is_empty() {
            break;
        }
        if is_proxy_control_header(line) {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Ok(out)
}

fn is_proxy_control_header(line: &str) -> bool {
    let name = line.split_once(':').map(|(name, _)| name.trim());
    matches!(
        name,
        Some(name)
            if name.eq_ignore_ascii_case("proxy-authorization")
                || name.eq_ignore_ascii_case("proxy-connection")
    )
}

fn proxy_authorization(upstream: &ProxyConfig) -> Option<String> {
    let username = upstream.username.as_deref()?;
    let password = upstream.password.as_deref().unwrap_or("");
    let encoded = base64::encode(format!("{}:{}", username, password).as_bytes());
    Some(format!("Proxy-Authorization: Basic {}\r\n", encoded))
}

fn target_from_request(header_text: &str) -> Result<(String, u16, String), String> {
    let request_line = header_text
        .lines()
        .next()
        .ok_or_else(|| "proxy request missing request line".to_string())?;
    let target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "proxy request missing target".to_string())?;

    if let Some(target) = parse_absolute_url(target)? {
        return Ok(target);
    }

    let host = header_value(header_text, "host")
        .ok_or_else(|| "proxy HTTP request missing Host header".to_string())?;
    let (host, port) = parse_host_port_default(&host, 80)?;
    Ok((host, port, target.to_string()))
}

fn parse_absolute_url(target: &str) -> Result<Option<(String, u16, String)>, String> {
    let Some(index) = target.find("://") else {
        return Ok(None);
    };
    let scheme = target[..index].to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return Ok(None),
    };
    let rest = &target[index + 3..];
    let path_start = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..path_start];
    let path = if path_start < rest.len() {
        &rest[path_start..]
    } else {
        "/"
    };
    let (host, port) = parse_host_port_default(authority, default_port)?;
    Ok(Some((host, port, path.to_string())))
}

fn header_value(header_text: &str, expected_name: &str) -> Option<String> {
    for line in header_text.lines().skip(1) {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case(expected_name) {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn parse_host_port_default(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| "invalid IPv6 authority".to_string())?;
        let host = authority[1..end].to_string();
        let port = authority[end + 1..]
            .strip_prefix(':')
            .and_then(parse_port)
            .unwrap_or(default_port);
        return Ok((host, port));
    }

    match authority.rsplit_once(':') {
        Some((host, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            let port = parse_port(port).ok_or_else(|| "invalid authority port".to_string())?;
            Ok((host.to_string(), port))
        }
        _ => Ok((authority.to_string(), default_port)),
    }
}

fn set_timeouts(stream: &mut TcpStream, timeout: Duration) -> Result<(), String> {
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("failed to set proxy read timeout: {}", err))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("failed to set proxy write timeout: {}", err))
}

fn tunnel(client: TcpStream, remote: Conn) -> Result<(), String> {
    match remote {
        Conn::Plain(remote) => tunnel_plain(client, remote),
        Conn::Tls(stream) => {
            let StreamOwned { conn, sock } = *stream;
            tunnel_tls(client, sock, conn)
        }
    }
}

// 明文上游：两线程对拷（原有实现）
fn tunnel_plain(client: TcpStream, remote: TcpStream) -> Result<(), String> {
    let mut client_read = client
        .try_clone()
        .map_err(|err| format!("failed to clone client stream: {}", err))?;
    let mut client_write = client;
    let mut remote_read = remote
        .try_clone()
        .map_err(|err| format!("failed to clone remote stream: {}", err))?;
    let mut remote_write = remote;

    let client_to_remote = thread::spawn(move || {
        let _ = std::io::copy(&mut client_read, &mut remote_write);
        let _ = remote_write.shutdown(Shutdown::Write);
    });

    let _ = std::io::copy(&mut remote_read, &mut client_write);
    let _ = client_write.shutdown(Shutdown::Write);
    let _ = client_to_remote.join();
    Ok(())
}

// TLS 上游：rustls 的连接对象不能拆成两半，所以用一个线程做「非阻塞轮询 + 双向缓冲」。
// 每轮把 socket→TLS、客户端→TLS、TLS→socket、TLS→客户端 四件事各推一次；
// 一点进展都没有才 sleep 1ms（空闲开销可忽略，也不会出现半双工死锁）。
fn tunnel_tls(
    mut client: TcpStream,
    mut sock: TcpStream,
    mut conn: ClientConnection,
) -> Result<(), String> {
    let _ = client.set_nonblocking(true);
    let _ = sock.set_nonblocking(true);

    let mut buf = [0u8; 32 * 1024];
    let mut to_upstream: Vec<u8> = Vec::new();
    let mut to_client: Vec<u8> = Vec::new();
    let mut client_eof = false;
    let mut sock_eof = false;
    let mut close_sent = false;

    loop {
        let mut progress = false;

        // 1) socket → TLS 记录层
        if !sock_eof {
            match conn.read_tls(&mut sock) {
                Ok(0) => {
                    sock_eof = true;
                    progress = true;
                }
                Ok(_) => {
                    progress = true;
                    if conn.process_new_packets().is_err() {
                        sock_eof = true;
                    }
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => sock_eof = true,
            }
        }

        // 2) TLS 明文 → 待发给浏览器
        loop {
            match conn.reader().read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    to_client.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    sock_eof = true;
                    break;
                }
            }
        }

        // 3) 浏览器 → 待加密
        if !client_eof && to_upstream.len() < 4 * 1024 * 1024 {
            match client.read(&mut buf) {
                Ok(0) => {
                    client_eof = true;
                    progress = true;
                }
                Ok(n) => {
                    to_upstream.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    client_eof = true;
                    progress = true;
                }
            }
        }

        // 4) 待加密明文 → TLS 记录层
        if !to_upstream.is_empty() {
            match conn.writer().write(&to_upstream) {
                Ok(0) => {}
                Ok(n) => {
                    to_upstream.drain(..n);
                    progress = true;
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(format!("failed to write to TLS proxy: {}", err)),
            }
        }

        // 5) TLS 记录层 → socket
        while conn.wants_write() {
            match conn.write_tls(&mut sock) {
                Ok(_) => progress = true,
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => return Err(format!("failed to flush TLS to proxy: {}", err)),
            }
        }

        // 6) 待发给浏览器的明文 → 浏览器
        if !to_client.is_empty() {
            match client.write(&to_client) {
                Ok(0) => {}
                Ok(n) => {
                    to_client.drain(..n);
                    progress = true;
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return Ok(()),
            }
        }

        // 收尾：浏览器不给数据了就把 TLS 的 close_notify 发出去；
        // 上游也给完了就关闭浏览器侧的写端。
        if (client_eof || sock_eof) && !close_sent && to_upstream.is_empty() {
            conn.send_close_notify();
            while conn.wants_write() {
                match conn.write_tls(&mut sock) {
                    Ok(_) => {}
                    Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            close_sent = true;
        }
        if sock_eof && to_client.is_empty() {
            let _ = client.shutdown(Shutdown::Write);
        }
        if sock_eof && client_eof && to_client.is_empty() && to_upstream.is_empty() {
            return Ok(());
        }

        if !progress {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
