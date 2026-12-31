import { BrowserWorker } from './browser.js';
import { SolveError } from './errors.js';
import { probeProxy, proxyIdentity } from './proxy.js';
import { solveTurnstile } from './solvers/turnstile.js';
import { solveRecaptcha } from './solvers/recaptcha.js';
import { solveIuam } from './solvers/iuam.js';

class Permit {
  constructor(gate) {
    this.gate = gate;
    this.released = false;
  }
  release() {
    if (this.released) return;
    this.released = true;
    this.gate.release();
  }
}

export class FairGate {
  constructor(free) {
    this.free = Math.max(0, free);
    this.waiters = [];
  }

  acquire(timeoutMs) {
    if (this.free > 0) {
      this.free -= 1;
      return Promise.resolve(new Permit(this));
    }
    return new Promise((resolve) => {
      const waiter = { resolve, timer: null, settled: false };
      waiter.timer = setTimeout(() => {
        if (waiter.settled) return;
        const idx = this.waiters.indexOf(waiter);
        if (idx >= 0) this.waiters.splice(idx, 1);
        waiter.settled = true;
        resolve(null);
      }, Math.max(0, timeoutMs));
      this.waiters.push(waiter);
    });
  }

  release() {
    while (this.waiters.length) {
      const waiter = this.waiters.shift();
      if (waiter.settled) continue;
      clearTimeout(waiter.timer);
      waiter.settled = true;
      waiter.resolve(new Permit(this));
      return;
    }
    this.free += 1;
  }

  freeSlots() {
    return this.free;
  }
}

class ProxyBrowser {
  constructor(config, logger, index, tabs) {
    this.worker = new BrowserWorker(config, logger, `proxy#${index}`);
    this.gate = new FairGate(tabs);
    this.active = 0;
    this.group = null;
  }

  bindGroup(identity) {
    if (this.group !== identity) this.group = identity;
  }
}

class ProxyLane {
  constructor(config, logger, count, tabs) {
    this.browsers = [];
    for (let i = 0; i < Math.max(1, count); i++) {
      this.browsers.push(new ProxyBrowser(config, logger, i, tabs));
    }
  }

  pick(identity) {
    for (let i = 0; i < this.browsers.length; i++) {
      if (this.browsers[i].group === identity) return i;
    }
    for (let i = 0; i < this.browsers.length; i++) {
      const b = this.browsers[i];
      if (b.active === 0 && b.group === null) {
        b.bindGroup(identity);
        return i;
      }
    }
    for (let i = 0; i < this.browsers.length; i++) {
      const b = this.browsers[i];
      if (b.active === 0) {
        b.bindGroup(identity);
        return i;
      }
    }
    let best = 0;
    let bestLoad = Number.MAX_SAFE_INTEGER;
    for (let i = 0; i < this.browsers.length; i++) {
      const load = this.browsers[i].active;
      if (load < bestLoad) {
        bestLoad = load;
        best = i;
      }
    }
    return best;
  }
}

export class SolverPool {
  constructor(config, logger, defaultProxy, initialTurnstileScript = '') {
    this.config = config;
    this.logger = logger;
    this.defaultProxy = defaultProxy || null;
    this.config.turnstile.turnstileScript = initialTurnstileScript;
    this.timeoutMs = config.defaultTimeoutMs;
    this.capacity = config.maxBrowsers * config.tabs;
    this.active = 0;

    const maxBrowsers = config.maxBrowsers;
    const tabs = config.tabs;
    this.defaultWorker = maxBrowsers >= 2
      ? new BrowserWorker(config, logger, 'default')
      : null;
    this.defaultGate = new FairGate(this.defaultWorker ? tabs : 0);
    const proxyCount = maxBrowsers >= 2 ? maxBrowsers - 1 : 1;
    this.proxyLane = new ProxyLane(config, logger, proxyCount, tabs);
  }

  setTurnstileScript(script) {
    this.config.turnstile.turnstileScript = script;
  }

  capacitySnapshot() {
    const active = Math.min(this.active, this.capacity);
    return {
      capacity: this.capacity,
      available: this.capacity - active,
      active,
    };
  }

