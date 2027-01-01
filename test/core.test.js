import test from 'node:test';
import assert from 'node:assert/strict';
import { parseProxyString, proxyIdentity, toPlaywrightProxy } from '../src/proxy.js';
import {
  normalizeRouteUrl,
  isStubMainDocument,
  isRecaptchaMainDocument,
  titleLooksLikeChallenge,
} from '../src/solvers/common.js';
import { createHttpServer } from '../src/http-server.js';
import { TaskStore } from '../src/tasks.js';
import { makeLogger } from '../src/logger.js';
import { parseTells } from '../src/config.js';
import { buildLaunchArgs, buildContextOptions } from '../src/browser.js';
import { detectTimezone, extractTimezoneFromGeo, isValidTimezone } from '../src/geo.js';
import { buildGpuSpoofScript, DEFAULT_GPU_SPOOF, GPU_PROFILES, resolveGpuProfile } from '../src/gpu-spoof.js';

test('GPU spoof script carries realistic integrated GPU values', () => {
  const script = buildGpuSpoofScript();
  assert.match(script, /UNMASKED_VENDOR_WEBGL/);
  assert.match(script, /UNMASKED_RENDERER_WEBGL/);
  assert.match(script, /navigator\.gpu/);
  assert.ok(script.includes(DEFAULT_GPU_SPOOF.webglVendor));
  assert.ok(script.includes(DEFAULT_GPU_SPOOF.webglRenderer));
  assert.equal(DEFAULT_GPU_SPOOF.webgpuVendor, 'intel');
  assert.match(script, /function getParameter\(\) \{ \[native code\] \}/);
});

test('GPU profiles support fixed and random startup selection', () => {
  assert.ok(GPU_PROFILES.length >= 5);
  const ids = new Set(GPU_PROFILES.map((p) => p.id));
  assert.equal(ids.size, GPU_PROFILES.length);
  for (const p of GPU_PROFILES) {
    assert.ok(p.webglVendor && p.webglRenderer && p.webgpuVendor && p.webgpuArchitecture);
    const script = buildGpuSpoofScript(p);
    assert.ok(script.includes(p.webglRenderer));
    assert.ok(script.includes(p.webgpuVendor));
  }
  assert.equal(resolveGpuProfile('amd-radeon-780m').id, 'amd-radeon-780m');
  assert.equal(resolveGpuProfile('INTEL-IRIS-XE-TGL').id, 'intel-iris-xe-tgl');
  assert.ok(GPU_PROFILES.includes(resolveGpuProfile('random')));
  assert.throws(() => resolveGpuProfile('not-a-profile'), /Unknown GPU_PROFILE/);
});

test('proxy parsing and identity', () => {
  assert.deepEqual(parseProxyString('http://user:pass@host:8080'), {
    scheme: 'http', host: 'host', port: 8080, username: 'user', password: 'pass',
  });
  assert.deepEqual(parseProxyString('socks://127.0.0.1:1080'), {
    scheme: 'socks5', host: '127.0.0.1', port: 1080, username: undefined, password: undefined,
  });
  assert.deepEqual(parseProxyString('[::1]:3128'), {
    scheme: 'http', host: '::1', port: 3128, username: undefined, password: undefined,
  });
  assert.equal(parseProxyString('http://[2001:db8::1]:3128/path').host, '2001:db8::1');
  assert.throws(() => parseProxyString('ftp://host:21'), /unsupported proxy protocol/);
  assert.throws(() => parseProxyString('host'), /proxy URL must include/);
  const p = parseProxyString('https://u:p%40ss@proxy.example:443');
  assert.equal(p.password, 'p@ss');
  assert.equal(proxyIdentity(p), 'https://proxy.example:443|u|p@ss');
  assert.deepEqual(toPlaywrightProxy(p), { server: 'https://proxy.example:443', username: 'u', password: 'p@ss' });
});

test('stub route URL normalisation/matching', () => {
  assert.equal(normalizeRouteUrl('https://megaseek.dev/login?next=%2Fdashboard#keys'), 'https://megaseek.dev/login');
  assert.equal(normalizeRouteUrl('https://example.com/'), 'https://example.com');
  assert.equal(isStubMainDocument(
    'https://megaseek.dev/login?next=%2Fdashboard#keys',
    'https://megaseek.dev/login?next=%2Fdashboard',
    'Document',
  ), true);
  assert.equal(isStubMainDocument('https://example.com', 'https://example.com/', 'document'), true);
  assert.equal(isStubMainDocument('https://example.com', 'https://example.com', 'script'), false);
  assert.equal(isRecaptchaMainDocument('http://example.com/login', 'https://example.com/login', 'document'), true);
  assert.equal(titleLooksLikeChallenge('Just a moment...'), true);
  assert.equal(titleLooksLikeChallenge('My App'), false);
  assert.equal(titleLooksLikeChallenge(''), false);
});

