#!/bin/bash
set -u
PORT=493
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/dbg-native.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
echo "--- glados ---"
curl -s -m 150 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
  -d '{"url":"https://glados.one/console/checkin","sitekey":"0x4AAAAAAFF5pkT0bg7fX7nw"}' | head -c 120; echo
echo "--- 日志关键行 ---"
grep -E "StubPage|Applied device|FAIL|PASS|token" /root/dbg-native.log | tail -10
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
