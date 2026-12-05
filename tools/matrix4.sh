#!/bin/bash
# 只跑关键格：site-B（服务端强校验 action/cData），打桩「不传」vs「传对」
set -u
SP=/mnt/d/cloudflare-solver/tools/stub-probe.js
export ITER="${ITER:-6}"
export CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome
B_URL="https://ts-test-b.850183221.workers.dev/"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
N="${N:-3}"
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 2
run() { # $1=label $2=action $3=cdata
  env DISPLAY=:0 HEADLESS=0 PROFILE_DIR=/tmp/m4-$1-$RANDOM \
    node "$SP" "$B_URL" "$B_KEY" "$2" "$3" 2>&1 | grep -E '^\[RESULT\]' | sed "s/^/$1\t/"
  rm -rf /tmp/m4-$1-* 2>/dev/null; sleep 2
}
for r in $(seq 1 "$N"); do
  echo "───── round $r/$N ─────"
  run "B_noact"   ""           ""
  run "B_actcd"   "test-login" "trace-v1"
done
