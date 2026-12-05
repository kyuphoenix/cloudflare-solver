#!/bin/bash
# 单变量：solver 的启动旗标会不会让 CF 从「自动过」升级成「要求交互」
CHROME=/opt/chromium-bin/chrome-linux64/chrome
URL="https://cuttty.com/lFSRAlC"
cd /opt/rc || exit 1

SOLVER_FLAGS="--disable-background-networking --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-breakpad --disable-client-side-phishing-detection --disable-component-extensions-with-background-pages --disable-crash-reporter --disable-default-apps --disable-hang-monitor --disable-infobars --disable-ipc-flooding-protection --disable-popup-blocking --disable-prompt-on-repost --disable-renderer-backgrounding --disable-renderer-accessibility --disable-search-engine-choice-screen --disable-sync --force-color-profile=srgb --metrics-recording-only --no-pings --disable-domain-reliability --password-store=basic --use-mock-keychain --disable-blink-features=AutomationControlled --ignore-certificate-errors --hide-scrollbars --disable-notifications --no-zygote --disable-extensions --disable-features=Translate,BackForwardCache,AcceptCHFrame,MediaRouter,OptimizationHints,RenderDocument,PartitionAllocSchedulerLoopQuarantineTaskControlledPurge,ProcessPerSiteUpToMainFrameThreshold,IsolateSandboxedIframes,IsolateOrigins,site-per-process --enable-features=PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns"

run() {
  local label="$1"; local flags="$2"
  echo "======== $label ========"
  EXTRA_FLAGS="$flags" POLL_MS=400 DISPLAY=:0 timeout 100 \
    node --experimental-websocket noclick-probe.js "$CHROME" "$URL" 2>&1 \
    | grep -E "submit|>>>|state=(solved|interactive)" | head -4
  pkill -9 -f chrome-linux64 2>/dev/null
  sleep 2
}

case "$1" in
  base)    run "基线（无旗标，纯等）" "" ;;
  solver)  run "solver 全套旗标（纯等）" "$SOLVER_FLAGS" ;;
  noRenderAccess) run "仅 --disable-renderer-accessibility" "--disable-renderer-accessibility" ;;
  noBlink) run "仅 --disable-blink-features=AutomationControlled" "--disable-blink-features=AutomationControlled" ;;
  features) run "仅 --disable-features 列表" "--disable-features=Translate,BackForwardCache,AcceptCHFrame,MediaRouter,OptimizationHints,RenderDocument,PartitionAllocSchedulerLoopQuarantineTaskControlledPurge,ProcessPerSiteUpToMainFrameThreshold,IsolateSandboxedIframes,IsolateOrigins,site-per-process" ;;
  groupB) run "仅其余 25 个旗标（含 --enable-features）" "--disable-background-networking --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-breakpad --disable-client-side-phishing-detection --disable-component-extensions-with-background-pages --disable-crash-reporter --disable-default-apps --disable-hang-monitor --disable-infobars --disable-ipc-flooding-protection --disable-popup-blocking --disable-prompt-on-repost --disable-renderer-backgrounding --disable-search-engine-choice-screen --disable-sync --force-color-profile=srgb --metrics-recording-only --no-pings --disable-domain-reliability --password-store=basic --use-mock-keychain --ignore-certificate-errors --hide-scrollbars --disable-notifications --no-zygote --disable-extensions --enable-features=PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns" ;;
  enableFeatures) run "仅 --enable-features" "--enable-features=PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns" ;;
  custom) run "custom" "$2" ;;
esac
