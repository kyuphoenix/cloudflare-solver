#!/bin/bash
# 回答「改 UA 打桩到底有没有成功过」+ 验证新日志的如实输出
# 每个配置：读一行 profile 日志，然后三个目标各打一次
set -u
PORT=500
TARGETS=(
  "A|https://ts-test-a.850183221.workers.dev/|0x4AAAAAAGg8trPhRqBSgTLj"
  "glados|https://glados.one/console/checkin|0x4AAAAAAFF5pkT0bg7fX7nw"
  "cuttly|https://cuttty.com/lFSRAlC|0x4AAAAAAABnHbN4cNchLhd_"
)
st() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }

run_cfg() { # $1=标签 $2=NO_EMU 值（"__unset__" = 不设）
  local label="$1" val="$2" extra=()
  [ "$val" != "__unset__" ] && extra=("TURNSTILE_NO_EMU=$val")
  st; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "${extra[@]}" \
    ./target/release/turnstile-solver > "/root/ua-$label.log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
  echo "── $label (NO_EMU=${val}) ──"
  grep -m1 "Device profile:" "/root/ua-$label.log" | sed 's/^\[Cloudflare Solver\] /  /'
  local pass=0 total=0
  for t in "${TARGETS[@]}"; do
    local L="${t%%|*}"; local rest="${t#*|}"; local U="${rest%|*}"; local K="${rest##*|}"
    local S E R
    S=$(date +%s%3N)
    R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
        -d "{\"url\":\"$U\",\"sitekey\":\"$K\"}"); E=$(date +%s%3N)
    total=$((total+1))
    if echo "$R" | grep -q '"token"'; then pass=$((pass+1)); printf "  %-8s PASS %7sms\n" "$L" "$((E-S))"
    else printf "  %-8s FAIL %7sms\n" "$L" "$((E-S))"; fi
  done
  echo "  => $pass/$total"
}

run_cfg "默认(未设)"    "__unset__"
run_cfg "全开"          ""
run_cfg "只关fp"        "fp"
run_cfg "关fp+headers"  "fp,headers"
run_cfg "只开UA"        "fp,headers,metrics,touch,locale,tz,media"
st
