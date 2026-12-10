#!/bin/bash
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_URL="https://ts-test-b.850183221.workers.dev/"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
PORT=474
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { local log="/root/fin-$1.log"; shift; stop; cd /opt/cloudflare-solver || exit 1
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
        | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write("verify="+j.ok)}catch(e){}})')
  fi
  printf "  %-16s %6sms tok=%-4s %s\n" "$1" "$((E-S))" "$([ -n "$T" ] && echo yes || echo no)" "$V"; }

echo "=== 桩模式（默认 no=fp,ua,headers）+ 桌面 profile ==="
start stub TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 || exit 1
for i in 1 2 3; do hit "A" "$A_URL" "$A_KEY" "" "$A_URL"; done

echo "=== 真页面模式（移动指纹，不强制桌面）==="
start real TURNSTILE_PAGE_MODE=real TURNSTILE_MINIMAL_FLAGS=1 || exit 1
for i in 1 2 3; do hit "A" "$A_URL" "$A_KEY" "" "$A_URL"; done
for i in 1 2; do hit "B" "$B_URL" "$B_KEY" "" "$B_URL"; done
stop
