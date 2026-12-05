#!/bin/bash
C=/opt/chromium-bin/chrome-linux64/chrome
for s in ts-test-a ts-test-b; do
  echo "===== $s ====="
  env DISPLAY=:0 HEADLESS=0 node /mnt/d/cloudflare-solver/tools/state-probe.js \
    "$C" "https://$s.850183221.workers.dev/" /mnt/d/cloudflare-solver/tools/state-expr.js 2>&1 | head -6
done
