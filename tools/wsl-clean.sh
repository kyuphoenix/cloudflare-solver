#!/bin/bash
# 彻底清理：进程名超过 15 字符时 pkill -x 会失效，必须用 -f 匹配完整命令行
echo "=== 清理前 ==="
echo "solver: $(pgrep -c -f 'release/turnstile-solver' || echo 0)"
echo "chrome: $(pgrep -c -f 'chrome' || echo 0)"
echo "node:   $(pgrep -c -f 'node' || echo 0)"
free -m | sed -n 2p

for pat in 'release/turnstile-solver' 'chrome-linux64' 'chrome-win' 'ms-playwright' \
           'chromium-bin' 'cf-cloak' 'cfc-challenge' 'real-click-test' 'rc-'; do
  pkill -9 -f "$pat" 2>/dev/null
done
sleep 4

echo "=== 清理后 ==="
echo "solver: $(pgrep -c -f 'release/turnstile-solver' || echo 0)"
echo "chrome: $(pgrep -c -f 'chrome' || echo 0)"
echo "node:   $(pgrep -c -f 'node' || echo 0)"
free -m | sed -n 2p
echo "=== 存活进程 ==="
ps -eo pid,stat,rss,args --no-headers | grep -E 'chrome|turnstile|node ' | grep -v grep | head -10
echo "(空=已清干净)"
