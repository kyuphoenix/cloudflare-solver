#!/bin/bash
set -u
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
C_URL="https://cuttty.com/lFSRAlC"
C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=480
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js

echo "===== ① 重新 dump cuttly 的假页面 ====="
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  TURNSTILE_DUMP_PAGE=1 TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 \
  TURNSTILE_AUTO_CLICK=0 CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/sz-dump.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
  -d "{\"url\":\"$C_URL\",\"sitekey\":\"$C_KEY\"}" >/dev/null
stop
ls -la /tmp/stub-page.html 2>/dev/null

echo "===== ② 假页面渲染尺寸 ====="
export PROFILE_DIR=/tmp/szs-$$-$RANDOM
env DISPLAY=:0 HEADLESS=0 node /mnt/d/cloudflare-solver/tools/widget-size-probe.js \
  /opt/chromium-bin/chrome-linux64/chrome "$C_URL" /tmp/stub-page.html 2>&1 | grep SIZE
rm -rf "$PROFILE_DIR"

echo "===== ③ 拉长超时到 120s：cuttly 打桩 × 代理 ====="
stop
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 timeOut=120000 \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/sz-long.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
for i in 1 2 3; do
  S=$(date +%s%3N)
  R=$(curl -s -m 200 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$C_URL\",\"sitekey\":\"$C_KEY\",\"proxy\":\"$PROXY\"}")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "cuttly#%s PASS %7sms\n" "$i" "$((E-S))"
  else printf "cuttly#%s FAIL %7sms %s\n" "$i" "$((E-S))" "$(echo "$R" | head -c 110)"; fi
done
stop
