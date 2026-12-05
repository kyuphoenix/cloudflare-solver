// real-click-test.js —— 在 Linux/Windows 通用地复现「真页面 + CDP 点击 Turnstile 挂件」
// 单变量 A/B：PATCH=1 加载 turnstilePatch 扩展（修复 screenX/screenY 泄漏），PATCH=0 不加载。
// 用法：
//   DISPLAY=:0 PATCH=1 node --experimental-websocket real-click-test.js <chrome> <url> [extDir]
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');

const chromePath = process.argv[2];
const targetUrl = process.argv[3];
const extDir = process.argv[4] || path.join(__dirname, 'turnstilePatch');
const PATCH = process.env.PATCH !== '0';
const PORT = 9400 + Math.floor(Math.random() * 500);
const PROFILE = path.join(os.tmpdir(), 'rc-' + Date.now());
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const get = (u) =>
  new Promise((res, rej) => http.get(u, (r) => { let d = ''; r.on('data', (c) => (d += c)); r.on('end', () => res(d)); }).on('error', rej));

function cdpClient(wsUrl) {
  const ws = new WebSocket(wsUrl);
  let id = 0;
  const pend = new Map();
  const send = (method, params = {}, sessionId) =>
    new Promise((res, rej) => {
      const mid = ++id;
      pend.set(mid, { res, rej });
      ws.send(JSON.stringify({ id: mid, method, params, sessionId }));
    });
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id && pend.has(m.id)) {
      const p = pend.get(m.id);
      pend.delete(m.id);
      m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result);
    }
  };
  return { ws, send, ready: new Promise((r) => (ws.onopen = r)) };
}

const WIDGET_JS = `(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  if (!el) return '';
  const r = el.getBoundingClientRect();
  if (r.width < 50) return '';
  return Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width);
})()`;

const STATE_JS = `(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  if (!el) return 'none';
  const r = el.getBoundingClientRect();
  return (el.getAttribute('data-captcha') || '-')
    + '|state=' + (document.querySelector('[data-state]') ? document.querySelector('[data-state]').getAttribute('data-state') : '-')
    + '|el=' + Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width)
    + '|frame=' + window.frames.length
    + '|focus=' + document.hasFocus()
    + '|vis=' + document.visibilityState
    + '|screen=' + Math.round(screenX) + ',' + Math.round(screenY)
    + '|win=' + Math.round(outerWidth) + 'x' + Math.round(outerHeight)
    + '|inner=' + Math.round(innerWidth) + 'x' + Math.round(innerHeight);
})()`;

const TOKEN_JS = `(() => {
  try { if (window.turnstile && window.turnstile.getResponse) { const r = window.turnstile.getResponse(); if (r) return 'api:' + r; } } catch (e) {}
  const i = document.querySelector('input[name="cf-turnstile-response"]');
  if (i && i.value) return 'input:' + i.value;
  const t = document.querySelector('textarea[name="cf-turnstile-response"]');
  if (t && t.value) return 'textarea:' + t.value;
  return '';
})()`;

