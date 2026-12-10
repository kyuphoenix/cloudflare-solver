#!/bin/bash
# 新默认值下的全量验证：只设 mode/headless，其它都给默认
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"; A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_URL="https://ts-test-b.850183221.workers.dev/"; B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
G_URL="https://glados.one/console/checkin";        G_KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
C_URL="https://cuttty.com/lFSRAlC";                C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=485
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { local log="$1"; shift; stop; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "$log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done; }
hit() { local S E R; S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-14s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-14s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 70)"; fi }

echo "===== 桩模式（全新默认值，不传任何调参）====="
start /root/dv-stub.log
for i in 1 2 3; do hit "A#$i" "$A_URL" "$A_KEY"; done
for i in 1 2 3; do hit "glados#$i" "$G_URL" "$G_KEY"; done
for i in 1 2 3; do hit "cuttly#$i" "$C_URL" "$C_KEY"; done

echo "===== 真页面模式（全新默认值）====="
start /root/dv-real.log TURNSTILE_PAGE_MODE=real
for i in 1 2; do hit "A#$i" "$A_URL" "$A_KEY"; done
for i in 1 2; do hit "B#$i" "$B_URL" "$B_KEY"; done
stop
