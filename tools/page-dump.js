// page-dump.js —— 打印 cuttty 落地页的真实结构，判断页面是否"变脸"
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');

const chromePath = process.argv[2];
const url = process.argv[3];
const PORT = 9800 + Math.floor(Math.random() * 150);
const PROF = path.join(os.tmpdir(), 'dp-' + Date.now());
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (u) => new Promise((res, rej) => http.get(u, (r) => { let d = ''; r.on('data', (c) => (d += c)); r.on('end', () => res(d)); }).on('error', rej));

const DUMP = `(() => {
  const forms = Array.prototype.slice.call(document.querySelectorAll('form')).map((f) => ({
    id: f.id || '', action: (f.getAttribute('action') || '').slice(-40),
    method: f.method, hasToken: !!f.querySelector('input[name="_token"]'), hasTo: !!f.querySelector('input[name="to"]')
  }));
  const bodies = document.body ? document.body.innerText.replace(/\\s+/g, ' ').slice(0, 260) : '';
  return JSON.stringify({
    url: location.href, title: document.title, ready: document.readyState,
    forms: forms, buttons: Array.prototype.map.call(document.querySelectorAll('button'), (b) => (b.textContent || '').trim().slice(0, 18)),
    turnstile: !!document.querySelector('.cf-turnstile'),
    api: !!(window.turnstile && window.turnstile.render),
    bodyText: bodies
  }, null, 1);
})()`;

(async () => {
  const child = spawn(chromePath, ['--remote-debugging-port=' + PORT, '--user-data-dir=' + PROF,
    '--no-first-run', '--no-default-browser-check', '--no-sandbox', '--disable-dev-shm-usage',
    '--window-size=1380,1000', 'about:blank'], { stdio: 'ignore' });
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
  await send('Page.enable', {}, sessionId);
  await sleep(3000);
  const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, returnByValue: true }, sessionId); return r.exceptionDetails ? 'EXC' : r.result.value; };
  console.log('[landing] ' + await ev(DUMP));
  ws.close(); child.kill('SIGKILL'); process.exit(0);
})();
