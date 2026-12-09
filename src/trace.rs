//! 过盾取证（debug 用）：把「点击到底落在哪、挂件怎么反应、CF 自己说了什么」落盘。
//!
//! 只有 `TURNSTILE_TRACE_DIR` 非空才启用；没设时 `Trace::from_env()` 返回 `None`，
//! 调用点全是 `if let Some(t)` 空转，生产路径零开销。
//!
//! 产物（都在 `TURNSTILE_TRACE_DIR` 下）：
//!
//! | 文件 | 内容 | 为什么 |
//! |---|---|---|
//! | `trace.log` | 带相对时间的时间线（纯文本，可直接 grep） | 看清「什么时候做了什么」 |
//! | `ax-<label>.txt` | Accessibility 树裁剪快照 | 挂件在闭源 shadow DOM + 跨域 iframe 里，DOM 读不到；AX 树能读到复选框的 checked 状态和错误文案（"Verification failed" / "Error 300030"） |
//! | `shot-<label>.png` | 截图 | 「CF 看到的那一帧」，headless 下尤其重要 |
//! | `events-<label>.log` | CDP 事件窗口 | 挑战平台自己的 console / JS 异常 / 网络失败，是「CF 主动拒绝」的直接证据 |
//! | `hit-<label>.txt` | `elementsFromPoint` 结果 | 证明点击坐标真的落在 CF 的 iframe 上，而不是页面别的元素 |
//!
//! 关键词速查（拿去 grep `trace.log`）：`hit-` 命中测试、`click#` 点击、`state=` 挂件状态、
//! `token` 是否拿到、`ax` 快照、`events` 事件窗口。

use crate::browser::DevTools;
use crate::server::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// 点击命中测试：点这个坐标时，浏览器认为最上层的元素是谁。
///
/// 挂件在跨域 iframe 里，读不到它内部 DOM，但 `elementFromPoint` 能告诉我们
/// 命中的是 `<iframe>`（= 点在了挂件上）还是页面上的别的元素（= 点歪了）。
const JS_HIT_TEST: &str = r#"
(() => {
  const x = __X__, y = __Y__;
  const describe = (el) => {
    if (!el) return 'null';
    const src = el.getAttribute ? (el.getAttribute('src') || '') : '';
    const cls = el.getAttribute ? (el.getAttribute('class') || '') : '';
    return el.tagName + (el.id ? '#' + el.id : '') + (cls ? '.' + cls.slice(0, 40) : '') + (src ? ' src=' + src.slice(0, 60) : '');
  };
  const all = (document.elementsFromPoint ? document.elementsFromPoint(x, y) : [document.elementFromPoint(x, y)]);
  return 'top=' + describe(all[0]) + ' | stack=' + all.map(describe).join(' > ');
})()
"#;

/// 页面自带的 Turnstile 事件日志（`window.__tsEvents`，每个事件都带 `Date.now()`）。
///
/// 靶站把 `render` / `before-interactive` / `after-interactive` / `error <code>` /
/// `token` 都记在页面里，时间戳是绝对毫秒 —— 拿它跟本机时钟一对，就能确定
/// 「CF 报错」到底发生在「我们点击」之前还是之后。
const JS_PAGE_EVENTS: &str = r#"
(() => {
  const events = Array.isArray(window.__tsEvents) ? window.__tsEvents : [];
  return JSON.stringify({
    now: Date.now(),
    events: events.map((e) => ({ t: e.t, kind: e.kind, value: String(e.value || '').slice(0, 40) })),
  });
})()
"#;

pub struct Trace {
    dir: PathBuf,
    started: Instant,
}

impl Trace {
    /// `TURNSTILE_TRACE_DIR` 非空时启用，并顺手把目录建出来。
    pub fn from_env() -> Option<Self> {
        let dir = std::env::var("TURNSTILE_TRACE_DIR").ok()?;
        let dir = dir.trim();
        if dir.is_empty() {
            return None;
        }
        let dir = PathBuf::from(dir);
        if let Err(err) = fs::create_dir_all(&dir) {
            eprintln!("[trace] 无法创建 {}：{}", dir.display(), err);
            return None;
        }
        let trace = Self {
            dir,
            started: Instant::now(),
        };
        trace.note("=== trace start ===");
        Some(trace)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn append(&self, name: &str, text: &str) {
        let path = self.path(name);
        let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
            return;
        };
        let _ = file.write_all(text.as_bytes());
    }

