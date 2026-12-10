#!/bin/bash
set -u
G_URL="https://glados.one/console/checkin";  G_KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
C_URL="https://cuttty.com/lFSRAlC";          C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
A_URL="https://ts-test-a.850183221.workers.dev/"; A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
PORT=486
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/confirm.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
hit() { local S E R; S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-10s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-10s FAIL %7sms\n" "$1" "$((E-S))"; fi }
for i in 1 2; do hit "A#$i" "$A_URL" "$A_KEY"; done
for i in 1 2 3; do hit "glados#$i" "$G_URL" "$G_KEY"; done
for i in 1 2 3; do hit "cuttly#$i" "$C_URL" "$C_KEY"; done
stop
