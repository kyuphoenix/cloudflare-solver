#!/bin/bash
# bare 配置（NO_EMU=all + NO_EXTRA_FLAGS=1 + FETCH_ALL=1）在三个目标上的稳定性
set -u
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
A_URL="https://ts-test-a.850183221.workers.dev/"; A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
G_URL="https://glados.one/console/checkin";        G_KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
C_URL="https://cuttty.com/lFSRAlC";                C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=483
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
stop; cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
  TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 \
  TURNSTILE_NO_EMU=all TURNSTILE_NO_EXTRA_FLAGS=1 TURNSTILE_FETCH_ALL=1 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/bare.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done

hit() { local S E R; S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"$4}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-16s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-16s FAIL %7sms\n" "$1" "$((E-S))"; fi }

echo "===== 靶站 A（回归检查，bare）====="
for i in 1 2 3; do hit "A#$i" "$A_URL" "$A_KEY" ""; done
echo "===== glados（bare，直连）====="
for i in 1 2 3; do hit "glados#$i" "$G_URL" "$G_KEY" ""; done
echo "===== cuttly（bare，直连）====="
for i in 1 2 3; do hit "cuttly#$i" "$C_URL" "$C_KEY" ""; done
stop
