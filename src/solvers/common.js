export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function remainingMs(deadline) {
  return Math.max(0, deadline - Date.now());
}

// scheme://host/path only: query strings and fragments must not prevent the stub document match.
export function normalizeRouteUrl(raw) {
  const noFragment = String(raw || '').split('#')[0];
  const noQuery = noFragment.split('?')[0];
  return noQuery.replace(/\/+$/, '');
}

export function isStubMainDocument(targetUrl, requestUrl, resourceType) {
  if (String(resourceType || '').toLowerCase() !== 'document') return false;
  const target = normalizeRouteUrl(targetUrl);
  const request = normalizeRouteUrl(requestUrl);
  return request === target || target.endsWith(request) || request.endsWith(target);
}

function stripScheme(url) {
  const idx = url.indexOf('://');
  return idx >= 0 ? url.slice(idx + 3) : url;
}

export function isRecaptchaMainDocument(targetUrl, requestUrl, resourceType) {
  if (String(resourceType || '').toLowerCase() !== 'document') return false;
  const target = stripScheme(normalizeRouteUrl(targetUrl));
  const request = stripScheme(normalizeRouteUrl(requestUrl));
  return request === target || target.endsWith(request) || request.endsWith(target);
}

const CHALLENGE_MARKERS = [
  'just a moment',
  'attention required',
  'verify you are human',
  'verifying you are human',
  'checking your browser',
  '请稍候',
  '安全验证',
  '验证您是人类',
];

export function titleLooksLikeChallenge(title) {
  const lowered = String(title || '').toLowerCase();
  return CHALLENGE_MARKERS.some((marker) => lowered.includes(marker));
}

export async function waitForTimeout(ms) {
  await sleep(Math.max(0, ms));
}