  async solve(job) {
    const config = this.config;
    const ownProxy = job.proxy || null;
    const isProxyTask = !!ownProxy;
    const effectiveProxy = ownProxy || this.defaultProxy;
    const useDefaultBrowser = !isProxyTask && !!this.defaultWorker;
    const timeoutMs = job.timeoutMs ?? this.timeoutMs;
    const startedAt = Date.now();
    this.active += 1;

    try {
      if (config.debug) {
        const route = isProxyTask
          ? '自带代理→代理车道(同代理分组并行)'
          : (useDefaultBrowser ? '无代理→默认浏览器' : '无代理→代理车道(MAX_BROWSERS=1)');
        this.logger.info(`[Solve] ${route} timeout=${timeoutMs}ms (${job.timeoutMs != null ? '客户端指定' : '默认'})`);
      }

      if (useDefaultBrowser) {
        const permit = await this.defaultGate.acquire(config.queueTimeoutMs);
        if (!permit) throw new SolveError('queue_timeout', 'no free slot before queue timeout');
        try {
          return await this.runOnWorker(
            this.defaultWorker,
            null,
            job,
            timeoutMs,
            startedAt,
            effectiveProxy,
          );
        } finally {
          permit.release();
        }
      }

      // 代理车道：客户端带 proxy 时先探活（失败不占名额）
      if (isProxyTask && effectiveProxy) {
        const probe = await probeProxy(effectiveProxy, config.proxyProbeTimeoutMs, config.proxyTlsInsecure);
        if (!probe.ok) {
          if (config.debug) this.logger.info(`[Solve] 代理探活失败(${probe.detail})，跳过: ${proxyIdentity(effectiveProxy)}`);
          throw new SolveError('proxy_unreachable', `代理不可用: ${probe.detail}`);
        }
        if (config.debug && probe.exitIp) this.logger.info(`[Solve] 代理探活通过 exit_ip=${probe.exitIp}`);
      }

      const identity = effectiveProxy ? proxyIdentity(effectiveProxy) : 'direct';
      const index = this.proxyLane.pick(identity);
      const browser = this.proxyLane.browsers[index];
      const permit = await browser.gate.acquire(config.queueTimeoutMs);
      if (!permit) throw new SolveError('queue_timeout', 'no free slot before queue timeout');
      browser.active += 1;
      try {
        if (config.debug) {
          this.logger.info(`[Solve] 代理组 → 浏览器#${index}（该浏览器在跑 ${browser.active}，空名额 ${browser.gate.freeSlots()}）: ${identity}`);
        }
        return await this.runOnWorker(browser.worker, browser, job, timeoutMs, startedAt, effectiveProxy);
      } finally {
        browser.active -= 1;
        permit.release();
      }
    } finally {
      this.active -= 1;
    }
  }

  async runOnWorker(worker, browser, job, timeoutMs, startedAt, proxy) {
    let context;
    let page;
    try {
      await worker.ensureStarted();
      context = await worker.newContext(proxy);
      page = await context.newPage();
      if (!this.config.headless) {
        await page.bringToFront().catch(() => {});
      }
      const deadline = startedAt + timeoutMs;
      let result;
      if (job.mode === 'turnstile') {
        const tokens = await solveTurnstile(page, context, job, this.config, timeoutMs, startedAt, this.logger);
        result = {
          token: tokens[0] || null,
          tokens: tokens.length > 1 ? tokens : null,
        };
      } else if (job.mode === 'recaptcha') {
        const value = await solveRecaptcha(page, context, job, this.config, timeoutMs, startedAt, this.logger);
        result = { token: value.token };
      } else {
        const value = await solveIuam(page, context, job, this.config, timeoutMs, startedAt, this.logger);
        result = {
          cf_clearance: value.cf_clearance,
          cookies: value.cookies,
          user_agent: value.user_agent,
          ip: value.ip,
        };
      }
      result.elapsed_ms = Date.now() - startedAt;
      if (this.config.debug) {
        this.logger.info(`[Solve] done in ${result.elapsed_ms}ms`);
      }
      return result;
    } catch (err) {
      if (err instanceof SolveError) throw err;
      throw new SolveError('internal', err && err.message ? err.message : String(err));
    } finally {
      if (page) await page.close().catch(() => {});
      if (context) await context.close().catch(() => {});
    }
  }

  async prewarm() {
    try {
      if (this.defaultWorker) await this.defaultWorker.ensureStarted();
      for (const b of this.proxyLane.browsers) await b.worker.ensureStarted();
    } catch (err) {
      this.logger.warn(`[Warning] Browser prewarm failed: ${err.message}`);
    }
  }

  async shutdown() {
    const workers = [];
    if (this.defaultWorker) workers.push(this.defaultWorker);
    for (const b of this.proxyLane.browsers) workers.push(b.worker);
    await Promise.all(workers.map((w) => w.shutdown(2000)));
  }
}
