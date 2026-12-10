#!/bin/bash
set -u
URL="https://cuttty.com/lFSRAlC"
KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=477
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }

echo "===== dump cuttly 的假页面 ====="
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  TURNSTILE_DUMP_PAGE=1 TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 \
  TURNSTILE_AUTO_CLICK=0 CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/cut-dump.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
  -d "{\"url\":\"$URL\",\"sitekey\":\"$KEY\"}" >/dev/null
stop
grep -E "StubPage\] dumped" /root/cut-dump.log | head -1
grep -o 'style="width:300px' /tmp/stub-page.html | head -1

echo "===== 探针 + solver 的 cuttly 假页面 ×2 ====="
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
for i in 1 2; do
  export PROFILE_DIR=/tmp/cp-$i-$$-$RANDOM
  env DISPLAY=:0 HEADLESS=0 ITER=7 MOBILE=0 PAGE_FILE=/tmp/stub-page.html \
    node "$P" "$URL" "$KEY" "" "" 2>&1 | grep -E "^\[RESULT\]"
  rm -rf "$PROFILE_DIR"
done
