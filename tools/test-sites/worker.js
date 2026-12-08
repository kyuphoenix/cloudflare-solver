/**
 * Turnstile 测试站（Cloudflare Worker）
 *
 * 目的：给 solver / 打桩探针提供**完全可控**的对照目标。
 * 所有 Turnstile 配置都从环境变量读取，代码里不写死任何 sitekey / action / cdata。
 *
 * 路由：
 *   GET  /            带 Turnstile 挂件的落地页（显式 render，参数全部来自 env）
 *   POST /verify      拿 token 调 siteverify，并按配置校验 action / cdata
 *   GET  /api/config  返回非敏感配置（sitekey / action / cdata / 期望值），供测试脚本对齐
 *   GET  /api/session    当前会话：target_pass 是否成立、cf_clearance 在不在、ip/colo/ua
 *   GET  /api/clearance  回显收到的 cf_clearance（长度 + sha256 前 16 字节，不泄露整串）
 *   GET  /api/clearance-check?target=&cookie=
 *                        反查：带（或指定）cf_clearance 去请求一个外部 target，报告 cf-mitigated。
 *                        Worker 不能 fetch 自己所在的 zone（1042），target 必须是外部地址。
 *   GET  /api/protected  必须 /verify 拿到 target_pass 才返回的业务数据
 *   GET  /health      存活探针
 *
 * 关键设计：/verify 会把 siteverify 的**原始返回**一并回传。
 * 这样「token 拿到了但站点不认」和「token 根本没拿到」能被区分开 ——
 * 这正是打桩实验里必须分开的两个变量。
 */

const SITEVERIFY = 'https://challenges.cloudflare.com/turnstile/v0/siteverify';

