#!/bin/bash
set -u
IMG="${IMG:-ghcr.io/kyuphoenix/cloudflare-solver:sha-11ec1b0}"
PORT=490
docker rm -f ghcr3 >/dev/null 2>&1
docker run -d --name ghcr3 --network host -e PORT=$PORT -e API_KEY=t -e HEADLESS=0 \
  -e MAX_BROWSERS=1 -e TABS=2 "$IMG" >/dev/null
sleep 12
echo "health: $(curl -s -m 5 http://127.0.0.1:$PORT/health)"
run() { local S E R
  S=$(date +%s%3N)
  R=$(curl -s -m 120 -X POST "http://127.0.0.1:$PORT/turnstile" -H 'content-type: application/json' \
      -H 'x-api-key: t' -d "{\"url\":\"$2\",\"sitekey\":\"$3\"}")
  E=$(date +%s%3N)
  if echo "$R" | grep -q '"token"'; then printf "  %-10s PASS %7sms\n" "$1" "$((E-S))"
  else printf "  %-10s FAIL %7sms\n" "$1" "$((E-S))"; fi }
for i in 1 2; do run "glados#$i" "https://glados.one/console/checkin" "0x4AAAAAAFF5pkT0bg7fX7nw"; done
for i in 1 2; do run "cuttly#$i" "https://cuttty.com/lFSRAlC" "0x4AAAAAAABnHbN4cNchLhd_"; done
docker rm -f ghcr3 >/dev/null 2>&1
