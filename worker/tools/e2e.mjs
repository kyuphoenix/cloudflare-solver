#!/usr/bin/env node
/**
 * 靶站端到端自测：solver 出 token -> 靶站 verify -> 访问受保护接口
 *
 * 用法：
 *   node worker/tools/e2e.mjs [TARGET_URL] [SOLVER_URL] [API_KEY]
 * 默认：
 *   TARGET_URL = https://cf-target.850183221.workers.dev
 *   SOLVER_URL = http://127.0.0.1:3000
 *   API_KEY    = （空）
 *
 * 说明：CF 对 workers.dev 开了浏览器完整性检查，非浏览器 UA 会被 1010 拦掉，
 * 所以这里统一带一个 Chrome UA。
 */

const TARGET = process.argv[2] || 'https://cf-target.850183221.workers.dev';
const SOLVER = process.argv[3] || 'http://127.0.0.1:3000';
const API_KEY = process.argv[4] || '';
const SITEKEY = process.env.SITEKEY || '1x00000000000000000000AA';
const UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36';

const solverHeaders = { 'user-agent': UA };
if (API_KEY) solverHeaders['x-api-key'] = API_KEY;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function solveToken() {
  const q = new URLSearchParams({ url: TARGET + '/', sitekey: SITEKEY, timeout: '90' });
  const r = await fetch(`${SOLVER}/turnstile?${q}`, { headers: solverHeaders });
  if (!r.ok) throw new Error(`solver /turnstile -> HTTP ${r.status}`);
  const { taskId } = await r.json();
  console.log('task:', taskId);

  for (let i = 0; i < 120; i++) {
    await sleep(1000);
    const j = await (
      await fetch(`${SOLVER}/result?id=${taskId}`, { headers: solverHeaders })
    ).json();
    if (j.status !== 'processing') {
      if (j.status !== 'ready') throw new Error(`solver failed: ${j.errorDescription || j.status}`);
      console.log('solver ok, elapsed:', j.elapsed_time);
      return j.solution.token;
    }
  }
  throw new Error('solver timeout');
}

async function main() {
  const token = await solveToken();
  console.log('token:', token.slice(0, 40), `(len=${token.length})`);

  const vr = await fetch(`${TARGET}/api/verify`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'user-agent': UA },
    body: JSON.stringify({ token }),
  });
  const vj = await vr.json();
  console.log('verify:', vr.status, JSON.stringify(vj));

  const setCookie = vr.headers.getSetCookie?.() || [];
  const cookie = setCookie.map((c) => c.split(';')[0]).join('; ');

  const pr = await fetch(`${TARGET}/api/protected`, {
    headers: { 'user-agent': UA, ...(cookie ? { cookie } : {}) },
  });
  const pj = await pr.json();
  console.log('protected:', pr.status, JSON.stringify(pj));

  if (pr.status !== 200 || !pj.ok) {
    console.error('❌ 端到端失败');
    process.exit(1);
  }
  console.log('✅ 端到端通过：solver token 被靶站接受，受保护接口可访问');
}

main().catch((e) => {
  console.error('❌', e.message);
  process.exit(1);
});
