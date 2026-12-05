#!/bin/bash
# 用 solver 的真实完整旗标跑一次「纯等」探针，判断旗标组合是否是元凶
CHROME=/opt/chromium-bin/chrome-linux64/chrome
URL="https://cuttty.com/lFSRAlC"
cd /opt/rc || exit 1

FULL="--allow-pre-commit-input --disable-backgrounding-occluded-windows --disable-background-networking --disable-background-timer-throttling --disable-blink-features=AutomationControlled --disable-breakpad --disable-client-side-phishing-detection --disable-component-extensions-with-background-pages --disable-crash-reporter --disable-default-apps --disable-domain-reliability --disable-extensions --disable-features=Translate,BackForwardCache,AcceptCHFrame,MediaRouter,OptimizationHints,RenderDocument,PartitionAllocSchedulerLoopQuarantineTaskControlledPurge,ProcessPerSiteUpToMainFrameThreshold,IsolateSandboxedIframes,IsolateOrigins,site-per-process --disable-hang-monitor --disable-infobars --disable-ipc-flooding-protection --disable-notifications --disable-popup-blocking --disable-prompt-on-repost --disable-renderer-accessibility --disable-renderer-backgrounding --disable-search-engine-choice-screen --disable-sync --enable-features=PdfOopif,NetworkService,NetworkServiceInProcess,WebRtcHideLocalIpsWithMdns --export-tagged-pdf --force-color-profile=srgb --force-webrtc-ip-handling-policy=disable_non_proxied_udp --generate-pdf-document-outline --ignore-certificate-errors --ignore-certificate-errors-spki-list --metrics-recording-only --no-pings --no-zygote --password-store=basic --use-mock-keychain --webrtc-ip-handling-policy=disable_non_proxied_udp"

run() {
  echo "======== $1 ========"
  EXTRA_FLAGS="$2" POLL_MS=400 DISPLAY=:0 timeout 100 \
    node --experimental-websocket noclick-probe.js "$CHROME" "$URL" 2>&1 \
    | grep -E "submit|>>>|state=(solved|interactive)" | head -4
  pkill -9 -f chrome-linux64 2>/dev/null
  sleep 2
}

run "solver 完整旗标（纯等）" "$FULL"
