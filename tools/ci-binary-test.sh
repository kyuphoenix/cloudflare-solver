#!/bin/bash
# 把 CI 镜像里的二进制抠出来，在 WSL 原生 + Xvfb 上跑，判定「CI 二进制 vs 容器环境」
set -u
if [ ! -x /opt/ci-bin/turnstile-solver ]; then
  docker rm -f cibin >/dev/null 2>&1
  docker create --name cibin ghcr.io/kyuphoenix/cloudflare-solver:sha-11ec1b0 >/dev/null
  rm -rf /opt/ci-bin; mkdir -p /opt/ci-bin
  docker cp cibin:/app/turnstile-solver /opt/ci-bin/turnstile-solver >/dev/null
  docker cp cibin:/app/src/devices.json /opt/ci-bin/devices.json >/dev/null
  docker rm -f cibin >/dev/null 2>&1
fi
mkdir -p /opt/ci-bin/src && cp -n /opt/ci-bin/devices.json /opt/ci-bin/src/ 2>/dev/null
ls -l /opt/ci-bin/turnstile-solver | awk '{print "binary:", $5, "bytes", $6, $7, $8}'
file /opt/ci-bin/turnstile-solver | cut -c1-90

command -v Xvfb >/dev/null || { apt-get update -qq >/dev/null 2>&1; apt-get install -y -qq --no-install-recommends xvfb >/dev/null 2>&1; }
pkill -9 -f 'ci-bin/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; pkill -9 Xvfb 2>/dev/null; sleep 2
Xvfb :99 -screen 0 1920x1080x24 > /tmp/xvfb.log 2>&1 &
sleep 2
PORT=496
cd /opt/ci-bin || exit 1
setsid env DISPLAY=:99 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=t DEBUG=1 \
  CHROME_BIN=/opt/cft158/chrome ./turnstile-solver > /root/ci-bin.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
echo "health: $(curl -s -m 5 http://127.0.0.1:$PORT/health)"
run() { local S E R
  S=$(date +%s%3N)
  R=$(curl -s -m 150 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
      -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}"); E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-10s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-10s FAIL %7sms %s\n" "$1" "$((E-S))" "$(echo "$R" | head -c 60)"; fi }
for i in 1 2; do run "glados#$i" "https://glados.one/console/checkin" "0x4AAAAAAFF5pkT0bg7fX7nw"; done
for i in 1 2; do run "cuttly#$i" "https://cuttty.com/lFSRAlC" "0x4AAAAAAABnHbN4cNchLhd_"; done
pkill -9 -f 'ci-bin/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; pkill -9 Xvfb 2>/dev/null