    /// 追加一行时间线（同时带上本机绝对毫秒，方便跟页面的 `Date.now()` 对齐）。
    pub fn note(&self, message: impl AsRef<str>) {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let line = format!(
            "[+{:>7}ms @{}] {}\n",
            self.started.elapsed().as_millis(),
            epoch,
            message.as_ref()
        );
        self.append("trace.log", &line);
    }

    /// 追加一行到任意具名文件（比如把某次 eval 的结果单独存）。
    pub fn write(&self, name: &str, text: &str) {
        let _ = fs::write(self.path(name), text);
    }

    /// 截图：headless 下也能截（就是 CF 视角的那一帧）。
    pub fn screenshot(&self, cdp: &mut DevTools, label: &str) {
        let response = match cdp.call(
            "Page.captureScreenshot",
            "{\"format\":\"png\",\"captureBeyondViewport\":false}",
            Duration::from_secs(10),
        ) {
            Ok(response) => response,
            Err(err) => {
                self.note(format!("screenshot {} failed: {}", label, err));
                return;
            }
        };
        let Some(data) = json::find_string(&response, "result.data") else {
            self.note(format!("screenshot {}: no data field", label));
            return;
        };
        match base64_decode(&data) {
            Some(bytes) => {
                let name = format!("shot-{}.png", sanitize(label));
                let _ = fs::write(self.path(&name), &bytes);
                self.note(format!("screenshot {} -> {} ({} B)", label, name, bytes.len()));
            }
            None => self.note(format!("screenshot {}: base64 decode failed", label)),
        }
    }

    /// AX 快照裁剪：只留「有名字的节点」和对判定有用的属性。
    ///
    /// 这一步能跨过 shadow DOM / 跨域 iframe —— 挂件复选框的 `checked` 状态、
    /// 失败文案（"Verification failed"、"Error 300030"）都会出现在这里。
    pub fn ax_snapshot(&self, cdp: &mut DevTools, label: &str) {
        let response = match cdp.call(
            "Accessibility.getFullAXTree",
            "{}",
            Duration::from_secs(10),
        ) {
            Ok(response) => response,
            Err(err) => {
                self.note(format!("ax {} failed: {}", label, err));
                return;
            }
        };
        let Ok(value) = json::parse(&response) else {
            self.note(format!("ax {}: invalid JSON", label));
            return;
        };
        let mut lines = Vec::new();
        let nodes = value
            .get("result")
            .and_then(|item| item.get("nodes"))
            .and_then(|item| item.as_array())
            .unwrap_or(&[] as &[json::Value]);
        for node in nodes.iter() {
            let role = node
                .get("role")
                .and_then(|item| item.get("value"))
                .and_then(|item| item.as_str())
                .unwrap_or("-");
            let name = node
                .get("name")
                .and_then(|item| item.get("value"))
                .and_then(|item| item.as_str())
                .unwrap_or("");
            let ignored = node
                .get("ignored")
                .and_then(|item| match item {
                    json::Value::Bool(value) => Some(*value),
                    _ => None,
                })
                .unwrap_or(false);
            if name.is_empty()
                && !matches!(
                    role,
                    "checkbox" | "button" | "Iframe" | "image" | "link" | "textbox"
                )
            {
                continue;
            }
            let mut props = Vec::new();
            if let Some(items) = node.get("properties").and_then(|item| item.as_array()) {
                for prop in items {
                    let key = prop
                        .get("name")
                        .and_then(|item| item.as_str())
                        .unwrap_or_default();
                    if !matches!(key, "checked" | "disabled" | "focused" | "invalid" | "readonly" | "valuetext" | "live") {
                        continue;
                    }
                    let raw = prop.get("value").and_then(|item| item.get("value"));
                    let text = match raw {
                        Some(json::Value::String(text)) => text.clone(),
                        Some(json::Value::Number(number)) => number.to_string(),
                        Some(json::Value::Bool(value)) => value.to_string(),
                        _ => "-".to_string(),
                    };
                    props.push(format!("{}={}", key, text));
                }
            }
            lines.push(format!(
                "{}{} | {} | {}",
                role,
                if ignored { "(ignored)" } else { "" },
                if name.is_empty() { "-" } else { name },
                if props.is_empty() { "-".to_string() } else { props.join(",") }
            ));
            if lines.len() >= 400 {
                lines.push("... (truncated)".to_string());
                break;
            }
        }
        let name = format!("ax-{}.txt", sanitize(label));
        self.write(&name, &format!("{}\n", lines.join("\n")));
        self.note(format!(
            "ax {} -> {} ({} nodes)",
            label,
            name,
            lines.len().saturating_sub(1)
        ));
    }

