import net from 'node:net';
import tls from 'node:tls';

const SUPPORTED_SCHEMES = new Set(['http', 'https', 'socks4', 'socks5']);

function percentDecode(value) {
  const bytes = [];
  const str = String(value);
  for (let i = 0; i < str.length; i++) {
    const ch = str.charCodeAt(i);
    if (ch === 0x25 && i + 2 < str.length) {
      const hex = str.slice(i + 1, i + 3);
      if (/^[0-9a-fA-F]{2}$/.test(hex)) {
        bytes.push(parseInt(hex, 16));
        i += 2;
        continue;
      }
    }
    const c = String.fromCharCode(ch);
    for (const byte of Buffer.from(c, 'utf8')) bytes.push(byte);
  }
  return Buffer.from(bytes).toString('utf8');
}

function normalizeScheme(raw) {
  const scheme = String(raw || '').trim().toLowerCase();
  if (scheme === '' || scheme === 'http') return 'http';
  if (scheme === 'https') return 'https';
  if (scheme === 'socks' || scheme === 'socks5') return 'socks5';
  if (scheme === 'socks4') return 'socks4';
  throw new Error(`unsupported proxy protocol '${raw}'`);
}

function parsePort(raw) {
  const value = String(raw).trim();
  if (!/^\d+$/.test(value)) return null;
  const port = Number.parseInt(value, 10);
  return port > 0 && port <= 65535 ? port : null;
}

function parseAuthority(authority) {
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']');
    if (end < 0) throw new Error('invalid IPv6 proxy host');
    const host = authority.slice(1, end);
    const rest = authority.slice(end + 1);
    if (!rest.startsWith(':')) throw new Error('proxy URL must include a port after the IPv6 host');
    const port = parsePort(rest.slice(1));
    if (!port) throw new Error('proxy port is invalid');
    return { host, port, inlineCredentials: null };
  }
  const parts = authority.split(':');
  if (parts.length >= 4) {
    const host = parts[0];
    const port = parsePort(parts[1]);
    if (!port) throw new Error('proxy port is invalid');
    return { host, port, inlineCredentials: parts.slice(2).join(':') };
  }
  const idx = authority.lastIndexOf(':');
  if (idx < 0) throw new Error('proxy URL must include host and port');
  const host = authority.slice(0, idx);
  const port = parsePort(authority.slice(idx + 1));
  if (!port) throw new Error('proxy port is invalid');
  return { host, port, inlineCredentials: null };
}

export function parseProxyString(spec) {
  const raw = String(spec || '').trim();
  if (!raw) throw new Error('proxy cannot be empty');
  let scheme = 'http';
  let rest = raw;
  const schemeIdx = raw.indexOf('://');
  if (schemeIdx >= 0) {
    scheme = raw.slice(0, schemeIdx);
    rest = raw.slice(schemeIdx + 3);
  }
  const slash = rest.indexOf('/');
  if (slash >= 0) rest = rest.slice(0, slash);

  let credentials = null;
  let authority = rest;
  const at = rest.lastIndexOf('@');
  if (at >= 0) {
    credentials = rest.slice(0, at);
    authority = rest.slice(at + 1);
  }
  const parsed = parseAuthority(authority);
  const normalizedScheme = normalizeScheme(scheme);
  const proxy = {
    scheme: normalizedScheme,
    host: parsed.host.trim(),
    port: parsed.port,
    username: undefined,
    password: undefined,
  };
  if (!proxy.host) throw new Error('proxy host cannot be empty');

  const cred = credentials !== null ? credentials : parsed.inlineCredentials;
  if (cred !== null && cred !== undefined) {
    const colon = cred.indexOf(':');
    if (colon >= 0) {
      proxy.username = percentDecode(cred.slice(0, colon));
      proxy.password = percentDecode(cred.slice(colon + 1));
    } else {
      proxy.username = percentDecode(cred);
    }
  }
  return proxy;
}

function displayHost(host) {
  return host.includes(':') && !host.startsWith('[') ? `[${host}]` : host;
}

export function proxyIdentity(proxy) {
  return `${proxy.scheme}://${proxy.host}:${proxy.port}|${proxy.username || ''}|${proxy.password || ''}`;
}

export function proxyServerFromParts(proxy) {
  return `${proxy.scheme}://${displayHost(proxy.host)}:${proxy.port}`;
}

export function toPlaywrightProxy(proxy) {
  if (!proxy) return undefined;
  const out = { server: `${proxy.scheme}://${displayHost(proxy.host)}:${proxy.port}` };
  if (proxy.username !== undefined) out.username = proxy.username;
  if (proxy.password !== undefined) out.password = proxy.password;
  return out;
}

