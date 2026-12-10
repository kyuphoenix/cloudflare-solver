#!/bin/bash
# solver 打桩路径在靶站上的确认测试
# 用法：默认测 TURNSTILE_AUTO_CLICK=0（被动），再测默认点击参数做对照
set -u
A_URL="https://ts-test-a.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_URL="https://ts-test-b.850183221.workers.dev/"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
PORT=467

stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }

start() { # $1=logname，其余为额外 env
  local log="/root/stub-$1.log"; shift
  stop
  cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 DEBUG=1 API_KEY=t \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "$log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && return 0; done
  echo "启动失败"; return 1
}

tok() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write(j.token||"")}catch(e){}})'; }

hit() { # $1=label $2=url $3=key $4=action $5=cdata $6=verifyBase
  local S E R T V="-"
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"$4$5}")
  E=$(date +%s%3N)
  T=$(printf '%s' "$R" | tok)
  if [ -n "$T" ] && [ -n "${6:-}" ]; then
    V=$(curl -s -m 20 -X POST "${6}verify" -H 'content-type: application/json' \
        -d "$(node -e 'process.stdout.write(JSON.stringify({token:process.argv[1]}))' "$T")" \
        | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write("ok="+j.ok+" aM="+j.actionMatch+" cM="+j.cdataMatch)}catch(e){process.stdout.write("parse-err")}})')
  fi
  printf "%-22s %6sms tok=%-5s %s\n" "$1" "$((E-S))" "$([ -n "$T" ] && echo yes || echo no)" "$V"
}

ac_arg() { [ -n "$1" ] && printf ',"action":"%s"' "$1"; }
cc_arg() { [ -n "$1" ] && printf ',"cdata":"%s"' "$1"; }

echo "===== 桩路径 + TURNSTILE_AUTO_CLICK=0（被动，不点击）====="
start passive TURNSTILE_AUTO_CLICK=0 || exit 1
hit "A"                 "$A_URL" "$A_KEY" ""  ""            "$A_URL"
hit "A"                 "$A_URL" "$A_KEY" ""  ""            "$A_URL"
hit "B(action+cdata)"   "$B_URL" "$B_KEY" "$(ac_arg test-login)" "$(cc_arg trace-v1)" "$B_URL"
hit "B(action+cdata)"   "$B_URL" "$B_KEY" "$(ac_arg test-login)" "$(cc_arg trace-v1)" "$B_URL"
hit "B(不带 action/cd)" "$B_URL" "$B_KEY" ""  ""            "$B_URL"

echo "===== 桩路径 + 默认点击参数（30ms x 240）====="
start default || exit 1
hit "A"                 "$A_URL" "$A_KEY" ""  ""            "$A_URL"

echo "--- passive 日志里的点击次数（应为 0）---"
grep -c mouseMoved /root/stub-passive.log 2>/dev/null
echo "--- default 日志里的点击次数 ---"
grep -c mouseMoved /root/stub-default.log 2>/dev/null
stop
