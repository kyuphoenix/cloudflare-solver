import { loadConfig } from './config.js';
import { makeLogger, printBanner } from './logger.js';
import { parseProxyString, proxyServerFromParts } from './proxy.js';
import { SolverPool } from './solver-pool.js';
import { TaskStore } from './tasks.js';
import { createHttpServer } from './http-server.js';
import { fetchTurnstileScript } from './turnstile-script.js';
import { detectTimezone } from './geo.js';
import { startWarp } from './warp.js';
import { installSignalHandlers, isShutdownRequested, requestShutdown } from './shutdown.js';

async function main() {
  const config = loadConfig();
  const logger = makeLogger(config.debug);
  installSignalHandlers(logger);
  if (config.gpuSpoof && config.gpuProfile) {
    logger.info(`[GPU] 使用 GPU 指纹配置：${config.gpuProfile.id}（${config.gpuProfile.name}）`);
  }

  let defaultProxy = null;
  if (config.defaultProxyRaw) {
    try {
      defaultProxy = parseProxyString(config.defaultProxyRaw);
      logger.info(`[System] 默认代理已启用：${proxyServerFromParts(defaultProxy)}`);
    } catch (err) {
      logger.warn(`[Warning] DEFAULT_PROXY 解析失败，已忽略：${err.message}`);
    }
  }

  let warpExit = null;
  if (config.warpEnabled) {
    if (defaultProxy) logger.info('[WARP] 已启用 WARP 出口，DEFAULT_PROXY 被忽略');
    try {
      warpExit = await startWarp(config, logger);
      defaultProxy = warpExit.proxy;
      logger.info(`[WARP] 配置文件：${config.warpConfig}`);
    } catch (err) {
      logger.error(`[Fatal] WARP 出口启动失败：${err.message}`);
      logger.error('[Fatal] 已启用 WARP 但无法建立出口，拒绝以错误出口继续运行');
      process.exit(1);
    }
  }

  if (config.autoTimezone) {
    const geo = await detectTimezone({
      proxy: defaultProxy,
      timeoutMs: config.geoTimeoutMs,
      insecure: config.proxyTlsInsecure,
      logger,
    });
    if (geo) {
      config.timezone = geo.timezone;
      logger.info(`[Timezone] 根据当前出口 IP 自动设置时区：${geo.timezone}（exit_ip=${geo.exitIp || 'unknown'}，源=${geo.provider}）`);
    } else {
      logger.warn('[Timezone] 未能根据出口 IP 获取时区，保持浏览器原生时区');
    }
  } else if (config.timezoneExplicit) {
    logger.info(`[Timezone] 使用固定时区 DEVICE_TIMEZONE=${config.timezone}（不自动探测）`);
  }

  printBanner({
    port: config.port,
    maxBrowsers: config.maxBrowsers,
    tabs: config.tabs,
    logger,
  });

  let turnstileScript = '';
  try {
    turnstileScript = await fetchTurnstileScript(logger);
  } catch (err) {
    logger.warn(`[Warning] Failed to dynamically fetch Turnstile script: ${err.message}. Falling back to empty script.`);
  }

  const pool = new SolverPool(config, logger, defaultProxy, turnstileScript);
  const tasks = new TaskStore(logger);

  if (config.apiKeys.length) {
    logger.info(`[System] API key auth enabled (${config.apiKeys.length} accepted key(s))`);
  } else {
    logger.warn(`[Warning] API_KEY is not set - anyone who can reach port ${config.port} can submit solves`);
  }

  const server = createHttpServer({ config, pool, tasks, logger });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(config.port, '0.0.0.0', resolve);
  });
  logger.info(`[System] Cloudflare service running on port ${config.port}`);

  if (config.prewarm) {
    void pool.prewarm();
  }

  const updateTimer = setInterval(async () => {
    if (isShutdownRequested()) return;
    try {
      const next = await fetchTurnstileScript(logger);
      pool.setTurnstileScript(next);
    } catch (err) {
      logger.warn(`[Updater] Update failed: ${err.message}`);
    }
  }, Math.max(60_000, config.turnstile.updateIntervalMs));
  if (typeof updateTimer.unref === 'function') updateTimer.unref();

  let closing = false;
  const shutdown = async (signal) => {
    if (closing) return;
    closing = true;
    if (logger.debug) logger.info(`[System] Shutting down Cloudflare service (${signal || 'signal'})`);
    clearInterval(updateTimer);
    requestShutdown();
    await new Promise((resolve) => server.close(resolve));
    await pool.shutdown();
    if (warpExit) await warpExit.shutdown();
    process.exit(0);
  };
  process.on('SIGINT', () => { void shutdown('SIGINT'); });
  process.on('SIGTERM', () => { void shutdown('SIGTERM'); });
}

main().catch((err) => {
  console.error('[Fatal]', err && err.stack ? err.stack : String(err));
  process.exit(1);
});
