#!/usr/bin/env node
/**
 * cf_clearance 有效性验证：solver 现场解一个整页挑战，然后用**同一出口 + 同一 UA**
 * 带着 clearance 打靶站，看 CF 是否放行。
 *
 * 用法：
 *   node tools/test-sites/verify-clearance.mjs [TARGET] [SOLVER] [API_KEY] [PROXY]
 *
 *   TARGET  默认 https://t.kyuhou.org
 *   SOLVER  默认 http://127.0.0.1:3000
 *   API_KEY solver 的 x-api-key（没设就留空）
 *   PROXY   可选，socks5/http 代理串；必须和 solver 用同一条，否则出口 IP 不一致
 *
 * 判定：
 *   ✅ /api/clearance 带 cookie 返回 200 JSON、且不带 cookie 返回 403 挑战
 *      => clearance 真实有效，可复用
 */
const TARGET = process.argv[2] || 'https://ts-a.kyuhou.org';
const SOLVER = process.argv[3] || 'http://127.0.0.1:3000';
const API_KEY = process.argv[4] || '';
const PROXY = process.argv[5] || '';

const solverHeaders = {};
if (API_KEY) solverHeaders['x-api-key'] = API_KEY;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function solve() {
  const q = new URLSearchParams({ url: TARGET + '/', timeout: '90' });
  if (PROXY) q.set('proxy', PROXY);
  const r = await fetch(`${SOLVER}/cf_clearance?${q}`, { headers: solverHeaders });
  const { taskId } = await r.json();
  for (let i = 0; i < 120; i++) {
    await sleep(1000);
    const j = await (await fetch(`${SOLVER}/result?id=${taskId}`, { headers: solverHeaders })).json();
    if (j.status !== 'processing') {
      if (j.status !== 'ready') throw new Error(`solver failed: ${j.errorDescription || j.status}`);
      return j.solution;
    }
  }
  throw new Error('solver timeout');
}

async function probe(path, cookie, ua) {
  const headers = {};
  if (ua) headers['user-agent'] = ua;
  if (cookie) headers.cookie = `cf_clearance=${cookie}`;
  const r = await fetch(TARGET + path, { headers, redirect: 'manual' });
  const text = await r.text();
  const challenged = r.status === 403 && /Just a moment|challenge/i.test(text);
  return { status: r.status, challenged, body: text.slice(0, 200) };
}

async function main() {
  console.log('target:', TARGET);
  const sol = await solve();
  const cf = sol.cf_clearance?.value || '';
  const ua = sol.user_agent || '';
  console.log('solver ok, cf_clearance len =', cf.length, '| elapsed', sol.elapsed || sol.elapsed_time || '');
  console.log('ua:', ua);
  if (!cf) throw new Error('no cf_clearance in solution');

  const withCookie = await probe('/api/clearance', cf, ua);
  const without = await probe('/api/clearance', '', ua);
  console.log('with cookie   ->', withCookie.status, withCookie.body.replace(/\s+/g, ' ').slice(0, 140));
  console.log('without cookie->', without.status, without.challenged ? '(challenge)' : without.body.replace(/\s+/g, ' ').slice(0, 80));

  const ok = withCookie.status === 200 && without.status !== 200;
  console.log(ok ? '✅ clearance 有效（可复用）' : '❌ clearance 无效或被拒');
  process.exit(ok ? 0 : 1);
}

main().catch((e) => {
  console.error('❌', e.message);
  process.exit(1);
});
