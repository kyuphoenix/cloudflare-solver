// 打桩探针：不经过 solver，直接用 CDP 复现「假页面 + Fetch 拦截 + fulfill api.js」，
// 观测 window.turnstile / iframe / token 是否起来，以及 rch 请求是否返回。
//
// 用法: node tools/stub-probe.js <url> <sitekey> [action] [cdata]
// env:  HEADLESS=0  有头（默认 headless=new）
//       ITER=6      轮询次数（每次 2.5s）
//       PROFILE_DIR 独立 user-data-dir
//       TURNSTILE_JS  本地缓存的 api.js
//
// 注意：本探针连的是 browser 端再 attachToTarget，所以**所有页面域命令都必须带 sessionId**。
const { spawn } = require('child_process');
const fs = require('fs');
const http = require('http');
const WS = require('ws');

const URL_ = process.argv[2] || 'https://example.com/';
const SITEKEY = process.argv[3] || '';
const ACTION = process.argv[4] || '';
const CDATA = process.argv[5] || '';
const JS_FILE = process.env.TURNSTILE_JS || '/tmp/turnstile-api.js';
const ITER = Number(process.env.ITER || 6);
const HEADED = process.env.HEADLESS === '0';
const PORT = 9300 + Math.floor(Math.random() * 200);
const PROFILE = process.env.PROFILE_DIR || `/tmp/spb-${process.pid}`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  let js = '';
  try { js = fs.readFileSync(JS_FILE, 'utf8'); }
  catch (e) { console.log('[RESULT] token=0 render=0 reason=no-api-js'); process.exit(0); }

  const extra = (ACTION ? `,action:"${ACTION}"` : '') + (CDATA ? `,cData:"${CDATA}"` : '');
  const PAGEFILE = process.env.PAGE_FILE || '';
  const PAGE = PAGEFILE ? fs.readFileSync(PAGEFILE, 'utf8') : `<!DOCTYPE html><html><head><meta charset="utf-8"><title></title><script>
window.__tsTokenPromise = new Promise(function(r){ window.__tsResolve = r; });
window.__tsSetToken = function(t){ document.title='TOKEN:'+t; window.__tsToken=t; window.__tsResolve(t); };
window.__tsRender = function(){
  if (!window.turnstile || !window.turnstile.render) return setTimeout(window.__tsRender, 100);
  window.__tsWidget = window.turnstile.render('#c', { sitekey: '${SITEKEY}'${extra}, callback: window.__tsSetToken });
};
</script></head><body><div id="c"></div>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?onload=__tsRender&render=explicit" async defer></script>
</body></html>`;

  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${PROFILE}`, '--window-size=1380,1000', 'about:blank'];
  // PROXY=https://host:port —— Chrome 原生支持 HTTPS 代理
  if (process.env.PROXY) args.push(`--proxy-server=${process.env.PROXY}`);
  if (process.env.PROXY) console.log('[probe] proxy=' + process.env.PROXY.slice(0, 60));
  if (!HEADED) args.unshift('--headless=new');
  const chrome = spawn(process.env.CHROME_BIN || '/opt/chromium-bin/chrome-linux64/chrome', args,
    { stdio: 'ignore' });
  const cleanup = () => { try { chrome.kill('SIGKILL'); } catch (e) {} };
  process.on('exit', cleanup);

  const getJson = (u) => new Promise((res) => http.get(u, (r) => {
    let d = ''; r.on('data', (c) => (d += c)); r.on('end', () => res(d));
  }).on('error', () => res('')));

  let ver = null;
  for (let i = 0; i < 120; i++) {
    await sleep(200);
    try { ver = JSON.parse(await getJson(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {}
  }
  if (!ver) { console.log('[RESULT] token=0 render=0 reason=no-cdp'); cleanup(); process.exit(0); }

  const ws = new WS(ver.webSocketDebuggerUrl);
  let id = 0;
  const pend = new Map();
  const send = (m, p = {}, s) => new Promise((res, rej) => {
    const mid = ++id;
    if (s) pend.set(mid, { res, rej });
    else pend.set(mid, { res: res, rej: () => {} });
    ws.send(JSON.stringify({ id: mid, method: m, params: p, sessionId: s }));
  });

  let S = '';
  let hitDoc = 0, hitJs = 0, hitRch = 0, rchStatus = null;

  const b64 = (s) => Buffer.from(s).toString('base64');
  const handlePaused = (p) => {
    const url = p.request.url;
    const base = URL_.replace(/[?#].*$/, '').replace(/\/+$/, '');
    const reqBase = url.split('?')[0].replace(/\/+$/, '');
    const isDoc = p.resourceType === 'Document' && (reqBase === base || base.endsWith(reqBase));

    if (isDoc) {
      hitDoc++;
      send('Fetch.fulfillRequest', {
        requestId: p.requestId, responseCode: 200,
        responseHeaders: [{ name: 'content-type', value: 'text/html' }],
        body: b64(PAGE),
      }, S).catch(() => {});
    } else if (url.includes('challenges.cloudflare.com/turnstile') && url.includes('/api.js')) {
      hitJs++;
      send('Fetch.fulfillRequest', {
        requestId: p.requestId, responseCode: 200,
        responseHeaders: [{ name: 'content-type', value: 'application/javascript' }],
        body: b64(js),
      }, S).catch(() => {});
    } else if (url.includes('challenges.cloudflare.com')) {
      if (url.includes('/cdn-cgi/challenge-platform/')) hitRch++;
      send('Fetch.continueRequest', { requestId: p.requestId }, S).catch(() => {});
    } else if (url.startsWith('chrome-extension://')) {
      send('Fetch.continueRequest', { requestId: p.requestId }, S).catch(() => {});
    } else {
      send('Fetch.failRequest', { requestId: p.requestId, errorReason: 'Failed' }, S).catch(() => {});
    }
  };

  // 单一 message handler（上一版留了两个，事件被处理两遍）
  ws.on('message', (raw) => {
    let m;
    try { m = JSON.parse(raw); } catch (e) { return; }
    if (m.id && pend.has(m.id)) {
      const p = pend.get(m.id); pend.delete(m.id);
      if (m.error) p.rej(new Error(JSON.stringify(m.error))); else p.res(m.result);
      return;
    }
    if (m.method === 'Fetch.requestPaused') handlePaused(m.params);
    else if (m.method === 'Network.responseReceived') {
      const r = m.params.response;
      if (r && r.url && r.url.includes('/cdn-cgi/challenge-platform/')) rchStatus = r.status;
    }
  });
  await new Promise((r) => (ws.onopen = r));

  const t = await send('Target.createTarget', { url: 'about:blank' });
  const att = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  S = att.sessionId;

  await send('Page.enable', {}, S);
  await send('Runtime.enable', {}, S);
  await send('Network.enable', {}, S);

  // MOBILE=1：模拟 solver 那套移动设备指纹（竖屏 + Android UA），
  // 用来判断「假页面 + 真实 sitekey」失败是不是移动模拟造成的
  if (process.env.MOBILE === '1') {
    const ua = 'Mozilla/5.0 (Linux; Android 14; Pixel 9 Pro) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Mobile Safari/537.36';
    await send('Network.setUserAgentOverride', { userAgent: ua, acceptLanguage: 'en-US,en;q=0.9', platform: 'Linux armv81' }, S).catch(() => {});
    await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 }, S).catch(() => {});
    await send('Emulation.setDeviceMetricsOverride', {
      mobile: true, width: 412, height: 915, deviceScaleFactor: 2.625,
      screenWidth: 412, screenHeight: 915,
    }, S).catch(() => {});
    console.log('[probe] MOBILE emulation on');
  }
  await send('Fetch.enable', { patterns: [{ urlPattern: '*', requestStage: 'Request' }] }, S);

  const t0 = Date.now();
  await send('Page.navigate', { url: URL_ }, S);

  const ev = async (expr) => {
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true }, S).catch(() => null);
    return r && r.result ? r.result.value : '';
  };

  let tokenMs = 0, iframes = 0, bodyLen = -1, rendered = 0;
  for (let i = 0; i < ITER; i++) {
    await sleep(2500);
    // 兼容两种约定：独立探针的 __tsToken，和 solver 假页面的 __tsTokens / ts-response
    const dump = await ev(`JSON.stringify({
      w: String(window.__tsWidget || (window.__tsWidgetIds && window.__tsWidgetIds[0] && window.__tsWidgetIds[0][0]) || ''),
      tok: String(window.__tsToken || ((window.__tsTokens || []).filter(function(t){return t && t.length > 10;})[0]) || (document.querySelector('input[name="ts-response"]') || {}).value || ''),
      ifl: document.querySelectorAll('iframe').length,
      bl: document.body ? document.body.innerHTML.length : -1
    })`);
    if (!dump) continue;
    let d;
    try { d = JSON.parse(dump); } catch (e) { continue; }
    if (d.w) rendered = 1;
    iframes = d.ifl; bodyLen = d.bl;
    if (d.tok) { tokenMs = Date.now() - t0; break; }
  }

  // 拿到 token 后调 /verify，判断桩签出的 token 能否被服务端接受
  // （尤其 site-B：会比对 action/cData）
  let verify = '-', action = '', cdata = '', tokLen = 0;
  if (tokenMs) {
    const full = await ev(`String(window.__tsToken || '')`);
    tokLen = full ? full.length : 0;
    if (full && process.env.VERIFY !== '0') {
      try {
        const res = await fetch(new URL('/verify', URL_), {
          method: 'POST', headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ token: full }),
        });
        const j = await res.json();
        verify = j.ok ? 1 : 0;
        const sv = j.siteverify || {};
        action = sv.action === undefined ? '' : String(sv.action);
        cdata = sv.cdata === undefined ? '' : String(sv.cdata);
        if (j.ok === false && sv['error-codes'] && sv['error-codes'].length)
          verify = 'codes:' + sv['error-codes'].join('|');
      } catch (e) { verify = 'err'; }
    }
  }

  console.log(`[RESULT] token=${tokenMs ? 1 : 0} ms=${tokenMs} len=${tokLen} render=${rendered} verify=${verify} action=${JSON.stringify(action)} cdata=${JSON.stringify(cdata)} iframes=${iframes} bodyLen=${bodyLen} rch=${hitRch} rchStatus=${rchStatus === null ? '-' : rchStatus} doc=${hitDoc} js=${hitJs}`);
  cleanup();
  process.exit(0);
})();