    /// 点击命中测试：把 `elementsFromPoint` 的栈写下来。
    pub fn hit_test(&self, cdp: &mut DevTools, x: f64, y: f64, label: &str) {
        let expression = JS_HIT_TEST
            .replace("__X__", &format!("{}", x))
            .replace("__Y__", &format!("{}", y));
        let result = cdp
            .evaluate_string_with_timeout(&expression, Duration::from_secs(5))
            .unwrap_or_else(|err| format!("eval failed: {}", err));
        self.note(format!("hit-{} at ({:.1},{:.1}) {}", label, x, y, result));
    }

    /// 把靶站自己的 Turnstile 事件日志采下来（带绝对时间），用于判断事件的先后。
    pub fn sample_page_events(&self, cdp: &mut DevTools, label: &str) {
        let text = cdp
            .evaluate_string_with_timeout(JS_PAGE_EVENTS, Duration::from_secs(5))
            .unwrap_or_else(|err| format!("eval failed: {}", err));
        self.note(format!("page-events {} {}", label, clip(&text, 900)));
    }

    /// 收集一段时间内的 CDP 事件：挑战平台的 console / 异常 / 网络失败。
    pub fn events(&self, cdp: &mut DevTools, window: Duration, label: &str) {
        let events = cdp.drain_events(window);
        if events.is_empty() {
            self.note(format!("events {} : (none in {:?})", label, window));
            return;
        }
        let mut lines = Vec::new();
        for (method, params) in events.iter() {
            // 只留跟「判定 / 失败」有关的：console、日志、JS 异常、网络失败与挑战域请求
            let keep = match method.as_str() {
                "Runtime.consoleAPICalled" | "Runtime.exceptionThrown" | "Log.entryAdded" => true,
                "Network.loadingFailed" => true,
                "Network.responseReceived" => {
                    params.contains("challenges.cloudflare.com") || params.contains("challenge-platform")
                }
                "Network.requestWillBeSent" => {
                    params.contains("challenges.cloudflare.com") || params.contains("challenge-platform")
                }
                _ => false,
            };
            if !keep {
                continue;
            }
            lines.push(format!("{} {}", method, clip(params, 700)));
            if lines.len() >= 60 {
                lines.push("... (truncated)".to_string());
                break;
            }
        }
        if lines.is_empty() {
            self.note(format!("events {} : {} 条事件，无相关项", label, events.len()));
            return;
        }
        let name = format!("events-{}.log", sanitize(label));
        self.append(&name, &format!("{}\n", lines.join("\n")));
        self.note(format!("events {} -> {} ({} 行)", label, name, lines.len()));
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect::<String>() + "…"
}

fn sanitize(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// 最小 base64 解码（只用来把 CDP 截图落盘）。
fn base64_decode(input: &str) -> Option<Vec<u8>> {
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
        let value = value_of(byte)?;
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_png_header() {
        // "aGVsbG8=" -> "hello"；"iVBORw0KGgo=" -> PNG 魔数 89 50 4E 47 0D 0A 1A 0A
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello".to_vec());
        assert_eq!(
            base64_decode("iVBORw0KGgo=").unwrap(),
            vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
        );
    }

    #[test]
    fn sanitize_keeps_names_simple() {
        assert_eq!(sanitize("click#1 after"), "click_1_after");
    }

    #[test]
    fn clip_keeps_short_and_truncates_long() {
        assert_eq!(clip("abc", 10), "abc");
        assert!(clip("abcdef", 3).starts_with("abc"));
    }
}
