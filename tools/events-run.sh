#!/bin/bash
P=/mnt/d/cloudflare-solver/tools/events-probe.js
C=/opt/chromium-bin/chrome-linux64/chrome
echo "===== site-a headed ====="
env DISPLAY=:0 HEADLESS=0 node "$P" "$C" "https://ts-test-a.850183221.workers.dev/" 2>&1 | head -6
echo "===== site-b headed ====="
env DISPLAY=:0 HEADLESS=0 node "$P" "$C" "https://ts-test-b.850183221.workers.dev/" 2>&1 | head -6
