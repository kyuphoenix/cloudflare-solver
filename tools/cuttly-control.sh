#!/bin/bash
# 对照：① solver 桩路径 + dummy key @ cuttly URL（验证假页面在该域名下能加载）
#       ② 独立探针桌面视口 @ cuttly 真 key（验证是否站点/IP 问题）
set -u
URL="https://cuttty.com/lFSRAlC"
KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=476
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }

[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js

echo "===== ① solver 桩 + dummy 1xAA @ cuttly ====="
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/cut-dummy.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
S=$(date +%s%3N)
R=$(curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
    -d "{\"url\":\"$URL\",\"sitekey\":\"1x00000000000000000000AA\"}")
E=$(date +%s%3N)
echo "  dummy: $((E-S))ms $(echo "$R" | head -c 90)"
stop

echo "===== ② 独立探针（桌面视口、无指纹注入）@ cuttly 真 key ====="
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
for i in 1 2; do
  export PROFILE_DIR=/tmp/cc-$i-$$-$RANDOM
  env DISPLAY=:0 HEADLESS=0 ITER=7 MOBILE=0 node "$P" "$URL" "$KEY" "" "" 2>&1 | grep -E "^\[RESULT\]"
  rm -rf "$PROFILE_DIR"
done
