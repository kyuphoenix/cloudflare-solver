import { isRecaptchaMainDocument, remainingMs, sleep } from './common.js';
import { buildRecaptchaHtml } from '../stub-pages.js';
import { isShutdownRequested } from '../shutdown.js';
import os from 'node:os';

async function readResult(page) {
  return page.evaluate(() => {
    try {
      const tokenInput = document.querySelector('input[name="rc-token"]');
      const token = tokenInput ? tokenInput.value : '';
      if (token && token.length > 10) return { token };
      const errInput = document.querySelector('input[name="rc-errors"]');
      const errors = errInput ? errInput.value : '';
      if (errors) return { errors };
      return {};
    } catch {
      return {};
    }
  });
}

async function readDiag(page) {
  return page.evaluate(() => {
    try {
      const events = document.getElementById('rc-events');
      const errInput = document.querySelector('input[name="rc-errors"]');
      return JSON.stringify({
        ready: document.readyState,
        href: String(location.href).slice(0, 120),
        iframes: document.querySelectorAll('iframe').length,
        events: (events ? events.textContent : '').split(' | ').filter(Boolean).slice(-8),
        errors: (errInput ? errInput.value : '').split(' | ').filter(Boolean).slice(-3),
      });
    } catch (err) {
      return `diag failed: ${String(err)}`;
    }
  });
}

export async function solveRecaptcha(page, context, job, config, timeoutMs, startedAt, logger) {
  const enterprise = job.edition === 'enterprise';
  const html = buildRecaptchaHtml({
    sitekey: job.sitekey[0],
    action: job.action,
    enterprise,
  });

  if (config.turnstile.dumpPage) {
    try {
      const fs = await import('node:fs');
      const path = await import('node:path');
      const out = path.join(os.tmpdir(), 'stub-page.html');
      fs.writeFileSync(out, html);
      logger.info(`[StubPage] dumped to ${out} (${Buffer.byteLength(html)} bytes)`);
    } catch {}
  }

  await page.route('**/*', async (route) => {
    const request = route.request();
    try {
      if (isRecaptchaMainDocument(job.url, request.url(), request.resourceType())) {
        await route.fulfill({
          status: 200,
          contentType: 'text/html; charset=utf-8',
          body: html,
        });
        return;
      }
      await route.continue();
    } catch {
      try { await route.continue(); } catch {}
    }
  });

  await page.goto(job.url, { waitUntil: 'domcontentloaded', timeout: Math.max(1000, timeoutMs) });
  const deadline = startedAt + timeoutMs;
  const pollMs = config.recaptcha.tokenPollMs;
  let lastErr = '';

  while (true) {
    if (isShutdownRequested()) throw new Error('shutdown requested');
    const value = await readResult(page).catch((err) => {
      lastErr = err.message;
      return {};
    });
    if (value.token) return { token: value.token };
    if (value.errors) {
      throw new Error(
        `reCAPTCHA execute failed: ${value.errors} (常见原因：sitekey 没有绑定到 url 的主机名，或 edition 与 key 类型不匹配)`,
      );
    }
    if (Date.now() >= deadline) {
      let diag = '';
      try { diag = await readDiag(page); } catch {}
      let message = 'reCAPTCHA token timeout';
      if (diag) message += ` [${diag}]`;
      if (lastErr) message += ` (last evaluate error: ${lastErr})`;
      throw new Error(message);
    }
    await sleep(Math.min(pollMs, Math.max(25, remainingMs(deadline))));
  }
}