function waitConnected(socket, timeoutMs) {
  return new Promise((resolve, reject) => {
    let done = false;
    const finish = (err) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      socket.removeListener('connect', onConnect);
      socket.removeListener('secureConnect', onConnect);
      socket.removeListener('error', onError);
      if (err) reject(err);
      else resolve();
    };
    const onConnect = () => finish();
    const onError = (err) => finish(err);
    const timer = setTimeout(() => finish(new Error('timeout')), Math.max(1, timeoutMs));
    socket.once('connect', onConnect);
    socket.once('secureConnect', onConnect);
    socket.once('error', onError);
  });
}

function socketReadSome(socket, timeoutMs) {
  return new Promise((resolve, reject) => {
    let done = false;
    const finish = (err, data) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      socket.removeListener('data', onData);
      socket.removeListener('error', onError);
      socket.removeListener('close', onClose);
      if (err) reject(err);
      else resolve(data);
    };
    const onData = (chunk) => finish(null, chunk);
    const onError = (err) => finish(err);
    const onClose = () => finish(new Error('connection closed'));
    const timer = setTimeout(() => finish(new Error('timeout')), Math.max(1, timeoutMs));
    socket.once('data', onData);
    socket.once('error', onError);
    socket.once('close', onClose);
  });
}

async function readUntil(socket, marker, timeoutMs) {
  let buffer = Buffer.alloc(0);
  const deadline = Date.now() + timeoutMs;
  while (buffer.indexOf(marker) < 0) {
    const remaining = deadline - Date.now();
    if (remaining <= 0) throw new Error('timeout');
    const chunk = await socketReadSome(socket, remaining);
    buffer = Buffer.concat([buffer, chunk]);
    if (buffer.length > 64 * 1024) throw new Error('handshake too large');
  }
  return buffer;
}

async function httpConnectViaSocket(socket, host, port, proxy, timeoutMs) {
  const headers = [
    `CONNECT ${host}:${port} HTTP/1.1`,
    `Host: ${host}:${port}`,
  ];
  if (proxy.username !== undefined) {
    const raw = `${proxy.username}:${proxy.password || ''}`;
    headers.push(`Proxy-Authorization: Basic ${Buffer.from(raw).toString('base64')}`);
  }
  headers.push('', '');
  socket.write(headers.join('\r\n'));
  const resp = await readUntil(socket, Buffer.from('\r\n\r\n'), timeoutMs);
  const text = resp.toString('latin1');
  const status = /^HTTP\/\d(?:\.\d)?\s+(\d{3})/.exec(text);
  if (!status || status[1] !== '200') {
    throw new Error(`proxy CONNECT failed: ${text.split('\r\n')[0].slice(0, 80)}`);
  }
}

async function socksHandshake(socket, proxy, targetHost, targetPort, timeoutMs) {
  if (proxy.scheme === 'socks5') {
    const methods = proxy.username !== undefined ? [0x00, 0x02] : [0x00];
    socket.write(Buffer.from([0x05, methods.length, ...methods]));
    const greet = await socketReadSome(socket, timeoutMs);
    if (!greet || greet[0] !== 0x05) throw new Error('bad socks5 greeting');
    const method = greet[1];
    if (method === 0x02) {
      const u = Buffer.from(proxy.username || '', 'utf8');
      const p = Buffer.from(proxy.password || '', 'utf8');
      const auth = Buffer.concat([Buffer.from([0x01, u.length]), u, Buffer.from([p.length]), p]);
      socket.write(auth);
      const ar = await socketReadSome(socket, timeoutMs);
      if (!ar || ar[0] !== 0x01 || ar[1] !== 0x00) throw new Error('socks5 auth failed');
    } else if (method !== 0x00) {
      throw new Error('socks5 no acceptable auth method');
    }
    const hostBytes = Buffer.from(targetHost, 'utf8');
    const portBytes = Buffer.from([(targetPort >> 8) & 0xff, targetPort & 0xff]);
    const req = Buffer.concat([Buffer.from([0x05, 0x01, 0x00, 0x03, hostBytes.length]), hostBytes, portBytes]);
    socket.write(req);
    // read full reply header (4 bytes) + address + port
    let buf = Buffer.alloc(0);
    while (buf.length < 4) buf = Buffer.concat([buf, await socketReadSome(socket, timeoutMs)]);
    const rep = buf[1];
    if (rep !== 0x00) throw new Error(`socks5 connect failed: ${rep}`);
    let need = 4;
    const atyp = buf[3];
    if (atyp === 0x01) need = 4 + 4 + 2;
    else if (atyp === 0x04) need = 4 + 16 + 2;
    else if (atyp === 0x03) need = 4 + 1 + (buf[4] || 0) + 2;
    while (buf.length < need) buf = Buffer.concat([buf, await socketReadSome(socket, timeoutMs)]);
    return;
  }

  // SOCKS4 / SOCKS4a
  const portBytes = Buffer.from([(targetPort >> 8) & 0xff, targetPort & 0xff]);
  const user = Buffer.from(proxy.username || '', 'utf8');
  const hostBuf = Buffer.from(targetHost, 'utf8');
  const req = Buffer.concat([
    Buffer.from([0x04, 0x01]), portBytes, Buffer.from([0, 0, 0, 1]), user, Buffer.from([0]), hostBuf, Buffer.from([0]),
  ]);
  socket.write(req);
  const resp = await readUntil(socket, Buffer.from([0x00, 0x00]), timeoutMs).catch(() => null);
  let buf = resp && resp.length ? resp : Buffer.alloc(0);
  while (buf.length < 8) buf = Buffer.concat([buf, await socketReadSome(socket, timeoutMs)]);
  if (buf[0] !== 0x04 || buf[1] !== 0x5a) throw new Error(`socks4 connect failed: ${buf[1]}`);
}

