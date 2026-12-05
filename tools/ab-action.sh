#!/bin/bash
# 桩模式单变量：只改 action / cData，看真 key 的 rch 是否返回
cd /tmp
T=/mnt/d/cloudflare-solver/tools/stub-probe.js
C=/opt/chromium-bin/chrome-linux64/chrome
run() {
  rm -rf /tmp/stub-probe-profile
  echo "=== action=[$1] cData=[$2] ==="
  node "$T" "https://cuttty.com/lFSRAlC" "0x4AAAAAAABnHbN4cNchLhd_" "$1" "$2" 2>&1 \
    | grep -E "\[probe\] (sitekey|TOKEN)|^\[\+(10|12.5)s\]|\[req\] Document https://challenges"
}
run "login" ""
run "tracev1" ""
run "login" "tracev1"
