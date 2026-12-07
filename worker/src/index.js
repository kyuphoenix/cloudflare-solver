/**
 * Cloudflare Worker 靶站
 * ------------------------------------------------------------
 * 用途：给 solver 做「有挑战 / 有校验」的测试目标。
 *
 * 路由：
 *   GET  /                    带 Turnstile 挂件的页面
 *   POST /api/verify          { token } -> siteverify，成功则下发签名 cookie target_pass
 *   GET  /api/session         当前会话状态（是否放行、cf_clearance 是否在）
 *   GET  /api/protected       必须放行才返回的「业务数据」
 *   GET  /api/clearance       回显收到的 cf_clearance（长度/摘要），用于确认 solver 的 cookie 真的送达
 *   GET  /api/clearance-check 反查：用当前/指定 cookie 向本站发子请求，报告 CF 是否放行（看 cf-mitigated）
 *   GET  /api/ping            内部用的极简端点（给 clearance-check 打）
 *
 * 环境变量：
 *   TURNSTILE_SITEKEY  页面用的 sitekey（默认官方测试 key，始终通过）
 *   TURNSTILE_SECRET   siteverify 用的 secret（默认官方测试 secret，始终通过）
 *   COOKIE_SECRET      给 target_pass 签名（不设则用内置默认值，仅测试用）
 *   SITE_NAME          页面标题
 */

const DEFAULT_SITEKEY = '1x00000000000000000000AA';
const DEFAULT_SECRET = '1x0000000000000000000000000000000AA';
const DEFAULT_COOKIE_SECRET = 'cf-target-dev-secret-change-me';
const PASS_TTL_SECONDS = 30 * 60;

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const cookieSecret = env.COOKIE_SECRET || DEFAULT_COOKIE_SECRET;

    switch (url.pathname) {
      case '/':
        return htmlPage(env);
      case '/api/cf':
        return json({ cf: request.cf || null, headers: Object.fromEntries(request.headers) });
      case '/api/ping':
        return json({ ok: true, ts: Date.now() });
      case '/api/verify':
        return handleVerify(request, env, cookieSecret);
      case '/api/session':
        return handleSession(request, env, cookieSecret);
      case '/api/protected':
        return handleProtected(request, cookieSecret);
      case '/api/clearance':
        return handleClearance(request);
      case '/api/clearance-check':
        return handleClearanceCheck(request, url, env);
      default:
        return new Response('Not Found', { status: 404 });
    }
  },
};

/* ------------------------------------------------------------------ 页面 */

