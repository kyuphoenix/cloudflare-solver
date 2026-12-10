#!/bin/bash
set -u
PORT=504
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=sk-test123 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/api-clr.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
B="http://127.0.0.1:$PORT"; A="Authorization: Bearer sk-test123"

echo "=== /cf_clearance 提交（iuam 模式，需整页 CF 的站点）==="
R=$(curl -s -m 10 "$B/cf_clearance?url=https://ts-test-a.850183221.workers.dev/&timeout=60" -H "$A")
echo "$R"
TID=$(echo "$R" | grep -o '"taskId":"[^"]*"' | sed 's/"taskId":"//;s/"//')
for i in $(seq 1 60); do
  sleep 1
  RES=$(curl -s -m 5 "$B/result?id=$TID" -H "$A")
  ST=$(echo "$RES" | grep -o '"status":"[^"]*"' | sed 's/"status":"//;s/"//')
  if [ "$ST" != "processing" ]; then echo "final: $RES"; break; fi
done

echo "=== timeout 参数越界（200 应被 clamp，仅日志，不报错）==="
curl -s -m 10 "$B/turnstile?url=https://ts-test-a.850183221.workers.dev/&sitekey=0x4AAAAAAGg8trPhRqBSgTLj&timeout=999" -H "$A"; echo

echo "=== 未知路径 404 ==="
curl -s -m 5 "$B/nonexistent" -H "$A"; echo

pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
