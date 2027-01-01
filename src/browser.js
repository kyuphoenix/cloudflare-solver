import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { chromium } from 'patchright';
import { toPlaywrightProxy } from './proxy.js';
import { buildGpuSpoofScript } from './gpu-spoof.js';

export function findChromiumExecutable(config) {
  if (config.chromeBin) {
    if (!fs.existsSync(config.chromeBin)) {
      throw new Error(`CHROME_BIN does not exist: ${config.chromeBin}`);
    }
    return config.chromeBin;
  }
  const candidates = [];
  try {
    const bundled = chromium.executablePath();
    if (bundled) candidates.push(bundled);
  } catch {}
  if (process.platform === 'win32') {
    const pf = process.env.ProgramFiles || 'C:\\Program Files';
    const pf86 = process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)';
    const local = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
    candidates.push(
      path.join(pf, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(pf86, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(local, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(pf, 'Chromium', 'Application', 'chrome.exe'),
      path.join(pf86, 'Chromium', 'Application', 'chrome.exe'),
    );
  } else if (process.platform === 'darwin') {
    candidates.push(
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    );
  } else {
    candidates.push(
      '/usr/bin/google-chrome',
      '/usr/bin/google-chrome-stable',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
      '/opt/google/chrome/chrome',
      '/opt/chrome/chrome',
      '/opt/chromium-bin/chrome-linux64/chrome',
      '/opt/chromium-bin/chrome-linux/chrome',
    );
  }
  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) return candidate;
  }
  throw new Error(
    'No Chrome or Chromium executable found. Set CHROME_BIN to the browser path (or run `patchright install chromium`).',
  );
}

function windowArg(config) {
  return `--window-size=${config.window.width},${config.window.height}`;
}

export function buildLaunchArgs(config) {
  const cleanProfile = !config.fullFlags || config.minimalFlags;
  const tells = config.tells;
  const args = ['--disable-dev-shm-usage'];
  if (process.platform === 'linux') {
    args.push('--no-sandbox', '--no-zygote', '--ignore-gpu-blocklist', '--use-gl=angle', '--use-angle=gl-egl');
  }
  if (cleanProfile) {
    args.push(windowArg(config));
  } else {
    args.push(
      '--disable-site-isolation-trials',
      '--disable-gpu',
      '--disable-accelerated-2d-canvas',
      '--enforce-webrtc-ip-permission-check',
    );
  }
  if (config.extraFlags) {
    args.push(
      '--disable-blink-features=AutomationControlled',
      '--ignore-certificate-errors',
      '--hide-scrollbars',
      '--disable-notifications',
    );
  }
  if (config.webrtcLeakProtection !== false) {
    // Chrome 159 只设 force-webrtc-ip-handling-policy 仍会泄漏 srflx；
    // 必须同时下发 webrtc-ip-handling-policy。
    args.push(
      '--force-webrtc-ip-handling-policy=disable_non_proxied_udp',
      '--webrtc-ip-handling-policy=disable_non_proxied_udp',
    );
  }
  if (config.headless && tells.screen) {
    args.push(`--screen-info={${config.headlessScreen.width}x${config.headlessScreen.height}}`);
  }
  if (config.headless && tells.pointer) {
    args.push('--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2');
  }
  if (!cleanProfile && !config.headless) {
    // 极简模式下窗口尺寸由 windowArg 固定；full flags 不带 window-size（与 Rust 对齐）
  }
  return args;
}

function wantEmu(config, name) {
  return !config.noEmu.has('all') && !config.noEmu.has(name);
}

function chromeFullVersion(browser) {
  const v = browser.version();
  const m = /(\d+\.\d+\.\d+\.\d+)/.exec(v || '');
  return m ? m[1] : '148.0.0.0';
}

function buildProfile(config, browser) {
  const full = chromeFullVersion(browser);
  const major = full.split('.')[0];
  if (config.deviceProfile === 'mobile') {
    return {
      mobile: true,
      userAgent: `Mozilla/5.0 (Linux; Android 16; Pixel 9 Pro) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${full} Mobile Safari/537.36`,
      platform: 'Linux armv81',
      viewport: { width: 412, height: 915 },
      screen: { width: 412, height: 915 },
      deviceScaleFactor: 2.625,
      secChUa: `"Chromium";v="${major}", "Google Chrome";v="${major}", "Not(A:Brand";v="99"`,
      secChUaMobile: '?1',
      secChUaPlatform: '"Android"',
    };
  }
  return {
    mobile: false,
    userAgent: `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${full} Safari/537.36`,
    platform: 'Win32',
    viewport: { width: 1920, height: 1080 },
    screen: { width: 1920, height: 1080 },
    deviceScaleFactor: 1,
    secChUa: `"Chromium";v="${major}", "Google Chrome";v="${major}", "Not(A:Brand";v="99"`,
    secChUaMobile: '?0',
    secChUaPlatform: '"Windows"',
  };
}