function esc(value) {
  return String(value == null ? '' : value).replace(/[&<>"']/g, (ch) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  }[ch]));
}

function config(env) {
  return {
    sitekey: env.TURNSTILE_SITEKEY || '',
    secret: env.TURNSTILE_SECRET || '',
    name: env.SITE_NAME || 'Turnstile Test Site',
    appearance: env.WIDGET_APPEARANCE || 'always',
    theme: env.WIDGET_THEME || 'light',
    language: env.WIDGET_LANGUAGE || 'en',
    action: env.WIDGET_ACTION || '',
    cdata: env.WIDGET_CDATA || '',
    enforceAction: env.ENFORCE_ACTION === '1',
    enforceCdata: env.ENFORCE_CDATA === '1',
    // 允许 /verify 用任意 secret 之外的方式描述自己，纯粹给测试脚本看
    tag: env.SITE_TAG || '',
  };
}

function page(cfg) {
  const renderOptions = {
    sitekey: cfg.sitekey,
    theme: cfg.theme,
    language: cfg.language,
    appearance: cfg.appearance,
  };
  if (cfg.action) renderOptions.action = cfg.action;
  if (cfg.cdata) renderOptions.cData = cfg.cdata;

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
  #turnstile-container { margin: 18px 0; min-height: 70px; }
  button { font-size: 14px; padding: 9px 18px; border-radius: 7px; border: 1px solid #cfd6df;
           background: #14161a; color: #fff; cursor: pointer; }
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
    appearance <code>${esc(cfg.appearance)}</code>
    &nbsp;&middot;&nbsp; action <code>${esc(cfg.action || '(空)')}</code>
    &nbsp;&middot;&nbsp; cData <code>${esc(cfg.cdata || '(空)')}</code><br>
    服务端校验 action <code>${cfg.enforceAction ? '是' : '否'}</code>
    &nbsp;&middot;&nbsp; cData <code>${cfg.enforceCdata ? '是' : '否'}</code>
  </div>

  <div id="turnstile-container" class="cf-turnstile"
       data-sitekey="${esc(cfg.sitekey)}"
       data-theme="${esc(cfg.theme)}"
       data-language="${esc(cfg.language)}"
       data-appearance="${esc(cfg.appearance)}"></div>

  <form id="f" method="post" action="/verify">
    <input type="hidden" id="cf-turnstile-response" name="cf-turnstile-response" value="">
    <button type="submit" id="submit" disabled>提交校验</button>
  </form>

  <pre id="out">等待 token…</pre>
</main>
<script>
(function () {
  var opts = ${JSON.stringify(renderOptions)};
  var out = document.getElementById('out');
  var hidden = document.getElementById('cf-turnstile-response');
  var submit = document.getElementById('submit');

  function line(s) { out.textContent = s; }

  window.__tsEvents = [];
  function log(kind, value) {
    window.__tsEvents.push({ t: Date.now(), kind: kind, value: String(value || '') });
    line(window.__tsEvents.map(function (e) {
      return '+' + (e.t - window.__tsEvents[0].t) + 'ms ' + e.kind + ' ' + e.value.slice(0, 80);
    }).join('\\n'));
  }

  window.__tsOnWidget = function () {
    opts.callback = function (token) {
      hidden.value = token;
      submit.disabled = false;
      window.__tsToken = token;
      log('token', token);
    };
    opts['error-callback'] = function (code) { log('error', code); };
    opts['expired-callback'] = function () { log('expired', ''); };
    opts['before-interactive-callback'] = function () { log('before-interactive', ''); };
    opts['after-interactive-callback'] = function () { log('after-interactive', ''); };
    window.__tsWidget = window.turnstile.render('#turnstile-container', opts);
    log('render', String(window.__tsWidget));
  };

  document.getElementById('f').addEventListener('submit', function (ev) {
    ev.preventDefault();
    out.textContent = '校验中…';
    fetch('/verify', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ token: hidden.value })
    }).then(function (r) { return r.json(); }).then(function (data) {
      out.textContent = JSON.stringify(data, null, 2);
      out.className = data.ok ? 'ok' : 'bad';
    }).catch(function (err) { out.textContent = '请求失败: ' + err; });
  });
})();
</script>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=__tsOnWidget"
        async defer></script>
</body>
</html>`;
}

async function verifyToken(cfg, token, ip) {
  const form = new FormData();
  form.append('secret', cfg.secret);
  form.append('response', token);
  if (ip) form.append('remoteip', ip);
  const res = await fetch(SITEVERIFY, { method: 'POST', body: form });
  const raw = await res.json();

  const actionMatch = cfg.enforceAction ? raw.action === cfg.action : null;
  const cdataMatch = cfg.enforceCdata ? raw.cdata === cfg.cdata : null;
  const accepted =
    raw.success === true &&
    (actionMatch === null || actionMatch === true) &&
    (cdataMatch === null || cdataMatch === true);

  return { ok: accepted, siteverify: raw, actionMatch, cdataMatch, expected: { action: cfg.action, cdata: cfg.cdata } };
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
      return json({ ok: true, name: cfg.name, tag: cfg.tag });
    }

    if (url.pathname === '/api/config') {
      // 故意只暴露公开信息：secret 绝不出站
      return json({
        name: cfg.name, tag: cfg.tag, sitekey: cfg.sitekey,
        appearance: cfg.appearance, theme: cfg.theme, language: cfg.language,
        action: cfg.action, cdata: cfg.cdata,
        enforceAction: cfg.enforceAction, enforceCdata: cfg.enforceCdata,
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
        token = url.searchParams.get('token') || url.searchParams.get('cf-turnstile-response') || '';
      } else {
        const ct = request.headers.get('content-type') || '';
        if (ct.includes('application/json')) {
          const body = await request.json().catch(() => ({}));
          token = body.token || body['cf-turnstile-response'] || '';
        } else {
          const body = await request.formData().catch(() => null);
          token = body ? (body.get('token') || body.get('cf-turnstile-response') || '') : '';
        }
      }
      if (!token) return json({ ok: false, error: 'missing token' }, 400);
      if (!cfg.secret) return json({ ok: false, error: 'TURNSTILE_SECRET 未配置' }, 500);
      try {
        const result = await verifyToken(cfg, token, ip);
        console.log('[verify]', JSON.stringify({
          tag: cfg.tag, accepted: result.ok, tokenLen: token.length,
          action: result.siteverify.action, cdata: result.siteverify.cdata,
          hostname: result.siteverify.hostname, codes: result.siteverify['error-codes'],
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
        return json({ ok: false, error: 'siteverify 请求失败: ' + err.message }, 502);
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
