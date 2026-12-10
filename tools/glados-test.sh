#!/bin/bash
# 打桩测试：glados.one/console/checkin
set -u
URL_="https://glados.one/console/checkin"
KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
PORT=482
MODE="${MODE:-default}"
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
stop; cd /opt/cloudflare-solver || exit 1
EXTRA=""
if [ "$MODE" = "bare" ]; then EXTRA="TURNSTILE_NO_EMU=all TURNSTILE_NO_EXTRA_FLAGS=1 TURNSTILE_FETCH_ALL=1"; fi
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome $EXTRA \
  ./target/release/turnstile-solver > /root/glados.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done

hit() { # label withProxy
  local S E R BODY
  BODY="{\"url\":\"$URL_\",\"sitekey\":\"$KEY\""
  [ "$2" = "1" ] && BODY="$BODY,\"proxy\":\"$PROXY\""
  BODY="$BODY}"
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' -d "$BODY")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then
    local L=$(echo "$R" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.stdout.write(String((JSON.parse(s).token||"").length))}catch(e){process.stdout.write("0")}})')
    printf "%-16s PASS %7sms tokenLen=%s\n" "$1" "$((E-S))" "$L"
  else
    printf "%-16s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 110)"
  fi
}

echo "===== glados 打桩（模式 $MODE）====="
hit "direct#1" 0
hit "direct#2" 0
hit "proxy#1"  1
hit "proxy#2"  1
stop
