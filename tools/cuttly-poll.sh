#!/bin/bash
# cuttly 打桩测试（新配置）：desktop profile + 极简旗标 + 桩模式默认 no=fp,ua,headers
set -u
URL="https://cuttty.com/lFSRAlC"
KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=475
N="${N:-3}"
MODE="${MODE:-stub}"
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
cd /opt/cloudflare-solver || exit 1
if [ "$MODE" = "real" ]; then EXTRA="TURNSTILE_PAGE_MODE=real"; else EXTRA=""; fi
stop
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_NO_EMU=all TURNSTILE_CLICK_INTERVAL_MS=2000 TURNSTILE_CLICK_MAX_ATTEMPTS=6 $EXTRA \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > "/root/cut-poll-$MODE.log" 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done

echo "===== cuttly $MODE（$N 次）====="
OK=0
for i in $(seq 1 "$N"); do
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$URL\",\"sitekey\":\"$KEY\"}")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then
    OK=$((OK+1))
    LEN=$(echo "$R" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.stdout.write(String((JSON.parse(s).token||"").length))}catch(e){process.stdout.write("0")}})')
    printf "run%s  PASS  %6sms  tokenLen=%s\n" "$i" "$((E-S))" "$LEN"
  else
    printf "run%s  FAIL  %6sms  %s\n" "$i" "$((E-S))" "$(echo "$R" | head -c 110)"
  fi
done
echo "----- $OK/$N 通过 -----"
echo "--- 点击次数 ---"; grep -c mouseMoved "/root/cut-poll-$MODE.log" 2>/dev/null
stop
