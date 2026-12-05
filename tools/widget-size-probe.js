// 测量挂件真实渲染尺寸：容器 rect + shadow DOM 里 iframe 的 rect
// 用法: node widget-size-probe.js <chrome> <url> [PAGE_FILE]
const { spawn } = require('child_process');
const http = require('http');
const fs = require('fs');
const WS = require('ws');
const C = process.argv[2];
const URL_ = process.argv[3];
const PAGEFILE = process.argv[4] || '';
const PORT = 9800 + Math.floor(Math.random() * 80);
const PROFILE = process.env.PROFILE_DIR || `/tmp/ws-${process.pid}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const getJson = (u) => new Promise((res) => http.get(u, (r) => { let d=''; r.on('data',c=>d+=c); r.on('end',()=>res(d)); }).on('error',()=>res('')));

const MEASURE = `(function(){
  var el = document.querySelector('.cf-turnstile, #turnstile-container');
  function rect(o){ var r=o.getBoundingClientRect(); return Math.round(r.width)+'x'+Math.round(r.height); }
  var frames = [];
  (function walk(root, d){
    if (d > 3) return;
    var nodes = [];
    try { nodes = root.querySelectorAll('*'); } catch(e) { return; }
    nodes.forEach(function(n){
      if (n.tagName === 'IFRAME') frames.push('d'+d+':'+rect(n)+':'+String(n.src||'').slice(0,40));
      if (n.shadowRoot) walk(n.shadowRoot, d+1);
      if (n.tagName === 'IFRAME') { try { if (n.contentDocument) walk(n.contentDocument, d+1); } catch(e){} }
    });
  })(document, 0);
  return JSON.stringify({
    container: el ? rect(el) : 'none',
    style: el ? (el.getAttribute('style')||'') : '',
    frames: frames.slice(0, 4),
    frameCount: frames.length,
    bodyHtmlLen: document.body ? document.body.innerHTML.length : -1
  });
})()`;

(async () => {
  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`, `--user-data-dir=${PROFILE}`,
    '--window-size=1380,1000', 'about:blank'];
  if (process.env.HEADLESS !== '0') args.unshift('--headless=new');
  const child = spawn(C, args, { stdio: 'ignore' });
  let ver = null;
  for (let i = 0; i < 100; i++) { await sleep(200); try { ver = JSON.parse(await getJson(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  if (!ver) { console.log('[SIZE] no-cdp'); child.kill('SIGKILL'); process.exit(0); }
  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.on('message', (raw) => { const m = JSON.parse(raw); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } });
  await new Promise((r) => ws.onopen = r);
  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const S = att.sessionId;
  await send('Page.enable', {}, S); await send('Runtime.enable', {}, S); await send('Network.enable', {}, S);
  if (PAGEFILE) {
    const html = fs.readFileSync(PAGEFILE, 'utf8');
    const b64 = (s) => Buffer.from(s).toString('base64');
    ws.on('message', () => {});  // 事件已在上面处理
    // 注册拦截
    await send('Fetch.enable', { patterns: [{ urlPattern: '*', requestStage: 'Request' }] }, S);
    const handler = (raw) => {
      const m = JSON.parse(raw);
      if (m.method !== 'Fetch.requestPaused') return;
      const p = m.params;
      const isDoc = p.resourceType === 'Document';
      if (isDoc) send('Fetch.fulfillRequest', { requestId: p.requestId, responseCode: 200,
        responseHeaders: [{ name: 'content-type', value: 'text/html' }], body: b64(html) }, S).catch(()=>{});
      else if (p.request.url.includes('challenges.cloudflare.com')) send('Fetch.continueRequest', { requestId: p.requestId }, S).catch(()=>{});
      else send('Fetch.failRequest', { requestId: p.requestId, errorReason: 'Failed' }, S).catch(()=>{});
    };
    ws.on('message', handler);
  }
  await send('Page.navigate', { url: URL_ }, S);
  for (const secs of [3, 6, 10]) {
    await sleep(secs === 3 ? 3000 : 3000);
    const r = await send('Runtime.evaluate', { expression: MEASURE, returnByValue: true }, S).catch(() => null);
    console.log(`[SIZE +${secs}s]`, r && r.result ? r.result.value : 'err');
  }
  child.kill('SIGKILL'); process.exit(0);
})();
