#!/bin/bash
# 打桩模式启动。额外 env 通过环境透传：TURNSTILE_AUTO_CLICK / TURNSTILE_CLICK_INTERVAL_MS
# / TURNSTILE_CLICK_MAX_ATTEMPTS / timeOut
PORT="${PORT:-461}"
LOG=/root/ts-stub-${PORT}.log
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
sleep 3
CHROME="/opt/chromium-bin/chrome-linux64/chrome"
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT="$PORT" MAX_BROWSERS=1 TABS=2 HEADLESS=0 \
  DEBUG=1 API_KEY=t CHROME_BIN="$CHROME" \
  TURNSTILE_AUTO_CLICK="${TURNSTILE_AUTO_CLICK:-1}" \
  TURNSTILE_CLICK_INTERVAL_MS="${TURNSTILE_CLICK_INTERVAL_MS:-30}" \
  TURNSTILE_CLICK_MAX_ATTEMPTS="${TURNSTILE_CLICK_MAX_ATTEMPTS:-240}" \
  timeOut="${timeOut:-29000}" \
  ./target/release/turnstile-solver > "$LOG" 2>&1 < /dev/null &
for i in $(seq 1 30); do
  sleep 1
  if curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"'; then
    echo "stub solver up on $PORT  autoClick=$TURNSTILE_AUTO_CLICK interval=$TURNSTILE_CLICK_INTERVAL_MS max=$TURNSTILE_CLICK_MAX_ATTEMPTS"
    exit 0
  fi
done
echo "启动失败"; tail -20 "$LOG"; exit 1
