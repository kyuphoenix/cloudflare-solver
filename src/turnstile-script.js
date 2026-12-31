import fs from 'node:fs';
import path from 'node:path';

const REMOTE_URL = 'https://challenges.cloudflare.com/turnstile/v0/g/825e783f7fae/api.js?onload=GHkYU6&render=explicit';
const FALLBACK_URL = 'https://challenges.cloudflare.com/turnstile/v0/api.js';

function loadLocal(logger) {
  for (const candidate of [path.join(process.cwd(), 'src', 'api.txt'), path.join(process.cwd(), 'api.txt')]) {
    try {
      if (!fs.existsSync(candidate)) continue;
      const text = fs.readFileSync(candidate, 'utf8');
      if (!text.trim()) {
        logger.warn(`[Updater] local Turnstile script is empty: ${candidate}`);
        continue;
      }
      if (logger.debug) logger.info(`[Updater] Turnstile script loaded from ${candidate} (${text.length} bytes).`);
      return text;
    } catch (err) {
      logger.warn(`[Updater] failed to read ${candidate}: ${err.message}`);
    }
  }
  return null;
}

export async function fetchTurnstileScript(logger) {
  const local = loadLocal(logger);
  if (local) return local;
  if (logger.debug) logger.info('[Updater] Fetching Turnstile script...');
  for (const url of [REMOTE_URL, FALLBACK_URL]) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 20_000);
    try {
      const resp = await fetch(url, {
        redirect: 'follow',
        signal: controller.signal,
        headers: { 'user-agent': 'cloudflare-solver/4.0' },
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const text = await resp.text();
      if (!text.trim()) throw new Error('empty Turnstile script');
      if (logger.debug) logger.info(`[Updater] Turnstile script fetched (${text.length} bytes).`);
      return text;
    } catch (err) {
      if (logger.debug) logger.warn(`[Updater] fetch ${url} failed: ${err.message}`);
    } finally {
      clearTimeout(timer);
    }
  }
  throw new Error('failed to fetch Turnstile script');
}
