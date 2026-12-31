// 简单日志：带时间戳，DEBUG 控制详细日志。
export function nowHms() {
  const d = new Date();
  return [d.getHours(), d.getMinutes(), d.getSeconds()]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
}

export function makeLogger(debug = false) {
  const ts = () => nowHms();
  return {
    debug,
    info: (...args) => console.log(`[${ts()}]`, ...args),
    warn: (...args) => console.warn(`[${ts()}]`, ...args),
    error: (...args) => console.error(`[${ts()}]`, ...args),
    debugLog: (...args) => {
      if (debug) console.log(`[${ts()}]`, ...args);
    },
  };
}

export function printBanner({ port, maxBrowsers, tabs, logger }) {
  const lines = [
    'Cloudflare Solver',
    `Browsers: ${maxBrowsers}   |   Tabs: ${tabs}/browser   |   Port: ${port}`,
  ];
  for (const line of lines) logger.info(line);
}

export function tailText(text, max = 400) {
  const trimmed = String(text || '').trim();
  if (trimmed.length <= max) return trimmed;
  return trimmed.slice(-max);
}
