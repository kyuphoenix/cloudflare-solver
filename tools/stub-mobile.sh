#!/bin/bash
P=/mnt/d/cloudflare-solver/tools/stub-probe.js
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
C=/opt/chromium-bin/chrome-linux64/chrome
A="https://ts-test-a.850183221.workers.dev/"
K="0x4AAAAAAGg8trPhRqBSgTLj"
run() { # $1=label $2=mobile $3=flags
  rm -rf /tmp/sm-$$ ; export PROFILE_DIR=/tmp/sm-$$-$RANDOM
  if [ "$3" = "min" ]; then
    echo -n "[$1] "
  fi
  env DISPLAY=:0 HEADLESS=0 ITER=6 MOBILE="$2" node "$P" "$A" "$K" "" "" 2>&1 | grep -E "^\[RESULT\]"
  rm -rf "$PROFILE_DIR"
}
echo "=== 桌面视口 + 真实 sitekey（已知能过）==="
run desktop 0
echo "=== 移动模拟 + 真实 sitekey（solver 桩路径的配置）==="
run mobile 1
run mobile 1
