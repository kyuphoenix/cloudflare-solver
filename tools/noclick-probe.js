// nocklick-probe.js —— 完全不点击，只观察：挂件到底是不是 invisible 模式、token 会不会自己出现
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');

const chromePath = process.argv[2];
const url = process.argv[3];
const PORT = 9600 + Math.floor(Math.random() * 300);
const PROFILE = path.join(os.tmpdir(), 'nc-' + Date.now());
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (u) => new Promise((res, rej) => http.get(u, (r) => { let d = ''; r.on('data', (c) => (d += c)); r.on('end', () => res(d)); }).on('error', rej));

const PROBE = `(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  const r = el ? el.getBoundingClientRect() : null;
  const ifr = document.querySelectorAll('iframe');
  const srcs = Array.prototype.map.call(ifr, (f) => (f.src || 'nosrc').replace(/^https?:\\/\\//, '').slice(0, 42));
  const tok = (() => {
    try { if (window.turnstile && window.turnstile.getResponse) { const t = window.turnstile.getResponse(); if (t) return t; } } catch (e) {}
    const i = document.querySelector('input[name="cf-turnstile-response"]');
    return i && i.value ? i.value : '';
  })();
  return JSON.stringify({
    state: el ? (el.getAttribute('data-captcha') || '-') : 'no-el',
    box: r ? [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)] : null,
    iframes: ifr.length,
    srcs: srcs,
    frames: window.frames.length,
    hasTurnstileApi: !!(window.turnstile && window.turnstile.render),
    tokenLen: tok.length,
    tok: tok.slice(0, 20),
    focus: document.hasFocus()
  });
})()`;

const SUBMIT = `(() => {
  const forms = Array.prototype.slice.call(document.querySelectorAll('form'));
  const here = location.href.replace(/[?#].*$/, '').replace(/\\/+$/, '');
  const score = (f) => {
    const a = (f.getAttribute('action') || '').replace(/[?#].*$/, '').replace(/\\/+$/, '');
    let s = 0;
    if (a === here) s += 100;
    if (a.endsWith(here)) s += 50;
    if (f.hasAttribute('data-ladder-target')) s += 30;
    if (/free/i.test(f.id || '')) s += 20;
    if (f.querySelector('input[name="_token"]')) s += 10;
    if (f.querySelector('input[name="to"]')) s -= 200;
    return s;
  };
  const rk = forms.map((f) => [score(f), f]).sort((a, b) => b[0] - a[0]);
  if (!rk.length || rk[0][0] < 15) return 'none';
  const f = rk[0][1];
  if (typeof f.requestSubmit === 'function') f.requestSubmit(); else f.submit();
  return 'submitted';
})()`;

(async () => {
  const args = ['--remote-debugging-port=' + PORT, '--user-data-dir=' + PROFILE,
    '--no-first-run', '--no-default-browser-check', '--no-sandbox', '--disable-dev-shm-usage',
    '--window-size=1380,1000', 'about:blank'];
  const extra = (process.env.EXTRA_FLAGS || '').split(/\s+/).filter(Boolean);
  if (extra.length) args.unshift(...extra);
  const child = spawn(chromePath, args, { stdio: 'ignore' });
  process.on('exit', () => { try { child.kill('SIGKILL'); } catch (e) {} });

  let ver = null;
  for (let i = 0; i < 80; i++) { await sleep(400); try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  if (!ver) { console.log('no cdp'); process.exit(1); }

  const ws = new WebSocket(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
  await new Promise((r) => (ws.onopen = r));

  const { targetId } = await send('Target.createTarget', { url });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const ev = async (expr) => {
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true }, sessionId);
    if (r.exceptionDetails) return 'EXC';
    return r.result.value;
  };
  await send('Page.enable', {}, sessionId);
  if (process.env.NET_ENABLE !== '0') await send('Network.enable', {}, sessionId).catch(() => {});
  await send('Page.bringToFront', {}, sessionId).catch(() => {});
  await send('Emulation.setDeviceMetricsOverride', { width: 1366, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId).catch(() => {});
  await sleep(2500);
  let sub = 'none';
  for (let i = 0; i < 20 && sub === 'none'; i++) { sub = (await ev(SUBMIT)) || 'none'; if (sub === 'none') await sleep(500); }
  console.log('[submit] ' + sub);

  // 全程零点击，观察 75 秒
  const POLL = Number(process.env.POLL_MS || 5000);
  const T0 = Date.now();
  while (Date.now() - T0 < 80000) {
    await sleep(POLL);
    const el = ((Date.now() - T0) / 1000).toFixed(1);
    const p = JSON.parse((await ev(PROBE)) || '{}');
    console.log(`[+${el}s] state=${p.state} box=${JSON.stringify(p.box)} iframes=${p.iframes} api=${p.hasTurnstileApi} tokenLen=${p.tokenLen} ${p.tok || ''}`);
    if (p.tokenLen > 20) { console.log('>>> 不点击也拿到了 token'); break; }
  }
  ws.close(); child.kill('SIGKILL');
  process.exit(0);
})();
