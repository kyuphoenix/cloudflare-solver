#!/bin/bash
# 启动唯一一个 solver 实例：MAX_BROWSERS=1 = 只开 1 个 Chrome 进程（避免 1.9GB 内存被多个 Chromium 抢光），
# 该进程内仍可并发 TABS 个任务（TABS=2 → 同时 2 个）。
PORT="${PORT:-460}"
LOG=/root/ts-${PORT}.log
pkill -9 -f 'release/turnstile-solver' 2>/dev/null
pkill -9 -f 'chrome-linux64' 2>/dev/null
sleep 3

cd /opt/cloudflare-solver || exit 1
setsid env \
  DISPLAY=:0 \
  PORT="$PORT" \
  MAX_BROWSERS=1 \
  TABS=2 \
  HEADLESS=0 \
  TURNSTILE_PAGE_MODE=real \
  TURNSTILE_REAL_MAX_CLICKS="${TURNSTILE_REAL_MAX_CLICKS:-5}" \
  DEBUG=1 \
  API_KEY=t \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > "$LOG" 2>&1 < /dev/null &

for i in $(seq 1 30); do
  sleep 1
  if curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"'; then
    echo "solver up on $PORT"
    echo "  solver实例: $(pgrep -c -f 'release/turnstile-solver')   chrome进程: $(pgrep -c -f chrome)"
    free -m | sed -n 2p
    exit 0
  fi
done
echo "solver 启动失败"; tail -20 "$LOG"; exit 1
