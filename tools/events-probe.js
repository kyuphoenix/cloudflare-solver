// 打开页面，直接读页面自己记录的 window.__tsEvents（挂件生命周期）
const { spawn } = require('child_process');
const http = require('http');
const WS = require('ws');
const C = process.argv[2], URL_ = process.argv[3];
const PORT = 9700 + Math.floor(Math.random() * 80);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (u) => new Promise((res) => http.get(u, (r) => { let d=''; r.on('data',(c)=>d+=c); r.on('end',()=>res(d)); }).on('error',()=>res('')));
(async () => {
  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`, `--user-data-dir=/tmp/ev${process.pid}`, '--window-size=1380,1000', 'about:blank'];
  if (process.env.HEADLESS !== '0') args.unshift('--headless=new');
  const child = spawn(C, args, { stdio: 'ignore' });
  let ver = null;
  for (let i = 0; i < 80; i++) { await sleep(300); try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
  await new Promise((r) => ws.onopen = r);
  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const S = att.sessionId;
  await send('Page.enable', {}, S); await send('Runtime.enable', {}, S);
  await send('Page.navigate', { url: URL_ }, S);
  for (let i = 0; i < 8; i++) {
    await sleep(2500);
    const r = await send('Runtime.evaluate', { returnByValue: true, expression: `JSON.stringify({
      ready: document.readyState,
      hasApi: !!(window.turnstile && window.turnstile.render),
      widget: String(window.__tsWidget || ''),
      token: String(window.__tsToken || '').slice(0, 40),
      iframes: document.querySelectorAll('iframe').length,
      bodyLen: document.body ? document.body.innerHTML.length : -1,
      events: (window.__tsEvents || []).map(function(e){return '+' + (e.t - (window.__tsEvents[0]||{t:e.t}).t) + 'ms ' + e.kind + ' ' + String(e.value||'').slice(0,60);})
    })` }, S);
    console.log(`[+${(i+1)*2.5}s]`, r.result.value);
    const hasTok = /"token":"[^"]{10,}/.test(r.result.value);
    if (hasTok) {
      const full = await send("Runtime.evaluate", { expression: "String(window.__tsToken || \"\")", returnByValue: true }, S);
      const tok = (full.result && full.result.value) || "";
      console.log("[token 全长]", tok.length, "chars");
      const body = JSON.stringify({ token: tok });
      try {
        const res = await fetch(new URL("/verify", URL_), { method: "POST",
          headers: { "content-type": "application/json" }, body });
        const j = await res.json();
        console.log("[VERIFY]", JSON.stringify({
          ok: j.ok, actionMatch: j.actionMatch, cdataMatch: j.cdataMatch,
          sv: j.siteverify ? { success: j.siteverify.success, action: j.siteverify.action,
                 cdata: j.siteverify.cdata, hostname: j.siteverify.hostname,
                 codes: j.siteverify["error-codes"] } : j,
        }));
      } catch (err) { console.log("[VERIFY] 失败:", err.message); }
      break;
    }
  }
  child.kill('SIGKILL'); process.exit(0);
})();
