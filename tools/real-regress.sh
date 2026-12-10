#!/bin/bash
# real 模式回归：删掉 cuttty 专属逻辑后，通用站点是否仍能过
set -u
PORT=501
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=t DEBUG=1 \
  TURNSTILE_PAGE_MODE=real \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/real-regress.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
echo "health: $(curl -s -m 5 http://127.0.0.1:$PORT/health)"
run() { local S E R
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-10s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-10s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 60)"; fi }
for i in 1 2; do run "A#$i"      "https://ts-test-a.850183221.workers.dev/" "0x4AAAAAAGg8trPhRqBSgTLj"; done
for i in 1 2; do run "glados#$i" "https://glados.one/console/checkin"       "0x4AAAAAAFF5pkT0bg7fX7nw"; done
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
