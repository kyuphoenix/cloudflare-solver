// 在真实页面里跑 solver 的 REAL_PAGE_JS_STATE，看是否抛异常
const { spawn } = require('child_process');
const http = require('http');
const fs = require('fs');
const WS = require('ws');
const C = process.argv[2], URL_ = process.argv[3], EXPR_FILE = process.argv[4];
const PORT = 9900 + Math.floor(Math.random() * 60);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (u) => new Promise((res) => http.get(u, (r) => { let d=''; r.on('data',(c)=>d+=c); r.on('end',()=>res(d)); }).on('error',()=>res('')));
(async () => {
  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`, `--user-data-dir=/tmp/st${process.pid}`, '--window-size=1380,1000', 'about:blank'];
  if (process.env.HEADLESS !== '0') args.unshift('--headless=new');
  const child = spawn(C, args, { stdio: 'ignore' });
  let ver = null;
  for (let i = 0; i < 100; i++) { await sleep(200); try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.on('message', (raw) => { const m = JSON.parse(raw); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } });
  await new Promise((r) => ws.onopen = r);
  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const S = att.sessionId;
  await send('Page.enable', {}, S); await send('Runtime.enable', {}, S);
  await send('Page.navigate', { url: URL_ }, S);
  await sleep(6000);
  const expr = fs.readFileSync(EXPR_FILE, 'utf8');
  const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true }, S);
  console.log('result:', JSON.stringify(r.result));
  if (r.exceptionDetails) console.log('EXCEPTION:', JSON.stringify(r.exceptionDetails).slice(0, 600));
  child.kill('SIGKILL'); process.exit(0);
})();
