#!/bin/bash
# 检查 solver 的浏览器 profile 里有没有跨请求残留的 CF cookie
echo "=== profile 目录 ==="
ls -d /tmp/tsolver-* 2>/dev/null
for d in /tmp/tsolver-*; do
  [ -d "$d" ] || continue
  ck="$d/Default/Cookies"
  echo "--- $d ---"
  if [ -f "$ck" ]; then
    ls -la "$ck"
    echo -n "  cf cookie 名: "
    strings "$ck" 2>/dev/null | grep -oE 'cf_[a-z_]+' | sort -u | tr '\n' ' '
    echo
    echo -n "  cuttty/cuty 域名: "
    strings "$ck" 2>/dev/null | grep -oE '(cuty|cuttty)[a-z.]*' | sort -u | tr '\n' ' '
    echo
  else
    echo "  (无 Cookies 文件)"
  fi
done
echo
echo "=== 当前存活的 chrome 用的是哪个 profile ==="
ps -eo args --no-headers | grep -o 'user-data-dir=[^ ]*' | sort -u
