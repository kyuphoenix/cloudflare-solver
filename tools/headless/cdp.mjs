// 极简 CDP 客户端（零依赖）。
//
// Chrome 用 --remote-debugging-pipe 启动，JSON 以 \0 分隔在 fd 3（我们→Chrome）和
// fd 4（Chrome→我们）之间流动。不走 WebSocket，是因为 WSL 自带的系统 node 没有全局
// WebSocket；也不占调试端口。只在 POSIX 上可用（需要额外的 fd），本工具面向 WSL/Linux。
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const DISABLED_FEATURES = [
  'Translate',
  'BackForwardCache',
  'AcceptCHFrame',
  'MediaRouter',
  'OptimizationHints',
  'RenderDocument',
  'PartitionAllocSchedulerLoopQuarantineTaskControlledPurge',
  'ProcessPerSiteUpToMainFrameThreshold',
  'IsolateSandboxedIframes',
  'IsolateOrigins',
  'site-per-process',
].join(',');
const ENABLED_FEATURES =
  'PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns';

export const DEFAULT_CHROME =
  process.env.CHROME_BIN || '/opt/chromium-bin/chrome-linux64/chrome';

export function solverBaseArgs() {
  return [
    '--allow-pre-commit-input',
    '--disable-background-networking',
    '--disable-background-timer-throttling',
    '--disable-backgrounding-occluded-windows',
    '--disable-breakpad',
    '--disable-client-side-phishing-detection',
    '--disable-component-extensions-with-background-pages',
    '--disable-crash-reporter',
    '--disable-default-apps',
    '--disable-dev-shm-usage',
    '--disable-hang-monitor',
    '--disable-infobars',
    '--disable-ipc-flooding-protection',
    '--disable-prompt-on-repost',
    '--disable-renderer-backgrounding',
    '--disable-search-engine-choice-screen',
    '--disable-sync',
    '--export-tagged-pdf',
    '--force-color-profile=srgb',
    '--generate-pdf-document-outline',
    '--metrics-recording-only',
    '--no-default-browser-check',
    '--no-first-run',
    '--no-pings',
    '--disable-domain-reliability',
    '--password-store=basic',
    '--use-mock-keychain',
    `--disable-features=${DISABLED_FEATURES}`,
    `--enable-features=${ENABLED_FEATURES}`,
    '--disable-extensions',
    '--no-sandbox',
    '--no-zygote',
    '--window-size=1380,1000',
  ];
}