function connectToProxy(proxy, timeoutMs, insecure) {
  return new Promise((resolve, reject) => {
    let socket;
    if (proxy.scheme === 'https') {
      socket = tls.connect({
        host: proxy.host,
        port: proxy.port,
        servername: net.isIP(proxy.host) ? undefined : proxy.host,
        rejectUnauthorized: !insecure,
      });
    } else {
      socket = net.connect({ host: proxy.host, port: proxy.port });
    }
    socket.setNoDelay(true);
    waitConnected(socket, timeoutMs).then(() => resolve(socket), (err) => {
      socket.destroy();
      reject(err);
    });
  });
}

function tlsWrap(socket, host, timeoutMs = 10_000) {
  return new Promise((resolve, reject) => {
    const tlsSocket = tls.connect({
      socket,
      servername: net.isIP(host) ? undefined : host,
      rejectUnauthorized: true,
    });
    let done = false;
    const finish = (err) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      tlsSocket.removeListener('secureConnect', onSecure);
      tlsSocket.removeListener('error', onError);
      if (err) {
        try { tlsSocket.destroy(); } catch {}
        reject(err);
      } else {
        resolve(tlsSocket);
      }
    };
    const onSecure = () => finish();
    const onError = (err) => finish(err);
    const timer = setTimeout(() => finish(new Error('tls handshake timeout')), Math.max(1, timeoutMs));
    tlsSocket.once('secureConnect', onSecure);
    tlsSocket.once('error', onError);
  });
}

function readAllWithTimeout(socket, timeoutMs) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let done = false;
    const finish = (err) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      socket.removeListener('data', onData);
      socket.removeListener('end', onEnd);
      socket.removeListener('close', onEnd);
      socket.removeListener('error', onError);
      if (err && chunks.length === 0) reject(err);
      else resolve(Buffer.concat(chunks));
    };
    const onData = (c) => {
      chunks.push(c);
      const total = chunks.reduce((n, b) => n + b.length, 0);
      if (total > 64 * 1024) finish(null);
    };
    const onEnd = () => finish(null);
    const onError = (err) => finish(err);
    const timer = setTimeout(() => finish(null), Math.max(1, timeoutMs));
    socket.on('data', onData);
    socket.once('end', onEnd);
    socket.once('close', onEnd);
    socket.once('error', onError);
  });
}

function parseIp(text) {
  const raw = String(text || '');
  try {
    const m = /"ip"\s*:\s*"([^"]+)"/.exec(raw);
    if (m) return m[1];
  } catch {}
  const line = raw.trim();
  const first = line.split(/\s+/)[0];
  if (first && (first.includes('.') || first.includes(':'))) return first.trim();
  return null;
}

async function exitIpThroughTunnel(socket, timeoutMs) {
  const tlsSocket = await tlsWrap(socket, 'api.ipify.org');
  try {
    tlsSocket.setTimeout(timeoutMs);
    const req = 'GET /?format=json HTTP/1.1\r\nHost: api.ipify.org\r\nUser-Agent: cloudflare-solver\r\nConnection: close\r\n\r\n';
    tlsSocket.write(req);
    const buf = await readAllWithTimeout(tlsSocket, timeoutMs);
    const text = buf.toString('utf8');
    const body = text.includes('\r\n\r\n') ? text.slice(text.indexOf('\r\n\r\n') + 4) : text;
    return parseIp(body);
  } finally {
    try { tlsSocket.destroy(); } catch {}
  }
}

