use crate::solver::{SolveJob, SolveOutcome, SolverPool};
use crate::tasks::{TaskStore, TaskView};
use std::env;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    body: String,
}

// request line + headers, parsed before the body is touched so the auth gate can
// reject a request without pulling its (up to 10 MB) body into memory
struct HttpHead {
    method: String,
    path: String,
    // raw query string after '?', without the leading '?' (empty when absent)
    query: String,
    headers: Vec<(String, String)>,
    content_length: usize,
    // whatever was already read past the blank line after the headers
    buffered: Vec<u8>,
}

const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

struct HttpResponse {
    status: u16,
    content_type: &'static str,
    body: String,
    // headers we add ourselves; values are literals, never user input
    extra_headers: Vec<(&'static str, String)>,
}

pub fn serve(port: u16, service: Arc<SolverPool>) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .map_err(|err| format!("failed to bind HTTP server on port {}: {}", port, err))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("failed to configure HTTP listener: {}", err))?;

    let keys = Arc::new(ApiKeys::from_env());
    let tasks = Arc::new(TaskStore::new());
    if keys.enabled() {
        println!(
            "[System] API key auth enabled ({} accepted key(s))",
            keys.keys.len()
        );
    } else {
        eprintln!(
            "[Warning] API_KEY is not set - anyone who can reach port {} can submit solves",
            port
        );
    }

    if env::var("DEBUG").is_ok() {
        println!("[System] Cloudflare service running on port {}", port);
    }

    // nonblocking accept so we notice a shutdown request instead of parking
    while !crate::shutdown::is_requested() {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(err) = stream.set_nonblocking(false) {
                    eprintln!("[HTTP] failed to set blocking mode: {}", err);
                    continue;
                }
                let service = Arc::clone(&service);
                let keys = Arc::clone(&keys);
                let tasks = Arc::clone(&tasks);
                thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, service, keys, tasks) {
                        eprintln!("[HTTP] {}", err);
                    }
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => eprintln!("[HTTP] connection failed: {}", err),
        }
    }

    if env::var("DEBUG").is_ok() {
        println!("[System] Shutting down Cloudflare service");
    }
    Ok(())
}

impl HttpHead {
    fn read_from(stream: &mut TcpStream, timeout: Duration) -> Result<Self, String> {
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|err| format!("failed to set read timeout: {}", err))?;

        let mut buffer = Vec::with_capacity(2048);
        let mut chunk = [0u8; 4096];
        let header_end;