function htmlPage(env) {
  const sitekey = env.TURNSTILE_SITEKEY || DEFAULT_SITEKEY;
  const name = env.SITE_NAME || 'CF Target';
  const html = `<!doctype html>
<html lang="zh">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escapeHtml(name)}</title>
<style>
  :root { color-scheme: light dark; }
  body { font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif; margin: 0; }
  main { max-width: 640px; margin: 8vh auto; padding: 0 20px; }
  h1 { font-size: 22px; margin: 0 0 4px; }
  p.sub { color: #666; margin: 0 0 24px; font-size: 14px; }
  .card { border: 1px solid #ddd; border-radius: 12px; padding: 20px; }
  pre { background: #f6f8fa; border-radius: 8px; padding: 12px; overflow: auto; font-size: 13px; }
  button { font: inherit; padding: 8px 14px; border-radius: 8px; border: 1px solid #ccc; background: #fff; cursor: pointer; }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-top: 12px; }
</style>
</head>
<body>
<main>
  <h1>${escapeHtml(name)}</h1>
  <p class="sub">Turnstile 靶站 · 用于校验打码/挑战链路</p>
  <div class="card">
    <form id="f" class="cf-turnstile" data-sitekey="${escapeHtml(sitekey)}" data-callback="onOk"></form>
    <div class="row">
      <button id="btn" type="button" disabled>提交校验</button>
      <span id="msg"></span>
    </div>
    <pre id="out">session: 未校验</pre>
  </div>
</main>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js" async defer></script>
<script>
  let token = '';
  window.onOk = (t) => { token = t; document.getElementById('btn').disabled = false; document.getElementById('msg').textContent = '已拿到 token'; };
  document.getElementById('btn').addEventListener('click', async () => {
    const r = await fetch('/api/verify', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ token }) });
    const j = await r.json();
    document.getElementById('out').textContent = 'verify: ' + JSON.stringify(j, null, 2);
    refresh();
  });
  async function refresh() {
    const r = await fetch('/api/session');
    const j = await r.json();
    document.getElementById('out').textContent = 'session: ' + JSON.stringify(j, null, 2);
  }
  refresh();
</script>
</body>
</html>`;
  return new Response(html, {
    headers: { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' },
  });
}

/* -------------------------------------------------------------- Turnstile */

async function handleVerify(request, env, cookieSecret) {
  if (request.method !== 'POST') return json({ success: false, reason: 'method' }, 405);
  let token = '';
  try {
    const body = await request.json();
    token = body.token || '';
  } catch {
    return json({ success: false, reason: 'bad-json' }, 400);
  }
  if (!token) return json({ success: false, reason: 'missing-token' }, 400);

  const secret = env.TURNSTILE_SECRET || DEFAULT_SECRET;
  const ip = request.headers.get('cf-connecting-ip') || '';
  const form = new FormData();
  form.append('secret', secret);
  form.append('response', token);
  if (ip) form.append('remoteip', ip);

  const res = await fetch('https://challenges.cloudflare.com/turnstile/v0/siteverify', {
    method: 'POST',
    body: form,
  });
  const out = await res.json();
  if (!out.success) {
    return json({ success: false, 'error-codes': out['error-codes'] || [] }, 403);
  }

  const exp = Math.floor(Date.now() / 1000) + PASS_TTL_SECONDS;
  const sig = await hmacHex(cookieSecret, `pass.${exp}`);
  const cookie = `target_pass=${exp}.${sig}; Path=/; Max-Age=${PASS_TTL_SECONDS}; HttpOnly; Secure; SameSite=Lax`;
  return json({ success: true, expiresAt: exp }, 200, { 'set-cookie': cookie });
}

async function handleSession(request, env, cookieSecret) {
  const passed = await verifyPass(request, cookieSecret);
  const clearance = getCookie(request, 'cf_clearance');
  return json({
    passed,
    cf_clearance: clearance ? { present: true, length: clearance.length } : { present: false },
    ip: request.headers.get('cf-connecting-ip') || null,
    colo: request.cf?.colo || null,
    ua: request.headers.get('user-agent') || null,
    ts: Date.now(),
  });
}

async function handleProtected(request, cookieSecret) {
  const passed = await verifyPass(request, cookieSecret);
  if (!passed) return json({ ok: false, reason: 'not-verified' }, 403);
  return json({
    ok: true,
    secret: 'you-have-passed-the-target',
    ip: request.headers.get('cf-connecting-ip') || null,
    ts: Date.now(),
  });
}

/* -------------------------------------------------------- cf_clearance 相关 */

// 把请求里的 cf_clearance 回显出来（只给长度+sha256 前 16 字节，避免泄露整串）
async function handleClearance(request) {
  const value = getCookie(request, 'cf_clearance');
  if (!value) {
    return json({ present: false, cf_clearance: null });
  }
  return json({
    present: true,
    length: value.length,
    sha256_16: (await sha256Hex(value)).slice(0, 32),
    ip: request.headers.get('cf-connecting-ip') || null,
    colo: request.cf?.colo || null,
  });
}

// 反查：带上（或指定）cf_clearance 去请求一个**外部** target，报告 CF 是否放行。
// 注意：Worker 不能 fetch 自己所在的 zone（会报 1042），所以默认 target 必须
// 指定成「同域名但从外部访问」的场景时请改用测试脚本从外面打，而不是在这里自请求。
// 这里给 ?target= 一个外部 URL（比如另一个 CF 保护的站点）才有意义。
async function handleClearanceCheck(request, url, env) {
  const target = url.searchParams.get('target') || env.CHECK_TARGET || '';
  const cookieOverride = url.searchParams.get('cookie'); // 可选：指定 cf_clearance 值
  if (!target) {
    return json({
      ok: false,
      reason: 'need-target',
      hint: '传 ?target=https://某个CF保护的外部地址（不能是本站，Worker 自请求会 1042）',
    }, 400);
  }

  const headers = {};
  if (cookieOverride) headers.cookie = `cf_clearance=${cookieOverride}`;

  let status = 0;
  let mitigated = null;
  let body = '';
  try {
    const r = await fetch(target, { headers, cf: { cacheTtl: 0 } });
    status = r.status;
    mitigated = r.headers.get('cf-mitigated');
    body = (await r.text()).slice(0, 200);
  } catch (e) {
    return json({ ok: false, error: String(e) }, 502);
  }

  return json({
    ok: status === 200 && !mitigated,
    probed_url: target,
    status,
    cf_mitigated: mitigated,
    body,
    used_cookie: cookieOverride ? 'overridden' : 'current-request',
    ts: Date.now(),
  });
}

/* ------------------------------------------------------------------ 工具 */

async function verifyPass(request, secret) {
  const raw = getCookie(request, 'target_pass');
  if (!raw) return false;
  const [expStr, sig] = raw.split('.');
  const exp = Number(expStr);
  if (!exp || exp < Math.floor(Date.now() / 1000)) return false;
  const expect = await hmacHex(secret, `pass.${exp}`);
  return timingSafeEqual(sig || '', expect);
}

function getCookie(request, name) {
  const header = request.headers.get('cookie') || '';
  for (const part of header.split(';')) {
    const idx = part.indexOf('=');
    if (idx < 0) continue;
    if (part.slice(0, idx).trim() === name) return part.slice(idx + 1).trim();
  }
  return null;
}

async function hmacHex(secret, message) {
  const key = await crypto.subtle.importKey(
    'raw',
    new TextEncoder().encode(secret),
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  );
  const sig = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(message));
  return toHex(sig);
}

async function sha256Hex(text) {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return toHex(digest);
}

function toHex(buffer) {
  return [...new Uint8Array(buffer)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

function timingSafeEqual(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

function json(obj, status = 200, extraHeaders = {}) {
  return new Response(JSON.stringify(obj, null, 2), {
    status,
    headers: { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store', ...extraHeaders },
  });
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}
