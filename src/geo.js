import { fetchTextViaProxy } from './proxy.js';

export const GEO_PROVIDERS = [
  { name: 'ipinfo', url: 'https://ipinfo.io/json' },
  { name: 'ipwho', url: 'https://ipwho.is/' },
  { name: 'ipapi', url: 'https://ipapi.co/json/' },
];

export function isValidTimezone(value) {
  if (typeof value !== 'string') return false;
  const timezone = value.trim();
  if (!timezone) return false;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: timezone }).format(new Date(0));
    return true;
  } catch {
    return false;
  }
}

export function extractTimezoneFromGeo(data) {
  if (!data || typeof data !== 'object') return null;
  const candidates = [
    data.timezone,
    data.timezone && typeof data.timezone === 'object' ? data.timezone.id : null,
    data.timeZone,
    data.tz,
  ];
  for (const candidate of candidates) {
    if (isValidTimezone(candidate)) return candidate.trim();
  }
  return null;
}

/**
 * 通过当前默认出口（WARP / DEFAULT_PROXY / 直连）查询出口 IP 的 IANA 时区。
 * 返回 null 表示所有 provider 都失败；调用方应保留浏览器原生时区。
 */
export async function detectTimezone({
  proxy = null,
  timeoutMs = 5000,
  insecure = false,
  fetchText = fetchTextViaProxy,
  logger = null,
} = {}) {
  const timeout = Math.max(500, Number(timeoutMs) || 5000);
  for (const provider of GEO_PROVIDERS) {
    try {
      const text = await fetchText(proxy, provider.url, timeout, insecure);
      const data = JSON.parse(text);
      const timezone = extractTimezoneFromGeo(data);
      if (timezone) {
        return {
          timezone,
          provider: provider.name,
          exitIp: data.ip || data.query || null,
        };
      }
      logger?.debugLog?.(`[Timezone] ${provider.name} 返回结果中没有有效时区`);
    } catch (err) {
      logger?.debugLog?.(`[Timezone] ${provider.name} 查询失败：${err && err.message ? err.message : err}`);
    }
  }
  return null;
}
