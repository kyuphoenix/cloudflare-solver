#!/bin/bash
# 真页面模式 + NO_EXTRA_FLAGS=1（去掉 AutomationControlled 等常驻旗标）是否退化
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"; A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_URL="https://ts-test-b.850183221.workers.dev/"; B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
PORT=484
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
run() { # $1=label(extra flags)
  stop; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
    TURNSTILE_PAGE_MODE=real TURNSTILE_MINIMAL_FLAGS=1 $1 \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
    ./target/release/turnstile-solver > "/root/rne-$2.log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
}
hit() { local S E R; S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-22s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-22s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 80)"; fi }

echo "===== real + 原始常驻旗标（基线）====="
run "" base
for i in 1 2; do hit "A#$i" "$A_URL" "$A_KEY"; done
hit "B#1" "$B_URL" "$B_KEY"

echo "===== real + NO_EXTRA_FLAGS=1 ====="
run "TURNSTILE_NO_EXTRA_FLAGS=1" noextra
for i in 1 2; do hit "A#$i" "$A_URL" "$A_KEY"; done
hit "B#1" "$B_URL" "$B_KEY"
stop
