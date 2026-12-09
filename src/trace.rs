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

/// 浏览器可观测面快照（headless vs headed 差分用）。
///
/// 全部是**同步**可读的项（不依赖 await），因为挑战页里跑得越少越好；
/// 目的不是做完整指纹，而是找「headless 与 headed 在同一台机器上不一样」的项。
const JS_FINGERPRINT: &str = r#"
(async () => {
  const out = {};
  const nav = navigator;
  const safe = (fn, fallback) => { try { return fn(); } catch (e) { return fallback + ':' + e.message; } };
  out.ua = nav.userAgent;
  out.appVersion = nav.appVersion;
  out.platform = nav.platform;
  out.vendor = nav.vendor;
  out.vendorSub = nav.vendorSub;
  out.productSub = nav.productSub;
  out.webdriver = String(nav.webdriver);
  out.language = nav.language;
  out.languages = (nav.languages || []).join(',');
  out.hardwareConcurrency = nav.hardwareConcurrency;
  out.deviceMemory = String(nav.deviceMemory);
  out.maxTouchPoints = nav.maxTouchPoints;
  out.plugins = (nav.plugins || []).length;
  out.pluginNames = Array.from(nav.plugins || []).map((p) => p.name).join('|');
  out.mimeTypes = (nav.mimeTypes || []).length;
  out.pdfViewerEnabled = String(nav.pdfViewerEnabled);
  out.cookieEnabled = nav.cookieEnabled;
  out.onLine = nav.onLine;
  out.doNotTrack = String(nav.doNotTrack);
  out.uad = safe(() => nav.userAgentData ? JSON.stringify({
    brands: nav.userAgentData.brands,
    mobile: nav.userAgentData.mobile,
    platform: nav.userAgentData.platform,
  }) : 'none', 'ERR');
  out.chromeObj = safe(() => window.chrome ? Object.keys(window.chrome).join('|') : 'none', 'ERR');
  out.chromeRuntime = safe(() => String(!!(window.chrome && window.chrome.runtime)), 'ERR');
  out.windowSize = innerWidth + 'x' + innerHeight + ' outer=' + outerWidth + 'x' + outerHeight;
  out.screen = [screen.width, screen.height, screen.availWidth, screen.availHeight, screen.colorDepth, screen.pixelDepth, screen.orientation ? screen.orientation.type : 'none'].join('|');
  out.dpr = devicePixelRatio;
  out.tz = safe(() => Intl.DateTimeFormat().resolvedOptions().timeZone, 'ERR');
  out.notifPerm = safe(() => typeof Notification === 'undefined' ? 'none' : Notification.permission, 'ERR');
  out.colorScheme = safe(() => matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light', 'ERR');
  out.webgl1 = safe(() => {
    const c = document.createElement('canvas');
    const gl = c.getContext('webgl') || c.getContext('experimental-webgl');
    if (!gl) return 'none';
    const d = gl.getExtension('WEBGL_debug_renderer_info');
    return [gl.getParameter(gl.VENDOR), gl.getParameter(gl.RENDERER),
      d ? gl.getParameter(d.UNMASKED_VENDOR_WEBGL) : '',
      d ? gl.getParameter(d.UNMASKED_RENDERER_WEBGL) : '',
      gl.getParameter(gl.VERSION), gl.getParameter(gl.MAX_TEXTURE_SIZE)].join(' | ');
  }, 'ERR');
  out.webgl2 = safe(() => {
    const c = document.createElement('canvas');
    const gl = c.getContext('webgl2');
    if (!gl) return 'none';
    const d = gl.getExtension('WEBGL_debug_renderer_info');
    return [gl.getParameter(gl.VERSION), d ? gl.getParameter(d.UNMASKED_RENDERER_WEBGL) : ''].join(' | ');
  }, 'ERR');
  out.canvas2d = safe(() => {
    const c = document.createElement('canvas');
    c.width = 220; c.height = 50;
    const x = c.getContext('2d');
    x.textBaseline = 'top';
    x.font = '14px Arial';
    x.fillStyle = '#f60';
    x.fillRect(0, 0, 100, 20);
    x.fillStyle = '#069';
    x.fillText('cf solver 测试', 2, 2);
    const url = c.toDataURL();
    let h = 0;
    for (let i = 0; i < url.length; i++) h = (h * 31 + url.charCodeAt(i)) | 0;
    return url.length + ':' + h;
  }, 'ERR');
  out.fonts = safe(() => ['Arial', 'Courier New', 'Times New Roman', 'Segoe UI', 'Wingdings', 'DejaVu Sans', 'Noto Color Emoji']
    .map((f) => document.fonts.check('12px "' + f + '"') ? 1 : 0).join(''), 'ERR');
  out.audio = safe(() => (window.OfflineAudioContext || window.webkitOfflineAudioContext) ? 'present' : 'none', 'ERR');
  out.headlessTells = [
    'uaHasHeadless=' + /Headless/i.test(nav.userAgent),
    'outerZero=' + (outerWidth === 0 || outerHeight === 0),
    'pluginsZero=' + ((nav.plugins || []).length === 0),
    'webdriverTrue=' + (nav.webdriver === true),
    'chromeMissing=' + !window.chrome,
  ].join(' ');
  // 高熵 UA-CH（需安全上下文；不是 https 时会回空值 —— 那就当参考）
  try {
    if (nav.userAgentData && nav.userAgentData.getHighEntropyValues) {
      const hi = await nav.userAgentData.getHighEntropyValues([
        'architecture', 'bitness', 'fullVersionList', 'model', 'platformVersion', 'uaFullVersion', 'wow64'
      ]);
      out.uadHigh = JSON.stringify(hi);
    } else {
      out.uadHigh = 'none';
    }
  } catch (e) {
    out.uadHigh = 'ERR:' + e.message;
  }
  out.scrollbar = safe(() => [
    'inner=' + innerWidth + ',' + innerHeight,
    'docClient=' + document.documentElement.clientWidth + ',' + document.documentElement.clientHeight,
    'bodyClient=' + (document.body ? document.body.clientWidth : -1),
    'scrollHeight=' + document.documentElement.scrollHeight,
    'vv=' + (window.visualViewport ? Math.round(window.visualViewport.width) + ',' + Math.round(window.visualViewport.height) + ' scale=' + window.visualViewport.scale : 'none'),
  ].join(' '), 'ERR');
  out.windowPos = safe(() => [
    'screenXY=' + screenX + ',' + screenY,
    'screenLeftTop=' + screenLeft + ',' + screenTop,
    'availLeftTop=' + screen.availLeft + ',' + screen.availTop,
    'orientation=' + (screen.orientation ? screen.orientation.angle : 'none'),
  ].join(' '), 'ERR');
  out.userActivation = safe(() => nav.userActivation ? ['active=' + nav.userActivation.isActive, 'everActive=' + nav.userActivation.hasBeenActive].join(' ') : 'none', 'ERR');
  out.chromeTimings = safe(() => {
    const parts = [];
    if (window.chrome && window.chrome.loadTimes) parts.push('loadTimes=' + JSON.stringify(window.chrome.loadTimes()));
    if (window.chrome && window.chrome.csi) parts.push('csi=' + JSON.stringify(window.chrome.csi()));
    return parts.length ? parts.join(' | ') : 'none';
  }, 'ERR');
  out.misc = safe(() => [
    'historyLen=' + history.length,
    'windowName=' + JSON.stringify(String(window.name)),
    'fontCount=' + (document.fonts ? document.fonts.size : -1),
    'colorGamutSrgb=' + matchMedia('(color-gamut: srgb)').matches,
    'dynamicRangeStd=' + matchMedia('(dynamic-range: standard)').matches,
    'storage=' + (nav.storage ? 'present' : 'none'),
    'idb=' + (window.indexedDB ? 'present' : 'none'),
  ].join(' '), 'ERR');
  out.audioCtx = safe(() => {
    const C = window.AudioContext || window.webkitAudioContext;
    if (!C) return 'none';
    const ctx = new C();
    const info = 'sampleRate=' + ctx.sampleRate + ' state=' + ctx.state + ' baseLatency=' + (ctx.baseLatency || 'n/a');
    try { ctx.close(); } catch (e) {}
    return info;
  }, 'ERR');
  // 行为层/环境层：纯 DOM 指纹对不上时，这些才是真正区分 headless 的东西
  out.matchMedia = safe(() => [
    'hover=' + matchMedia('(hover: hover)').matches,
    'anyHover=' + matchMedia('(any-hover: hover)').matches,
    'pointerFine=' + matchMedia('(pointer: fine)').matches,
    'anyPointerFine=' + matchMedia('(any-pointer: fine)').matches,
    'reducedMotion=' + matchMedia('(prefers-reduced-motion: reduce)').matches,
    'forcedColors=' + matchMedia('(forced-colors: active)').matches,
    'displayMode=' + matchMedia('(display-mode: browser)').matches,
  ].join(' '), 'ERR');
  out.connection = safe(() => {
    const c = nav.connection;
    return c ? ['effectiveType=' + c.effectiveType, 'rtt=' + c.rtt, 'downlink=' + c.downlink, 'saveData=' + c.saveData].join(' ') : 'none';
  }, 'ERR');
  out.gpu = safe(() => (nav.gpu ? 'present' : 'none'), 'ERR');
  out.voices = safe(() => (window.speechSynthesis ? window.speechSynthesis.getVoices().length : -1), 'ERR');
  out.documentState = safe(() => ['hasFocus=' + document.hasFocus(), 'vis=' + document.visibilityState, 'hidden=' + document.hidden].join(' '), 'ERR');
  out.paint = safe(() => performance.getEntriesByType('paint').map((e) => e.name + '=' + Math.round(e.startTime)).join(','), 'ERR');
  out.timingResolution = safe(() => {
    const a = performance.now(), b = performance.now();
    return 'delta=' + (b - a) + ' origin=' + Math.round(performance.timeOrigin);
  }, 'ERR');
  out.mediaDevices = await (async () => {
    try {
      if (!nav.mediaDevices || !nav.mediaDevices.enumerateDevices) return 'none';
      const list = await nav.mediaDevices.enumerateDevices();
      return list.length + ' (' + list.map((d) => d.kind).join(',') + ')';
    } catch (e) {
      return 'ERR:' + e.message;
    }
  })();
  // requestAnimationFrame 的节律：headless 若没有真实帧源，这里会明显异常
  out.raf = await new Promise((resolve) => {
    let frames = 0;
    let deltas = [];
    let last = performance.now();
    const t0 = last;
    const tick = () => {
      const now = performance.now();
      deltas.push(Math.round((now - last) * 10) / 10);
      last = now;
      frames++;
      if (now - t0 < 500) requestAnimationFrame(tick);
      else resolve(frames + ' frames/500ms deltas=' + deltas.slice(0, 8).join(','));
    };
    requestAnimationFrame(tick);
    setTimeout(() => resolve('timeout frames=' + frames), 2000);
  });
  // pointerrawupdate / getCoalescedEvents 是否可用（真实鼠标遥测的细节）
  out.pointerCaps = safe(() => ['PointerEvent=' + (typeof PointerEvent !== 'undefined'),
    'getCoalescedEvents=' + !!(window.PointerEvent && PointerEvent.prototype && PointerEvent.prototype.getCoalescedEvents),
    'onpointerrawupdate=' + ('onpointerrawupdate' in window)].join(' '), 'ERR');
  return JSON.stringify(out);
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

    /// 采一张浏览器可观测面快照（headless / headed 差分用）。
    pub fn fingerprint(&self, cdp: &mut DevTools, label: &str) {
        let text = cdp
            .evaluate_string_with_timeout(JS_FINGERPRINT, Duration::from_secs(10))
            .unwrap_or_else(|err| format!("{{\"error\":\"eval failed: {}\"}}", err));
        self.append(&format!("fingerprint-{}.json", label), &text);
        self.note(format!("fingerprint {} captured ({} B)", label, text.len()));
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
