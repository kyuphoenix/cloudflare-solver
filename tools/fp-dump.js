// 极简 CDP 指纹采集器：Windows / Linux 通用，用于对比两边浏览器指纹差异
// 用法: node fp-dump.js <chromePath> <outJson>
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const os = require('os');
const fs = require('fs');

const chromePath = process.argv[2];
const outJson = process.argv[3] || 'fp.json';
const PORT = 9222 + Math.floor(Math.random() * 500);
const userDataDir = path.join(os.tmpdir(), 'fp-prof-' + Date.now());

function get(url) {
  return new Promise((res, rej) => {
    http.get(url, r => { let d = ''; r.on('data', c => d += c); r.on('end', () => res(d)); }).on('error', rej);
  });
}
const sleep = ms => new Promise(r => setTimeout(r, ms));

const FP_JS = `(() => {
  const out = {};
  const n = navigator;
  out.ua = n.userAgent;
  out.platform = n.platform;
  out.vendor = n.vendor;
  out.hardwareConcurrency = n.hardwareConcurrency;
  out.deviceMemory = n.deviceMemory;
  out.languages = n.languages;
  out.language = n.language;
  out.maxTouchPoints = n.maxTouchPoints;
  out.pluginsLen = n.plugins.length;
  out.plugins = [...n.plugins].map(p => p.name + '::' + p.filename);
  out.mimeTypesLen = n.mimeTypes.length;
  out.pdfViewerEnabled = n.pdfViewerEnabled;
  out.webdriver = n.webdriver;
  out.cookieEnabled = n.cookieEnabled;
  out.onLine = n.onLine;
  out.dnt = n.doNotTrack;
  out.screen = {
    w: screen.width, h: screen.height, aw: screen.availWidth, ah: screen.availHeight,
    cd: screen.colorDepth, pd: screen.pixelDepth, dpr: devicePixelRatio,
    ori: screen.orientation && screen.orientation.type
  };
  out.innerWH = [innerWidth, innerHeight];
  out.outerWH = [outerWidth, outerHeight];
  out.tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
  out.tzOffset = new Date().getTimezoneOffset();
  out.locale = Intl.DateTimeFormat().resolvedOptions().locale;

  // ---- 字体探测 ----
  const probe = 'mmmmmmmmmmlli1|WQ@';
  const base = ['monospace', 'sans-serif', 'serif'];
  const c = document.createElement('canvas').getContext('2d');
  const meas = (font) => { c.font = '72px ' + font; return c.measureText(probe).width; };
  const baseW = base.map(meas);
  const candidates = ['Arial','Arial Black','Arial Narrow','Arial Unicode MS','Calibri','Cambria','Candara','Comic Sans MS','Consolas','Constantia','Corbel','Courier New','DejaVu Sans','DejaVu Serif','DejaVu Sans Mono','Ebrima','Franklin Gothic Medium','Gabriola','Gadugi','Georgia','Impact','Javanese Text','Leelawadee UI','Lucida Console','Lucida Sans Unicode','Malgun Gothic','Microsoft Himalaya','Microsoft JhengHei','Microsoft New Tai Lue','Microsoft PhagsPa','Microsoft Sans Serif','Microsoft Tai Le','Microsoft YaHei','Microsoft Yi Baiti','MingLiU-ExtB','Mongolian Baiti','MS Gothic','MV Boli','Myanmar Text','Nirmala UI','Palatino Linotype','Segoe MDL2 Assets','Segoe Print','Segoe Script','Segoe UI','Segoe UI Emoji','Segoe UI Historic','Segoe UI Symbol','SimSun','Sitka','Sylfaen','Symbol','Tahoma','Times New Roman','Trebuchet MS','Verdana','Webdings','Wingdings','Yu Gothic','Noto Sans','Noto Serif','Liberation Sans','Liberation Serif','Liberation Mono','Ubuntu','Cantarell','Fira Sans','Roboto','Droid Sans','WenQuanYi Micro Hei','Noto Sans CJK SC','Source Han Sans','Helvetica','Helvetica Neue','Nimbus Sans','FreeSans','FreeSerif','DFKai-SB','SimHei','KaiTi','FangSong','Noto Color Emoji','EmojiOne Color','Apple Color Emoji'];
  const found = [];
  for (const f of candidates) {
    for (let i = 0; i < base.length; i++) {
      if (meas('"' + f + '",' + base[i]) !== baseW[i]) { found.push(f); break; }
    }
  }
  out.fontsFound = found;
  out.fontsCount = found.length;

  // ---- canvas 文本渲染指纹 ----
  const cc = document.createElement('canvas'); cc.width = 300; cc.height = 80;
  const cx = cc.getContext('2d');
  cx.textBaseline = 'alphabetic'; cx.fillStyle = '#f60'; cx.fillRect(0, 0, 300, 80);
  cx.fillStyle = '#069'; cx.font = '17px "Arial"'; cx.fillText('Cloudflare Turnstile 指纹 mmMWWL', 2, 20);
  cx.fillStyle = 'rgba(102,204,0,0.7)'; cx.font = '19px "Times New Roman"'; cx.fillText('Cloudflare Turnstile 指纹 mmMWWL', 4, 45);
  out.canvasText = cc.toDataURL().slice(-120);
  // 几何绘线（GPU/抗锯齿差异）
  const cc2 = document.createElement('canvas'); cc2.width = 200; cc2.height = 60;
  const c2 = cc2.getContext('2d');
  c2.beginPath(); c2.arc(50, 30, 25, 0, Math.PI * 2); c2.stroke();
  c2.beginPath(); c2.arc(120, 30, 20, 0, Math.PI * 1.5); c2.stroke();
  out.canvasGeom = cc2.toDataURL().slice(-120);
  // 中文渲染
  const cc3 = document.createElement('canvas'); cc3.width = 200; cc3.height = 40;
  const c3 = cc3.getContext('2d');
  c3.font = '18px sans-serif'; c3.fillText('验证您是真人中文字体', 2, 25);
  out.canvasCJK = cc3.toDataURL().slice(-120);
  out.cjkWidth = (() => { const t = document.createElement('canvas').getContext('2d'); t.font = '16px sans-serif'; return t.measureText('验证您是真人中文字体').width; })();
  out.cjkWidthFn = (() => { return document.createElement('canvas').getContext('2d').measureText('验证您是真人中文字体').width; })();

  // ---- WebGL ----
  try {
    const gl = document.createElement('canvas').getContext('webgl');
    const dbg = gl.getExtension('WEBGL_debug_renderer_info');
    out.webgl = {
      vendor: gl.getParameter(gl.VENDOR),
      renderer: gl.getParameter(gl.RENDERER),
      unmaskedVendor: dbg ? gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) : null,
      unmaskedRenderer: dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : null,
      version: gl.getParameter(gl.VERSION),
      shading: gl.getParameter(gl.SHADING_LANGUAGE_VERSION),
      maxTex: gl.getParameter(gl.MAX_TEXTURE_SIZE)
    };
  } catch (e) { out.webgl = 'ERR ' + e.message; }
  try {
    const gl2 = document.createElement('canvas').getContext('webgl2');
    out.webgl2ok = !!gl2;
  } catch (e) { out.webgl2ok = 'ERR'; }

  // ---- 音频 ----
  out.audio = (() => {
    try {
      const AC = window.OfflineAudioContext || window.webkitOfflineAudioContext;
      if (!AC) return 'no AC';
      const ctx = new AC(1, 44100, 44100);
      const osc = ctx.createOscillator(); osc.type = 'triangle'; osc.frequency.value = 10000;
      const comp = ctx.createDynamicsCompressor();
      osc.connect(comp); comp.connect(ctx.destination); osc.start(0);
      return 'pending';
    } catch (e) { return 'ERR ' + e.message; }
  })();

  // ---- 媒体设备 ----
  out.mediaDevices = !!(n.mediaDevices && n.mediaDevices.enumerateDevices);
  // ---- 其它 ----
  out.chrome = typeof window.chrome === 'object' ? Object.keys(window.chrome) : null;
  out.chromeRuntime = !!(window.chrome && window.chrome.runtime);
  out.notification = typeof Notification !== 'undefined' ? Notification.permission : null;
  out.permissions = typeof navigator.permissions !== 'undefined';
  out.storageEstimate = !!(n.storage && n.storage.estimate);
  out.gpu = !!(n.gpu);
  out.connection = n.connection ? { type: n.connection.type, eff: n.connection.effectiveType, rtt: n.connection.rtt, dl: n.connection.downlink } : null;
  out.appVersion = n.appVersion;
  out.oscpu = n.oscpu;
  out.buildID = n.buildID;
  out.pdfViewer = n.pdfViewerEnabled;
  out.userAgentData = n.userAgentData ? {
    brands: n.userAgentData.brands,
    mobile: n.userAgentData.mobile,
    platform: n.userAgentData.platform
  } : null;
  return JSON.stringify(out);
})()`;

