// 抓 cuttty 真实页面里 turnstile.render() 的实际参数（sitekey / action / cData）
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');
const WS = require('ws');

const chromePath = process.argv[2];
const url = process.argv[3];
const PORT = 9600 + Math.floor(Math.random() * 100);
const PROF = path.join(os.tmpdir(), 'tap-' + Date.now());
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (u) => new Promise((res) => http.get(u, (r) => { let d=''; r.on('data',(c)=>d+=c); r.on('end',()=>res(d)); }).on('error',()=>res('')));

// 1) 尽早 hook turnstile.render
const HOOK = `(function(){
  if (window.__hooked) return 'already';
  if (!window.turnstile) return 'no-api';
  window.__renderArgs = window.__renderArgs || [];
  var orig = window.turnstile.render;
  window.turnstile.render = function(target, opts) {
    try { window.__renderArgs.push({target: String(target), opts: JSON.parse(JSON.stringify(opts || {}))}); } catch(e) {}
    return orig.apply(this, arguments);
  };
  window.__hooked = true;
  return 'hooked';
})()`;

// 2) 提交落地页表单
const SUBMIT = `(function(){
  var forms = Array.prototype.slice.call(document.querySelectorAll('form'));
  var here = location.href.replace(/[?#].*$/,'');
  var best = null, bestScore = -999;
  forms.forEach(function(f){
    var a = (f.getAttribute('action')||'').replace(/[?#].*$/,'');
    var s = 0;
    if (a === here) s += 100;
    if (f.hasAttribute('data-ladder-target')) s += 30;
    if (/free/i.test(f.id||'')) s += 20;
    if (f.querySelector('input[name="_token"]')) s += 10;
    if (f.querySelector('input[name="to"]')) s -= 200;
    if (s > bestScore) { bestScore = s; best = f; }
  });
  if (!best) return 'no-form';
  if (best.requestSubmit) best.requestSubmit(); else best.submit();
  return 'submitted score=' + bestScore;
})()`;

const DUMP = `JSON.stringify({
  url: location.href,
  api: !!(window.turnstile && window.turnstile.render),
  hooked: !!window.__hooked,
  renderArgs: (window.__renderArgs || []).map(function(r){ return {target:r.target, sitekey:r.opts.sitekey, action:r.opts.action, cData:r.opts.cData}; }),
  divs: Array.prototype.map.call(document.querySelectorAll('.cf-turnstile,[data-sitekey]'), function(d){
    var a = {}; for (var i=0;i<d.attributes.length;i++) a[d.attributes[i].name]=d.attributes[i].value; return a;
  }),
  iframes: document.querySelectorAll('iframe').length
}, null, 1)`;

(async () => {
  const child = spawn(chromePath, ['--remote-debugging-port=' + PORT, '--user-data-dir=' + PROF,
    '--no-first-run', '--no-default-browser-check', '--no-sandbox', '--disable-dev-shm-usage',
    '--window-size=1380,1000', 'about:blank'], { stdio: 'ignore' });
  process.on('exit', () => { try { child.kill('SIGKILL'); } catch (e) {} });
  let ver = null;
  for (let i = 0; i < 80; i++) { await sleep(400); try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  if (!ver) { console.log('no cdp'); process.exit(1); }
  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
  await new Promise((r) => ws.onopen = r);
  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const S = att.sessionId;
  await send('Page.enable', {}, S); await send('Runtime.enable', {}, S);
  await send('Page.navigate', { url }, S);
  const ev = (expr) => send('Runtime.evaluate', { expression: expr, returnByValue: true }, S).then((r) => (r && r.result ? r.result.value : null)).catch(() => null);
  // hook 轮询
  for (let i = 0; i < 20; i++) { await sleep(500); const h = await ev(HOOK); if (h === 'hooked' || h === 'already') { console.log(`[hook] ${h} at ${(i+1)*0.5}s`); break; } }
  await sleep(800);
  console.log('[submit]', await ev(SUBMIT));
  for (let i = 0; i < 6; i++) { await sleep(3000); const d = await ev(DUMP); console.log(`---- +${(i+1)*3}s ----`); console.log(d); if (d && /"action"/.test(d) && !/"renderArgs": \[\]/.test(d)) break; }
  child.kill('SIGKILL'); process.exit(0);
})();
