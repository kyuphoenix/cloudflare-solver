#!/bin/bash
# WSL 原生 solver 打靶站 A/B（headed、real）
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=465 MAX_BROWSERS=1 TABS=2 HEADLESS=0 DEBUG=1 API_KEY=t \
  TURNSTILE_PAGE_MODE=real CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/ts-ab.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 http://127.0.0.1:465/health | grep -q '"status":"ok"' && { echo up; break; }; done
hit() { # $1=label $2=url $3=key
  S=$(date +%s%3N)
  R=$(curl -s -m 150 -X POST "http://127.0.0.1:465/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}")
  E=$(date +%s%3N)
  printf "%-6s %6sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 110)"
}
hit A "https://ts-test-a.850183221.workers.dev/" "0x4AAAAAAGg8trPhRqBSgTLj"
hit B "https://ts-test-b.850183221.workers.dev/" "0x4AAAAAAGg8t0iSYSdezuny"
