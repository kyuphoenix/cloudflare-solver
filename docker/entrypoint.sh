#!/bin/sh
# 容器入口：按 HEADLESS 决定要不要自己起一个虚拟 X server。
#
# 默认无头（HEADLESS=1）：程序会在启动参数上修补 headless 的可检测特征（UA 里的
# HeadlessChrome 等），修补后与有头等价（docs/turnstile-investigation.md §22、§23），
# 不需要 X server。显式设 HEADLESS=0（有头）时，才在这里用 Xvfb 补一个虚拟屏。
set -eu

norm() { printf '%s' "$1" | tr 'A-Z' 'a-z'; }

HEADLESS_VAL="${HEADLESS:-${headless:-1}}"
IS_HEADLESS=0
case "$(norm "$HEADLESS_VAL")" in
  1|true|yes|on) IS_HEADLESS=1 ;;
esac

if [ "$IS_HEADLESS" = "1" ]; then
  echo "[entrypoint] headless 模式（HEADLESS=$HEADLESS_VAL），headless 特征由程序在启动参数上修补"
else
  if [ -n "${DISPLAY:-}" ]; then
    echo "[entrypoint] headed 模式，复用已有 DISPLAY=$DISPLAY"
  else
    : "${XVFB_DISPLAY:=:99}"
    : "${XVFB_SCREEN:=1920x1080x24}"
    # 屏幕必须不小于 TURNSTILE_WINDOW，否则窗口会被反复改尺寸，
    # 每次 resize 都会重置 Turnstile 挂件。
    # 容器重启后 /tmp 里的 X lock 与 socket 会残留，Xvfb 直接报
    #   Fatal server error: Server is already active for display 99
    # 起不来，于是容器里根本没有 X server，Chrome 退化（页面渲染不全、
    # Turnstile 挂件不出现）。先清残留再起。
    _disp_num="${XVFB_DISPLAY#:}"
    rm -f "/tmp/.X${_disp_num}-lock" "/tmp/.X11-unix/X${_disp_num}"
    Xvfb "$XVFB_DISPLAY" -screen 0 "$XVFB_SCREEN" -nolisten tcp >/tmp/xvfb.log 2>&1 &
    XVFB_PID=$!
    export DISPLAY="$XVFB_DISPLAY"

    # 等 X socket 就绪，最多 10s
    i=0
    while [ "$i" -lt 50 ]; do
      if [ -S "/tmp/.X11-unix/X${XVFB_DISPLAY#:}" ]; then break; fi
      if ! kill -0 "$XVFB_PID" 2>/dev/null; then
        echo "[entrypoint] Xvfb 启动失败：" >&2
        cat /tmp/xvfb.log >&2 || true
        exit 1
      fi
      sleep 0.2
      i=$((i + 1))
    done
    echo "[entrypoint] headed 模式，已启动 Xvfb：DISPLAY=$DISPLAY screen=$XVFB_SCREEN (pid=$XVFB_PID)"
  fi
fi

# 转发 SIGTERM，让容器能干净退出
node /app/src/index.js "$@" &
APP_PID=$!
trap 'kill -TERM "$APP_PID" 2>/dev/null || true' TERM INT
wait "$APP_PID"
