#!/bin/bash
# headless 探索工具的公共函数（在 WSL / Linux 里跑，不是产品代码）。
#   source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
#
# 约定：
#   * 浏览器默认用 Chrome for Testing（可用 CHROME_BIN 覆盖），与 docs §20 的实验同一个二进制；
#   * headed 对照组用 Xvfb :99（也不往桌面上弹窗）；
#   * 每个 solver 一个独立端口、一份日志、一个 pid 文件，都在 .tmp/headless/ 下（已 gitignore）。
#   * Chrome 的 profile 目录名带 solver 的 pid（tsolver-<pid>-<port>），按它就能把
#     各格的浏览器进程树分开 —— 回收、统计内存都不会误伤别的 Chrome。

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=${SOLVER_BIN:-$ROOT/target/release/turnstile-solver}
CH=${CHROME_BIN:-/opt/chromium-bin/chrome-linux64/chrome}
OUT=$ROOT/.tmp/headless
LOGS=$OUT/logs
mkdir -p "$LOGS"

# 靶站（tools/test-sites，见 docs/architecture.md §14）。用 workers.dev 子域：
# 自定义域上挂了 WAF 规则，落地页会先出整页挑战，里面没有 Turnstile 挂件。
#
# 地址和 sitekey 是自己的部署信息，不写在仓库里：从环境变量读
# （TS_URL_A / TS_KEY_A / TS_URL_B / TS_KEY_B / TS_URL_A_WAF，导出方法见 tools/README.md）。
# 有 tools/targets.env 就先加载。下面这几个变量都不带末尾斜杠；环境变量没设置的就是空串，
# 用到它的脚本自己负责报错。
if [ -f "$ROOT/tools/targets.env" ]; then . "$ROOT/tools/targets.env"; fi
_ts() { printf '%s' "${1:-}" | sed 's:/*$::'; }
URL_A=$(_ts "${TS_URL_A:-}"); KEY_A=${TS_KEY_A:-}
URL_B=$(_ts "${TS_URL_B:-}"); KEY_B=${TS_KEY_B:-}
# 带 WAF Managed Challenge 的整页挑战（测 cf_clearance 用）
URL_IUAM=$(_ts "${TS_URL_A_WAF:-}")

# 这台 WSL 里 /tmp/.X11-unix 可能是 WSLg 挂进来的只读 bind mount，Xvfb 建不了 socket
# 文件，只能走 Linux 抽象 socket（@/tmp/.X11-unix/X99）；Xlib/XCB 连接时会先试抽象
# socket，所以客户端照常能连。就绪判断两种都认。
xvfb_ready() {
  [ -S /tmp/.X11-unix/X99 ] && return 0
  ss -xl 2>/dev/null | grep -q "@/tmp/.X11-unix/X99"
}

# 起一个 Xvfb :99（已在跑就复用）。和镜像 entrypoint.sh 一样先清残留 lock。
xvfb_up() {
  if xvfb_ready; then return 0; fi
  rm -f /tmp/.X99-lock
  Xvfb :99 -screen 0 "${XVFB_SCREEN:-1920x1080x24}" -nolisten tcp >/tmp/xvfb99.log 2>&1 &
  for _ in $(seq 1 50); do
    xvfb_ready && return 0
    sleep 0.2
  done
  echo "Xvfb :99 启动失败"; cat /tmp/xvfb99.log; return 1
}

xvfb_down() {
  pkill -f "Xvfb :9[9]" 2>/dev/null
  rm -f /tmp/.X99-lock
}

# start <name> <port> [ENV=VALUE ...]
# 公共 env 写死：单浏览器、单并发、固定浏览器、调试日志（后面的参数可以覆盖）。
# DISPLAY 继承调用方：headed 要先 export DISPLAY=:99，headless 建议 unset DISPLAY。
start() {
  local name=$1 port=$2; shift 2
  stop "$name" >/dev/null 2>&1
  env API_KEY=t MAX_BROWSERS=1 TABS=1 CHROME_BIN="$CH" PORT="$port" DEBUG=1 \
      "$@" "$BIN" >"$LOGS/$name.log" 2>&1 &
  local pid=$!
  echo "$pid" >"$OUT/$name.pid"
  for _ in $(seq 1 60); do
    if curl -s -m 2 "http://127.0.0.1:$port/health" 2>/dev/null | grep -q '"status":"ok"'; then
      return 0
    fi
    kill -0 "$pid" 2>/dev/null || { echo "[$name] solver 进程已退出"; tail -5 "$LOGS/$name.log"; return 1; }
    sleep 0.5
  done
  echo "[$name] 30s 内 /health 未就绪"; tail -5 "$LOGS/$name.log"; return 1
}

