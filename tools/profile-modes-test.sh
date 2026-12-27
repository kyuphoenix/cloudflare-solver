#!/bin/bash
# 靶站地址、sitekey、测试代理是自己的部署信息，不写在仓库里：从环境变量读；有 tools/targets.env 就先加载（见 tools/README.md）
if [ -f "$(dirname "$0")/targets.env" ]; then . "$(dirname "$0")/targets.env"; fi
# 验证 TURNSTILE_DEVICE_PROFILE 档位：日志描述 vs 实际 UA / sec-ch-ua
set -u
PORT=498
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1

one() { # $1=标签  $2=TURNSTILE_DEVICE_PROFILE 值（空=不设）
  local label="$1" val="${2:-}" envval=()
  [ -n "$val" ] && envval=("TURNSTILE_DEVICE_PROFILE=$val")
  setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=1 HEADLESS=0 API_KEY=t DEBUG=1 \
    CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome "${envval[@]}" \
    ./target/release/turnstile-solver > "/root/pm-$label.log" 2>&1 < /dev/null &
  for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
  curl -s -m 60 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
    -d "{\"url\":\"${TS_URL_A:?未设置 TS_URL_A，见 tools/README.md}/\",\"sitekey\":\"${TS_KEY_A:?未设置 TS_KEY_A，见 tools/README.md}\"}" >/dev/null 2>&1
  printf "  %-22s " "[$label]"
  grep -m1 "Applied device profile" "/root/pm-$label.log" | sed 's/.*Applied device profile: //'
  pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 2
}

echo "档位               日志输出"
one "默认(不设)"      ""
one "desktop"         "desktop"
one "mobile"          "mobile"
one "random"          "random"
one "垃圾值(bogus)"   "bogus"
