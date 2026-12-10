#!/bin/bash
set -u
B_URL="https://ts-test-b.850183221.workers.dev/"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
PORT=473
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { local log="/root/bc-$1.log"; shift; stop; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "$log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && return 0; done
  echo 启动失败; return 1; }
tok() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.stdout.write((JSON.parse(s).token)||"")}catch(e){}})'; }
hit() { local S E R T V="-"; S=$(date +%s%3N)
  R=$(curl -s -m 90 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"$4}"); E=$(date +%s%3N)
  T=$(printf '%s' "$R" | tok)
  if [ -n "$T" ] && [ -n "${5:-}" ]; then
    V=$(curl -s -m 20 -X POST "${5}verify" -H 'content-type: application/json' \
        -d "$(node -e 'process.stdout.write(JSON.stringify({token:process.argv[1]}))' "$T")" \
        | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write("verify="+j.ok+" aM="+j.actionMatch+" cM="+j.cdataMatch)}catch(e){} })')
  fi
  printf "%-22s %6sms tok=%-4s %s\n" "$1" "$((E-S))" "$([ -n "$T" ] && echo yes || echo no)" "$V"; }

echo "===== B 桩模式 + 收敛点击（1000ms x 15）====="
start bclick TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 \
  TURNSTILE_CLICK_INTERVAL_MS=1000 TURNSTILE_CLICK_MAX_ATTEMPTS=15 || exit 1
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"
echo "点击次数: $(grep -c mouseMoved /root/bc-bclick.log 2>/dev/null)"

echo "===== 真页面模式（不强制 desktop profile）====="
start real2 TURNSTILE_PAGE_MODE=real TURNSTILE_MINIMAL_FLAGS=1 || exit 1
hit "A(real,mobile)" "$A_URL" "$A_KEY" "" "$A_URL"
hit "B(real,mobile)" "$B_URL" "$B_KEY" "" "$B_URL"
stop
