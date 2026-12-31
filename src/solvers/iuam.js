import fs from 'node:fs';
import path from 'node:path';
import { remainingMs, sleep, titleLooksLikeChallenge } from './common.js';
import { isShutdownRequested } from '../shutdown.js';

function pickWidgetBox(boxes) {
  if (!boxes.length) return null;
  let candidates = boxes.filter((b) => b.width >= 150 && b.height >= 40);
  if (!candidates.length) candidates = boxes;
  candidates.sort((a, b) => (b.width * b.height) - (a.width * a.height));
  return candidates[0];
}

async function getIframeBoxes(page) {
  const boxes = [];
  try {
    const iframes = page.locator('iframe');
    const count = await iframes.count();
    for (let i = 0; i < count; i++) {
      try {
        const box = await iframes.nth(i).boundingBox({ timeout: 500 }).catch(() => null);
        if (box && box.width > 0 && box.height > 0) boxes.push(box);
      } catch {}
    }
  } catch {}
  return boxes;
}

async function clickWithPath(page, x, y) {
  await page.mouse.move(x - 2, y - 2);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await sleep(50 + Math.floor(Math.random() * 50));
  await page.mouse.up();
}

function extractIpFromText(text) {
  const raw = String(text || '');
  const m = /"ip"\s*:\s*"([^"]+)"/.exec(raw);
  if (m) return m[1];
  for (const part of raw.split(/[^0-9a-fA-F.:]+/)) {
    const candidate = part.replace(/^\[|\]$/g, '');
    if (!candidate || (!candidate.includes('.') && !candidate.includes(':'))) continue;
    const ipv4 = /^(\d{1,3}\.){3}\d{1,3}$/.test(candidate);
    if (ipv4 || /^[0-9a-fA-F:]+$/.test(candidate)) return candidate;
  }
  return null;
}

async function fetchBrowserIp(context, config) {
  const timeoutMs = Math.min(config.ipFetchTimeoutMs, 60_000);
  if (timeoutMs <= 0) return null;
  let page;
  const deadline = Date.now() + timeoutMs;
  try {
    page = await context.newPage();
    for (const url of [
      'https://api.ipify.org?format=json',
      'https://api64.ipify.org?format=json',
      'https://icanhazip.com',
      'https://checkip.amazonaws.com',
    ]) {
      if (Date.now() >= deadline) break;
      try {
        await page.goto(url, { waitUntil: 'domcontentloaded', timeout: Math.min(1500, Math.max(200, remainingMs(deadline))) });
        const end = Date.now() + Math.min(1200, Math.max(100, remainingMs(deadline)));
        while (Date.now() < end) {
          const text = await page.evaluate(() => (document.body ? document.body.innerText : '')).catch(() => '');
          const ip = extractIpFromText(text);
          if (ip) return ip;
          await sleep(100);
        }
      } catch {}
    }
  } catch {} finally {
    if (page) await page.close().catch(() => {});
  }
  return null;
}

