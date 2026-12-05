#!/bin/bash
# 单变量 bisect：哪些启动旗标会让 Linux 上的 Turnstile 点击失败
CHROME=/opt/chromium-bin/chrome-linux64/chrome
URL="https://cuttty.com/lFSRAlC"
EXT=/opt/rc/turnstilePatch
cd /opt/rc

run() {
  local label="$1"; shift
  local flags="$*"
  echo "======== $label ========"
  EXTRA_FLAGS="$flags" PATCH=0 DISPLAY=:0 timeout 180 \
    node --experimental-websocket real-click-test.js "$CHROME" "$URL" "$EXT" 2>&1 \
    | grep -E '^\[mode\]|^\[click|^\{' | tail -7
  pkill -9 -x chrome 2>/dev/null
  sleep 2
}

SOLVER_FEATURES="Translate,BackForwardCache,AcceptCHFrame,MediaRouter,OptimizationHints,RenderDocument,PartitionAllocSchedulerLoopQuarantineTaskControlledPurge,ProcessPerSiteUpToMainFrameThreshold,IsolateSandboxedIframes,IsolateOrigins,site-per-process"

case "$1" in
  A) run "A 基线：无额外旗标" "" ;;
  B) run "B solver 完整 --disable-features" "--disable-features=$SOLVER_FEATURES" ;;
  C) run "C 仅站点隔离三项" "--disable-features=IsolateSandboxedIframes,IsolateOrigins,site-per-process" ;;
  D) run "D 仅 RenderDocument" "--disable-features=RenderDocument" ;;
  E) run "E solver 全部非 disable-features 旗标" \
       "--disable-background-networking --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-breakpad --disable-client-side-phishing-detection --disable-component-extensions-with-background-pages --disable-crash-reporter --disable-default-apps --disable-hang-monitor --disable-infobars --disable-ipc-flooding-protection --disable-popup-blocking --disable-prompt-on-repost --disable-renderer-backgrounding --disable-renderer-accessibility --disable-search-engine-choice-screen --disable-sync --force-color-profile=srgb --metrics-recording-only --no-pings --disable-domain-reliability --password-store=basic --use-mock-keychain --disable-blink-features=AutomationControlled --ignore-certificate-errors --hide-scrollbars --disable-notifications --no-zygote --disable-extensions" ;;
esac
