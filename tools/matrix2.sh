#!/bin/bash
# 打桩 vs 真页面 × 靶站 A/B × headless/headed
#
# 方法要点（因为靶场本质仍是 CF，失败多了会被降级）：
#   * 每格只跑 N 次（默认 3），不是 10
#   * **轮转交错**执行：第 1 轮跑完所有格子再跑第 2 轮，
#     这样时间轴上的降级对所有格子均匀作用，不会偏袒先跑的格
#   * ITER=6 → 每格最多 15s 判定，够拿 token 又不多打
set -u
SP=/mnt/d/cloudflare-solver/tools/stub-probe.js
EP=/mnt/d/cloudflare-solver/tools/events-probe.js
CHROME=/opt/chromium-bin/chrome-linux64/chrome
N="${N:-3}"
export ITER="${ITER:-6}"
export CHROME_BIN="$CHROME"

A_URL="https://ts-test-a.850183221.workers.dev/"
B_URL="https://ts-test-b.850183221.workers.dev/"
A_KEY="0x4AAAAAAGg8trPhRqBSgTLj"
B_KEY="0x4AAAAAAGg8t0iSYSdezuny"
B_ACT="test-login"
B_CD="trace-v1"

LOG=/root/matrix2.tsv
: > "$LOG"

run_cell() {  # $1=cell $2=round
  local cell="$1" round="$2" out=""
  local mode=1; case "$cell" in *-headed) mode=0;; esac

  case "$cell" in
    stub-A-*)  out=$(env DISPLAY=:0 HEADLESS=$mode PROFILE_DIR=/tmp/m2-$cell-$round-$RANDOM \
                 node "$SP" "$A_URL" "$A_KEY" "" "" 2>&1) ;;
    stub-B-*)  out=$(env DISPLAY=:0 HEADLESS=$mode PROFILE_DIR=/tmp/m2-$cell-$round-$RANDOM \
                 node "$SP" "$B_URL" "$B_KEY" "$B_ACT" "$B_CD" 2>&1) ;;
    stubB2-*)  out=$(env DISPLAY=:0 HEADLESS=$mode PROFILE_DIR=/tmp/m2-$cell-$round-$RANDOM \
                 node "$SP" "$B_URL" "$B_KEY" "" "" 2>&1) ;;
    real-A-*)  out=$(env DISPLAY=:0 HEADLESS=$mode PROFILE_DIR=/tmp/m2-$cell-$round-$RANDOM \
                 node "$EP" "$CHROME" "$A_URL" 2>&1) ;;
    real-B-*)  out=$(env DISPLAY=:0 HEADLESS=$mode PROFILE_DIR=/tmp/m2-$cell-$round-$RANDOM \
                 node "$EP" "$CHROME" "$B_URL" 2>&1) ;;
  esac

  local res; res=$(echo "$out" | grep -E '^\[RESULT\]' | head -1)
  [ -z "$res" ] && res="[RESULT] token=0 render=0 reason=no-output"
  printf "%s\t%s\t%s\n" "$round" "$cell" "$res" | tee -a "$LOG"
  rm -rf /tmp/m2-$cell-$round-* 2>/dev/null
  sleep 2   # 让 chrome 释放内存，避免 1.9G 内存机器上出现 no-cdp
}

CELLS=(stub-A-headless stub-A-headed stub-B-headless stub-B-headed \
       stubB2-headless stubB2-headed \
       real-A-headless real-A-headed real-B-headless real-B-headed)

pkill -9 -f 'chrome-linu[x]64' 2>/dev/null
sleep 2
# api.js 兜底缓存（打桩探针要用）
[ -s /tmp/turnstile-api.js ] || curl -sL -m 30 "https://challenges.cloudflare.com/turnstile/v0/api.js" -o /tmp/turnstile-api.js
wc -c /tmp/turnstile-api.js

for r in $(seq 1 "$N"); do
  echo "───── round $r/$N ─────"
  for c in "${CELLS[@]}"; do run_cell "$c" "$r"; done
done

echo
echo "═════════ 汇总 ═════════"
awk -F'\t' '
{
  cell=$2; line=$3;
  tok = (line ~ /token=1/) ? 1 : 0;
  ver = "-";
  if (match(line, /verify=[^ ]+/)) ver = substr(line, RSTART+7, RLENGTH-7);
  ms = "-";
  if (match(line, / ms=[0-9]+/)) { ms = substr(line, RSTART+4, RLENGTH-4); }
  ren = (line ~ /render=1/) ? 1 : 0;
  n[cell]++; t[cell]+=tok; r[cell]+=ren;
  if (tok && ms != "-") { m[cell] = (m[cell]=="" ? ms : m[cell] "," ms); }
  if (ver=="1") v[cell]++;
  if (ver=="0") v0[cell]++;
}
END {
  printf "%-18s %5s %7s %7s %8s %s\n", "cell", "runs", "render", "token", "verify", "ms";
  for (c in n) {
    printf "%-18s %5d %7s %7s %8s %s\n", c, n[c],
      r[c] "/" n[c], t[c] "/" n[c],
      ((v[c]+0) "/" n[c]),
      (m[c]=="" ? "-" : m[c]);
  }
}' "$LOG" | sort
