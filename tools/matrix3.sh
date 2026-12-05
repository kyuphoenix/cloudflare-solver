#!/bin/bash
# 只跑 headed 的打桩格，补上 /verify，回答「action/cData 影响签发还是影响校验」
set -u
SP=/mnt/d/cloudflare-solver/tools/stub-probe.js
CHROME=/opt/chromium-bin/chrome-linux64/chrome
N="${N:-3}"
export ITER="${ITER:-6}"
export CHROME_BIN="$CHROME"
A_URL="https://ts-test-a.850183221.workers.dev/"
B_URL="https://ts-test-b.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"

[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 2

run() { # $1=label $2=url $3=key $4=action $5=cdata
  env DISPLAY=:0 HEADLESS=0 PROFILE_DIR=/tmp/m3-$1-$RANDOM \
    node "$SP" "$2" "$3" "$4" "$5" 2>&1 | grep -E '^\[RESULT\]' | sed "s/^/$1\t/"
  rm -rf /tmp/m3-$1-* 2>/dev/null; sleep 2
}

for r in $(seq 1 "$N"); do
  echo "───── round $r/$N ─────"
  run "stubA-headed"        "$A_URL" "$A_KEY" ""           ""
  run "stubB_actcd" "$B_URL" "$B_KEY" "test-login" "trace-v1"
  run "stubB_noact" "$B_URL" "$B_KEY" ""           ""
done
