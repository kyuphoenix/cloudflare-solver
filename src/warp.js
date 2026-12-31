import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { probeProxy } from './proxy.js';
import { sleep } from './solvers/common.js';

function findUsqueBinary(config) {
  const candidates = [];
  if (config.usqueBin) candidates.push(config.usqueBin);
  candidates.push('usque', '/app/usque', '/usr/local/bin/usque');
  for (const candidate of candidates) {
    try {
      const result = spawnSync(candidate, ['--help'], { stdio: 'ignore', timeout: 5000 });
      if (result.status === 0) return candidate;
    } catch {}
  }
  throw new Error(`WARP 已启用但找不到可用的 usque（试过 ${JSON.stringify(candidates)}）。镜像自带 /app/usque；本地运行请设置 USQUE_BIN 或把 usque 放进 PATH`);
}

function configUsable(file) {
  try {
    const text = fs.readFileSync(file, 'utf8');
    return text.includes('private_key') || text.includes('access_token');
  } catch {
    return false;
  }
}

function registerUsque(bin, configPath, deviceName, logger) {
  const dir = path.dirname(configPath);
  if (dir && dir !== '.' && !fs.existsSync(dir)) fs.mkdirSync(dir, { recursive: true });
  const tmp = `${configPath}.registering`;
  try { fs.unlinkSync(tmp); } catch {}
  logger.info('[WARP] 未找到可用配置，正在用 usque 匿名注册 WARP 账号…');
  const result = spawnSync(bin, ['register', '-c', tmp, '-a', '-n', deviceName], {
    stdio: ['ignore', 'pipe', 'pipe'],
    timeout: 60000,
  });
  if (result.status !== 0) {
    try { fs.unlinkSync(tmp); } catch {}
    const detail = `${result.stdout || ''}${result.stderr || ''}`.trim().slice(-400);
    throw new Error(`\`${bin} register\` 失败（${result.status}）：${detail}`);
  }
  if (!configUsable(tmp)) {
    try { fs.unlinkSync(tmp); } catch {}
    throw new Error(`\`${bin} register\` 报告成功但没有写出可用的配置（${tmp}）`);
  }
  fs.renameSync(tmp, configPath);
}

function freeLocalPort(wantedPort) {
  if (Number.isInteger(wantedPort) && wantedPort > 0) return Promise.resolve(wantedPort);
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
  });
}

function spawnProxy(bin, configPath, port, config, logger) {
  const args = [
    'l4-http-proxy',
    '-c', configPath,
    '-b', '127.0.0.1',
    '-p', String(port),
    '-P', String(config.warpConnectPort),
  ];
  if (config.warpIpv6) args.push('-6');
  const child = spawn(bin, args, { stdio: ['ignore', 'inherit', 'inherit'] });
  child.on('error', (err) => logger.warn(`[WARP] usque error: ${err.message}`));
  return child;
}

function tryConnect(port, timeoutMs = 300) {
  return new Promise((resolve) => {
    const socket = net.connect({ host: '127.0.0.1', port });
    let done = false;
    const finish = (ok) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      socket.removeAllListeners();
      try { socket.destroy(); } catch {}
      resolve(ok);
    };
    const timer = setTimeout(() => finish(false), timeoutMs);
    socket.once('connect', () => finish(true));
    socket.once('error', () => finish(false));
  });
}

async function waitReady(child, port, timeoutMs, logger) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) throw new Error(`usque 启动后立即退出（code=${child.exitCode}）`);
    if (await tryConnect(port, 300)) return;
    await sleep(200);
  }
  throw new Error(`usque 本地代理端口 ${port} 在 ${timeoutMs}ms 内没有就绪`);
}

function stopChild(runtime) {
  const child = runtime.current;
  runtime.current = null;
  if (child) {
    try { child.kill(); } catch {}
    try { child.wait?.(); } catch {}
  }
}