        loop {
            let read = stream
                .read(&mut chunk)
                .map_err(|err| format!("failed to read request: {}", err))?;
            if read == 0 {
                return Err("connection closed before headers".to_string());
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(index) = find_bytes(&buffer, b"\r\n\r\n") {
                header_end = index + 4;
                break;
            }
            if buffer.len() > 1024 * 1024 {
                return Err("request headers too large".to_string());
            }
        }

        let header_text = std::str::from_utf8(&buffer[..header_end])
            .map_err(|_| "request headers not utf-8".to_string())?;
        let mut lines = header_text.split("\r\n");
        let request_line = lines
            .next()
            .ok_or_else(|| "missing request line".to_string())?;
        let mut parts = request_line.split_whitespace();
        let method = parts
            .next()
            .ok_or_else(|| "missing HTTP method".to_string())?
            .to_string();
        let target = parts
            .next()
            .ok_or_else(|| "missing HTTP target".to_string())?;
        // split path and query; we route on path but keep the query for GET params
        let (path, query) = match target.split_once('?') {
            Some((path, query)) => (path.to_string(), query.to_string()),
            None => (target.to_string(), String::new()),
        };

        let mut content_length = 0usize;
        let mut headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let value = value.trim().to_string();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse::<usize>().unwrap_or(0);
            }
            headers.push((name.to_string(), value));
        }

        // stop after the head: the caller decides whether the body is worth reading
        Ok(Self {
            method,
            path,
            query,
            headers,
            content_length,
            buffered: buffer[header_end..].to_vec(),
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    // first value of a query-string parameter (percent-decoded), if present
    fn query_param(&self, name: &str) -> Option<String> {
        query_param(&self.query, name)
    }

    // drains whatever is left of the declared body and turns the head into a full
    // request. the read timeout set in read_from still applies to the socket.
    fn into_request(mut self, stream: &mut TcpStream) -> Result<HttpRequest, String> {
        let mut chunk = [0u8; 4096];
        while self.buffered.len() < self.content_length {
            let read = stream
                .read(&mut chunk)
                .map_err(|err| format!("failed to read request body: {}", err))?;
            if read == 0 {
                break;
            }
            self.buffered.extend_from_slice(&chunk[..read]);
            if self.buffered.len() > MAX_BODY_BYTES {
                return Err("request body too large".to_string());
            }
        }

        // clamp in case the client over-sent past the declared length
        let body_end = self.buffered.len().min(self.content_length);
        let body = String::from_utf8(self.buffered[..body_end].to_vec())
            .map_err(|_| "request body not utf-8".to_string())?;

        Ok(HttpRequest {
            method: self.method,
            path: self.path,
            query: self.query,
            body,
        })
    }
}

// API_KEY gate. unset/empty key list keeps the old wide-open behaviour, and a
// comma separated value ("new,old") accepts either key so it can be rotated
// without a restart.
struct ApiKeys {
    keys: Vec<String>,
}

impl ApiKeys {
    fn from_env() -> Self {
        let keys = env::var("API_KEY")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|key| key.trim().to_string())
                    .filter(|key| !key.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Self { keys }
    }

    fn enabled(&self) -> bool {
        !self.keys.is_empty()
    }

    fn allows(&self, request: &HttpHead) -> bool {
        let Some(presented) = presented_key(request) else {
            return false;
        };
        self.keys
            .iter()
            .any(|key| constant_time_eq(key.as_bytes(), presented.as_bytes()))
    }
}

// three accepted forms, in priority order:
//   X-API-Key: <key>
//   Authorization: Bearer <key>   (scheme case-insensitive, key is not)
//   ?api_key=<key>                (query string, for clients that can't set headers)
fn presented_key(request: &HttpHead) -> Option<String> {
    if let Some(value) = request.header("x-api-key") {
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }

    if let Some(value) = request.header("authorization") {
        if let Some((scheme, rest)) = value.trim().split_once(char::is_whitespace) {
            if scheme.eq_ignore_ascii_case("bearer") {
                let rest = rest.trim();
                if !rest.is_empty() {
                    return Some(rest.to_string());
                }
            }
        }
    }

    if let Some(value) = request.query_param("api_key") {
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }

    None
}

// parse "a=1&b=2" and return the first value for `name`, percent-decoded
// ('+' as space, %XX as byte). returns None when the key is absent.
fn query_param(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        if percent_decode(key) == name {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hi = (bytes[index + 1] as char).to_digit(16);
                let lo = (bytes[index + 2] as char).to_digit(16);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        out.push((hi * 16 + lo) as u8);
                        index += 3;
                    }
                    _ => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// compares the whole string even after a mismatch so a wrong key can't be
// recovered byte by byte from response timing
fn constant_time_eq(expected: &[u8], presented: &[u8]) -> bool {
    if expected.len() != presented.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(presented) {
        diff |= left ^ right;
    }
    diff == 0
}

impl HttpResponse {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: body.to_string(),
            extra_headers: Vec::new(),
        }
    }

    fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.extra_headers.push((name, value.into()));
        self
    }

    fn write_to(&self, stream: &mut TcpStream) -> Result<(), String> {
        let reason = reason_phrase(self.status);
        // strip crlf: an env-supplied header value can't smuggle in extra headers
        let dyno = sanitize_header_value(&env::var("DYNO").unwrap_or_else(|_| "local".to_string()));
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nX-Dyno: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            reason,
            self.content_type,
            dyno,
            self.body.len()
        );
        for (name, value) in &self.extra_headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(&sanitize_header_value(value));
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        head.push_str(&self.body);
        stream
            .write_all(head.as_bytes())
            .map_err(|err| format!("failed to write response: {}", err))
    }
}

