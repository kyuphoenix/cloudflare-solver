#!/bin/bash
# 逐个关掉 CDP 覆盖，定位「假页面 + 哪一路覆盖」让 Turnstile 不签 token
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
PORT=471
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { local log="/root/emu-$1.log"; shift; stop; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
    TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "$log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && return 0; done
  echo 启动失败; return 1; }
hit() { local S E R; S=$(date +%s%3N)
  R=$(curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$A_URL\",\"sitekey\":\"$A_KEY\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then echo "PASS $((E-S))ms"; else echo "FAIL $((E-S))ms"; fi; }

try() { # $1=label $2=NO_EMU
  start "$1" TURNSTILE_NO_EMU="$2" || return
  printf "%-28s " "$1(no=$2)"
  hit
}

try base                "none"
try all-off             "all"
try only-metrics        "metrics"
try only-ua             "ua"
try only-headers        "headers"
try only-locale-tz      "locale,tz"
try only-media-touch    "media,touch"
stop