(async () => {
  const args = [
    '--remote-debugging-port=' + PORT,
    '--user-data-dir=' + PROFILE,
    '--no-first-run', '--no-default-browser-check',
    '--no-sandbox', '--disable-dev-shm-usage',
    '--window-size=1380,1000',
    'about:blank',
  ];
  // 单变量实验：EXTRA_FLAGS 里塞待测旗标（空格分隔），模拟 solver 的启动参数
  const extra = (process.env.EXTRA_FLAGS || '').split(/\s+/).filter(Boolean);
  if (extra.length) args.unshift(...extra);
  if (PATCH) args.unshift('--disable-extensions-except=' + extDir, '--load-extension=' + extDir);

  const child = spawn(chromePath, args, { stdio: ['ignore','ignore','pipe'] });
  let errBuf = '';
  child.stderr.on('data', (d) => { errBuf += d.toString(); if (errBuf.length > 4000) errBuf = errBuf.slice(-4000); });
  process.on('exit', () => { try { child.kill('SIGKILL'); } catch (e) {} });
  let ver = null;
  for (let i = 0; i < 80; i++) {
    await sleep(400);
    try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {}
  }
  if (!ver) { console.log(JSON.stringify({ err: 'no cdp', args: args.filter(a=>!a.startsWith('--user-data-dir')), stderr: errBuf.slice(-1200) })); child.kill(); process.exit(1); }
  console.log(`[mode] PATCH=${PATCH ? 1 : 0} ext=${PATCH ? extDir : '(none)'} browser=${ver.Browser}`);

  const b = cdpClient(ver.webSocketDebuggerUrl);
  await b.ready;

  const { targetId } = await b.send('Target.createTarget', { url: targetUrl });
  const { sessionId } = await b.send('Target.attachToTarget', { targetId, flatten: true });
  const ev = async (expr) => {
    const r = await b.send('Runtime.evaluate', { expression: expr, returnByValue: true }, sessionId);
    if (r.exceptionDetails) return 'EXC:' + (r.exceptionDetails.text || '');
    return r.result.value;
  };

  await b.send('Page.enable', {}, sessionId);
  await b.send('Network.enable', {}, sessionId);
  await b.send('Page.bringToFront', {}, sessionId).catch(() => {});
  await b.send('Emulation.setDeviceMetricsOverride', { width: 1366, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId).catch(() => {});
  await b.send('Browser.setWindowBounds', { windowId: 1, bounds: { width: 1380, height: 1000, windowState: 'normal' } }, sessionId).catch(() => {});

  // 等挂件
  let widget = '';
  for (let i = 0; i < 20 && !widget; i++) { await sleep(500); widget = (await ev(WIDGET_JS)) || ''; }
  if (!widget) {
    // cuttty 需要先提交页面自带的表单才出挂件（照抄 Rust 版 REAL_PAGE_JS_SUBMIT 的打分逻辑）
    const submitted = await ev(`(() => {
      const forms = Array.prototype.slice.call(document.querySelectorAll('form'));
      const here = location.href.replace(/[?#].*$/, '').replace(/\\/+$/, '');
      const score = (form) => {
        const action = (form.getAttribute('action') || '').replace(/[?#].*$/, '').replace(/\\/+$/, '');
        let s = 0;
        if (action === here) s += 100;
        if (action.endsWith(here)) s += 50;
        if (form.hasAttribute('data-ladder-target')) s += 30;
        if (/free/i.test(form.id || '')) s += 20;
        if (form.querySelector('input[name="_token"]')) s += 10;
        if (form.querySelector('input[name="to"]')) s -= 200;
        return s;
      };
      const ranked = forms.map((f) => [score(f), f]).sort((a, b) => b[0] - a[0]);
      if (!ranked.length || ranked[0][0] < 15) return 'none|forms=' + forms.length + '|url=' + location.href;
      const f = ranked[0][1];
      if (typeof f.requestSubmit === 'function') f.requestSubmit(); else f.submit();
      return 'submitted|' + (f.getAttribute('action') || '') + '|score=' + ranked[0][0];
    })()`);
    console.log('[submit] ' + submitted);
    await sleep(1500);
    for (let i = 0; i < 24 && !widget; i++) { await sleep(500); widget = (await ev(WIDGET_JS)) || ''; }
  }
  if (!widget) { console.log(JSON.stringify({ err: 'no widget' })); b.ws.close(); child.kill(); process.exit(2); }
  console.log('[widget] ' + widget + '  ' + (await ev(STATE_JS)));

  const [wx, wy] = widget.split(',').map(Number);
  let token = '';
  for (let n = 0; n < 8 && !token; n++) {
    const tx = wx + 33 + ((Date.now() % 7) - 3);
    const ty = wy + 33 + (((Date.now() / 7) | 0) % 5) - 2;
    await b.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: wx + (widget.split(',')[2] | 0) / 2, y: wy + 70 }, sessionId).catch(() => {});
    await b.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: tx, y: ty }, sessionId).catch(() => {});
    await b.send('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', clickCount: 1, buttons: 1, x: tx, y: ty }, sessionId).catch(() => {});
    await sleep(60 + (Date.now() % 80));
    await b.send('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', clickCount: 1, buttons: 0, x: tx, y: ty }, sessionId).catch(() => {});
    await sleep(1500);
    token = await ev(TOKEN_JS);
    console.log(`[click #${n + 1}] @${tx.toFixed(1)},${ty.toFixed(1)}  ${await ev(STATE_JS)}  token=${token ? token.slice(0, 24) + '…' : '-'}`);
    if (token) break;
    for (let k = 0; k < 6 && !token; k++) { await sleep(1000); token = await ev(TOKEN_JS); }
    if (token) console.log(`[token] ${token.slice(0, 24)}… len=${token.length}`);
  }

  // ---- 取证：CF iframe(OOPIF) 里补丁到底有没有生效、事件有没有到 ----
  const targets = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/list`));
  const cfFrames = targets.filter((t) => (t.type === 'iframe' || t.type === 'page') && /challenges\.cloudflare\.com/.test(t.url || ''));
  console.log(`[oopif] 找到 ${cfFrames.length} 个 challenges.cloudflare.com frame target`);
  for (const f of cfFrames.slice(0, 2)) {
    try {
      const o = cdpClient(f.webSocketDebuggerUrl);
      await o.ready;
      const r = await o.send('Runtime.evaluate', {
        expression: `(() => {
          const out = {};
          const d = Object.getOwnPropertyDescriptor(MouseEvent.prototype, 'screenX');
          out.hasGetter = !!(d && d.get);
          out.getterSrc = d && d.get ? String(d.get).slice(0, 90) : null;
          out.isNative = d && d.get ? /\\[native code\\]/.test(String(d.get)) : null;
          out.diag = window.__spDiag || null;
          out.hasFocus = document.hasFocus();
          out.vis = document.visibilityState;
          return JSON.stringify(out);
        })()`, returnByValue: true,
      });
      console.log('[oopif-probe] ' + (r.result.value || JSON.stringify(r)));
      o.ws.close();
    } catch (e) { console.log('[oopif-probe] ERR ' + e.message); }
  }

  console.log(JSON.stringify({ ok: !!token, tokenLen: token.length, mode: PATCH ? 'patch' : 'nopatch', head: token.slice(0, 40) }));
  b.ws.close();
  try { child.kill(); } catch (e) {}
  process.exit(0);
})();
