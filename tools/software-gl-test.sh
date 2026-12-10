#!/bin/bash
# 假设：容器失败是因为 Xvfb 没有 GPU，Chrome 走 SwiftShader，WebGL 指纹暴露。
# 在 WSL 原生里强制软件渲染复现（LIBGL_ALWAYS_SOFTWARE=1）
set -u
G_URL="https://glados.one/console/checkin"; G_KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
C_URL="https://cuttty.com/lFSRAlC";         C_KEY="0x4AAAAAAABnHbN4cNchLhd_"
PORT=488
st() { pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3; }
run() { # $1=label 其余=额外 env
  local label="$1"; shift
  st; cd /opt/cloudflare-solver || exit 1
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=t \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "$@" \
    ./target/release/turnstile-solver > "/root/gl-$label.log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' && break; done
  echo "--- $label ---"
  for t in "glados:$G_URL:$G_KEY" "cuttly:$C_URL:$C_KEY"; do
    L="${t%%:*}"; rest="${t#*:}"; U="${rest%:*}"; K="${rest##*:}"
    S=$(date +%s%3N)
    R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
        -d "{\"url\":\"$U\",\"sitekey\":\"$K\"}"); E=$(date +%s%3N)
    if echo "$R" | grep -q '"token"'; then printf "  %-8s PASS %7sms\n" "$L" "$((E-S))"
    else printf "  %-8s FAIL %7sms\n" "$L" "$((E-S))"; fi
  done
}
run hardware
run software LIBGL_ALWAYS_SOFTWARE=1
st