fn handle_connection(
    mut stream: TcpStream,
    service: Arc<SolverPool>,
    keys: Arc<ApiKeys>,
    tasks: Arc<TaskStore>,
) -> Result<(), String> {
    // headers first: an unauthenticated caller never gets its body buffered
    let head = HttpHead::read_from(&mut stream, service.timeout())?;
    // 任务归属：用 presented key 做隔离；未启用鉴权时为空串（公共池）
    let owner = presented_key(&head).unwrap_or_default();
    let response = match authorize(&head, &keys) {
        Some(rejection) => rejection,
        None => {
            let request = head.into_request(&mut stream)?;
            route(request, &service, &tasks, &owner)
        }
    };
    response.write_to(&mut stream)
}

// /health stays open so container healthchecks and load balancers keep working
// without being handed a credential
fn authorize(head: &HttpHead, keys: &ApiKeys) -> Option<HttpResponse> {
    if !keys.enabled() || head.path == "/health" || keys.allows(head) {
        return None;
    }
    if env::var("DEBUG").is_ok() {
        eprintln!(
            "[HTTP] rejected unauthenticated {} {}",
            head.method, head.path
        );
    }
    Some(
        error_response(401, "ERROR_KEY_DOES_NOT_EXIST", "Unauthorized")
            .with_header("WWW-Authenticate", "Bearer realm=\"turnstile-solver\""),
    )
}

fn health(service: &SolverPool) -> HttpResponse {
    let (capacity, available, active) = service.capacity_snapshot();
    HttpResponse::json(
        200,
        &json::object(&[
            ("status", json::string("ok")),
            (
                "dyno",
                json::string(&env::var("DYNO").unwrap_or_else(|_| "local".to_string())),
            ),
            ("capacity", capacity.to_string()),
            ("available", available.to_string()),
            ("active", active.to_string()),
        ]),
    )
}

// 求解端点的路径 → (求解模式, 路径自带的 key 版本)。
// reCAPTCHA 有两个入口，key 版本由路径决定：/recaptcha_v3 是经典版，/recaptcha_enterprise_v3 是 Enterprise。
fn solve_target(path: &str) -> Option<(&'static str, Option<&'static str>)> {
    match path {
        "/turnstile" => Some(("turnstile", None)),
        "/cf_clearance" => Some(("iuam", None)),
        "/recaptcha_v3" => Some(("recaptcha", Some("classic"))),
        "/recaptcha_enterprise_v3" => Some(("recaptcha", Some("enterprise"))),
        _ => None,
    }
}

// 文档兼容层：GET/POST 都支持；求解端点（见 solve_target）立即返回 taskId，
// 由 /result 轮询。响应与错误统一用 errorId / errorCode 体系。
fn route(request: HttpRequest, service: &Arc<SolverPool>, tasks: &Arc<TaskStore>, owner: &str) -> HttpResponse {
    let method = request.method.as_str();
    match (method, request.path.as_str()) {
        ("GET", "/health") | ("POST", "/health") => health(service),
        ("GET", "/result") | ("POST", "/result") => result(&request, tasks, owner),
        ("GET", path) | ("POST", path) => match solve_target(path) {
            Some((mode, edition)) => submit_task(&request, mode, edition, service, tasks, owner),
            None => error_response(404, "ERROR_WRONG_PAGEURL", "Not Found"),
        },
        _ => error_response(404, "ERROR_WRONG_PAGEURL", "Not Found"),
    }
}

