/**
 * reCAPTCHA 测试站（Cloudflare Worker）
 *
 * 目的：给 reCAPTCHA 相关的实验提供**完全可控**的对照目标（Turnstile 靶站见 worker.js）。
 * 代码只有一份，所有配置都从环境变量读取，代码里不写死任何 sitekey / action。
 * 两个维度：
 *   RECAPTCHA_EDITION  classic（经典版）/ enterprise（reCAPTCHA Enterprise）：
 *                      决定页面脚本、校验接口和凭据类型
 *   RECAPTCHA_VERSION  v2（复选框）/ v3（评分）：决定页面形态
 *
 * 路由：
 *   GET  /            落地页。v2：渲染复选框挂件（size=invisible 时不显示，点按钮才执行）；
 *                     v3：脚本加载后自动执行一次 execute，可点按钮重新执行
 *   POST /verify      拿 token 调 Google 校验，按配置比对 action / 分数，**把原始返回一并回传**
 *   GET  /api/config  返回非敏感配置（edition / 版本 / sitekey / action / 分数下限），供测试脚本对齐
 *   GET  /api/session    当前会话：target_pass 是否成立、cf_clearance 在不在、ip/colo/ua
 *   GET  /api/clearance  回显收到的 cf_clearance（长度 + sha256 前 16 字节，不泄露整串）
 *   GET  /api/clearance-check?target=&cookie=
 *                        反查：带（或指定）cf_clearance 去请求一个外部 target，报告 cf-mitigated。
 *                        Worker 不能 fetch 自己所在的 zone（1042），target 必须是外部地址。
 *   GET  /api/protected  必须 /verify 拿到 target_pass 才返回的业务数据
 *   GET  /health      存活探针
 *
 * 和 worker.js 一样，/verify 返回里 ok 与 raw 是分开的：「token 拿到了但站点不认」
 * （token 无效 / 分数不够 / action 没对上）和「token 根本没拿到」是两回事。
 *
 * token 字段名用 reCAPTCHA 表单默认的 g-recaptcha-response，同时也接受 token。
 *
 * clearance / target_pass 这几个端点和 worker.js 里的相同，但两个 worker 各自独立、不共享代码：
 * worker.js 已经部署在线上靶站，改它有风险。
 */

// 经典版：脚本 api.js（全局 grecaptcha），校验走 siteverify，凭据是 secret
const CLASSIC_JS = 'https://www.google.com/recaptcha/api.js';
const CLASSIC_VERIFY = 'https://www.google.com/recaptcha/api/siteverify';
// Enterprise：脚本 enterprise.js（全局 grecaptcha.enterprise），校验走 assessments 接口，凭据是 API key
const ENTERPRISE_JS = 'https://www.google.com/recaptcha/enterprise.js';
const ENTERPRISE_ASSESSMENTS = 'https://recaptchaenterprise.googleapis.com/v1/projects';

