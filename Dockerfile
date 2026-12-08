# Multi-arch image: amd64 (default), arm64 (Raspberry Pi 4/5, Apple Silicon, Ampere, NAS)
# and armv7 where Debian still ships chromium.
#
# Build for the local arch:        docker build -t turnstile-solver .
# Build an arm64 image from x86:   docker buildx build --platform linux/arm64 -t turnstile-solver .
#
# The image used to hardcode the x64 "chrome-linux64" Chrome-for-Testing download,
# which produced an amd64 browser inside an arm64 container ("Exec format error"
# when Chrome was launched). The arch is now resolved from $TARGETARCH.

FROM debian:bookworm-slim AS build

ARG TARGETARCH
ARG RUST_VERSION=1.88.0

RUN apt-get update && apt-get install -y --no-install-recommends \
    curl ca-certificates build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain "${RUST_VERSION}" --profile minimal
ENV PATH="/root/.cargo/bin:${PATH}"
# make sure the toolchain really builds for the target arch: the base image, the
# rustup toolchain and (later) the browser must all agree on it
RUN echo "builder arch: $(dpkg --print-architecture), target arch: ${TARGETARCH:-same}" \
    && rustc -vV

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim

ARG TARGETARCH

# 系统依赖：装完立刻在同一层里做「精简」。
#
# 为什么必须在同一个 RUN 里：分层文件系统下，后一层删掉的文件仍然留在前一层，
# 镜像体积一点都不会小。所以删除动作必须和 apt install 合并。
#
# 删掉的都是实测「跑完一次 Turnstile + IUAM 双求解后，从未被任何进程映射过」的东西
# （用 /proc/<pid>/maps 反查 dpkg -S，详见提交信息）。实测 amd64：rootfs 825 MB → 525 MB。
RUN apt-get update && apt-get install -y --no-install-recommends \
    curl unzip ca-certificates fonts-liberation \
    libnss3 libnspr4 libdbus-1-3 libatk1.0-0 libatk-bridge2.0-0 libatspi2.0-0 libcups2 libdrm2 \
    libxcomposite1 libxdamage1 libxfixes3 libxrandr2 libgbm1 libpango-1.0-0 \
    libcairo2 libasound2 libxshmfence1 libx11-xcb1 libxkbcommon0 \
    xvfb libx11-6 libxext6 libxrender1 libxtst6 libxi6 libxss1 libxcursor1 libxinerama1 \
    libgl1 libegl1 libglx-mesa0 libgl1-mesa-dri \
    && if [ "${TARGETARCH:-$(dpkg --print-architecture)}" != "arm" ]; then \
         # Mesa(llvmpipe) + libLLVM：约 137 MB。删掉后 Chrome 退回自带的 \
         # libvk_swiftshader.so 做软件 GL —— 实测打码通过率不受影响。\
         # 注意：不能顺带删 xvfb/libgl1/libglx0/libdrm/libgbm，Xvfb 和 Chrome 都要它们。\
         rm -f /usr/lib/*/libLLVM-*.so* /usr/lib/*/dri/*.so /usr/lib/*/libGLX_mesa.so.*; \
         # 系统 ICU（约 35 MB）：Chrome 用自带的 icudtl.dat，不碰系统的。\
         rm -f /usr/lib/*/libicudata.so.* /usr/lib/*/libicui18n.so.* /usr/lib/*/libicuuc.so.*; \
         # libz3（约 23 MB）+ apt/db/xml2/sepol/ext2fs：运行时从不加载。\
         rm -f /usr/lib/*/libz3.so.* /usr/lib/*/libapt-pkg.so.* /usr/lib/*/libapt-private.so.* \
               /usr/lib/*/libdb-5.3.so /usr/lib/*/libxml2.so.* /usr/lib/*/libsepol.so.* /usr/lib/*/libext2fs.so.*; \
         # perl / Xaw / Xt / brotlienc / zoneinfo / doc：入口脚本、curl、Chrome 都不用。\
         rm -rf /usr/share/perl /usr/share/perl5 /usr/lib/*/perl-base /usr/lib/*/perl /usr/lib/*/perl5 \
                /usr/bin/perl* /usr/share/bash-completion /usr/share/common-licenses /usr/share/libthai \
                /usr/share/zoneinfo /usr/share/doc /usr/share/man; \
         rm -f /usr/lib/*/libbrotlienc.so.* /usr/lib/*/libXaw7.so.* /usr/lib/*/libXt.so.* \
               /usr/bin/openssl /usr/bin/localedef /usr/bin/lsblk /usr/bin/c_rehash; \
         rm -rf /var/lib/apt /var/cache/apt /var/log/*; \
         # 必须保留：/usr/share/X11/xkb（删了 Xvfb 直接 Fatal）、/usr/share/fonts、\
         # libnss3/libnspr4、libgl1/libglx0、libdrm/libgbm、chrome_crashpad_handler（删了 Chrome 起不来）。\
       fi \
    && rm -rf /var/lib/apt/lists/*

# 有头（headed）模式所需：xvfb 提供虚拟 X server，其余是 Chrome 的 X/GL 依赖。
# 实测 headless 拿不到 Turnstile token（0/15 vs headed 15/15），所以容器默认走有头，
# 由 entrypoint 自动起 Xvfb。

WORKDIR /app

# Chrome for Testing only publishes chrome-linux64 (x64) and chrome-linux-arm64.
# Anything else (e.g. armv7) falls back to the distro chromium package.
#
# The ELF header is checked against the target arch at build time (no emulation
# needed), so an x64 browser can never end up in an arm64 image again. Running
# 'chrome --version' after that is only a soft sanity check: under qemu/cross
# builds it can legitimately fail, so it warns instead of breaking the build.
RUN set -eux; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "$arch" in \
      amd64) cft_platform=linux64 ;; \
      arm64) cft_platform=linux-arm64 ;; \
      *)     cft_platform="" ;; \
    esac; \
    if [ -n "$cft_platform" ]; then \
      url="$(curl -fsSL --retry 5 --retry-all-errors --retry-delay 3 --connect-timeout 30 \
        https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json \
        | grep -o "https://storage\.googleapis\.com/chrome-for-testing-public/[^\"]*/${cft_platform}/chrome-${cft_platform}\.zip" \
        | head -n1 || true)"; \
      echo "==> Chrome for Testing (${arch}): ${url:-no build published}"; \
      if [ -n "$url" ]; then \
        # 大文件下载在 WSL2 / 容器 bridge 下容易被打断（curl exit 56）。
        # 下不下来就降级到 Debian chromium，不要让整个构建直接断。
        if curl -fL --retry 5 --retry-all-errors --retry-delay 3 --connect-timeout 30 \
             -o /tmp/chrome.zip "$url" \
           && mkdir -p /tmp/chrome-dl \
           && unzip -q /tmp/chrome.zip -d /tmp/chrome-dl; then \
          rm -f /tmp/chrome.zip; \
          bin="$(find /tmp/chrome-dl -maxdepth 2 -type f -name chrome | head -n1)"; \
          if [ -n "$bin" ]; then mv "$(dirname "$bin")" /opt/chrome; fi; \
          rm -rf /tmp/chrome-dl; \
        else \
          echo "warning: Chrome for Testing 下载失败，改用 Debian chromium" >&2; \
          rm -f /tmp/chrome.zip; \
          rm -rf /tmp/chrome-dl; \
        fi; \
      fi; \
    fi; \
    if [ ! -x /opt/chrome/chrome ]; then \
      echo "==> No Chrome for Testing build for '${arch}', falling back to Debian chromium"; \
      apt-get update; \
      apt-get install -y --no-install-recommends chromium; \
      rm -rf /var/lib/apt/lists/*; \
      mkdir -p /opt/chrome; \
      real="$(readlink -f "$(command -v chromium || command -v chromium-browser)")"; \
      ln -sfn "$real" /opt/chrome/chrome; \
    fi; \
    ln -sfn /opt/chrome/chrome /usr/local/bin/chrome; \
    # Chrome 自带的多余资源（约 72 MB）：语言包只留 en-US/en-GB，\
    # 删掉 WidevineCdm（DRM，用不到）和 2x 资源包。\
    # 不能删 chrome_crashpad_handler：删了 Chrome 直接起不来（实测）。\
    if [ -d /opt/chrome/locales ]; then \
      find /opt/chrome/locales -type f ! -name 'en-US.pak' ! -name 'en-GB.pak' -delete; \
    fi; \
    rm -rf /opt/chrome/WidevineCdm /opt/chrome/chrome_200_percent.pak; \
    magic="$(od -An -t x1 -N 4 /opt/chrome/chrome | tr -d ' \n')"; \
    test "$magic" = "7f454c46"; \
    machine="$(od -An -t u2 -j 18 -N 2 /opt/chrome/chrome | tr -d ' \n')"; \
    case "$arch" in \
      amd64) expect=62 ;; \
      arm64) expect=183 ;; \
      arm)   expect=40 ;; \
      *)     expect="" ;; \
    esac; \
    if [ -n "$expect" ] && [ "$machine" != "$expect" ]; then \
      echo "Chrome at /opt/chrome/chrome is ELF machine $machine, image targets '$arch' ($expect)" >&2; \
      exit 1; \
    fi; \
    /usr/local/bin/chrome --version || \
      echo "warning: '$arch' chrome did not report a version (ELF arch check passed)" >&2

COPY --from=build /src/target/release/turnstile-solver /app/turnstile-solver
COPY --from=build /src/src/devices.json /app/src/devices.json
COPY docker/entrypoint.sh /app/entrypoint.sh
RUN chmod +x /app/entrypoint.sh

# WARP 出口需要 sing-box：它把 WireGuard 协议转换成本地 HTTP/SOCKS5 代理（用户态 gVisor
# 网络栈），所以容器**不需要 TUN 网卡、也不需要 NET_ADMIN**。
# 只有 WARP=1 时才会被拉起；不启用就只是一个静静躺在镜像里的二进制。
# 升版本改 SING_BOX_VERSION 即可。体积：sing-box 二进制约 73 MB（arm64 实测），
# 整镜像 sizeof 约 +100 MB —— 相比 Chrome（410 MB + 281 MB 依赖）完全不是大头。
ARG SING_BOX_VERSION=1.14.8
RUN set -eux; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "$arch" in \
      amd64) sbarch=amd64 ;; \
      arm64) sbarch=arm64 ;; \
      arm)   sbarch=armv7 ;; \
      *)     sbarch=amd64 ;; \
    esac; \
    name="sing-box-${SING_BOX_VERSION}-linux-${sbarch}"; \
    url="https://github.com/SagerNet/sing-box/releases/download/v${SING_BOX_VERSION}/${name}.tar.gz"; \
    curl -fsSL --retry 3 --retry-all-errors -o /tmp/sb.tgz "$url"; \
    tar -xzf /tmp/sb.tgz -C /tmp; \
    install -m 0755 "/tmp/${name}/sing-box" /app/sing-box; \
    rm -rf /tmp/sb.tgz "/tmp/${name}"; \
    /app/sing-box version | head -1

# 可选运行时旋钮：-e API_KEY=<key> 给 solve 接口加鉴权，
#                 -e BROWSERS/-e TABS 定池子大小，-e DEBUG=1 出调试日志
#
# 默认有头（headed）：headless 拿不到 Turnstile token（实测 0/15 vs 15/15）。
# 容器里没有显示器，entrypoint 会自动起 Xvfb；确实要无头就显式 -e HEADLESS=1。
ENV CHROME_BIN=/opt/chrome/chrome
ENV XVFB_SCREEN=1920x1080x24
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=45s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT:-3000}/health" || exit 1

ENTRYPOINT ["/app/entrypoint.sh"]
