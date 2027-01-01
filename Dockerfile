# Multi-arch image: amd64 (default), arm64 (Raspberry Pi 4/5, Apple Silicon, Ampere, NAS)
# and armv7 where Debian still ships chromium.
#
# Node.js + Patchright runtime. The browser is official Google Chrome (amd64/arm64,
# branded Google Chrome in navigator.userAgentData) or Debian chromium fallback
# on architectures without an official Chrome build.
#
# Build for the local arch:        docker build -t cloudflare-solver .
# Build an arm64 image from x86:   docker buildx build --platform linux/arm64 -t cloudflare-solver .

FROM node:22-bookworm-slim

ARG TARGETARCH

# System libraries for Chromium + Xvfb (HEADLESS=0 in the container) + WebGL.
# Keep Mesa/LLVM/ICU: Cloudflare's managed challenge verifies WebGL availability.
RUN apt-get update && apt-get install -y --no-install-recommends \
    curl unzip ca-certificates fonts-liberation \
    libnss3 libnspr4 libdbus-1-3 libatk1.0-0 libatk-bridge2.0-0 libatspi2.0-0 libcups2 libdrm2 \
    libxcomposite1 libxdamage1 libxfixes3 libxrandr2 libgbm1 libpango-1.0-0 \
    libcairo2 libasound2 libxshmfence1 libx11-xcb1 libxkbcommon0 \
    xvfb libx11-6 libxext6 libxrender1 libxtst6 libxi6 libxss1 libxcursor1 libxinerama1 \
    libgl1 libegl1 libglx-mesa0 libgl1-mesa-dri \
    libgtk-3-0 libvulkan1 libxcb1 libglib2.0-0 libcurl4 libudev1 xdg-utils \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Use the official branded Google Chrome packages for amd64/arm64 instead of
# Chrome for Testing / Chromium so navigator.userAgentData reports Google Chrome.
# Anything else (e.g. armv7) falls back to the distro chromium package.
RUN set -eux; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "$arch" in \
      amd64) chrome_url=https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb ;; \
      arm64) chrome_url=https://dl.google.com/linux/direct/google-chrome-stable_current_arm64.deb ;; \
      *)     chrome_url="" ;; \
    esac; \
    if [ -n "$chrome_url" ]; then \
      echo "==> Official Google Chrome (${arch}): ${chrome_url}"; \
      curl -fL --retry 5 --retry-all-errors --retry-delay 3 --connect-timeout 30 \
        -o /tmp/google-chrome.deb "$chrome_url"; \
      apt-get update; \
      apt-get install -y --no-install-recommends /tmp/google-chrome.deb; \
      rm -f /tmp/google-chrome.deb; \
      rm -rf /var/lib/apt/lists/*; \
    fi; \
    if [ ! -x /opt/google/chrome/chrome ]; then \
      echo "==> No official Google Chrome build for '${arch}', falling back to Debian chromium"; \
      apt-get update; \
      apt-get install -y --no-install-recommends chromium; \
      rm -rf /var/lib/apt/lists/*; \
      mkdir -p /opt/google/chrome; \
      real="$(readlink -f "$(command -v chromium || command -v chromium-browser)")"; \
      ln -sfn "$real" /opt/google/chrome/chrome; \
    fi; \
    mkdir -p /opt/chrome; \
    ln -sfn /opt/google/chrome/chrome /opt/chrome/chrome; \
    ln -sfn /opt/google/chrome/chrome /usr/local/bin/chrome; \
    if [ -d /opt/google/chrome/locales ]; then \
      find /opt/google/chrome/locales -type f ! -name 'en-US.pak' ! -name 'en-GB.pak' -delete; \
    fi; \
    magic="$(od -An -t x1 -N 4 /opt/google/chrome/chrome | tr -d ' \n')"; \
    test "$magic" = "7f454c46"; \
    /usr/local/bin/chrome --version || echo "warning: chrome --version failed (arch check passed)" >&2

# Node dependencies（只装生产依赖；Patchright 使用上面安装的 Chrome）
COPY package.json pnpm-lock.yaml ./
RUN npm install -g pnpm@10.34.11 \
    && pnpm install --prod --frozen-lockfile \
    && npm cache clean --force

COPY src ./src
COPY docker/entrypoint.sh /app/entrypoint.sh
RUN chmod +x /app/entrypoint.sh

# WARP 出口需要 usque（WARP 官方客户端的开源重实现，MASQUE/QUIC → 本地 HTTP 代理）。
# 不建 TUN、不需要 NET_ADMIN；只有 WARP=1 时才会拉起。
ARG USQUE_VERSION=4.2.1
RUN set -eux; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "$arch" in \
      amd64) usqarch=amd64 ;; \
      arm64) usqarch=arm64 ;; \
      arm)   usqarch=armv7 ;; \
      *)     usqarch=amd64 ;; \
    esac; \
    url="https://github.com/Diniboy1123/usque/releases/download/v${USQUE_VERSION}/usque_${USQUE_VERSION}_linux_${usqarch}.zip"; \
    curl -fsSL --retry 3 --retry-all-errors -o /tmp/usque.zip "$url"; \
    unzip -q /tmp/usque.zip -d /tmp/usque; \
    install -m 0755 /tmp/usque/usque /app/usque; \
    rm -rf /tmp/usque.zip /tmp/usque; \
    /app/usque --help >/dev/null

ENV CHROME_BIN=/opt/chrome/chrome
ENV HEADLESS=1
ENV XVFB_SCREEN=1920x1080x24
ENV NODE_ENV=production
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=45s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT:-3000}/health" || exit 1

ENTRYPOINT ["/app/entrypoint.sh"]
