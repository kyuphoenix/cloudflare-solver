// 独立复现桩页面：不经过 solver，直接用 CDP 做一遍 Fetch 拦截 + 本地页面，
// 看 window.turnstile / iframe 是否起来。用法: node tools/stub-probe.js <url> <sitekey>
const { spawn } = require('child_process');
const WS = require('ws');

const URL_ = process.argv[2] || 'https://cuttty.com/lFSRAlC';
const SITEKEY = process.argv[3] || '0x4AAAAAAABnHbN4cNchLhd_';
const ACTION = process.argv[4] || '';
const CDATA = process.argv[5] || '';
const extra = (ACTION ? ',action:"' + ACTION + '"' : '') + (CDATA ? ',cData:"' + CDATA + '"' : '');
console.log('[probe] sitekey=' + SITEKEY + ' action=' + (ACTION||'-') + ' cData=' + (CDATA||'-'));
const CHROME = process.env.CHROME_BIN || '/opt/chromium-bin/chrome-linux64/chrome';
const PORT = 9333;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  const headed = process.env.HEADLESS === '0';
  const args = ['--no-sandbox', `--remote-debugging-port=${PORT}`,
    '--user-data-dir=' + (process.env.PROFILE_DIR || ('/tmp/stub-probe' + process.pid)), '--window-size=1380,1000', 'about:blank'];
  if (!headed) args.unshift('--headless=new');
  console.log('[probe] headed=' + headed);
  const chrome = spawn(CHROME, args, { stdio: 'ignore', env: process.env });
  await sleep(2500);

  const targets = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
  const page = targets.find((t) => t.type === 'page');
  const ws = new WS(page.webSocketDebuggerUrl);
  const pending = new Map();
  let id = 0;
  const events = [];
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
    else if (msg.method) { events.push(msg); onEvent(msg); }
  };
  const call = (method, params = {}) => new Promise((res) => {
    const mid = ++id; pending.set(mid, res); ws.send(JSON.stringify({ id: mid, method, params }));
  });
  await new Promise((r) => ws.onopen = r);

  const PAGE_HTML = `<!DOCTYPE html><html><head><script>
window.__tsTokenPromise = new Promise(function(r){ window.__tsResolve = r; });
window.__tsSetToken = function(t){ document.title='TOKEN:'+t; window.__tsResolve(t); };
window.__tsRender = function(){
  if (!window.turnstile || !window.turnstile.render) return setTimeout(window.__tsRender, 100);
  window.__tsWidget = window.turnstile.render('#c', { sitekey: '${SITEKEY}'${extra}, callback: window.__tsSetToken });
};
</script></head><body><div id="c"></div>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?onload=__tsRender&render=explicit" async defer></script>
</body></html>`;

  let fulfilledDoc = false, fulfilledJs = false, failedOther = 0;
  function onEvent(msg) {
    if (msg.method !== 'Fetch.requestPaused') return;
    const p = msg.params;
    const url = p.request.url;
    const isDoc = p.resourceType === 'Document' && url.replace(/[?#].*$/, '').replace(/\/+$/, '').endsWith(URL_.replace(/[?#].*$/, '').replace(/\/+$/, ''));
    const body = (txt, ct) => call('Fetch.fulfillRequest', {
      requestId: p.requestId, responseCode: 200,
      responseHeaders: [{ name: 'content-type', value: ct }],
      body: Buffer.from(txt).toString('base64'),
    });
    console.log('[req]', p.resourceType, url.slice(0,110));
    if (isDoc) { fulfilledDoc = true; body(PAGE_HTML, 'text/html'); }
    else if (url.includes('challenges.cloudflare.com/turnstile') && url.includes('/api.js')) { fulfilledJs = true; body(TURNSTILE_JS, 'application/javascript'); }
    else if (url.includes('challenges.cloudflare.com') || url.includes('/cdn-cgi/challenge-platform/')) call('Fetch.continueRequest', { requestId: p.requestId });
    else { failedOther++; console.log('[fail]', url.slice(0,120)); call('Fetch.failRequest', { requestId: p.requestId, errorReason: 'Failed' }); }
  }

  const TURNSTILE_JS = require('fs').readFileSync('/tmp/turnstile-api.js', 'utf8');
  console.log(`[probe] api.js len=${TURNSTILE_JS.length}`);

  await call('Page.enable');
  await call('Runtime.enable');
  await call('Fetch.enable', { patterns: [{ urlPattern: '*', requestStage: 'Request' }] });
  await call('Page.navigate', { url: URL_ });

  for (let i = 0; i < 12; i++) {
    await sleep(2500);
    const r = await call('Runtime.evaluate', {
      expression: `JSON.stringify({title:document.title,ready:document.readyState,
        ts: typeof window.turnstile, render: window.turnstile && typeof window.turnstile.render,
        widget: typeof window.__tsWidget, iframes: document.querySelectorAll('iframe').length,
        bodyLen: document.body ? document.body.innerHTML.length : -1})`,
      returnByValue: true, timeout: 4000,
    });
    console.log(`[+${(i + 1) * 2.5}s] ${r.result && r.result.result ? r.result.result.value : JSON.stringify(r).slice(0, 200)}`);
    if (r.result && r.result.result && /TOKEN:/.test(r.result.result.value)) { console.log('[probe] TOKEN 拿到'); break; }
  }
  const fin = await call('Runtime.evaluate', { expression: `JSON.stringify({iframes:document.querySelectorAll("iframe").length, bodyLen:document.body?document.body.innerHTML.length:-1, token:/TOKEN:/.test(document.title)})`, returnByValue: true });
  console.log(`[RESULT] sitekey=${SITEKEY} headed=${headed} ${fin.result.result.value} doc=${fulfilledDoc} js=${fulfilledJs}`);
  chrome.kill('SIGKILL');
  process.exit(0);
})();