# stop <name>：TERM（置 shutdown 标志）→ 等一会 → KILL → 回收这个 solver 的 Chrome 树。
stop() {
  local name=$1 pid
  pid=$(cat "$OUT/$name.pid" 2>/dev/null) || return 0
  if kill -0 "$pid" 2>/dev/null; then
    kill -TERM "$pid" 2>/dev/null
    for _ in $(seq 1 12); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
    kill -KILL "$pid" 2>/dev/null
  fi
  pkill -9 -f -- "--user-data-dir=/tmp/tsolver-$pid-" 2>/dev/null
  sleep 0.3
  rm -rf /tmp/tsolver-"$pid"-* 2>/dev/null
  rm -f "$OUT/$name.pid"
}

# solve <port> <url> <sitekey> <label> [timeout 秒] [turnstile|cf_clearance]
# 输出一行：`<label>: PASS|FAIL <ms>ms <错误码>`
solve() {
  local port=$1 url=$2 key=$3 label=$4 to=${5:-25} mode=${6:-turnstile}
  local s e ms r id j
  s=$(date +%s%3N)
  if [ "$mode" = cf_clearance ]; then
    r=$(curl -s -m 10 -X POST "http://127.0.0.1:$port/cf_clearance" -H 'content-type: application/json' -H 'x-api-key: t' \
        -d "{\"url\":\"$url\",\"timeout\":$to}")
  else
    r=$(curl -s -m 10 -X POST "http://127.0.0.1:$port/turnstile" -H 'content-type: application/json' -H 'x-api-key: t' \
        -d "{\"url\":\"$url\",\"sitekey\":\"$key\",\"timeout\":$to}")
  fi
  id=$(printf '%s' "$r" | sed -n 's/.*"taskId":"\([^"]*\)".*/\1/p')
  if [ -z "$id" ]; then echo "$label: FAIL submit $(printf '%s' "$r" | head -c 200)"; return 1; fi
  while :; do
    sleep 0.5
    j=$(curl -s -m 5 "http://127.0.0.1:$port/result?id=$id" -H 'x-api-key: t')
    case "$j" in *'"status":"processing"'*) continue ;; esac
    break
  done
  e=$(date +%s%3N); ms=$((e - s))
  case "$j" in
    *'"token"'*|*'"cf_clearance"'*) echo "$label: PASS ${ms}ms" ;;
    *) echo "$label: FAIL ${ms}ms $(printf '%s' "$j" | sed -n 's/.*"errorCode":"\([^"]*\)".*/\1/p')" ;;
  esac
}

# 某个 cell 的 Chrome 进程树内存合计（MB）：tree_mem <solver pid>
# 用 PSS 而不是 RSS：Chrome 有几十个进程，RSS 把每个进程都映射着的共享页（二进制、字体、
# 共享堆）重复计数，加起来能超过物理内存好几倍；PSS 按比例分摊共享页，加起来才是真实占用。
tree_mem() {
  local pid=$1 kb=0 p r
  for p in $(pgrep -f -- "--user-data-dir=/tmp/tsolver-$pid-"); do
    r=$(awk '/^Pss:/ {print $2}' "/proc/$p/smaps_rollup" 2>/dev/null)
    [ -z "$r" ] && r=$(awk '/^VmRSS:/ {print $2}' "/proc/$p/status" 2>/dev/null)
    kb=$((kb + ${r:-0}))
  done
  echo $((kb / 1024))
}

# 清掉所有残留
cleanup_all() {
  local f
  for f in "$OUT"/*.pid; do [ -e "$f" ] && stop "$(basename "$f" .pid)"; done
  # 只杀可执行文件确实是 solver 的进程。按命令行模糊匹配会误伤「命令里提到这个路径」的
  # 别的进程（比如包着脚本的那层 bash -c、tail -f 日志的终端），实测把发起测试的 shell 一起杀了。
  local p exe
  for p in $(pgrep -f "turnstile-solve[r]"); do
    exe=$(readlink "/proc/$p/exe" 2>/dev/null) || continue
    case "$exe" in */turnstile-solver|*/turnstile-solver\ \(deleted\)) kill -9 "$p" ;; esac
  done
  sleep 0.3
  pgrep -af -- "--user-data-dir=/tmp/tsolver-[0-9]+-[0-9]+" | awk '{print $1}' | xargs -r kill -9
  rm -rf /tmp/tsolver-* 2>/dev/null
}
