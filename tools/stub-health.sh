#!/bin/bash
# 桩路径健康检查：用之前成功过的组合（dummy always-pass key）复测
set -u
PORT=468
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 DEBUG=1 API_KEY=t \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/stub-health.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
hit() { # label url key
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}")
  E=$(date +%s%3N)
  printf "%-34s %6sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 100)"
}
hit "dummy 1xAA @ cuttty"   "https://cuttty.com/lFSRAlC" "1x00000000000000000000AA"
hit "dummy 1xAA @ 靶站A"    "https://ts-test-a.850183221.workers.dev/" "1x00000000000000000000AA"
hit "dummy 1xAA @ example.com" "https://example.com/" "1x00000000000000000000AA"
echo "--- StubPage ---"
grep -E "StubPage" /root/stub-health.log | head -5
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
