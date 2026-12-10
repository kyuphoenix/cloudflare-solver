#!/bin/bash
# Windows 侧启动（git-bash）。real 模式 + 有头浏览器。
PORT="${PORT:-462}"
taskkill //F //IM turnstile-solver.exe >/dev/null 2>&1
sleep 2
cd /d/cloudflare-solver || exit 1
PORT="$PORT" MAX_BROWSERS=1 TABS=2 HEADLESS=0 DEBUG=1 API_KEY=t \
  TURNSTILE_PAGE_MODE=real TURNSTILE_REAL_MAX_CLICKS="${TURNSTILE_REAL_MAX_CLICKS:-8}" \
  ./target/release/turnstile-solver.exe > /tmp/ts-win-$PORT.log 2>&1 &
for i in $(seq 1 30); do
  sleep 1
  if curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"'; then
    echo "win solver up on $PORT"; exit 0
  fi
done
echo "启动失败"; tail -20 /tmp/ts-win-$PORT.log; exit 1
