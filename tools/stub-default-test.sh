#!/bin/bash
# 靶站地址、sitekey、测试代理是自己的部署信息，不写在仓库里：从环境变量读；有 tools/targets.env 就先加载（见 tools/README.md）
if [ -f "$(dirname "$0")/targets.env" ]; then . "$(dirname "$0")/targets.env"; fi
set -u
A_URL="${TS_URL_A:?未设置 TS_URL_A，见 tools/README.md}/"
A_KEY="${TS_KEY_A:?未设置 TS_KEY_A，见 tools/README.md}"
B_URL="${TS_URL_B:?未设置 TS_URL_B，见 tools/README.md}/"
B_KEY="${TS_KEY_B:?未设置 TS_KEY_B，见 tools/README.md}"
PORT=472
stop() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start() { local log="/root/sd-$1.log"; shift; stop; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=t \
    TURNSTILE_DEVICE_PROFILE=desktop TURNSTILE_MINIMAL_FLAGS=1 \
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
        | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);process.stdout.write("verify="+j.ok+" aM="+j.actionMatch+" cM="+j.cdataMatch)}catch(e){process.stdout.write("parse-err")}})')
  fi
  printf "%-24s %6sms tok=%-4s %s\n" "$1" "$((E-S))" "$([ -n "$T" ] && echo yes || echo no)" "$V"; }

echo "===== 桩模式默认值（fp,ua,headers off）====="
start stub TURNSTILE_AUTO_CLICK=0 || exit 1
hit "A" "$A_URL" "$A_KEY" "" "$A_URL"
hit "A" "$A_URL" "$A_KEY" "" "$A_URL"
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"
hit "B(+action+cdata)" "$B_URL" "$B_KEY" ',"action":"test-login","cdata":"trace-v1"' "$B_URL"

stop