// 从 GET query 或 POST JSON body 里取一个参数（GET 优先 query，POST 优先 body）
fn param(request: &HttpRequest, name: &str) -> Option<String> {
    if request.method == "GET" {
        query_param(&request.query, name)
    } else {
        // POST：先看 body JSON，没有再退回 query（兼容两种混用）
        json::find_string(&request.body, name).or_else(|| query_param(&request.query, name))
    }
}

// 解析出 SolveJob（turnstile / iuam / recaptcha 共用），失败返回 errorId 格式。
// edition_from_route 是路径自带的 reCAPTCHA key 版本（见 solve_target），请求参数里没有这个概念。
fn build_job(
    request: &HttpRequest,
    mode: &str,
    edition_from_route: Option<&str>,
) -> Result<SolveJob, HttpResponse> {
    let url = match param(request, "url") {
        Some(value) => value,
        None => return Err(error_response(200, "ERROR_WRONG_PAGEURL", "missing url parameter")),
    };
    let sitekey = param(request, "sitekey");
    let action = param(request, "action");
    let cdata = param(request, "cdata");
    let edition = edition_from_route.map(str::to_string);
    let proxy = match param(request, "proxy") {
        Some(spec) if !spec.trim().is_empty() => match crate::proxy::parse_proxy_string(&spec) {
            Ok(config) => Some(config),
            Err(err) => {
                return Err(error_response(200, "ERROR_WRONG_PAGEURL", &format!("bad proxy: {}", err)))
            }
        },
        _ => None,
    };
    // timeout：客户端传秒（10-180），转成毫秒作为本次预算；不传/非法 = None（用默认）
    let timeout_ms = param(request, "timeout")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| secs.clamp(10, 180) * 1000);
    SolveJob::from_params(mode, url, sitekey, proxy, action, cdata, edition, timeout_ms)
        .map_err(|err| error_response(200, "ERROR_WRONG_PAGEURL", &err))
}

// 提交任务：立刻返回 {"errorId":0,"taskId":"..."}
fn submit_task(
    request: &HttpRequest,
    mode: &str,
    edition_from_route: Option<&str>,
    service: &Arc<SolverPool>,
    tasks: &Arc<TaskStore>,
    owner: &str,
) -> HttpResponse {
    let job = match build_job(request, mode, edition_from_route) {
        Ok(job) => job,
        Err(response) => return response,
    };
    let task_id = tasks.submit(Arc::clone(service), job, owner.to_string());
    HttpResponse::json(
        200,
        &json::object(&[
            ("errorId", "0".to_string()),
            ("taskId", json::string(&task_id)),
        ]),
    )
}

// 轮询结果
fn result(request: &HttpRequest, tasks: &Arc<TaskStore>, owner: &str) -> HttpResponse {
    let id = match param(request, "id") {
        Some(value) => value,
        None => {
            return error_response(200, "ERROR_WRONG_CAPTCHA_ID", "missing id parameter");
        }
    };
    match tasks.view(&id, owner) {
        TaskView::Processing => HttpResponse::json(
            200,
            &json::object(&[
                ("errorId", "0".to_string()),
                ("status", json::string("processing")),
            ]),
        ),
        TaskView::Ready(outcome) => HttpResponse::json(200, &solution_json(&outcome)),
        TaskView::Failed(code, msg) => error_response(200, &code, &msg),
        TaskView::NotFound => error_response(
            200,
            "ERROR_WRONG_CAPTCHA_ID",
            "task not found, not yours, or expired",
        ),
    }
}

