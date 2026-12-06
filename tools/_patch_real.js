const fs = require('fs');
function patch(file, pairs) {
  let s = fs.readFileSync(file, 'utf8');
  const crlf = s.includes('\r\n');
  s = s.replace(/\r\n/g, '\n');
  for (const [a, b] of pairs) {
    if (!s.includes(a)) { console.error('MISS:\n' + a.slice(0, 300)); process.exit(1); }
    s = s.replace(a, b);
  }
  if (crlf) s = s.replace(/\n/g, '\r\n');
  fs.writeFileSync(file, s);
  console.log('patched ' + file);
}

patch('src/solver.rs', [
// ① 删掉 REAL_PAGE_JS_SUBMIT 常量（cuttty 专属的表单打分）
[`// cuttty 的「Continue with Ads」表单 action 指向本站路径，但没有 name=to 之类的标记，
// 所以优先级：① action 与本页路径相同 ② 带 data-ladder-target / id 含 free ③ 第一个带 _token 的

const REAL_PAGE_JS_SUBMIT: &str = r#"
(() => {
  const forms = Array.prototype.slice.call(document.querySelectorAll('form'));
  const here = location.href.replace(/[?#].*$/, '').replace(/\/+$/, '');
  const score = (form) => {
    const action = (form.getAttribute('action') || '').replace(/[?#].*$/, '').replace(/\/+$/, '');
    let s = 0;
    if (action === here) s += 100;
    if (action.endsWith(here)) s += 50;
    if (form.hasAttribute('data-ladder-target')) s += 30;
    if (/free/i.test(form.id || '')) s += 20;
    if (form.querySelector('input[name="_token"]')) s += 10;
    if (form.querySelector('input[name="to"]')) s -= 200;
    return s;
  };
  const ranked = forms.map((form) => [score(form), form]).sort((a, b) => b[0] - a[0]);
  if (!ranked.length || ranked[0][0] < 15) return 'none';
  const form = ranked[0][1];
  if (typeof form.requestSubmit === 'function') form.requestSubmit(); else form.submit();
  return 'submitted|' + (form.getAttribute('action') || '') + '|score=' + ranked[0][0];
})()
"#;

`, ``],

// ② 常量注释去掉 cuttty 专属说法
[`// 真实页面模式下只需要三个探针：挂件坐标、token、以及"页面自带 POST 表单"（cuttty 形态）`,
 `// 真实页面模式下的探针：挂件坐标、token。都是通用选择器，不针对任何具体站点。`],

// ③ 删掉「落地页没挂件就提交页面自带表单」整段（cuttty 专属）
[`    // 落地页还没有挂件（cuttty 需要先 POST 一次 _token）→ 提交页面自带的表单
    if widget.is_empty() {
        let outcome = real_page_eval(cdp, REAL_PAGE_JS_SUBMIT, Duration::from_secs(5)).unwrap_or_default();
        if std::env::var("DEBUG").is_ok() {
            println!("[RealPage +{:>6}ms] submit -> {}", started_at.elapsed().as_millis(), outcome);
        }
        if outcome.starts_with("submitted") {
            real_page_wait_ready(cdp, Instant::now() + Duration::from_secs(12));
            std::thread::sleep(Duration::from_millis(600));
            probe_until = Instant::now() + Duration::from_secs(15);
            while widget.is_empty() && Instant::now() < probe_until && Instant::now() < deadline {
                widget = real_page_eval(cdp, REAL_PAGE_JS_WIDGET, Duration::from_secs(5)).unwrap_or_default();
                if widget.is_empty() {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    if widget.is_empty() {`,
 `    if widget.is_empty() {`],

// ④ 函数文档注释去掉 cuttty
[`/// TURNSTILE_PAGE_MODE=real：真页面 + 真鼠标点击 + 不伪造 UA。
/// 远端 solver 的打桩方案会被 Turnstile 判 600010，这条路才是过 cuttty 的那条。`,
 `/// TURNSTILE_PAGE_MODE=real：加载真实页面 + 真鼠标点击 + 不伪造 UA。
/// 适用于交互型（managed）挂件 —— 桩页面点不到复选框的那种。`],

// ⑤ viewport 注释去掉 cuttty
[`    // 小窗口下 cuttty 会渲染成移动端布局，挂件被藏进 .cf-turnstile-mobile 的折叠块里；
    // 桌面布局才把复选框摆出来。这里放大可视区域（CDP 的 emulation 只改视口，不改 UA）。`,
 `    // 小窗口下有些站点会渲染成移动端布局，把挂件藏进折叠块里；桌面布局才把复选框
    // 摆出来。这里放大可视区域（CDP 的 emulation 只改视口，不改 UA）。`],

// ⑥ 点击预算注释去掉 cuttty
[`    // 点击预算。cuttty 这类「Continue with Ads」落地页是 invisible Turnstile（全程
    // iframe=-），鼠标点击不但无效，还会命中页面上的广告链接：实测一下点把窗口
    // 高度从 1000 变成 913（顶部冒出 infobar）、屏幕偏移 74→161、visibilityState
    // 由 visible 变 hidden —— 自己被切到后台，Turnstile 就永远只回 interactive。
    // 想关掉点击（或调大预算）用 TURNSTILE_REAL_MAX_CLICKS 覆盖。
    // 注意默认值必须是 8：写成 0 会让 \`clicks >= max_clicks\` 恒成立，
    // 循环每轮直接 continue，一次点击都不会发生 —— 那是「永远卡到超时」的元凶。`,
 `    // 点击预算。有些落地页是 invisible Turnstile（全程 iframe=-），鼠标点击不但无效，
    // 还可能命中页面上的广告链接：实测一下点把窗口高度从 1000 变成 913（顶部冒出
    // infobar）、屏幕偏移 74→161、visibilityState 由 visible 变 hidden —— 自己被切到
    // 后台，Turnstile 就永远只回 interactive。
    // 想关掉点击（或调大预算）用 TURNSTILE_REAL_MAX_CLICKS 覆盖。
    // 注意默认值必须是 8：写成 0 会让 \`clicks >= max_clicks\` 恒成立，
    // 循环每轮直接 continue，一次点击都不会发生 —— 那是「永远卡到超时」的元凶。`],

// ⑦ 被动窗口注释去掉 cuttty
[`        // 过了窗口还没 token 才动鼠标（cuttty 那种需要交互的站点走这条）。`,
 `        // 过了窗口还没 token 才动鼠标（需要交互的站点走这条）。`],

// ⑧ bringToFront 注释去掉 cuttty
[`        // 最关键的一步：cuttty 的点击会命中 target=_blank 广告链接（用户手势触发的
        // 新标签拦不住），新标签抢走前台 → 本页 document.visibilityState 变 hidden →
        // Turnstile 暂停验算，状态就永远停在 interactive。所以点完必须把本页抢回前台，
        // 并在等待期间持续纠正（日志实证：vis=hidden 与 vis=visible 交替出现）。`,
 `        // 最关键的一步：点击可能命中 target=_blank 的链接（用户手势触发的新标签拦不住），
        // 新标签抢走前台 → 本页 document.visibilityState 变 hidden →
        // Turnstile 暂停验算，状态就永远停在 interactive。所以点完必须把本页抢回前台，
        // 并在等待期间持续纠正（日志实证：vis=hidden 与 vis=visible 交替出现）。`],
]);
