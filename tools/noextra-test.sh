#!/bin/bash
# TURNSTILE_FETCH_ALL=1：桩模式拦所有请求（与独立探针一致）
set -u
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
C_URL="https://cuttty.com/lFSRAlC"
C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=481
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  TURNSTILE_FETCH_ALL=1 TURNSTILE_NO_EXTRA_FLAGS=1 TURNSTILE_NO_EMU=all \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/na.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done

hit() { # label url key withProxy
  local S E R BODY
  BODY="{\"url\":\"$2\",\"sitekey\":\"$3\""
  [ "$4" = "1" ] && BODY="$BODY,\"proxy\":\"$PROXY\""
  BODY="$BODY}"
  S=$(date +%s%3N)
  R=$(curl -s -m 200 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' -d "$BODY")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then
    local L=$(echo "$R" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.stdout.write(String((JSON.parse(s).token||"").length))}catch(e){process.stdout.write("0")}})')
    printf "%-22s PASS %7sms tokenLen=%s\n" "$1" "$((E-S))" "$L"
  else
    printf "%-22s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 100)"
  fi
}

echo "===== FETCH_ALL=1 健全性：靶站 A（直连）====="
hit "A-direct" "$A_URL" "$A_KEY" 0
echo "===== FETCH_ALL=1：cuttly 打桩（直连）====="
hit "cuttly-direct#1" "$C_URL" "$C_KEY" 0
hit "cuttly-direct#2" "$C_URL" "$C_KEY" 0
echo "===== FETCH_ALL=1：cuttly 打桩（走代理）====="
hit "cuttly-proxy#1" "$C_URL" "$C_KEY" 1
hit "cuttly-proxy#2" "$C_URL" "$C_KEY" 1
hit "cuttly-proxy#3" "$C_URL" "$C_KEY" 1
stop
