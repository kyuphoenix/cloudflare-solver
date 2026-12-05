#!/bin/bash
cd /tmp
T=/mnt/d/cloudflare-solver/tools/stub-probe.js
run() {
  rm -rf /tmp/stub-probe-profile
  echo "=== HEADLESS=$1 ==="
  env DISPLAY=:0 HEADLESS="$1" node "$T" "https://cuttty.com/lFSRAlC" "0x4AAAAAAABnHbN4cNchLhd_" "" "" 2>&1 \
    | grep -E "\[probe\] (headed|TOKEN)|^\[\+(5|7.5|10)s\]|\[req\] Document https://challenges|\[fail\]" | head -8
}
run 1
run 0
