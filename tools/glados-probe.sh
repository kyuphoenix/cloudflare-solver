#!/bin/bash
set -u
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
URL_="https://glados.one/console/checkin"
KEY="0x4AAAAAAFF5pkT0bg7fX7nw"
PROXY="https://06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 2
echo "===== 探针：直连 ×2 ====="
for i in 1 2; do
  export PROFILE_DIR=/tmp/gl-$i-$$-$RANDOM
  env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE=0 node "$P" "$URL_" "$KEY" "" "" 2>&1 | grep -E "^\[RESULT\]"
  rm -rf "$PROFILE_DIR"; sleep 2
done
echo "===== 探针：走代理 ×2 ====="
for i in 1 2; do
  export PROFILE_DIR=/tmp/glp-$i-$$-$RANDOM
  env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE=0 PROXY="$PROXY" node "$P" "$URL_" "$KEY" "" "" 2>&1 | grep -E "^\[RESULT\]"
  rm -rf "$PROFILE_DIR"; sleep 2
done
