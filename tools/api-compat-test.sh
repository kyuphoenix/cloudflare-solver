#!/bin/bash
# 文档兼容层实测：GET/POST、三种认证、taskId/result、errorId 格式
set -u
PORT=503
pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null; sleep 3
cd /opt/cloudflare-solver || exit 1
setsid env DISPLAY=:0 PORT=$PORT MAX_BROWSERS=1 TABS=2 HEADLESS=0 API_KEY=sk-test123 \
  CHROME_BIN=/opt/chromium-bin/chrome-linux64/chrome \
  ./target/release/turnstile-solver > /root/api-test.log 2>&1 < /dev/null &
for i in $(seq 1 30); do sleep 1; curl -s -m 2 "http://127.0.0.1:$PORT/health" | grep -q ok && break; done
B="http://127.0.0.1:$PORT"
A="Authorization: Bearer sk-test123"

echo "=== 1. 认证通过（Bearer，/result 缺 id 应返回 ERROR_WRONG_CAPTCHA_ID）==="
curl -s -m 5 "$B/result?id=x" -H "$A"; echo

echo "=== 2. 认证失败（错 key）==="
curl -s -m 5 "$B/result?id=x" -H "X-API-Key: wrong"; echo

echo "=== 3. api_key 查询参数认证 ==="
curl -s -m 5 "$B/result?id=x&api_key=sk-test123"; echo

echo "=== 4. GET /turnstile 提交（应立刻返回 taskId）==="
R=$(curl -s -m 10 "$B/turnstile?url=https://ts-test-a.850183221.workers.dev/&sitekey=0x4AAAAAAGg8trPhRqBSgTLj" -H "$A")
echo "$R"
TID=$(echo "$R" | grep -o '"taskId":"[^"]*"' | sed 's/"taskId":"//;s/"//')
echo "taskId=$TID"

echo "=== 5. 轮询 /result ==="
for i in $(seq 1 40); do
  sleep 1
  RES=$(curl -s -m 5 "$B/result?id=$TID" -H "$A")
  ST=$(echo "$RES" | grep -o '"status":"[^"]*"' | sed 's/"status":"//;s/"//')
  if [ "$ST" != "processing" ]; then echo "final: $RES"; break; fi
  [ $((i % 5)) -eq 0 ] && echo "  ...processing (${i}s)"
done

echo "=== 6. 不存在的 taskId ==="
curl -s -m 5 "$B/result?id=deadbeef" -H "$A"; echo

echo "=== 7. 缺 url（应 ERROR_WRONG_PAGEURL）==="
curl -s -m 5 "$B/turnstile?sitekey=0x4AAAAAAGg8trPhRqBSgTLj" -H "$A"; echo

echo "=== 8. POST /turnstile JSON ==="
R2=$(curl -s -m 10 -X POST "$B/turnstile" -H "$A" -H "content-type: application/json" \
  -d '{"url":"https://ts-test-a.850183221.workers.dev/","sitekey":"0x4AAAAAAGg8trPhRqBSgTLj"}')
echo "$R2"
TID2=$(echo "$R2" | grep -o '"taskId":"[^"]*"' | sed 's/"taskId":"//;s/"//')
for i in $(seq 1 40); do
  sleep 1
  RES=$(curl -s -m 5 "$B/result?id=$TID2" -H "$A")
  ST=$(echo "$RES" | grep -o '"status":"[^"]*"' | sed 's/"status":"//;s/"//')
  if [ "$ST" != "processing" ]; then echo "final: $RES"; break; fi
done

pkill -9 -f 'release/turnstile-solve[r]' 2>/dev/null; pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