function esc(value) {
  return String(value == null ? '' : value).replace(/[&<>"']/g, (ch) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  }[ch]));
}

function config(env) {
  const edition =
    String(env.RECAPTCHA_EDITION || 'classic').trim().toLowerCase() === 'enterprise' ? 'enterprise' : 'classic';
  const version = String(env.RECAPTCHA_VERSION || 'v2').trim().toLowerCase() === 'v3' ? 'v3' : 'v2';
  const size = ['normal', 'compact', 'invisible'].includes(env.RECAPTCHA_SIZE) ? env.RECAPTCHA_SIZE : 'normal';
  const score = Number(env.MIN_SCORE);
  return {
    edition,
    version,
    sitekey: env.RECAPTCHA_SITEKEY || '',
    name: env.SITE_NAME || 'reCAPTCHA Test Site',
    tag: env.SITE_TAG || '',
    // 经典版的凭据
    secret: env.RECAPTCHA_SECRET || '',
    // Enterprise 的凭据：项目 ID 和 API key
    projectId: (env.RECAPTCHA_PROJECT_ID || '').trim(),
    apiKey: env.RECAPTCHA_API_KEY || '',
    // size / theme 只对 v2 有意义
    size,
    theme: env.RECAPTCHA_THEME === 'dark' ? 'dark' : 'light',
    // action / minScore / enforceAction 只对 v3 有意义
    action: env.RECAPTCHA_ACTION || '',
    minScore: Number.isFinite(score) ? Math.min(1, Math.max(0, score)) : 0.5,
    enforceAction: env.ENFORCE_ACTION === '1',
  };
}

function page(cfg) {
  const isV3 = cfg.version === 'v3';
  const isEnterprise = cfg.edition === 'enterprise';
  const apiJs = isEnterprise ? ENTERPRISE_JS : CLASSIC_JS;
  const scriptUrl = isV3
    ? `${apiJs}?render=${encodeURIComponent(cfg.sitekey)}&onload=__rcOnWidget`
    : `${apiJs}?onload=__rcOnWidget&render=explicit`;
  const opts = isV3
    ? { sitekey: cfg.sitekey, action: cfg.action }
    : { sitekey: cfg.sitekey, theme: cfg.theme, size: cfg.size };
  // 「重新执行」按钮：v3 每次都要重新 execute；v2 只有隐形形态需要手动触发
  const showRunButton = isV3 || cfg.size === 'invisible';
  const runLabel = isV3 ? '重新执行' : '执行校验';
  const meta = `edition <code>${isEnterprise ? 'enterprise' : 'classic'}</code>
    &nbsp;&middot;&nbsp; version <code>${isV3 ? 'v3' : 'v2'}</code><br>
    ${isV3
      ? `action <code>${esc(cfg.action || '(空)')}</code><br>
    分数下限 <code>${cfg.minScore}</code>
    &nbsp;&middot;&nbsp; 服务端校验 action <code>${cfg.enforceAction ? '是' : '否'}</code>`
      : `size <code>${esc(cfg.size)}</code>
    &nbsp;&middot;&nbsp; theme <code>${esc(cfg.theme)}</code>`}`;

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(cfg.name)}</title>
<style>
  body { font-family: -apple-system, system-ui, "Segoe UI", sans-serif; margin: 0; padding: 40px 24px;
         background: #f6f7f9; color: #14161a; }
  main { max-width: 620px; margin: 0 auto; background: #fff; border-radius: 10px; padding: 28px 30px;
         box-shadow: 0 1px 3px rgba(0,0,0,.08); }
  h1 { font-size: 19px; margin: 0 0 4px; }
  .tag { display: inline-block; font-size: 12px; padding: 2px 8px; border-radius: 99px;
         background: #eef1f5; color: #55606f; margin-bottom: 18px; }
  .meta { font-size: 13px; color: #55606f; line-height: 1.9; margin-bottom: 20px; }
  .meta code { background: #eef1f5; padding: 1px 5px; border-radius: 4px; }
  #recaptcha-container { margin: 18px 0; min-height: 78px; }
  button { font-size: 14px; padding: 9px 18px; border-radius: 7px; border: 1px solid #cfd6df;
           background: #14161a; color: #fff; cursor: pointer; }
  button + button { margin-left: 8px; }
  button:disabled { opacity: .45; cursor: not-allowed; }
  pre { background: #0f1115; color: #d7dde6; padding: 14px; border-radius: 8px; font-size: 12px;
        overflow-x: auto; white-space: pre-wrap; word-break: break-all; }
  .ok { color: #1a7f45; } .bad { color: #c0392b; }
</style>
</head>
<body>
<main>
  <h1>${esc(cfg.name)}</h1>
  <span class="tag">${esc(cfg.tag || 'test')}</span>
  <div class="meta">
    sitekey <code>${esc(cfg.sitekey || '(未配置)')}</code><br>
    ${meta}
  </div>

  <div id="recaptcha-container"></div>

  <form id="f" method="post" action="/verify">
    <input type="hidden" id="g-recaptcha-response" name="g-recaptcha-response" value="">
    <button type="submit" id="submit" disabled>提交校验</button>
    ${showRunButton ? `<button type="button" id="run">${runLabel}</button>` : ''}
  </form>

  <pre id="out">等待 token…</pre>
</main>
<script>
(function () {
  var IS_V3 = ${isV3 ? 'true' : 'false'};
  var IS_ENTERPRISE = ${isEnterprise ? 'true' : 'false'};
  var opts = ${JSON.stringify(opts)};
  var out = document.getElementById('out');
  var hidden = document.getElementById('g-recaptcha-response');
  var submit = document.getElementById('submit');
  var runBtn = document.getElementById('run');

  // Enterprise 的脚本把接口挂在 grecaptcha.enterprise 下，经典版挂在 grecaptcha 下
  function api() { return IS_ENTERPRISE ? grecaptcha.enterprise : grecaptcha; }

  function line(s) { out.textContent = s; }

  window.__rcEvents = [];
  window.__rcToken = '';
  function log(kind, value) {
    window.__rcEvents.push({ t: Date.now(), kind: kind, value: String(value || '') });
    line(window.__rcEvents.map(function (e) {
      return '+' + (e.t - window.__rcEvents[0].t) + 'ms ' + e.kind + ' ' + e.value.slice(0, 80);
    }).join('\\n'));
  }

  function verify() {
    out.textContent = '校验中…';
    fetch('/verify', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ token: hidden.value })
    }).then(function (r) { return r.json(); }).then(function (data) {
      out.textContent = JSON.stringify(data, null, 2);
      out.className = data.ok ? 'ok' : 'bad';
    }).catch(function (err) { out.textContent = '请求失败: ' + err; });
  }

  function onToken(token) {
    hidden.value = token;
    window.__rcToken = token;
    submit.disabled = !token;
    log('token', token);
    // v2 隐形形态没有可点的复选框，拿到 token 后直接校验
    if (!IS_V3 && opts.size === 'invisible') verify();
  }

  window.__rcOnWidget = function () {
    var G = api();
    if (IS_V3) {
      window.__rcExecute = function () {
        log('execute', opts.action);
        var params = opts.action ? { action: opts.action } : undefined;
        G.execute(opts.sitekey, params).then(function (token) {
          onToken(token);
        }).catch(function (err) { log('error', (err && err.message) || err); });
      };
      G.ready(function () { log('ready', ''); window.__rcExecute(); });
      return;
    }
    try {
      window.__rcWidget = G.render('recaptcha-container', {
        sitekey: opts.sitekey,
        theme: opts.theme,
        size: opts.size,
        callback: onToken,
        'expired-callback': function () {
          hidden.value = '';
          window.__rcToken = '';
          submit.disabled = true;
          log('expired', '');
        },
        'error-callback': function () { log('error', ''); }
      });
      log('render', String(window.__rcWidget));
    } catch (err) {
      log('render-error', (err && err.message) || err);
    }
  };

  document.getElementById('f').addEventListener('submit', function (ev) {
    ev.preventDefault();
    verify();
  });

  if (runBtn) runBtn.addEventListener('click', function () {
    if (IS_V3) { window.__rcExecute(); return; }
    if (opts.size === 'invisible' && window.__rcWidget !== undefined) api().execute(window.__rcWidget);
  });
})();
</script>
<script src="${esc(scriptUrl)}" async defer></script>
</body>
</html>`;
}

// 经典版校验：表单 POST 到 siteverify
async function verifyClassic(cfg, token, ip) {
  const form = new URLSearchParams();
  form.append('secret', cfg.secret);
  form.append('response', token);
  if (ip) form.append('remoteip', ip);
  const res = await fetch(CLASSIC_VERIFY, { method: 'POST', body: form });
  return res.json();
}

// Enterprise 校验：JSON POST 到 assessments。API key 走请求头，不放进 URL。
// expectedAction 只有在服务端要校验 action 时才带：带了 Google 就会比对，不一致时 token 直接判无效。
async function assessEnterprise(cfg, token) {
  const event = { token, siteKey: cfg.sitekey };
  if (cfg.version === 'v3' && cfg.enforceAction && cfg.action) event.expectedAction = cfg.action;
  const res = await fetch(`${ENTERPRISE_ASSESSMENTS}/${encodeURIComponent(cfg.projectId)}/assessments`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-goog-api-key': cfg.apiKey },
    body: JSON.stringify({ event }),
  });
  return res.json();
}

async function verifyToken(cfg, token, ip) {
  const raw = cfg.edition === 'enterprise'
    ? await assessEnterprise(cfg, token)
    : await verifyClassic(cfg, token, ip);

  // 两种返回的字段名不一样，先归一：valid（token 是否有效）、score / action（只有评分形态才有）
  const fact = cfg.edition === 'enterprise'
    ? {
        valid: raw.tokenProperties?.valid === true,
        score: typeof raw.riskAnalysis?.score === 'number' ? raw.riskAnalysis.score : null,
        action: raw.tokenProperties?.action,
      }
    : {
        valid: raw.success === true,
        score: typeof raw.score === 'number' ? raw.score : null,
        action: raw.action,
      };
  const isV3 = cfg.version === 'v3';
  const actionMatch = isV3 && cfg.enforceAction ? fact.action === cfg.action : null;
  const scoreOk = isV3 ? fact.score !== null && fact.score >= cfg.minScore : null;
  const ok =
    fact.valid &&
    (actionMatch === null || actionMatch === true) &&
    (scoreOk === null || scoreOk === true);

  return {
    ok,
    raw,
    actionMatch,
    scoreOk,
    expected: { action: cfg.action, minScore: isV3 ? cfg.minScore : null },
  };
}

function json(data, status, extraHeaders) {
  return new Response(JSON.stringify(data, null, 2), {
    status: status || 200,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'no-store',
      ...(extraHeaders || {}),
    },
  });
}

/* ------------------------------------------------ clearance / pass 相关工具 */

function cookieSecret(env) {
  return env.COOKIE_SECRET || 'ts-site-dev-secret-change-me';
}

async function verifyPass(request, secret) {
  const raw = getCookie(request, 'target_pass');
  if (!raw) return false;
  const [expStr, sig] = raw.split('.');
  const exp = Number(expStr);
  if (!exp || exp < Math.floor(Date.now() / 1000)) return false;
  return timingSafeEqual(sig || '', await hmacHex(secret, `pass.${exp}`));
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
    'raw', new TextEncoder().encode(secret),
    { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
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

export default {
  async fetch(request, env) {
    const cfg = config(env);
    const url = new URL(request.url);
    const ip = request.headers.get('CF-Connecting-IP') || '';

    if (url.pathname === '/health') {
      return json({
        ok: true, provider: 'recaptcha', edition: cfg.edition, version: cfg.version,
        name: cfg.name, tag: cfg.tag,
      });
    }

    if (url.pathname === '/api/config') {
      // 故意只暴露公开信息：secret / API key / 项目 ID 绝不出站
      return json({
        provider: 'recaptcha',
        edition: cfg.edition,
        version: cfg.version,
        name: cfg.name,
        tag: cfg.tag,
        sitekey: cfg.sitekey,
        size: cfg.size,
        theme: cfg.theme,
        action: cfg.action,
        minScore: cfg.version === 'v3' ? cfg.minScore : null,
        enforceAction: cfg.enforceAction,
      });
    }

    if (url.pathname === '/api/session') {
      const passed = await verifyPass(request, cookieSecret(env));
      const clearance = getCookie(request, 'cf_clearance');
      return json({
        passed,
        name: cfg.name,
        tag: cfg.tag,
        cf_clearance: clearance ? { present: true, length: clearance.length } : { present: false },
        ip, colo: request.cf?.colo || null,
        ua: request.headers.get('user-agent') || null,
        ts: Date.now(),
      });
    }

    if (url.pathname === '/api/clearance') {
      const value = getCookie(request, 'cf_clearance');
      if (!value) return json({ present: false, cf_clearance: null });
      return json({
        present: true, length: value.length,
        sha256_16: (await sha256Hex(value)).slice(0, 32),
        ip, colo: request.cf?.colo || null, ts: Date.now(),
      });
    }

    if (url.pathname === '/api/clearance-check') {
      const target = url.searchParams.get('target') || env.CHECK_TARGET || '';
      const override = url.searchParams.get('cookie');
      if (!target) {
        return json({
          ok: false, reason: 'need-target',
          hint: '传 ?target=https://某个CF保护的外部地址（不能是本站，Worker 自请求会 1042）',
        }, 400);
      }
      const headers = {};
      if (override) headers.cookie = `cf_clearance=${override}`;
      try {
        const r = await fetch(target, { headers, cf: { cacheTtl: 0 } });
        const mitigated = r.headers.get('cf-mitigated');
        const body = (await r.text()).slice(0, 200);
        return json({
          ok: r.status === 200 && !mitigated, probed_url: target,
          status: r.status, cf_mitigated: mitigated, body,
          used_cookie: override ? 'overridden' : 'current-request', ts: Date.now(),
        });
      } catch (err) {
        return json({ ok: false, error: String(err) }, 502);
      }
    }

    if (url.pathname === '/api/protected') {
      if (!(await verifyPass(request, cookieSecret(env)))) {
        return json({ ok: false, reason: 'not-verified' }, 403);
      }
      return json({ ok: true, tag: cfg.tag, ip, ts: Date.now() });
    }

    if (url.pathname === '/verify') {
      let token = '';
      if (request.method === 'GET') {
        token = url.searchParams.get('token') || url.searchParams.get('g-recaptcha-response') || '';
      } else {
        const ct = request.headers.get('content-type') || '';
        if (ct.includes('application/json')) {
          const body = await request.json().catch(() => ({}));
          token = body.token || body['g-recaptcha-response'] || '';
        } else {
          const body = await request.formData().catch(() => null);
          token = body ? (body.get('token') || body.get('g-recaptcha-response') || '') : '';
        }
      }
      if (!token) return json({ ok: false, error: 'missing token' }, 400);
      const missing = cfg.edition === 'enterprise'
        ? (!cfg.projectId || !cfg.apiKey) && 'RECAPTCHA_PROJECT_ID / RECAPTCHA_API_KEY 未配置'
        : !cfg.secret && 'RECAPTCHA_SECRET 未配置';
      if (missing) return json({ ok: false, error: missing }, 500);
      try {
        const result = await verifyToken(cfg, token, ip);
        const raw = result.raw;
        console.log('[verify]', JSON.stringify({
          tag: cfg.tag, edition: cfg.edition, version: cfg.version, accepted: result.ok, tokenLen: token.length,
          action: raw.action !== undefined ? raw.action : raw.tokenProperties?.action,
          score: raw.score !== undefined ? raw.score : raw.riskAnalysis?.score,
          hostname: raw.hostname !== undefined ? raw.hostname : raw.tokenProperties?.hostname,
          codes: raw['error-codes'],
          invalidReason: raw.tokenProperties?.invalidReason,
          apiError: raw.error ? `${raw.error.status}: ${raw.error.message}` : undefined,
        }));
        if (result.ok) {
          const ttl = 30 * 60;
          const exp = Math.floor(Date.now() / 1000) + ttl;
          const sig = await hmacHex(cookieSecret(env), `pass.${exp}`);
          return json(result, 200, {
            'set-cookie': `target_pass=${exp}.${sig}; Path=/; Max-Age=${ttl}; HttpOnly; Secure; SameSite=Lax`,
          });
        }
        return json(result);
      } catch (err) {
        return json({ ok: false, error: 'Google 校验请求失败: ' + err.message }, 502);
      }
    }

    if (url.pathname === '/' || url.pathname === '/index.html') {
      return new Response(page(cfg), {
        headers: { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' },
      });
    }

    return json({ ok: false, error: 'not found' }, 404);
  },
};
