import { isStubMainDocument, remainingMs, sleep } from './common.js';
import { buildChallengeHtml } from '../stub-pages.js';
import { isShutdownRequested } from '../shutdown.js';
import os from 'node:os';

async function readTokens(page, expected) {
  return page.evaluate((n) => {
    try {
      const inputs = Array.from(document.querySelectorAll('input[name="ts-response"]'));
      if (inputs.length < n) return null;
      const results = new Array(n).fill(null);
      for (const input of inputs) {
        const idx = Number.parseInt(input.getAttribute('data-index') || '0', 10);
        if (Number.isNaN(idx) || idx >= n) continue;
        results[idx] = input.value;
      }
      return results.every((value) => value && value.length > 10) ? JSON.stringify(results) : null;
    } catch {
      return null;
    }
  }, expected);
}

async function findClickTargets(page) {
  return page.evaluate(() => {
    const out = [];
    const seen = new Set();
    const pushRect = (rect) => {
      if (!rect || rect.width < 20 || rect.height < 10) return;
      const x = Math.round(rect.x + 30);
      const y = Math.round(rect.y + rect.height / 2);
      const key = `${x}:${y}`;
      if (seen.has(key)) return;
      seen.add(key);
      out.push({ x, y });
    };
    const scan = (root) => {
      if (!root) return;
      let all = [];
      try { all = root.querySelectorAll('*'); } catch { return; }
      for (const el of all) {
        try {
          const tag = (el.tagName || '').toLowerCase();
          const id = el.id || '';
          const cls = typeof el.className === 'string' ? el.className : '';
          const isWidget =
            /^cf-chl-widget/i.test(id) ||
            (tag === 'iframe' && /challenges\.cloudflare\.com|turnstile|cf-chl-widget/i.test(`${el.src || ''} ${id}`)) ||
            /cf-turnstile/i.test(cls);
          if (isWidget) {
            const rect = el.getBoundingClientRect();
            if (rect.width > 10 && rect.height > 10) pushRect(rect);
          }
        } catch {}
      }
      // container fallback: the stub intentionally uses 300x65 .cf-turnstile divs
      try {
        for (const el of root.querySelectorAll('.cf-turnstile')) {
          const rect = el.getBoundingClientRect();
          if (rect.width > 10 && rect.height > 10) pushRect(rect);
        }
      } catch {}
    };
    scan(document);
    if (out.length === 0) {
      try {
        for (const el of document.querySelectorAll('input[name="cf-turnstile-response"]')) {
          if (el.parentElement) pushRect(el.parentElement.getBoundingClientRect());
        }
      } catch {}
    }
    return out;
  });
}

async function findInitialClickTarget(page) {
  const targets = await page.evaluate(() => {
    const out = [];
    try {
      for (const el of document.querySelectorAll('iframe[src*="challenges.cloudflare.com"], .cf-turnstile iframe')) {
        const r = el.getBoundingClientRect();
        if (r.width > 20 && r.height > 10) {
          out.push({ x: Math.round(r.x + 30), y: Math.round(r.y + r.height / 2) });
        }
      }
    } catch {}
    return out;
  }).catch(() => []);
  return targets;
}

async function mouseClick(page, x, y, holdMs = 80) {
  await page.mouse.move(x, y);
  await page.mouse.down();
  await sleep(holdMs);
  await page.mouse.up();
}

function readConfigValue(raw, fallback) {
  const value = Number.parseInt(String(raw || '').trim(), 10);
  return Number.isFinite(value) ? value : fallback;
}

