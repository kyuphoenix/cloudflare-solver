// 环境变量解析：默认值/边界与 Rust 版保持一致。
import { resolveGpuProfile } from './gpu-spoof.js';

const env = process.env;

export function envStr(name, fallback = '') {
  const value = env[name];
  return value === undefined ? fallback : value;
}

export function envNonEmpty(name) {
  const value = env[name];
  if (value === undefined) return undefined;
  const trimmed = value.trim();
  return trimmed ? trimmed : undefined;
}

export function envInt(name, fallback) {
  const raw = env[name];
  if (raw === undefined) return fallback;
  const value = Number.parseInt(String(raw).trim(), 10);
  return Number.isFinite(value) ? value : fallback;
}

export function envBool(name, fallback) {
  const raw = env[name];
  if (raw === undefined) return fallback;
  switch (String(raw).trim().toLowerCase()) {
    case '1': case 'true': case 'yes': case 'on': return true;
    case '0': case 'false': case 'no': case 'off': return false;
    default: return fallback;
  }
}

export function shouldHeadless() {
  const raw = env.headless !== undefined ? env.headless : env.HEADLESS;
  if (raw === undefined) return true;
  return ['1', 'true', 'yes', 'on'].includes(String(raw).trim().toLowerCase());
}

export function parseTells(raw) {
  const tells = { ua: true, screen: true, pointer: true, scrollbars: true, audio: true };
  if (raw === undefined) return tells;
  const value = String(raw).trim().toLowerCase();
  if (value === '' || ['1', 'all', 'true', 'on', 'yes'].includes(value)) return tells;
  if (['0', 'off', 'false', 'no'].includes(value)) {
    return { ua: false, screen: false, pointer: false, scrollbars: false, audio: false };
  }
  const enabled = new Set(value.split(',').map((s) => s.trim()).filter(Boolean));
  for (const key of Object.keys(tells)) tells[key] = enabled.has(key);
  return tells;
}

export function parseNoEmu(raw) {
  if (raw === undefined || String(raw).trim() === '') return new Set(['all']);
  return new Set(String(raw).split(',').map((s) => s.trim().toLowerCase()).filter(Boolean));
}

export function parseApiKeys() {
  const raw = env.API_KEY;
  if (!raw) return [];
  return String(raw).split(',').map((s) => s.trim()).filter(Boolean);
}

