#!/bin/bash
# 测试用户给的 HTTP 代理
PROXY="06h4cqq0hrgu49gn2b2uphho2obkfcpapgqogavp8jorl8mn7j8rm8vn84.by-us-fmt-5-edge-0.bringyour.com:7131"
echo "=== 直连出口 ==="; curl -s -m 10 https://ifconfig.me; echo
echo "=== 经 http:// 代理 ==="; curl -s -m 25 -x "http://$PROXY" https://ifconfig.me; echo
echo "=== 经 https:// 代理 (TLS to proxy) ==="; curl -s -m 25 -x "https://$PROXY" https://ifconfig.me; echo
echo "=== -v 细节（http） ==="
curl -s -m 25 -v -x "http://$PROXY" https://ifconfig.me 2>&1 | grep -E '^(\*|<|>)' | head -20