export async function solveTurnstile(page, context, job, config, timeoutMs, startedAt, logger) {
  const ts = config.turnstile;
  const sitekeys = job.sitekey;
  const html = buildChallengeHtml({
    sitekeys,
    cdata: job.cdata,
    action: job.action,
    parallelism: ts.parallelism,
    staggerMs: ts.staggerMs,
  });

  if (ts.dumpPage) {
    try {
      const fs = await import('node:fs');
      const path = await import('node:path');
      const out = path.join(os.tmpdir(), 'stub-page.html');
      fs.writeFileSync(out, html);
      logger.info(`[StubPage] dumped to ${out} (${Buffer.byteLength(html)} bytes)`);
    } catch (err) {
      logger.warn('[StubPage] dump failed:', err.message);
    }
  }

  await page.route('**/*', async (route) => {
    const request = route.request();
    const reqUrl = request.url();
    const resourceType = request.resourceType();
    try {
      if (isStubMainDocument(job.url, reqUrl, resourceType)) {
        await route.fulfill({
          status: 200,
          contentType: 'text/html; charset=utf-8',
          body: html,
        });
        return;
      }
      if (reqUrl.includes('challenges.cloudflare.com/reports/v0/post')) {
        await route.abort('failed');
        return;
      }
      if (reqUrl.includes('challenges.cloudflare.com/turnstile') && reqUrl.includes('/api.js')) {
        if (ts.turnstileScript) {
          await route.fulfill({
            status: 200,
            contentType: 'application/javascript',
            body: ts.turnstileScript,
          });
          return;
        }
        await route.continue();
        return;
      }
      if (
        reqUrl.includes('challenges.cloudflare.com') ||
        reqUrl.includes('/cdn-cgi/challenge-platform/') ||
        reqUrl.startsWith('chrome-extension://')
      ) {
        await route.continue();
        return;
      }
      if (ts.fetchAll) {
        await route.abort('failed');
        return;
      }
      await route.continue();
    } catch {
      try { await route.abort('failed'); } catch {}
    }
  });

  await page.goto(job.url, { waitUntil: 'domcontentloaded', timeout: Math.max(1000, timeoutMs) });
  if (ts.navWaitMs > 0) await sleep(Math.min(ts.navWaitMs, Math.max(0, remainingMs(startedAt + timeoutMs))));

  const deadline = startedAt + timeoutMs;
  const clickDelayMs = ts.clickDelayMs;
  const clickIntervalMs = config.iuam.clickIntervalMs;
  const clickTimeoutMs = ts.clickTimeoutMs;
  const maxAttempts = ts.clickMaxAttempts;

  // 初始探测：只有当挂件 iframe 已经出现才点一下（TURNSTILE_CLICK_TIMEOUT_MS=0 关闭）
  if (clickTimeoutMs !== 0) {
    const initial = await findInitialClickTarget(page);
    if (initial.length) {
      try { await mouseClick(page, initial[0].x, initial[0].y); } catch {}
    }
  }

  let attempts = 0;
  let lastClick = Date.now() - clickIntervalMs;
  const loopStarted = Date.now();

  while (true) {
    if (isShutdownRequested()) throw new Error('shutdown requested');

    const value = await readTokens(page, sitekeys.length).catch(() => null);
    if (value) {
      return JSON.parse(value);
    }
    if (Date.now() >= deadline) {
      let diag = {};
      try {
        diag = await page.evaluate(() => ({
          ready: document.readyState,
          widgets: document.querySelectorAll('.cf-turnstile').length,
          tokenInputs: document.querySelectorAll('input[name="ts-response"]').length,
          iframes: document.querySelectorAll('iframe').length,
        }));
      } catch {}
      throw new Error(`websocket read timed out (Turnstile token timeout) ${JSON.stringify(diag)}`);
    }

    if (
      ts.autoClick &&
      Date.now() - loopStarted >= clickDelayMs &&
      attempts < maxAttempts &&
      Date.now() - lastClick >= clickIntervalMs
    ) {
      attempts += 1;
      const targets = await findClickTargets(page).catch(() => []);
      if (targets.length) {
        for (const target of targets) {
          try {
            await mouseClick(page, target.x, target.y);
            logger.debugLog(`[Click] (${target.x},${target.y})`);
          } catch (err) {
            logger.debugLog(`[Click] failed at (${target.x},${target.y}): ${err.message}`);
            break;
          }
        }
        lastClick = Date.now();
      }
    }
    await sleep(Math.min(ts.tokenPollMs, Math.max(50, remainingMs(deadline))));
  }
}

export { readConfigValue };
