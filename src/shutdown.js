// 进程级停止标志：收到 SIGINT/SIGTERM 后让轮询循环尽快退出。
let shutdownRequested = false;

export function isShutdownRequested() {
  return shutdownRequested;
}

export function requestShutdown() {
  shutdownRequested = true;
}

export function installSignalHandlers(logger) {
  const handler = (signal) => {
    if (shutdownRequested) return;
    shutdownRequested = true;
    if (logger) logger.info(`[System] received ${signal}, shutting down`);
  };
  process.on('SIGINT', () => handler('SIGINT'));
  process.on('SIGTERM', () => handler('SIGTERM'));
}