export function loadConfig() {
  const maxBrowsersRaw = env.MAX_BROWSERS !== undefined && env.MAX_BROWSERS !== ''
    ? envInt('MAX_BROWSERS', 0)
    : envInt('BROWSERS', 2);
  const maxBrowsers = Math.min(16, Math.max(1, maxBrowsersRaw || 2));
  const tabs = Math.min(50, Math.max(1, envInt('TABS', 4)));

  const apiKeys = parseApiKeys();
  const headless = shouldHeadless();

  const windowRaw = env.TURNSTILE_WINDOW || '1380x1000';
  const match = /^\s*(\d+)\s*[xX,]\s*(\d+)\s*$/.exec(windowRaw);
  const window = match ? { width: Number(match[1]), height: Number(match[2]) } : { width: 1380, height: 1000 };

  const screenRaw = env.HEADLESS_SCREEN || '1920x1080';
  const sm = /^\s*(\d+)\s*[xX,]\s*(\d+)\s*$/.exec(screenRaw);
  const headlessScreen = sm ? { width: Number(sm[1]), height: Number(sm[2]) } : { width: 1920, height: 1080 };

  const turnstileUpdateIntervalMs = envInt('TURNSTILE_UPDATE_INTERVAL_MS', 6 * 60 * 60 * 1000);
  const gpuSpoof = envBool('GPU_SPOOF', true);
  const gpuProfile = gpuSpoof ? resolveGpuProfile(envNonEmpty('GPU_PROFILE') || 'random') : null;
  const explicitTimezone = envNonEmpty('DEVICE_TIMEZONE') || null;
  const autoTimezone = envBool('AUTO_TIMEZONE', true) && !explicitTimezone;
  const geoTimeoutMs = Math.min(30_000, Math.max(1_000, envInt('GEO_TIMEOUT_MS', 5_000)));

  return {
    port: envInt('PORT', 3000),
    apiKeys,
    dyno: envStr('DYNO', 'local'),
    debug: env.DEBUG !== undefined,
    maxBrowsers,
    tabs,
    prewarm: envBool('PREWARM_BROWSER', true),
    queueTimeoutMs: envInt('QUEUE_TIMEOUT_MS', 20_000),
    defaultTimeoutMs: envInt('timeOut', 29_000),
    proxyProbeTimeoutMs: Math.min(30_000, Math.max(1_000, envInt('PROXY_PROBE_TIMEOUT_MS', 5_000))),
    ipFetchTimeoutMs: envInt('IP_FETCH_TIMEOUT_MS', 2_500),
    geoTimeoutMs,
    defaultProxyRaw: envStr('DEFAULT_PROXY', '').trim(),
    proxyTlsInsecure: envBool('PROXY_TLS_INSECURE', false),
    warpEnabled: envBool('WARP', false) || envBool('WARP_EXIT', false),
    warpConfig: envNonEmpty('WARP_CONFIG') || envNonEmpty('WARP_STATE') || './warp-config.json',
    warpDeviceName: envNonEmpty('WARP_DEVICE_NAME') || 'cloudflare-solver',
    warpIpv6: envBool('WARP_IPV6', false),
    warpConnectPort: envInt('WARP_CONNECT_PORT', 443),
    warpPort: envInt('WARP_PORT', 0),
    usqueBin: envNonEmpty('USQUE_BIN'),
    headless,
    chromeBin: envNonEmpty('CHROME_BIN') || envNonEmpty('CHROME_PATH'),
    tells: parseTells(env.TURNSTILE_HEADLESS_TELLS),
    headlessScreen,
    window,
    fullFlags: envBool('TURNSTILE_FULL_FLAGS', false),
    minimalFlags: envBool('TURNSTILE_MINIMAL_FLAGS', false),
    extraFlags: envBool('TURNSTILE_EXTRA_FLAGS', false),
    deviceProfile: (env.TURNSTILE_DEVICE_PROFILE || 'desktop').trim().toLowerCase() === 'mobile' ? 'mobile' : 'desktop',
    noEmu: parseNoEmu(env.TURNSTILE_NO_EMU),
    timezone: explicitTimezone || (autoTimezone ? null : 'Asia/Kolkata'),
    timezoneExplicit: !!explicitTimezone,
    autoTimezone,
    webrtcLeakProtection: envBool('WEBRTC_LEAK_PROTECTION', true),
    gpuSpoof,
    gpuProfile,
    turnstile: {
      navWaitMs: envInt('TURNSTILE_NAV_WAIT_MS', 0),
      autoClick: envBool('TURNSTILE_AUTO_CLICK', true),
      clickDelayMs: Math.min(60_000, Math.max(0, envInt('TURNSTILE_CLICK_DELAY_MS', 4_000))),
      clickTimeoutMs: envInt('TURNSTILE_CLICK_TIMEOUT_MS', 8),
      clickActionTimeoutMs: envInt('TURNSTILE_CLICK_ACTION_TIMEOUT_MS', 250),
      clickMaxAttempts: Math.min(1_000, Math.max(1, envInt('TURNSTILE_CLICK_MAX_ATTEMPTS', 20))),
      tokenPollMs: Math.min(10_000, Math.max(100, envInt('TURNSTILE_TOKEN_POLL_MS', 400))),
      parallelism: Math.min(8, Math.max(1, envInt('TURNSTILE_PARALLELISM', 1))),
      staggerMs: Math.min(500, Math.max(0, envInt('TURNSTILE_STAGGER_MS', 0))),
      fetchAll: envBool('TURNSTILE_FETCH_ALL', true),
      dumpPage: env.TURNSTILE_DUMP_PAGE !== undefined,
      updateIntervalMs: turnstileUpdateIntervalMs,
    },
    recaptcha: {
      tokenPollMs: Math.min(10_000, Math.max(50, envInt('RECAPTCHA_TOKEN_POLL_MS', 250))),
    },
    iuam: {
      autoClick: envBool('IUAM_AUTO_CLICK', true),
      clickIntervalMs: Math.min(10_000, Math.max(200, envInt('IUAM_CLICK_INTERVAL_MS', 1_500))),
      clickOffset: parseOffset(env.IUAM_CLICK_OFFSET, [21, 33]),
      quietMs: Math.min(120_000, Math.max(0, envInt('IUAM_QUIET_MS', 12_000))),
      noFetch: envBool('IUAM_NO_FETCH', false),
      stubApiJs: envBool('IUAM_STUB_API_JS', false),
      debugDom: env.IUAM_DEBUG_DOM !== undefined,
      debugShot: env.IUAM_DEBUG_SHOT !== undefined,
    },
    columns: envInt('COLUMNS', 0),
  };
}

function parseOffset(raw, fallback) {
  if (!raw) return fallback;
  const parts = String(raw).split(',').map((s) => Number.parseFloat(s.trim()));
  if (parts.length === 2 && parts.every(Number.isFinite)) return parts;
  return fallback;
}
