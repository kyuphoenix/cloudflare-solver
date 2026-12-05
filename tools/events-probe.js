// 真页面探针：加载真实站点页面（不做任何拦截/伪造），读页面自己记录的 __tsEvents，
// 拿完整 token 并直接调 /verify，判断 token 是否被服务端接受。
//
// 用法: node tools/events-probe.js <chrome 路径> <url>
// env:  HEADLESS=0  有头（默认 headless=new）
//       ITER=8      轮询次数（每次 2.5s）
//       VERIFY=0    不调 /verify
const { spawn } = require('child_process');
const http = require('http');
const WS = require('ws');

const CHROME = process.argv[2] || '/opt/cloudium-bin/chrome-linux64/chrome';
const URL_ = process.argv[3] || 'https://example.com/';
const ITER = Number(process.env.ITER || 8);
const HEADED = process.env.HEADLESS === '0';
const DO_VERIFY = process.env.VERIFY !== '0';
const PORT = 9500 + Math.floor(Math.random() * 200);
const PROFILE = process.env.PROFILE_DIR || `/tmp/evp-${process.pid}`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${PROFILE}`, '--window-size=1380,1000', 'about:blank'];
  if (!HEADED) args.unshift('--headless=new');
  const chrome = spawn(CHROME, args, { stdio: 'ignore' });
  const cleanup = () => { try { chrome.kill('SIGKILL'); } catch (e) {} };
  process.on('exit', cleanup);

  const getJson = (u) => new Promise((res) => http.get(u, (r) => {
    let d = ''; r.on('data', (c) => (d += c)); r.on('end', () => res(d));
  }).on('error', () => res('')));

  let ver = null;
  for (let i = 0; i < 100; i++) {
    await sleep(200);
    try { ver = JSON.parse(await getJson(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {}
  }
  if (!ver) { console.log('[RESULT] token=0 render=0 reason=no-cdp'); cleanup(); process.exit(0); }

  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0;
  const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => {
    const mid = ++id; pend.set(mid, { res, rej });
    ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s }));
  });
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id && pend.has(m.id)) {
      const p = pend.get(m.id); pend.delete(m.id);
      m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result);
    }
  };
  await new Promise((r) => (ws.onopen = r));

  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const S = att.sessionId;
  await send('Page.enable', {}, S);
  await send('Runtime.enable', {}, S);

  const t0 = Date.now();
  await send('Page.navigate', { url: URL_ }, S);

  const ev = async (expr) => {
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true }, S).catch(() => null);
    return r && r.result ? r.result.value : '';
  };

  let tokenMs = 0, token = '', rendered = 0, events = '';
  for (let i = 0; i < ITER; i++) {
    await sleep(2500);
    const dump = await ev(`JSON.stringify({
      w: String(window.__tsWidget || ''),
      tok: String(window.__tsToken || ''),
      ev: (window.__tsEvents || []).map(function(e){return e.kind;}).join(','),
      ifl: document.querySelectorAll('iframe').length
    })`);
    let d;
    try { d = JSON.parse(dump); } catch (e) { continue; }
    if (d.w) rendered = 1;
    events = d.ev || '';
    if (d.tok) {
      // 单独完整读取，避免被截断
      const full = await ev(`String(window.__tsToken || '')`);
      if (full && full.length > 20) { token = full; tokenMs = Date.now() - t0; }
      break;
    }
  }

  let verify = '-', action = '', cdata = '';
  if (token && DO_VERIFY) {
    try {
      const res = await fetch(new URL('/verify', URL_), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ token }),
      });
      const j = await res.json();
      verify = j.ok ? 1 : 0;
      const sv = j.siteverify || {};
      action = sv.action === undefined ? '' : String(sv.action);
      cdata = sv.cdata === undefined ? '' : String(sv.cdata);
      if (j.ok === false && sv['error-codes'] && sv['error-codes'].length) {
        events = (events ? events + ',' : '') + 'codes:' + sv['error-codes'].join('|');
      }
    } catch (e) { verify = 'err'; }
  }

  console.log(`[RESULT] token=${tokenMs ? 1 : 0} ms=${tokenMs} len=${token.length} render=${rendered} verify=${verify} action=${JSON.stringify(action)} cdata=${JSON.stringify(cdata)} events=${JSON.stringify(events)}`);
  cleanup();
  process.exit(0);
})();
