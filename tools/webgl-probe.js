// 探测不同 GL 旗标组合下 WebGL 是否可用、以及 renderer 字符串
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');

const chromePath = process.argv[2];
const extra = process.argv.slice(3);
const PORT = 9300 + Math.floor(Math.random() * 400);

const get = u => new Promise((res, rej) => http.get(u, r => { let d = ''; r.on('data', c => d += c); r.on('end', () => res(d)); }).on('error', rej));
const sleep = ms => new Promise(r => setTimeout(r, ms));

(async () => {
  const args = ['--remote-debugging-port=' + PORT, '--user-data-dir=' + path.join(os.tmpdir(), 'gl-' + Date.now()),
    '--no-first-run', '--no-default-browser-check', '--no-sandbox', '--disable-dev-shm-usage',
    '--window-size=1050,1000', ...extra, 'about:blank'];
  const child = spawn(chromePath, args, { stdio: 'ignore' });
  let ver = null;
  for (let i = 0; i < 60; i++) { await sleep(400); try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {} }
  if (!ver) { console.log(JSON.stringify({ flags: extra.join(' ') || '(none)', err: 'no cdp' })); child.kill(); process.exit(0); }
  const ws = new WebSocket(ver.webSocketDebuggerUrl);
  let id = 0; const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { res, rej }); ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s })); });
  ws.onmessage = e => { const m = JSON.parse(e.data); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
  await new Promise(r => ws.onopen = r);
  const { targetId } = await send('Target.createTarget', { url: 'https://example.com' });
  await sleep(2500);
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  await send('Runtime.enable', {}, sessionId);
  await sleep(800);
  const r = await send('Runtime.evaluate', {
    expression: `(() => {
      const o = {};
      try {
        const c = document.createElement('canvas');
        const gl = c.getContext('webgl');
        if (!gl) o.webgl = null; else {
          const d = gl.getExtension('WEBGL_debug_renderer_info');
          o.webgl = { v: gl.getParameter(gl.VENDOR), r: gl.getParameter(gl.RENDERER),
            uv: d && gl.getParameter(d.UNMASKED_VENDOR_WEBGL), ur: d && gl.getParameter(d.UNMASKED_RENDERER_WEBGL),
            ver: gl.getParameter(gl.VERSION) };
        }
      } catch (e) { o.webgl = 'ERR ' + e.message; }
      try { o.webgl2 = !!document.createElement('canvas').getContext('webgl2'); } catch (e) { o.webgl2 = 'ERR'; }
      try { o.webgpu = !!navigator.gpu; } catch (e) { o.webgpu = false; }
      try { const c2 = document.createElement('canvas'); const x = c2.getContext('2d'); o.c2d = !!x; if (x) { o.aa = x.getImageData(0,0,1,1).data.length; } } catch (e) { o.c2d = 'ERR'; }
      return JSON.stringify(o);
    })()`, returnByValue: true
  }, sessionId);
  console.log(JSON.stringify({ flags: extra.join(' ') || '(none)', res: JSON.parse(r.result.value) }));
  ws.close(); try { child.kill(); } catch (e) {}
  process.exit(0);
})();
