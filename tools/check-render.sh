#!/bin/bash
P=/mnt/d/cloudflare-solver/tools/ts-action-probe.js
C=/opt/chromium-bin/chrome-linux64/chrome
A="https://ts-test-a.850183221.workers.dev/"
B="https://ts-test-b.850183221.workers.dev/"
show() {
  echo "########## $1 ##########"
  env DISPLAY=:0 node "$P" "$C" "$2" 2>&1 \
    | grep -E "^\[hook\]|^\[submit\]|\"hooked\"" | head -3
  env DISPLAY=:0 node "$P" "$C" "$2" 2>&1 \
    | grep -E "\"sitekey\"|\"action\"|\"cData\"|iframes|data-captcha" | head -10
}
show "site-a (non-interactive)" "$A"
show "site-b (managed + action/cdata)" "$B"