export class WarpExit {
  constructor({ proxy, configPath, bin, runtime, config, logger }) {
    this.proxy = proxy;
    this.configPath = configPath;
    this.bin = bin;
    this.runtime = runtime;
    this.config = config;
    this.logger = logger;
    this.stopped = false;
    this.watchdog = null;
  }

  async startWatchdog() {
    this.watchdog = setInterval(() => {
      if (this.stopped) return;
      const child = this.runtime.current;
      if (!child) return;
      if (child.exitCode !== null) {
        this.logger.warn(`[WARP] usque 已退出（code=${child.exitCode}），正在重启…`);
        try {
          const next = spawnProxy(this.bin, this.configPath, this.proxy.port, this.config, this.logger);
          this.runtime.current = next;
          this.logger.warn(`[WARP] usque 已重启（127.0.0.1:${this.proxy.port}）`);
        } catch (err) {
          this.logger.warn(`[WARP] usque 重启失败：${err.message}`);
          this.runtime.current = null;
        }
      }
    }, 5000);
    if (typeof this.watchdog.unref === 'function') this.watchdog.unref();
  }

  async shutdown() {
    this.stopped = true;
    if (this.watchdog) clearInterval(this.watchdog);
    stopChild(this.runtime);
  }
}

export async function startWarp(config, logger) {
  const bin = findUsqueBinary(config);
  logger.info(`[WARP] usque: ${bin}`);
  const configPath = config.warpConfig;
  if (configUsable(configPath)) {
    logger.info(`[WARP] 复用已有配置：${configPath}`);
  } else {
    registerUsque(bin, configPath, config.warpDeviceName, logger);
    logger.info(`[WARP] 已匿名注册 WARP 账号，配置写入 ${configPath}`);
  }

  const MAX_TRIES = 5;
  const RE_REGISTER_AT = 4;
  let lastDetail = '';
  let started = null;

  for (let attempt = 1; attempt <= MAX_TRIES; attempt++) {
    if (attempt === RE_REGISTER_AT) {
      logger.info(`[WARP] 连续 ${attempt - 1} 次探活失败，换一个全新账号重新注册…`);
      registerUsque(bin, configPath, config.warpDeviceName, logger);
      logger.info(`[WARP] 已重新匿名注册 WARP 账号，配置写入 ${configPath}`);
    }
    const port = await freeLocalPort(config.warpPort);
    const runtime = { current: null };
    try {
      runtime.current = spawnProxy(bin, configPath, port, config, logger);
      await waitReady(runtime.current, port, 20_000, logger);
      const proxy = { scheme: 'http', host: '127.0.0.1', port, username: undefined, password: undefined };
      const probe = await probeProxy(proxy, 15_000, false);
      if (probe.ok) {
        if (probe.exitIp) logger.info(`[WARP] 出口已就绪 127.0.0.1:${port}  exit_ip=${probe.exitIp}`);
        else logger.info(`[WARP] 出口已就绪 127.0.0.1:${port}（未取到出口 IP）`);
        started = { proxy, runtime };
        break;
      }
      lastDetail = probe.detail;
      logger.warn(`[WARP] 第 ${attempt}/${MAX_TRIES} 次探活未通过（${lastDetail}），1 秒后重试…`);
      stopChild(runtime);
      await sleep(1000);
    } catch (err) {
      lastDetail = err.message;
      stopChild(runtime);
      logger.warn(`[WARP] 第 ${attempt}/${MAX_TRIES} 次启动未通过（${lastDetail}），1 秒后重试…`);
      await sleep(1000);
    }
  }

  if (!started) {
    throw new Error(`WARP 出口连续 ${MAX_TRIES} 次（含换新账号重注册）都无法承载真实流量，最后一次：${lastDetail}`);
  }
  const exit = new WarpExit({
    proxy: started.proxy,
    configPath,
    bin,
    runtime: started.runtime,
    config,
    logger,
  });
  exit.startWatchdog();
  return exit;
}
