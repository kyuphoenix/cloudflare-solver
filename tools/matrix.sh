#!/bin/bash
# 桩模式矩阵：sitekey × headless/headed。URL 固定为 cuttty 落地页，
# 使 sitekey 成为唯一变量。
T=/mnt/d/cloudflare-solver/tools/stub-probe.js
URL="https://cuttty.com/lFSRAlC"

# CF 官方 dummy key：服务端行为固定，用来剥离「渲染能力」与「风控打分」
KEYS=(
  "1x00000000000000000000AA|dummy:always-pass"
  "2x00000000000000000000AB|dummy:always-block"
  "3x00000000000000000000FF|dummy:force-interactive"
  "0x4AAAAAAABnHbN4cNchLhd_|REAL:cuttty"
)

for row in "${KEYS[@]}"; do
  K="${row%%|*}"; L="${row##*|}"
  for mode in 1 0; do
    export PROFILE_DIR="/tmp/sp-$-$RANDOM-$mode"
    out=$(env DISPLAY=:0 HEADLESS="$mode" node "$T" "$URL" "$K" "" "" 2>&1)
    res=$(echo "$out" | grep -E "^\[RESULT\]" | head -1)
    rm -rf "$PROFILE_DIR" 2>/dev/null
    if [ -z "$res" ]; then res="[RESULT] 无输出"; fi
    m=$([ "$mode" = "1" ] && echo headless || echo headed  )
    printf "%-22s %-9s %s\n" "$L" "$m" "$res"
  done
done