const AUDIO_JS = `(async () => {
  const AC = window.OfflineAudioContext || window.webkitOfflineAudioContext;
  if (!AC) return 'none';
  const ctx = new AC(1, 5000, 44100);
  const osc = ctx.createOscillator(); osc.type = 'triangle'; osc.frequency.value = 10000;
  const comp = ctx.createDynamicsCompressor();
  comp.threshold.value = -50; comp.knee.value = 40; comp.ratio.value = 12;
  comp.attack.value = 0; comp.release.value = 0.25;
  osc.connect(comp); comp.connect(ctx.destination); osc.start(0);
  const buf = await ctx.startRendering();
  const ch = buf.getChannelData(0);
  let sum = 0;
  for (let i = 4500; i < 5000; i++) sum += Math.abs(ch[i]);
  return sum.toString();
})()`;

(async () => {
  const wsl = process.platform === 'linux';
  const args = [
    '--remote-debugging-port=' + PORT,
    '--user-data-dir=' + userDataDir,
    '--no-first-run', '--no-default-browser-check',
    '--window-size=1050,1000',
    '--disable-features=Translate,OptimizationHints',
  ];
  if (wsl) args.push('--no-sandbox', '--disable-dev-shm-usage');
  args.push('about:blank');

  const child = spawn(chromePath, args, { stdio: 'ignore', detached: false });
  let ver = null;
  for (let i = 0; i < 60; i++) {
    await sleep(500);
    try { ver = JSON.parse(await get(`http://127.0.0.1:${PORT}/json/version`)); if (ver) break; } catch (e) {}
  }
  if (!ver) { console.error('无法连接 CDP'); child.kill(); process.exit(1); }

  const ws = new WebSocket(ver.webSocketDebuggerUrl);
  let id = 0; const pending = new Map();
  const send = (method, params = {}, sessionId) => new Promise((res, rej) => {
    const mid = ++id; pending.set(mid, { res, rej });
    ws.send(JSON.stringify({ id: mid, method, params, sessionId }));
  });
  ws.onmessage = ev => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); }
  };
  await new Promise(r => ws.onopen = r);

  const { targetId } = await send('Target.createTarget', { url: 'https://example.com' });
  await sleep(2500);
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  await send('Runtime.enable', {}, sessionId);
  await sleep(1000);

  const ev = async (expr, awaitP = false) => {
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: awaitP }, sessionId);
    if (r.exceptionDetails) return 'EXC ' + JSON.stringify(r.exceptionDetails.exception && r.exceptionDetails.exception.description || r.exceptionDetails.text);
    return r.result.value;
  };

  const fp = JSON.parse(await ev(FP_JS));
  fp.audioFp = await ev(AUDIO_JS, true);
  fp.chromeVersion = ver.Browser;
  fp.platformOS = process.platform;

  fs.writeFileSync(outJson, JSON.stringify(fp, null, 2));
  console.log('written', outJson);
  ws.close();
  try { child.kill(); } catch (e) {}
  process.exit(0);
})();
