#!/bin/bash
# 通用批量测试: URL / SITEKEY / PORT / N
PORT="${PORT:-461}"
N="${N:-3}"
URL="${URL:-https://bypass.city}"
SITEKEY="${SITEKEY:-0x4AAAAAAAGzw6rXeQWJ_y2P}"
OK=0
for i in $(seq 1 "$N"); do
  S=$(date +%s%3N)
  R=$(curl -s -m 150 -X POST "http://127.0.0.1:$PORT/turnstile" \
      -H "content-type: application/json" -H "x-api-key: t" \
      -d "{\"url\":\"$URL\",\"sitekey\":\"$SITEKEY\"}")
  E=$(date +%s%3N); MS=$((E - S))
  if echo "$R" | grep -q '"token"'; then
    OK=$((OK + 1)); echo "run$i  PASS  ${MS}ms  len=$(echo "$R" | wc -c)"
  else
    echo "run$i  FAIL  ${MS}ms  $(echo "$R" | head -c 160)"
  fi
done
echo "----- $OK/$N 通过  ($URL) -----"
