#!/bin/bash
# 探针 + HTTPS 代理 打 cuttly（判断是 cuttly 本身还是 solver 流程）
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
echo "=== 探针 + 代理 @ cuttly 真 key ==="
for i in 1 2 3; do
  export PROFILE_DIR=/tmp/ppr-$i-$$-$RANDOM
  env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE=0 PROXY="$PROXY" \
    node "$P" "https://cuttty.com/lFSRAlC" "0x4AAAAAAABnHbN4cNchLhd_" "" "" 2>&1 | grep -E "^\[RESULT\]|^\[probe\] proxy"
  rm -rf "$PROFILE_DIR"; sleep 2
done
echo "=== 对照：探针 + 代理 @ 靶站 A（应当能过）==="
export PROFILE_DIR=/tmp/ppr-ok-$$-$RANDOM
env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE=0 PROXY="$PROXY" \
  node "$P" "https://ts-test-a.850183221.workers.dev/" "0x4AAAAAAGg8trPhRqBSgTLj" "" "" 2>&1 | grep -E "^\[RESULT\]"
rm -rf "$PROFILE_DIR"