export function buildContextOptions(config, browser, proxy) {
  const options = {
    viewport: null,
    ignoreHTTPSErrors: false,
  };
  if (proxy) options.proxy = toPlaywrightProxy(proxy);
  const profile = buildProfile(config, browser);
  if (wantEmu(config, 'ua')) options.userAgent = profile.userAgent;
  if (wantEmu(config, 'headers')) {
    options.extraHTTPHeaders = {
      'sec-ch-ua': profile.secChUa,
      'sec-ch-ua-mobile': profile.secChUaMobile,
      'sec-ch-ua-platform': profile.secChUaPlatform,
      'user-agent': profile.userAgent,
      'accept-language': 'en-US,en;q=0.9',
    };
  }
  if (wantEmu(config, 'locale')) options.locale = 'en-US';
  if (config.timezone && (config.autoTimezone || config.timezoneExplicit || wantEmu(config, 'tz'))) {
    options.timezoneId = config.timezone;
  }
  if (wantEmu(config, 'media')) options.colorScheme = 'dark';
  if (wantEmu(config, 'touch')) options.hasTouch = profile.mobile;
  if (wantEmu(config, 'metrics')) {
    options.viewport = profile.viewport;
    options.screen = profile.screen;
    options.deviceScaleFactor = profile.deviceScaleFactor;
    options.isMobile = profile.mobile;
  }
  return options;
}

const headlessUaCache = new Map();

async function probeHeadlessUserAgent(executablePath, config, logger) {
  if (headlessUaCache.has(executablePath)) return headlessUaCache.get(executablePath);
  let patched = null;
  let probe = null;
  try {
    probe = await chromium.launch({
      executablePath,
      headless: true,
      args: buildLaunchArgs({ ...config, tells: { ...config.tells, ua: false } }),
      timeout: Math.max(30_000, config.defaultTimeoutMs),
    });
    const context = await probe.newContext();
    const page = await context.newPage();
    const own = await page.evaluate(() => navigator.userAgent);
    if (own && own.includes('HeadlessChrome')) {
      patched = own.replace('HeadlessChrome', 'Chrome');
    }
  } catch (err) {
    logger.debugLog(`[Browser] headless UA probe failed: ${err && err.message ? err.message : err}`);
  } finally {
    if (probe) await probe.close().catch(() => {});
  }
  headlessUaCache.set(executablePath, patched);
  return patched;
}

export class BrowserWorker {
  constructor(config, logger, name = 'worker') {
    this.config = config;
    this.logger = logger;
    this.name = name;
    this.browser = null;
    this.launching = null;
    this.executablePath = null;
  }

  async ensureStarted() {
    if (this.browser && this.browser.isConnected()) return this.browser;
    if (this.launching) return this.launching;
    this.launching = (async () => {
      this.executablePath = findChromiumExecutable(this.config);
      if (this.config.debug) {
        this.logger.info(`[Browser] Launching ${this.name}: ${this.executablePath} (headless=${this.config.headless})`);
      }
      const args = buildLaunchArgs(this.config);
      if (this.config.headless && this.config.tells.ua) {
        const patched = await probeHeadlessUserAgent(this.executablePath, this.config, this.logger);
        if (patched) {
          args.push(`--user-agent=${patched}`);
          if (this.config.debug) this.logger.info(`[Browser] headless UA patched at launch: ${patched}`);
        }
      }
      const browser = await chromium.launch({
        executablePath: this.executablePath,
        headless: this.config.headless,
        args,
        timeout: Math.max(30_000, this.config.defaultTimeoutMs),
      });
      this.browser = browser;
      return browser;
    })();
    try {
      return await this.launching;
    } finally {
      this.launching = null;
    }
  }

  async newContext(proxy) {
    const browser = await this.ensureStarted();
    const options = buildContextOptions(this.config, browser, proxy);
    const context = await browser.newContext(options);
    if (this.config.gpuSpoof) {
      await context.addInitScript(buildGpuSpoofScript(this.config.gpuProfile));
    }
    context.setDefaultTimeout(Math.max(1_000, this.config.defaultTimeoutMs));
    return context;
  }

  async close() {
    if (!this.browser) return;
    const browser = this.browser;
    this.browser = null;
    try { await browser.close(); } catch {}
  }

  async shutdown(timeoutMs = 2_000) {
    try {
      await Promise.race([
        this.close(),
        new Promise((resolve) => setTimeout(resolve, timeoutMs)),
      ]);
    } catch {}
  }
}