// 把 SolveOutcome 转成文档的 solution 结构
fn solution_json(outcome: &SolveOutcome) -> String {
    let mut solution = Vec::new();
    if let Some(ref token) = outcome.token {
        solution.push(("token", json::string(token)));
    }
    if let Some(ref tokens) = outcome.tokens {
        if let Some(first) = tokens.first() {
            solution.push(("token", json::string(first)));
        }
    }
    if let Some(ref clearance) = outcome.cf_clearance {
        // Cookie 对象：name/value/domain/path
        let cookie = json::object(&[
            ("name", json::string("cf_clearance")),
            ("value", json::string(clearance)),
            ("domain", json::string("")),
            ("path", json::string("/")),
        ]);
        solution.push(("cf_clearance", cookie));
    }
    if let Some(ref ua) = outcome.user_agent {
        solution.push(("userAgent", json::string(ua)));
        solution.push(("user_agent", json::string(ua)));
    }
    // 整个 cookie jar：CF 的 clearance 可能依赖同 jar 里的 __cf_bm（设备指纹），
    // 只回一个 cf_clearance 的话下游重放容易被重新挑战。
    if let Some(ref cookies) = outcome.cookies {
        if !cookies.is_empty() {
            let items: Vec<String> = cookies
                .iter()
                .map(|(name, value)| {
                    json::object(&[
                        ("name", json::string(name)),
                        ("value", json::string(value)),
                        ("domain", json::string("")),
                        ("path", json::string("/")),
                    ])
                })
                .collect();
            solution.push((
                "cookies",
                format!("[{}]", items.join(",")),
            ));
        }
    }
    if let Some(ref ip) = outcome.ip {
        solution.push(("ip", json::string(ip)));
    }
    let elapsed_secs = outcome.elapsed_ms as f64 / 1000.0;
    HttpResponse::json(
        200,
        &json::object(&[
            ("errorId", "0".to_string()),
            ("status", json::string("ready")),
            ("solution", json::object(&solution)),
            ("elapsed_time", format!("{:.2}", elapsed_secs)),
        ]),
    )
    .body
}

