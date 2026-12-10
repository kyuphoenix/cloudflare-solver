#!/bin/bash
# 让 solver 把假页面 dump 出来
set -u
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=470 MAX_BROWSERS=1 TABS=1 HEADLESS=0 DEBUG=1 API_KEY=t \
  TURNSTILE_DUMP_PAGE=1 CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/dump.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 http://127.0.0.1:470/health | grep -q '"status":"ok"' && break; done
curl -s -m 30 -X POST http://127.0.0.1:470/turnstile -H 'content-type: application/json' -H 'x-api-key: t' \
  -d '{"url":"https://ts-test-a.850183221.workers.dev/","sitekey":"0x4AAAAAAGg8trPhRqBSgTLj"}' >/dev/null
grep -E "StubPage" /root/dump.log | head -2
ls -la /tmp/stub-page.html 2>/dev/null && head -c 600 /tmp/stub-page.html
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
