#!/bin/bash
# 打过 cuttly 之后，用同一条 IP 回头打自建靶站：
# 若靶站仍然稳过 → 衰减是站点级（cuttly 的 zone/sitekey），不是 IP 全局信誉
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
PORT=478
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
cd /opt/cloudflare-solver || exit 1
stop
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/post-cut.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
echo "===== 打脏 cuttly 之后，同一 IP / 同一出口 打靶站 A（桩模式）====="
OK=0
for i in 1 2 3; do
  S=$(date +%s%3N)
  R=$(curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$A_URL\",\"sitekey\":\"$A_KEY\"}")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then OK=$((OK+1)); printf "  target-A run%s  PASS %6sms\n" "$i" "$((E-S))"; 
  else printf "  target-A run%s  FAIL %6sms %s\n" "$i" "$((E-S))" "$(echo "$R" | head -c 80)"; fi
done
echo "----- 靶站 $OK/3 -----"
stop