// errorId 格式的错误响应
fn error_response(status: u16, code: &str, description: &str) -> HttpResponse {
    HttpResponse::json(
        status,
        &json::object(&[
            ("errorId", "1".to_string()),
            ("errorCode", json::string(code)),
            ("errorDescription", json::string(description)),
        ]),
    )
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn sanitize_header_value(value: &str) -> String {
    value
        .chars()
        .filter(|ch| *ch != '\r' && *ch != '\n')
        .collect()
}

// tiny json layer so we don't pull in serde for a couple of fields.
// objects keep insertion order (vec of pairs, not a map) — good enough at our sizes.
pub(crate) mod json {
    #[derive(Clone, Debug)]
    pub enum Value {
        Null,
        Bool(bool),
        Number(f64),
        String(String),
        Array(Vec<Value>),
        Object(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            let Value::Object(fields) = self else {
                return None;
            };
            fields
                .iter()
                .find_map(|(name, value)| if name == key { Some(value) } else { None })
        }

        pub fn as_str(&self) -> Option<&str> {
            match self {
                Value::String(value) => Some(value),
                _ => None,
            }
        }

        pub fn as_f64(&self) -> Option<f64> {
            match self {
                Value::Number(value) => Some(*value),
                _ => None,
            }
        }

        // json has no int type, so coerce from f64 — but reject negatives instead of wrapping
        pub fn as_u64(&self) -> Option<u64> {
            match self {
                Value::Number(value) if *value >= 0.0 => Some(*value as u64),
                _ => None,
            }
        }


        pub fn as_array(&self) -> Option<&[Value]> {
            match self {
                Value::Array(values) => Some(values),
                _ => None,
            }
        }

        // whole-number floats print without a trailing .0
        pub fn stringify(&self) -> String {
            match self {
                Value::Null => "null".to_string(),
                Value::Bool(true) => "true".to_string(),
                Value::Bool(false) => "false".to_string(),
                Value::Number(value) => {
                    if value.fract() == 0.0 {
                        format!("{:.0}", value)
                    } else {
                        value.to_string()
                    }
                }
                Value::String(value) => string(value),
                Value::Array(values) => {
                    let inner = values
                        .iter()
                        .map(Value::stringify)
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("[{}]", inner)
                }
                Value::Object(fields) => {
                    let inner = fields
                        .iter()
                        .map(|(key, value)| format!("{}:{}", string(key), value.stringify()))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{{{}}}", inner)
                }
            }
        }
    }

    impl std::fmt::Display for Value {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(&self.stringify())
        }
    }

    pub fn string(value: &str) -> String {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for ch in value.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0c}' => out.push_str("\\f"),
                ch if ch < ' ' => out.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => out.push(ch),
            }
        }
        out.push('"');
        out
    }

    // values already stringified are passed through as-is
    pub fn object(fields: &[(&str, String)]) -> String {
        let inner = fields
            .iter()
            .map(|(key, value)| format!("{}:{}", string(key), value))
            .collect::<Vec<_>>()
            .join(",");
        format!("{{{}}}", inner)
    }

    // key supports dotted paths (see value_at_path)
    pub fn find_string(input: &str, key: &str) -> Option<String> {
        let value = parse(input).ok()?;
        value_at_path(&value, key).and_then(value_to_string)
    }

    pub fn has_id(input: &str, expected_id: u64) -> bool {
        if let Ok(value) = parse(input) {
            if let Some(id) = value.get("id").and_then(|v| v.as_u64()) {
                return id == expected_id;
            }
        }
        false
    }

    pub fn find_number(input: &str, key: &str) -> Option<f64> {
        let value = parse(input).ok()?;
        value_at_path(&value, key)?.as_f64()
    }

    pub fn parse(input: &str) -> Result<Value, String> {
        let mut parser = Parser {
            input: input.as_bytes(),
            pos: 0,
        };
        let value = parser.parse_value()?;
        parser.skip_ws();
        if parser.pos != parser.input.len() {
            return Err("trailing JSON characters".to_string());
        }
        Ok(value)
    }

    // walk a dotted key like "a.b.c" down through nested objects
    fn value_at_path<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
        let mut current = value;
        for part in key.split('.') {
            current = current.get(part)?;
        }
        Some(current)
    }

    fn value_to_string(value: &Value) -> Option<String> {
        match value {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => {
                if n.fract() == 0.0 {
                    Some(format!("{:.0}", n))
                } else {
                    Some(n.to_string())
                }
            }
            Value::Bool(b) => Some(b.to_string()),
            Value::Null => None,
            _ => Some(value.stringify()),
        }
    }

    struct Parser<'a> {
        input: &'a [u8],
        pos: usize,
    }

    impl Parser<'_> {
        fn parse_value(&mut self) -> Result<Value, String> {
            self.skip_ws();
            match self.peek() {
                Some(b'"') => self.parse_string().map(Value::String),
                Some(b'{') => self.parse_object(),
                Some(b'[') => self.parse_array(),
                Some(b't') => {
                    self.expect_bytes(b"true")?;
                    Ok(Value::Bool(true))
                }
                Some(b'f') => {
                    self.expect_bytes(b"false")?;
                    Ok(Value::Bool(false))
                }
                Some(b'n') => {
                    self.expect_bytes(b"null")?;
                    Ok(Value::Null)
                }
                Some(b'-' | b'0'..=b'9') => self.parse_number().map(Value::Number),
                _ => Err("unexpected JSON value".to_string()),
            }
        }

        fn parse_object(&mut self) -> Result<Value, String> {
            self.expect(b'{')?;
            let mut fields = Vec::new();
            loop {
                self.skip_ws();
                if self.consume(b'}') {
                    break;
                }
                let key = self.parse_string()?;
                self.skip_ws();
                self.expect(b':')?;
                let value = self.parse_value()?;
                fields.push((key, value));
                self.skip_ws();
                if self.consume(b'}') {
                    break;
                }
                self.expect(b',')?;
            }
            Ok(Value::Object(fields))
        }

        fn parse_array(&mut self) -> Result<Value, String> {
            self.expect(b'[')?;
            let mut values = Vec::new();
            loop {
                self.skip_ws();
                if self.consume(b']') {
                    break;
                }
                values.push(self.parse_value()?);
                self.skip_ws();
                if self.consume(b']') {
                    break;
                }
                self.expect(b',')?;
            }
            Ok(Value::Array(values))
        }

        fn parse_string(&mut self) -> Result<String, String> {
            self.expect(b'"')?;
            let mut out = String::new();
            while let Some(byte) = self.next() {
                match byte {
                    b'"' => return Ok(out),
                    b'\\' => {
                        let escaped = self.next().ok_or_else(|| "bad JSON escape".to_string())?;
                        match escaped {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{08}'),
                            b'f' => out.push('\u{0c}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.parse_hex4()?;
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                            _ => return Err("bad JSON escape".to_string()),
                        }
                    }
                    _ => out.push(byte as char),
                }
            }
            Err("unterminated JSON string".to_string())
        }

        // scan past the number's bytes then let std parse the slice
        fn parse_number(&mut self) -> Result<f64, String> {
            let start = self.pos;
            if self.peek() == Some(b'-') {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.peek() == Some(b'.') {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            std::str::from_utf8(&self.input[start..self.pos])
                .ok()
                .and_then(|text| text.parse::<f64>().ok())
                .ok_or_else(|| "bad JSON number".to_string())
        }

        // the 4 hex digits after a \u escape (note: doesn't pair up utf-16 surrogates)
        fn parse_hex4(&mut self) -> Result<u32, String> {
            if self.pos + 4 > self.input.len() {
                return Err("short JSON unicode escape".to_string());
            }
            let text = std::str::from_utf8(&self.input[self.pos..self.pos + 4])
                .map_err(|_| "bad JSON unicode escape".to_string())?;
            self.pos += 4;
            u32::from_str_radix(text, 16).map_err(|_| "bad JSON unicode escape".to_string())
        }

        fn skip_ws(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
                self.pos += 1;
            }
        }

        // expect_bytes matches a literal keyword (true/false/null); expect/consume work on one byte
        fn expect_bytes(&mut self, expected: &[u8]) -> Result<(), String> {
            if self.input.get(self.pos..self.pos + expected.len()) == Some(expected) {
                self.pos += expected.len();
                Ok(())
            } else {
                Err("unexpected JSON token".to_string())
            }
        }

        fn expect(&mut self, expected: u8) -> Result<(), String> {
            if self.consume(expected) {
                Ok(())
            } else {
                Err("unexpected JSON character".to_string())
            }
        }

        fn consume(&mut self, expected: u8) -> bool {
            if self.peek() == Some(expected) {
                self.pos += 1;
                true
            } else {
                false
            }
        }

        fn peek(&self) -> Option<u8> {
            self.input.get(self.pos).copied()
        }

        fn next(&mut self) -> Option<u8> {
            let byte = self.peek()?;
            self.pos += 1;
            Some(byte)
        }
    }
}

#[cfg(test)]
mod route_tests {
    use super::solve_target;

    #[test]
    fn recaptcha_endpoints_pin_the_edition_by_path() {
        // key 版本只由路径决定，没有不带版本的通用入口
        assert_eq!(
            solve_target("/recaptcha_v3"),
            Some(("recaptcha", Some("classic")))
        );
        assert_eq!(
            solve_target("/recaptcha_enterprise_v3"),
            Some(("recaptcha", Some("enterprise")))
        );
        assert_eq!(solve_target("/recaptcha"), None);
    }

    #[test]
    fn other_endpoints_and_unknown_paths() {
        assert_eq!(solve_target("/turnstile"), Some(("turnstile", None)));
        assert_eq!(solve_target("/cf_clearance"), Some(("iuam", None)));
        // 没有对应的求解端点：大小写、末尾斜杠、v2 都不算
        assert_eq!(solve_target("/recaptcha_v3/"), None);
        assert_eq!(solve_target("/recaptcha_v2"), None);
        assert_eq!(solve_target("/Recaptcha_v3"), None);
        assert_eq!(solve_target("/result"), None);
    }
}