export async function solveIuam(page, context, job, config, timeoutMs, startedAt, logger) {
  const iuam = config.iuam;
  const deadline = startedAt + timeoutMs;

  if (iuam.stubApiJs) {
    await page.route('**/*', async (route) => {
      const request = route.request();
      const reqUrl = request.url();
      try {
        if (reqUrl.includes('challenges.cloudflare.com/turnstile') && reqUrl.includes('/api.js') && config.turnstileScript) {
          await route.fulfill({
            status: 200,
            contentType: 'application/javascript',
            headers: { 'access-control-allow-origin': '*' },
            body: config.turnstileScript,
          });
        } else {
          await route.continue();
        }
      } catch {
        try { await route.continue(); } catch {}
      }
    });
  }

  await page.goto(job.url, { waitUntil: 'domcontentloaded', timeout: Math.max(1000, timeoutMs) });

  // 静默窗口：给托管挑战初始化，不发额外 CDP 命令
  const quietRemaining = Math.min(iuam.quietMs, remainingMs(deadline));
  if (quietRemaining > 0) await sleep(quietRemaining);

  let sawClearance = false;
  let passedRounds = 0;
  let attempts = 0;
  let lastClickAt = 0;
  let lastBox = null;
  let lastWidgetAt = Date.now();
  let reloads = 0;
  let debugDumped = false;

  while (true) {
    if (isShutdownRequested()) throw new Error('shutdown requested');

    const title = await page.title().catch(() => '');
    const challenge = !title || titleLooksLikeChallenge(title);
    const cookies = await context.cookies().catch(() => []);
    const clearance = cookies.find((c) => c.name === 'cf_clearance');
    if (clearance) sawClearance = true;

    if (!challenge) {
      if (clearance) {
        const userAgent = await page.evaluate(() => navigator.userAgent).catch(() => '');
        const ip = (await fetchBrowserIp(context, config)) || '127.0.0.1';
        const jar = await context.cookies().catch(() => cookies);
        return {
          cf_clearance: clearance.value,
          cookies: jar.map((c) => ({ name: c.name, value: c.value })),
          user_agent: userAgent,
          ip,
        };
      }
      passedRounds += 1;
      if (passedRounds >= 2) {
        const userAgent = await page.evaluate(() => navigator.userAgent).catch(() => '');
        const ip = (await fetchBrowserIp(context, config)) || '127.0.0.1';
        return {
          cf_clearance: null,
          cookies: cookies.map((c) => ({ name: c.name, value: c.value })),
          user_agent: userAgent,
          ip,
        };
      }
    } else {
      passedRounds = 0;
      if (logger.debug) logger.info(`[IUAM] check -> CHALLENGED | title=${JSON.stringify(title)}`);
    }

    if (iuam.debugDom && !debugDumped) {
      debugDumped = true;
      try { fs.writeFileSync(path.join('/tmp', 'iuam-dom.html'), await page.content()); } catch {}
    }
    if (iuam.debugShot && !debugDumped) {
      debugDumped = true;
      try { await page.screenshot({ path: path.join('/tmp', 'iuam-shot.png') }); } catch {}
    }

    if (Date.now() >= deadline) {
      if (sawClearance) throw new Error('IUAM clearance obtained but challenge never cleared');
      throw new Error('IUAM timed out waiting for cf_clearance');
    }

    if (challenge) {
      const boxes = await getIframeBoxes(page);
      const box = pickWidgetBox(boxes);
      const now = Date.now();
      if (box) {
        lastWidgetAt = now;
        const moved = !lastBox || Math.abs(box.x - lastBox.x) > 4 || Math.abs(box.y - lastBox.y) > 4 ||
          Math.abs(box.width - lastBox.width) > 4 || Math.abs(box.height - lastBox.height) > 4;
        const cooled = now - lastClickAt >= 10_000;
        if (iuam.autoClick && attempts < config.turnstile.clickMaxAttempts && (moved || cooled)) {
          attempts += 1;
          const x = box.x + iuam.clickOffset[0];
          const y = box.y + iuam.clickOffset[1];
          try {
            await clickWithPath(page, x, y);
            lastClickAt = now;
            lastBox = box;
            if (logger.debug) logger.info(`[IUAM] clicked widget at (${x},${y}) (attempt ${attempts}/${config.turnstile.clickMaxAttempts})`);
          } catch (err) {
            logger.debugLog(`[IUAM] click failed: ${err.message}`);
          }
        }
      } else if (now - lastWidgetAt >= 30_000 && reloads < 2) {
        reloads += 1;
        try {
          await page.reload({ waitUntil: 'domcontentloaded', timeout: Math.max(1000, Math.min(15_000, remainingMs(deadline))) });
          lastWidgetAt = Date.now();
          lastBox = null;
          lastClickAt = 0;
          passedRounds = 0;
        } catch {}
      }
    }

    await sleep(Math.min(900, Math.max(50, remainingMs(deadline))));
  }
}
