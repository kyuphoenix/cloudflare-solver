#!/bin/bash
# cuttly 打桩：独立探针通过率（桌面视口 + 无指纹注入，等同 solver 的 NO_EMU=all）
set -u
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
URL="https://cuttty.com/lFSRAlC"
KEY="0x4AAAAAAABnHbN4cNchLhd_"
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 2
OK=0; N=4
for i in $(seq 1 $N); do
  export PROFILE_DIR=/tmp/cr-$i-$$-$RANDOM
  R=$(env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE=0 node "$P" "$URL" "$KEY" "" "" 2>&1 | grep -E "^\[RESULT\]")
  echo "run$i  $R"
  echo "$R" | grep -q "token=1" && OK=$((OK+1))
  rm -rf "$PROFILE_DIR"; sleep 2
done
echo "----- 探针 $OK/$N -----"
