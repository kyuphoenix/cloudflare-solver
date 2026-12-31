import http from 'node:http';
import crypto from 'node:crypto';
import { ERROR_CODES, errorBody } from './errors.js';
import { parseProxyString } from './proxy.js';

const MAX_BODY_BYTES = 10 * 1024 * 1024;

function sanitizeHeader(value) {
  return String(value).replace(/[\r\n]/g, '');
}

function constantTimeEqual(expected, presented) {
  const a = Buffer.from(String(expected), 'utf8');
  const b = Buffer.from(String(presented), 'utf8');
  if (a.length !== b.length) return false;
  return crypto.timingSafeEqual(a, b);
}

function percentDecodeField(text) {
  try {
    return decodeURIComponent(String(text).replace(/\+/g, ' '));
  } catch {
    return String(text);
  }
}

function queryParam(query, name) {
  if (!query) return undefined;
  for (const pair of query.split('&')) {
    if (!pair) continue;
    const idx = pair.indexOf('=');
    const key = idx >= 0 ? pair.slice(0, idx) : pair;
    const value = idx >= 0 ? pair.slice(idx + 1) : '';
    if (percentDecodeField(key) === name) return percentDecodeField(value);
  }
  return undefined;
}

function presentedKey(method, headers, query) {
  const xApi = headers['x-api-key'];
  if (xApi !== undefined) {
    const value = String(Array.isArray(xApi) ? xApi[0] : xApi).trim();
    if (value) return value;
  }
  const auth = headers.authorization;
  if (auth !== undefined) {
    const value = String(Array.isArray(auth) ? auth[0] : auth).trim();
    const match = /^(\S+)\s+(.+)$/.exec(value);
    if (match && match[1].toLowerCase() === 'bearer') {
      const rest = match[2].trim();
      if (rest) return rest;
    }
  }
  const apiKey = queryParam(query, 'api_key');
  if (apiKey !== undefined && apiKey.trim()) return apiKey.trim();
  return '';
}

function responseHeaders(dyno, extra = {}) {
  return {
    'Content-Type': 'application/json; charset=utf-8',
    'X-Dyno': sanitizeHeader(dyno),
    Connection: 'close',
    ...extra,
  };
}

function sendJson(res, status, payload, dyno, extraHeaders = {}) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    ...responseHeaders(dyno, extraHeaders),
    'Content-Length': Buffer.byteLength(body),
  });
  res.end(body);
}

function sendError(res, status, code, description, dyno, extraHeaders = {}) {
  sendJson(res, status, errorBody(code, description), dyno, extraHeaders);
}

async function readBody(req) {
  const chunks = [];
  let total = 0;
  for await (const chunk of req) {
    total += chunk.length;
    if (total > MAX_BODY_BYTES) throw new Error('request body too large');
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString('utf8');
}

function parseJsonBody(body) {
  if (!body || !body.trim()) return null;
  try {
    const value = JSON.parse(body);
    return value && typeof value === 'object' && !Array.isArray(value) ? value : null;
  } catch {
    return null;
  }
}

function jsonFieldToString(value) {
  if (value === null || value === undefined) return undefined;
  if (typeof value === 'string') return value;
  if (typeof value === 'number') return Number.isInteger(value) ? String(value) : String(value);
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'object') return JSON.stringify(value);
  return undefined;
}

function param(method, query, jsonBody, name) {
  if (method === 'GET') return queryParam(query, name);
  if (jsonBody && Object.prototype.hasOwnProperty.call(jsonBody, name)) {
    const value = jsonFieldToString(jsonBody[name]);
    if (value !== undefined) return value;
  }
  return queryParam(query, name);
}

function isRecaptchaSitekey(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 128 && /^[A-Za-z0-9_-]+$/.test(value);
}

function isRecaptchaAction(value) {
  return typeof value === 'string' && /^[A-Za-z0-9_/]*$/.test(value);
}

function parseTimeoutSeconds(raw) {
  if (raw === undefined || raw === null) return undefined;
  const text = String(raw).trim();
  if (!/^\d+$/.test(text)) return undefined;
  const secs = Number.parseInt(text, 10);
  if (!Number.isFinite(secs)) return undefined;
  return Math.min(180, Math.max(10, secs)) * 1000;
}

function solveTarget(path) {
  switch (path) {
    case '/turnstile': return { mode: 'turnstile', edition: null };
    case '/cf_clearance': return { mode: 'iuam', edition: null };
    case '/recaptcha_v3': return { mode: 'recaptcha', edition: 'classic' };
    case '/recaptcha_enterprise_v3': return { mode: 'recaptcha', edition: 'enterprise' };
    default: return null;
  }
}