export const HEADLESS_DEFAULT_ARGS = ['--headless=new', '--hide-scrollbars', '--mute-audio'];
export const HEADLESS_TELLS_BLINK =
  '--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class Chrome {
  constructor(proc, userDataDir, ownsDir) {
    this.proc = proc;
    this.userDataDir = userDataDir;
    this.ownsDir = ownsDir;
    this.nextId = 1;
    this.pending = new Map();
    this.handlers = new Map(); // method -> Set<fn>
    this.exited = false;
    this.exitPromise = new Promise((resolve) => {
      proc.once('exit', () => {
        this.exited = true;
        resolve();
      });
    });
    this.stderr = '';
    proc.stdio[2].on('data', (chunk) => {
      this.stderr += chunk.toString();
    });
    let buf = Buffer.alloc(0);
    proc.stdio[4].on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      let index;
      while ((index = buf.indexOf(0)) !== -1) {
        const text = buf.subarray(0, index).toString('utf8');
        buf = buf.subarray(index + 1);
        this.#dispatch(text);
      }
    });
    proc.once('exit', () => {
      for (const { reject } of this.pending.values()) {
        reject(new Error('chrome exited before replying'));
      }
      this.pending.clear();
    });
  }

  #dispatch(text) {
    if (!text) return;
    let message;
    try {
      message = JSON.parse(text);
    } catch {
      return;
    }
    if (message.id !== undefined) {
      const entry = this.pending.get(message.id);
      if (!entry) return;
      this.pending.delete(message.id);
      if (message.error) entry.reject(new Error(`${message.error.message} (${message.error.code})`));
      else entry.resolve(message.result);
      return;
    }
    const set = this.handlers.get(message.method);
    if (set) for (const handler of set) handler(message.params, message.sessionId);
  }

  on(method, handler) {
    if (!this.handlers.has(method)) this.handlers.set(method, new Set());
    this.handlers.get(method).add(handler);
    return () => this.handlers.get(method)?.delete(handler);
  }

  // 等下一个满足 predicate 的事件（默认 10s）
  waitEvent(method, predicate = () => true, timeoutMs = 10000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        off();
        reject(new Error(`timeout waiting for ${method}`));
      }, timeoutMs);
      const off = this.on(method, (params, sessionId) => {
        if (!predicate(params, sessionId)) return;
        clearTimeout(timer);
        off();
        resolve({ params, sessionId });
      });
    });
  }

  send(method, params = {}, sessionId) {
    if (this.exited) return Promise.reject(new Error('chrome already exited'));
    const id = this.nextId++;
    const message = { id, method, params };
    if (sessionId) message.sessionId = sessionId;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.proc.stdio[3].write(JSON.stringify(message) + '\0');
    });
  }

  // 在某个执行上下文里跑表达式，直接返回值（异常抛出）
  async evaluate(sessionId, expression, contextId) {
    const params = { expression, returnByValue: true, awaitPromise: true };
    if (contextId) params.contextId = contextId;
    const result = await this.send('Runtime.evaluate', params, sessionId);
    if (result.exceptionDetails) {
      const detail = result.exceptionDetails;
      const text = detail.exception?.description || detail.text || 'unknown exception';
      throw new Error(`evaluate threw: ${text}`);
    }
    return result.result.value;
  }

  static async launch(opts = {}) {
    const headless = !!opts.headless;
    let args = solverBaseArgs();
    if (headless) args.push(...HEADLESS_DEFAULT_ARGS);
    if (headless && opts.tells) args.push(HEADLESS_TELLS_BLINK);
    for (const drop of opts.dropArgs || []) {
      // 精确匹配；带 = 的前缀匹配用于 --disable-features=... 这类
      args = args.filter((arg) => arg !== drop && !(drop.endsWith('=') && arg.startsWith(drop)));
    }
    args.push(...(opts.extraArgs || []));
    const ownsDir = !opts.userDataDir;
    const userDataDir = opts.userDataDir || mkdtempSync(join(tmpdir(), 'hlprobe-'));
    args.push(`--user-data-dir=${userDataDir}`, '--remote-debugging-pipe', 'about:blank');
    const proc = spawn(opts.chrome || DEFAULT_CHROME, args, {
      stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'],
    });
    const chrome = new Chrome(proc, userDataDir, ownsDir);
    chrome.args = args;
    chrome.headless = headless;
    return chrome;
  }

  // 与 solver 一致：新 context + 新标签页 + flatten 会话
  async newPage() {
    const { browserContextId } = await this.send('Target.createBrowserContext');
    const { targetId } = await this.send('Target.createTarget', {
      url: 'about:blank',
      browserContextId,
    });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    return { browserContextId, targetId, sessionId };
  }

  // solver 在导航前发的 setup 调用
  async solverSetup(sessionId) {
    await this.send('Page.enable', {}, sessionId);
    await this.send('Network.enable', {}, sessionId);
    await this.send('Network.setCacheDisabled', { cacheDisabled: false }, sessionId);
    await this.send('Page.bringToFront', {}, sessionId);
    try {
      await this.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sessionId);
    } catch {
      /* 老版本没有这个域；solver 那边也是忽略错误的 */
    }
  }

  async close() {
    if (!this.exited) {
      try {
        await Promise.race([this.send('Browser.close'), sleep(3000)]);
      } catch {
        /* 已经退了 */
      }
      await Promise.race([this.exitPromise, sleep(3000)]);
    }
    if (!this.exited) this.proc.kill('SIGKILL');
    if (this.ownsDir) {
      try {
        rmSync(this.userDataDir, { recursive: true, force: true });
      } catch {
        /* Chrome 还没放手就算了 */
      }
    }
  }
}

export { sleep };