function makeConfig() {
  return {
    apiKeys: ['k1', 'k2'],
    dyno: 'test-dyno',
    debug: false,
    defaultProxyRaw: '',
    maxBrowsers: 2,
    tabs: 4,
    queueTimeoutMs: 1000,
    defaultTimeoutMs: 29000,
  };
}

function startServer(config, pool, tasks) {
  const server = createHttpServer({ config, pool, tasks, logger: makeLogger(false) });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)));
}

async function api(server, path, opts = {}) {
  const port = server.address().port;
  const res = await fetch(`http://127.0.0.1:${port}${path}`, opts);
  const text = await res.text();
  let json;
  try { json = JSON.parse(text); } catch { json = text; }
  return { status: res.status, headers: res.headers, json };
}

test('HTTP health / auth / params / task lifecycle', async () => {
  const config = makeConfig();
  const solveCalls = [];
  const pool = {
    capacitySnapshot: () => ({ capacity: 8, available: 7, active: 1 }),
    solve: async (job) => {
      solveCalls.push(job);
      await new Promise((r) => setTimeout(r, 10));
      return { token: '1.test-token', elapsed_ms: 1234 };
    },
  };
  const tasks = new TaskStore(makeLogger(false));
  const server = await startServer(config, pool, tasks);
  try {
    let r = await api(server, '/health');
    assert.equal(r.status, 200);
    assert.deepEqual(r.json, { status: 'ok', dyno: 'test-dyno', capacity: 8, available: 7, active: 1 });
    assert.equal(r.headers.get('x-dyno'), 'test-dyno');

    r = await api(server, '/result?id=x');
    assert.equal(r.status, 401);
    assert.equal(r.json.errorCode, 'ERROR_KEY_DOES_NOT_EXIST');
    assert.match(r.headers.get('www-authenticate'), /Bearer/);

    r = await api(server, '/turnstile', { headers: { 'x-api-key': 'k1' } });
    assert.equal(r.status, 200);
    assert.equal(r.json.errorId, 1);
    assert.equal(r.json.errorCode, 'ERROR_WRONG_PAGEURL');
    assert.match(r.json.errorDescription, /missing url/);

    r = await api(server, '/recaptcha_v3?url=https%3A%2F%2Fexample.com&sitekey=6Le-x&action=bad-action', {
      headers: { authorization: 'Bearer k1' },
    });
    assert.equal(r.json.errorCode, 'ERROR_WRONG_PAGEURL');
    assert.match(r.json.errorDescription, /bad action parameter/);

    r = await api(server, '/turnstile', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-api-key': 'k1' },
      body: JSON.stringify({ url: 'https://example.com/login#frag', sitekey: '0x4AAAA', action: 'login' }),
    });
    assert.equal(r.json.errorId, 0);
    assert.ok(r.json.taskId);
    const taskId = r.json.taskId;

    // 任务按 API key 隔离：k2 看不到 k1 的任务
    r = await api(server, `/result?id=${taskId}&api_key=k2`);
    assert.equal(r.json.errorCode, 'ERROR_WRONG_CAPTCHA_ID');

    let result;
    for (let i = 0; i < 20; i++) {
      result = await api(server, `/result?id=${taskId}`, { headers: { 'x-api-key': 'k1' } });
      if (result.json.status !== 'processing') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.equal(result.json.errorId, 0);
    assert.equal(result.json.status, 'ready');
    assert.equal(result.json.solution.token, '1.test-token');
    assert.equal(result.json.elapsed_time, 1.23);
    assert.equal(solveCalls.length, 1);
    assert.equal(solveCalls[0].mode, 'turnstile');

    r = await api(server, '/unknown', { headers: { 'x-api-key': 'k1' } });
    assert.equal(r.status, 404);
    assert.equal(r.json.errorCode, 'ERROR_WRONG_PAGEURL');
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

test('GET query params and multi-api-key', async () => {
  const config = makeConfig();
  const pool = {
    capacitySnapshot: () => ({ capacity: 8, available: 8, active: 0 }),
    solve: async () => ({ cf_clearance: 'clear', cookies: [{ name: 'cf_clearance', value: 'clear' }], user_agent: 'UA', ip: '1.2.3.4', elapsed_ms: 100 }),
  };
  const tasks = new TaskStore(makeLogger(false));
  const server = await startServer(config, pool, tasks);
  try {
    const qs = new URLSearchParams({ url: 'https://example.com', timeout: '5' });
    let r = await api(server, `/cf_clearance?${qs}&api_key=k2`);
    assert.equal(r.json.errorId, 0);
    let result;
    for (let i = 0; i < 20; i++) {
      result = await api(server, `/result?id=${r.json.taskId}&api_key=k2`);
      if (result.json.status !== 'processing') break;
      await new Promise((res) => setTimeout(res, 20));
    }
    assert.equal(result.json.solution.cf_clearance.name, 'cf_clearance');
    assert.equal(result.json.solution.userAgent, 'UA');
    assert.equal(result.json.solution.user_agent, 'UA');
    assert.equal(result.json.solution.ip, '1.2.3.4');
    assert.equal(result.json.solution.cookies[0].domain, '');
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

test('no API_KEY keeps endpoints open', async () => {
  const config = { ...makeConfig(), apiKeys: [] };
  const pool = {
    capacitySnapshot: () => ({ capacity: 1, available: 1, active: 0 }),
    solve: async () => ({ token: 'x', elapsed_ms: 1 }),
  };
  const tasks = new TaskStore(makeLogger(false));
  const server = await startServer(config, pool, tasks);
  try {
    const r = await api(server, '/turnstile?url=https%3A%2F%2Fexample.com&sitekey=abc');
    assert.equal(r.status, 200);
    assert.equal(r.json.errorId, 0);
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});


test('headless tells parsing and launch args', () => {
  assert.equal(parseTells(undefined).ua, true);
  assert.equal(parseTells('').pointer, true);
  assert.equal(parseTells('0').ua, false);
  assert.equal(parseTells('false').screen, false);
  assert.equal(parseTells('ua,pointer').screen, false);
  assert.equal(parseTells('ua,pointer').ua, true);
  const base = {
    headless: true,
    tells: { ua: true, screen: true, pointer: true, scrollbars: true, audio: true },
    headlessScreen: { width: 1920, height: 1080 },
    fullFlags: false,
    minimalFlags: false,
    extraFlags: false,
    window: { width: 1380, height: 1000 },
  };
  const args = buildLaunchArgs(base);
  assert.ok(args.includes('--screen-info={1920x1080}'));
  assert.ok(args.includes('--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2'));
  assert.ok(args.includes('--force-webrtc-ip-handling-policy=disable_non_proxied_udp'));
  assert.ok(args.includes('--webrtc-ip-handling-policy=disable_non_proxied_udp'));
  const noWrtc = buildLaunchArgs({ ...base, webrtcLeakProtection: false });
  assert.ok(!noWrtc.some((a) => a.startsWith('--force-webrtc-ip-handling-policy=')));
  assert.ok(!noWrtc.some((a) => a.startsWith('--webrtc-ip-handling-policy=')));
  const noPointer = buildLaunchArgs({ ...base, tells: { ...base.tells, pointer: false } });
  assert.ok(!noPointer.some((a) => a.startsWith('--blink-settings=')));
  const headed = buildLaunchArgs({ ...base, headless: false });
  assert.ok(!headed.includes('--screen-info={1920x1080}'));
  assert.ok(!headed.some((a) => a.startsWith('--blink-settings=')));
});

test('timezone extraction and proxy geo lookup', async () => {
  assert.equal(isValidTimezone('America/Phoenix'), true);
  assert.equal(isValidTimezone('Not/AZone'), false);
  assert.equal(extractTimezoneFromGeo({ timezone: 'America/Phoenix' }), 'America/Phoenix');
  assert.equal(extractTimezoneFromGeo({ timezone: { id: 'Europe/London' } }), 'Europe/London');
  assert.equal(extractTimezoneFromGeo({}), null);

  const calls = [];
  const result = await detectTimezone({
    timeoutMs: 500,
    fetchText: async (_proxy, url) => {
      calls.push(url);
      if (url.includes('ipinfo')) throw new Error('blocked');
      return JSON.stringify({ ip: '1.2.3.4', timezone: { id: 'Europe/London' } });
    },
  });
  assert.equal(result.timezone, 'Europe/London');
  assert.equal(result.provider, 'ipwho');
  assert.equal(result.exitIp, '1.2.3.4');
  assert.equal(calls.length, 2);

  const failed = await detectTimezone({ timeoutMs: 500, fetchText: async () => 'not-json' });
  assert.equal(failed, null);
});

test('context applies resolved timezone while keeping other emulation off', () => {
  const config = {
    deviceProfile: 'desktop',
    noEmu: new Set(['all']),
    autoTimezone: true,
    timezone: 'America/Phoenix',
    timezoneExplicit: false,
    webrtcLeakProtection: true,
  };
  const browser = { version: () => 'Chrome/159.0.0.0' };
  const opts = buildContextOptions(config, browser);
  assert.equal(opts.timezoneId, 'America/Phoenix');
  assert.equal(opts.locale, undefined);
  assert.equal(opts.userAgent, undefined);

  const fixed = buildContextOptions({ ...config, autoTimezone: false, timezoneExplicit: true, timezone: 'Asia/Kolkata' }, browser);
  assert.equal(fixed.timezoneId, 'Asia/Kolkata');
  const noAuto = buildContextOptions({ ...config, autoTimezone: false, timezone: 'Asia/Kolkata' }, browser);
  assert.equal(noAuto.timezoneId, undefined);
});