/**
 * 独立探活：不经过浏览器，直接连代理并发起 CONNECT / SOCKS 握手。
 * @returns {{ok:boolean, detail:string, exitIp?:string}}
 */
export async function probeProxy(proxy, timeoutMs = 5000, insecure = false) {
  const started = Date.now();
  let socket;
  try {
    socket = await connectToProxy(proxy, timeoutMs, insecure);
    if (proxy.scheme === 'socks4' || proxy.scheme === 'socks5') {
      await socksHandshake(socket, proxy, 'api.ipify.org', 443, timeoutMs);
    } else {
      await httpConnectViaSocket(socket, 'api.ipify.org', 443, proxy, timeoutMs);
    }
    let exitIp;
    try {
      exitIp = await exitIpThroughTunnel(socket, Math.max(500, timeoutMs - (Date.now() - started)));
    } catch (err) {
      // 代理握手成功但目标访问失败：仍算不可用（与严格探活保持一致）
      return { ok: false, detail: `tunnel exit ip failed: ${err.message}` };
    }
    try { socket.destroy(); } catch {}
    if (!exitIp) return { ok: false, detail: 'no exit ip in probe response' };
    return { ok: true, detail: 'ok', exitIp };
  } catch (err) {
    try { socket?.destroy(); } catch {}
    return { ok: false, detail: err.message };
  }
}

function decodeChunkedBody(body) {
  let rest = body;
  const chunks = [];
  while (rest.length) {
    const lineEnd = rest.indexOf('\r\n');
    if (lineEnd < 0) throw new Error('invalid chunked response');
    const size = Number.parseInt(rest.slice(0, lineEnd).split(';')[0].trim(), 16);
    if (!Number.isFinite(size) || size < 0) throw new Error('invalid chunk size');
    rest = rest.slice(lineEnd + 2);
    if (size === 0) break;
    if (rest.length < size + 2) throw new Error('truncated chunked response');
    chunks.push(rest.slice(0, size));
    rest = rest.slice(size + 2);
  }
  return chunks.join('');
}

/**
 * 通过指定代理（或直连）获取文本响应；用于启动时查询出口 IP 的时区信息。
 * 仅支持 HTTP/HTTPS URL；HTTPS 目标会做端到端 TLS 校验。
 */
export async function fetchTextViaProxy(proxy, url, timeoutMs = 5000, insecure = false) {
  const parsed = new URL(url);
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
    throw new Error(`unsupported url protocol: ${parsed.protocol}`);
  }
  const timeout = Math.max(500, timeoutMs);
  if (!proxy) {
    const res = await fetch(url, {
      signal: AbortSignal.timeout(timeout),
      headers: { Accept: 'application/json', 'User-Agent': 'cloudflare-solver' },
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.text();
  }
  const targetPort = Number(parsed.port) || (parsed.protocol === 'https:' ? 443 : 80);
  const targetHost = parsed.hostname;
  let socket;
  let io;
  try {
    socket = await connectToProxy(proxy, timeout, insecure);
    if (proxy.scheme === 'socks4' || proxy.scheme === 'socks5') {
      await socksHandshake(socket, proxy, targetHost, targetPort, timeout);
    } else {
      await httpConnectViaSocket(socket, targetHost, targetPort, proxy, timeout);
    }
    io = parsed.protocol === 'https:' ? await tlsWrap(socket, targetHost, timeout) : socket;
    io.setTimeout?.(timeout);
    const req = `GET ${parsed.pathname || '/'}${parsed.search || ''} HTTP/1.1\r\nHost: ${parsed.host}\r\nAccept: application/json\r\nUser-Agent: cloudflare-solver\r\nConnection: close\r\n\r\n`;
    io.write(req);
    const buf = await readAllWithTimeout(io, timeout);
    const text = buf.toString('utf8');
    const idx = text.indexOf('\r\n\r\n');
    if (idx < 0) throw new Error('invalid HTTP response');
    const head = text.slice(0, idx);
    const m = /^HTTP\/\d(?:\.\d)?\s+(\d{3})/.exec(head);
    if (!m || Number(m[1]) < 200 || Number(m[1]) >= 300) {
      throw new Error(`HTTP ${m ? m[1] : '?'}`);
    }
    const body = text.slice(idx + 4);
    return /transfer-encoding:\s*chunked/i.test(head) ? decodeChunkedBody(body) : body;
  } finally {
    try { io?.destroy(); } catch {}
    if (io !== socket) {
      try { socket?.destroy(); } catch {}
    }
  }
}