function buildJob(method, query, jsonBody, route) {
  const url = param(method, query, jsonBody, 'url');
  if (url === undefined) {
    return { error: { code: ERROR_CODES.PAGEURL, description: 'missing url parameter' } };
  }
  const sitekey = param(method, query, jsonBody, 'sitekey');
  const action = param(method, query, jsonBody, 'action');
  const cdata = param(method, query, jsonBody, 'cdata');
  const rawProxy = param(method, query, jsonBody, 'proxy');
  let proxy = null;
  if (rawProxy !== undefined && String(rawProxy).trim() !== '') {
    try {
      proxy = parseProxyString(rawProxy);
    } catch (err) {
      return { error: { code: ERROR_CODES.PAGEURL, description: `bad proxy: ${err.message}` } };
    }
  }
  const timeoutMs = parseTimeoutSeconds(param(method, query, jsonBody, 'timeout'));

  if (!(url.startsWith('http://') || url.startsWith('https://'))) {
    return { error: { code: ERROR_CODES.PAGEURL, description: 'url must start with http:// or https://' } };
  }
  if ((route.mode === 'turnstile' || route.mode === 'recaptcha') && !sitekey) {
    return { error: { code: ERROR_CODES.PAGEURL, description: 'missing sitekey parameter' } };
  }
  if (route.mode === 'recaptcha') {
    if (!isRecaptchaSitekey(sitekey)) {
      return { error: { code: ERROR_CODES.PAGEURL, description: 'bad sitekey parameter' } };
    }
    if (action !== undefined && action !== '' && !isRecaptchaAction(action)) {
      return {
        error: {
          code: ERROR_CODES.PAGEURL,
          description: 'bad action parameter: reCAPTCHA action may only contain A-Z a-z 0-9 _ /',
        },
      };
    }
  }
  const job = {
    mode: route.mode,
    url,
    proxy,
    sitekey: sitekey === undefined ? [] : [sitekey],
    action: action === undefined || action === '' ? undefined : action,
    cdata: cdata === undefined || cdata === '' ? undefined : cdata,
    edition: route.edition,
    timeoutMs,
  };
  return { job };
}

function solutionPayload(outcome) {
  const solution = {};
  if (outcome.token) solution.token = outcome.token;
  if (outcome.tokens && outcome.tokens.length) solution.token = outcome.tokens[0];
  if (outcome.cf_clearance) {
    solution.cf_clearance = { name: 'cf_clearance', value: outcome.cf_clearance, domain: '', path: '/' };
  }
  if (outcome.user_agent) {
    solution.userAgent = outcome.user_agent;
    solution.user_agent = outcome.user_agent;
  }
  if (outcome.cookies && outcome.cookies.length) {
    solution.cookies = outcome.cookies.map((c) => ({
      name: c.name,
      value: c.value,
      domain: '',
      path: '/',
    }));
  }
  if (outcome.ip) solution.ip = outcome.ip;
  const elapsed = Number(((outcome.elapsed_ms || 0) / 1000).toFixed(2));
  return {
    errorId: 0,
    status: 'ready',
    solution,
    elapsed_time: elapsed,
  };
}

export function createHttpServer({ config, pool, tasks, logger }) {
  const isAuthorized = (method, headers, query, path) => {
    if (config.apiKeys.length === 0 || path === '/health') return true;
    const presented = presentedKey(method, headers, query);
    if (!presented) return false;
    return config.apiKeys.some((key) => constantTimeEqual(key, presented));
  };

  const server = http.createServer(async (req, res) => {
    const method = (req.method || 'GET').toUpperCase();
    const rawUrl = req.url || '/';
    const qIdx = rawUrl.indexOf('?');
    const path = qIdx >= 0 ? rawUrl.slice(0, qIdx) : rawUrl;
    const query = qIdx >= 0 ? rawUrl.slice(qIdx + 1) : '';

    if (!isAuthorized(method, req.headers, query, path)) {
      if (config.debug) logger.warn(`[HTTP] rejected unauthenticated ${method} ${path}`);
      sendError(res, 401, ERROR_CODES.AUTH, 'Unauthorized', config.dyno, {
        'WWW-Authenticate': 'Bearer realm="turnstile-solver"',
      });
      req.resume();
      return;
    }

    let body = '';
    if (method === 'POST' || method === 'PUT') {
      try {
        body = await readBody(req);
      } catch (err) {
        sendError(res, 400, ERROR_CODES.PAGEURL, err.message, config.dyno);
        return;
      }
    }
    const jsonBody = method === 'GET' ? null : parseJsonBody(body);

    if (path === '/health' && (method === 'GET' || method === 'POST')) {
      const snap = pool.capacitySnapshot();
      sendJson(res, 200, {
        status: 'ok',
        dyno: config.dyno,
        capacity: snap.capacity,
        available: snap.available,
        active: snap.active,
      }, config.dyno);
      return;
    }

    if (path === '/result' && (method === 'GET' || method === 'POST')) {
      const id = param(method, query, jsonBody, 'id');
      if (id === undefined) {
        sendError(res, 200, ERROR_CODES.CAPTCHA_ID, 'missing id parameter', config.dyno);
        return;
      }
      const owner = presentedKey(method, req.headers, query);
      const view = tasks.view(id, owner);
      if (view.kind === 'processing') {
        sendJson(res, 200, { errorId: 0, status: 'processing' }, config.dyno);
      } else if (view.kind === 'ready') {
        sendJson(res, 200, solutionPayload(view.outcome), config.dyno);
      } else if (view.kind === 'failed') {
        sendError(res, 200, view.error.code, view.error.message, config.dyno);
      } else {
        sendError(res, 200, ERROR_CODES.CAPTCHA_ID, 'task not found, not yours, or expired', config.dyno);
      }
      return;
    }

    if (method === 'GET' || method === 'POST') {
      const route = solveTarget(path);
      if (route) {
        const built = buildJob(method, query, jsonBody, route);
        if (built.error) {
          sendError(res, 200, built.error.code, built.error.description, config.dyno);
          return;
        }
        const owner = presentedKey(method, req.headers, query);
        const taskId = tasks.submit(pool, built.job, owner);
        sendJson(res, 200, { errorId: 0, taskId }, config.dyno);
        return;
      }
    }

    sendError(res, 404, ERROR_CODES.PAGEURL, 'Not Found', config.dyno);
  });

  return server;
}
