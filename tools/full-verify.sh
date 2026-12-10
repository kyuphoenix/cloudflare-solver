#!/bin/bash
set -u
PORT=507
st(){ pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
start(){ # $1=额外env字符串
  st; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=k DEBUG=1 $1 \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome ./target/release/turnstile-solver > /root/fv.log 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
}
solve(){ # $1=label $2=url $3=sitekey $4=额外query
  local S E R TID RES ST extra="${4:-}"
  S=$(date +%s%3N)
  R=$(curl -s -m 15 "http://127.0.0.1:$PORT/turnstile?url=$2&sitekey=$3$extra" -H "x-api-key: k")
  TID=$(echo "$R"|grep -o '"taskId":"[^"]*"'|sed 's/"taskId":"//;s/"//')
  for j in $(seq 1 120); do sleep 1; RES=$(curl -s -m 5 "http://127.0.0.1:$PORT/result?id=$TID" -H "x-api-key: k"); ST=$(echo "$RES"|grep -o '"status":"[^"]*"'|sed 's/"status":"//;s/"//'); [ "$ST" != "processing" ] && break; done
  E=$(date +%s%3N)
  if echo "$RES"|grep -q '"token"'; then printf "  %-24s PASS %6sms\n" "$1" "$((E-S))"; else printf "  %-24s FAIL %6sms %s\n" "$1" "$((E-S))" "$(echo "$RES"|grep -o '"errorCode":"[^"]*"')"; fi
}
A_URL="https://ts-test-a.850183221.workers.dev/"; A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
C_URL="https://cuttty.com/lFSRAlC"; C_KEY="0x4AAAAAAABnHbN4cNchLhd_"

echo "=== 1) 默认配置：基本求解（默认 timeOut，无代理）==="
start "timeOut=29000"
solve "靶站A 直连" "$A_URL" "$A_KEY"
solve "cuttly 直连" "$C_URL" "$C_KEY"
solve "靶站A timeout=45" "$A_URL" "$A_KEY" "&timeout=45"
echo "  timeout日志: $(grep '\[Solve\] timeout' /root/fv.log | tr '\n' ' ')"
echo "  代理日志: $(grep -c '使用环境变量默认代理' /root/fv.log) 默认 / $(grep -c '使用客户端传入的代理' /root/fv.log) 客户端"

echo "=== 2) DEFAULT_PROXY=无效代理：验证默认代理被采用（失败即证明走代理）==="
start "timeOut=29000 DEFAULT_PROXY=http://127.0.0.1:9"
grep -E "默认代理已启用" /root/fv.log
solve "靶站A 不传proxy" "$A_URL" "$A_KEY"
echo "  日志: $(grep -c '使用环境变量默认代理' /root/fv.log) 次默认代理"
solve "靶站A 传自己proxy" "$A_URL" "$A_KEY" "&proxy=http://127.0.0.1:8"
echo "  日志: $(grep -c '使用客户端传入的代理' /root/fv.log) 次客户端代理"
st
