#!/bin/bash
T=/mnt/d/cloudflare-solver/tools/stub-probe.js
A=/mnt/d/cloudflare-solver/tools/ts-action-probe.js
C=/opt/chromium-bin/chrome-linux64/chrome
URL="https://cuttty.com/lFSRAlC"
KEY="0x4AAAAAAABnHbN4cNchLhd_"

echo "########## 桩模式 REAL headed × 3 ##########"
for i in 1 2 3; do
  export PROFILE_DIR="/tmp/sp-re-$i-$$"
  out=$(env DISPLAY=:0 HEADLESS=0 node "$T" "$URL" "$KEY" "" "" 2>&1)
  echo "run$i $(echo "$out" | grep -E '^\[RESULT\]' | head -1)"
  rm -rf "$PROFILE_DIR" 2>/dev/null
done

echo "########## 真实页面（headed，极简旗标，不点击）##########"
env DISPLAY=:0 node "$A" "$C" "$URL" 2>&1 | grep -E "data-captcha|iframes|\"api\"" | head -8
