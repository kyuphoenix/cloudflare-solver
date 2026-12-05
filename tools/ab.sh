#!/bin/bash
# 桩模式 A/B：固定 sitekey，仅换 url（www / 无 www）
PORT=461
run() {
  PORT=$PORT TURNSTILE_AUTO_CLICK=1 TURNSTILE_CLICK_INTERVAL_MS=1500 \
    TURNSTILE_CLICK_MAX_ATTEMPTS=3 timeOut="${3:-25000}" \
    bash /mnt/d/cloudflare-solver/tools/stub-start.sh >/dev/null 2>&1
  R=$(curl -s -m 40 -X POST "http://127.0.0.1:$PORT/turnstile" \
      -H "content-type: application/json" -H "x-api-key: t" \
      -d "{\"url\":\"$1\",\"sitekey\":\"$2\"}")
  echo "url=$1"
  echo "   -> $(echo "$R" | head -c 200)"
  echo "   挂件点击(mouseMoved)=$(grep -c mouseMoved /root/ts-stub-$PORT.log)"
}
run "$1" "$2" "$3"
