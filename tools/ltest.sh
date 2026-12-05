#!/bin/bash
# 在 WSL 里连续跑 N 次 cuttty，只统计通过/耗时
PORT="${PORT:-458}"
N="${N:-3}"
OK=0
for i in $(seq 1 "$N"); do
  S=$(date +%s%3N)
  R=$(curl -s -m 150 -X POST "http://127.0.0.1:$PORT/turnstile" \
      -H "content-type: application/json" -H "x-api-key: t" \
      -d '{"url":"https://cuttty.com/lFSRAlC","sitekey":"0x4AAAAAAABnHbN4cNchLhd_"}')
  E=$(date +%s%3N)
  MS=$((E - S))
  if echo "$R" | grep -q '"token"'; then
    OK=$((OK + 1))
    echo "run$i  PASS  ${MS}ms  len=$(echo "$R" | wc -c)"
  else
    echo "run$i  FAIL  ${MS}ms  $(echo "$R" | head -c 150)"
  fi
done
echo "----- $OK/$N 通过 -----"
