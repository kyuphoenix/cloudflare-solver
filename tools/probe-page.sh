#!/bin/bash
# 用 solver 自己生成的假页面跑独立探针（桌面视口、无指纹注入）
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
C=/opt/chromium-bin/chrome-linux64/chrome
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
[ -s /tmp/stub-page.html ] || { echo "缺少 /tmp/stub-page.html"; exit 1; }
export PROFILE_DIR=/tmp/pp-$$-$RANDOM
echo "=== solver 的假页面 + 桌面探针 ==="
env DISPLAY=:0 HEADLESS=0 ITER=6 PAGE_FILE=/tmp/stub-page.html MOBILE=0 \
  node "$P" "https://ts-test-a.850183221.workers.dev/" "0x4AAAAAAGg8trPhRqBSgTLj" "" "" 2>&1 | grep -E "^\[RESULT\]|^\[probe\]"
rm -rf "$PROFILE_DIR"
