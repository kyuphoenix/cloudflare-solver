#!/usr/bin/env node
/**
 * 部署自检：确认 worker 真的起来了、secret 配对、/verify 链路通。
 *
 * 用法：
 *   node tools/test-sites/check.mjs https://ts-test-a.<子域>.workers.dev
 *   node tools/test-sites/check.mjs https://ts-test-b.<子域>.workers.dev
 *
 * 判定：
 *   /health        200 + ok:true            → worker 在线
 *   /api/config    sitekey 非空且非占位符   → sitekey 配好
 *   /verify 假 token 返回 siteverify 的 error-codes
 *                  含 invalid-input-secret → secret 配错
 *                  含 invalid-input-response → secret 配对正确（只是 token 假）
 *
 * 解释：假 token 必然验不过，我们要的是**错误码的类型**。
 *   invalid-input-secret  → secret 错
 *   invalid-input-response → secret 对，token 不合法（这是期望结果）
 */

const base = (process.argv[2] || '').replace(/\/+$/, '');
if (!base) {
  console.error('用法: node tools/test-sites/check.mjs <worker 地址>');
  process.exit(2);
}

const fail = (msg) => { console.log(`  ✗ ${msg}`); process.exitCode = 1; };
const ok = (msg) => console.log(`  ✓ ${msg}`);

async function getJson(path, init) {
  const res = await fetch(`${base}${path}`, init);
  const text = await res.text();
  let body;
  try { body = JSON.parse(text); } catch { body = { _raw: text.slice(0, 200) }; }
  return { status: res.status, body };
}

console.log(`检查 ${base}\n`);

// 1) health
try {
  const { status, body } = await getJson('/health');
  if (status === 200 && body.ok) ok(`worker 在线 (${body.name || '-'} / ${body.tag || '-'})`);
  else fail(`/health 异常: ${status} ${JSON.stringify(body).slice(0, 160)}`);
} catch (err) {
  fail(`连不上: ${err.message}`);
  process.exit(1);
}

// 2) config
let cfg = null;
try {
  const { status, body } = await getJson('/api/config');
  cfg = body;
  const key = String(body.sitekey || '');
  if (status !== 200) fail(`/api/config 返回 ${status}`);
  else if (!key || /REPLACE/i.test(key)) fail(`sitekey 未配置或仍是占位符: "${key}"`);
  else if (!/^[0-9A-Za-z_-]{20,}$/.test(key)) fail(`sitekey 形状可疑: "${key}"`);
  else ok(`sitekey 已配置: ${key}`);
  ok(`appearance=${body.appearance} action="${body.action || ''}" cData="${body.cdata || ''}" `
    + `enforceAction=${body.enforceAction} enforceCdata=${body.enforceCdata}`);
} catch (err) {
  fail(`/api/config 失败: ${err.message}`);
}

// 3) 落地页
try {
  const res = await fetch(`${base}/`);
  const html = await res.text();
  if (res.status !== 200) fail(`首页返回 ${res.status}`);
  else {
    const checks = [
      ['挂件容器', /id="widget"/.test(html)],
      ['显式 render api.js', /api\.js\?render=explicit/.test(html)],
      ['提交表单', /action="\/verify"/.test(html)],
      ['token 隐式域', /name="cf-turnstile-response"/.test(html)],
    ];
    for (const [name, pass] of checks) (pass ? ok : fail)(`首页 ${name}`);
    const sitekeyInHtml = (html.match(/"sitekey":"([^"]+)"/) || [])[1] || '';
    if (cfg && sitekeyInHtml && sitekeyInHtml !== cfg.sitekey) fail('首页渲染参数与 /api/config 不一致');
    else if (sitekeyInHtml) ok(`首页实际注入 sitekey: ${sitekeyInHtml}`);
  }
} catch (err) {
  fail(`首页请求失败: ${err.message}`);
}

// 4) verify + secret 配对判断
try {
  const { status, body } = await getJson('/verify', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ token: 'XXXXXXXX.DUMMY.INVALID.TOKEN' }),
  });
  const codes = (body.siteverify && body.siteverify['error-codes']) || [];
  if (status !== 200) fail(`/verify 返回 ${status}: ${JSON.stringify(body).slice(0, 160)}`);
  else if (codes.includes('invalid-input-secret')) fail(`secret 配错 (invalid-input-secret)`);
  else if (codes.includes('invalid-input-response')) {
    ok(`secret 配对正确（假 token 被拒: invalid-input-response）`);
    ok(`ok=${body.ok} actionMatch=${body.actionMatch} cdataMatch=${body.cdataMatch}`);
  } else if (codes.length === 0 && body.siteverify && body.siteverify.success) {
    fail(`假 token 竟然验过了 —— 这个 sitekey 可能是测试 key（1x…/2x…/3x…）`);
  } else {
    fail(`未预期的 siteverify 结果: ${JSON.stringify(codes)}`);
  }
} catch (err) {
  fail(`/verify 请求失败: ${err.message}`);
}

console.log('');
console.log(process.exitCode ? '结论：部署未就绪，按上面 ✗ 项修。' : '结论：部署就绪，可以拿去跑矩阵了。');
