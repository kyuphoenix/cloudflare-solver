#!/bin/bash
# 单变量：桩路径 + 极简旗标（TURNSTILE_MINIMAL_FLAGS=1）在靶站上能否拿 token
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_URL="https://ts-test-b.850183221.workers.dev/"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
PORT=467

stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { # $1=logname，其余=额外 env
  local log="/root/flags-$1.log"; shift
  stop
  cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 DEBUG=1 API_KEY=t \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "$log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && return 0; done
  echo "启动失败"; return 1
}
tok() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write(j.token||"")}catch(e){}})'; }
hit() { # label url key extra verifyBase
  local S E R T V="-"
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"$4}")
  E=$(date +%s%3N)
  T=$(printf '%s' "$R" | tok)
  if [ -n "$T" ] && [ -n "${5:-}" ]; then
    V=$(curl -s -m 20 -X POST "${5}verify" -H 'content-type: application/json' \
        -d "$(node -e 'process.stdout.write(JSON.stringify({token:process.argv[1]}))' "$T")" \
        | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write("verify="+j.ok+" aM="+j.actionMatch+" cM="+j.cdataMatch)}catch(e){process.stdout.write("parse-err")}})')
  fi
  printf "%-24s %6sms tok=%-4s %s\n" "$1" "$((E-S))" "$([ -n "$T" ] && echo yes || echo no)" "$V"
}

echo "===== MINIMAL_FLAGS=1 + AUTO_CLICK=0（只改旗标）====="
start min-noclick TURNSTILE_MINIMAL_FLAGS=1 TURNSTILE_AUTO_CLICK=0 || exit 1
hit "A"  "$A_URL" "$A_KEY" "" "$A_URL"
hit "A"  "$A_URL" "$A_KEY" "" "$A_URL"
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"

echo "===== MINIMAL_FLAGS=1 + 默认点击（30ms x 240）====="
start min-click TURNSTILE_MINIMAL_FLAGS=1 || exit 1
hit "A"  "$A_URL" "$A_KEY" "" "$A_URL"

echo "--- 点击次数：min-noclick / min-click ---"
grep -c mouseMoved /root/flags-min-noclick.log 2>/dev/null
grep -c mouseMoved /root/flags-min-click.log 2>/dev/null
stop
