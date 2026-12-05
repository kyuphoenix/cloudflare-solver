# tools/ — 真页面模式的测试与取证脚本

这些不是产品代码，是调 real 模式时留下的取证/压力测试工具。

## 启动

| 脚本 | 用途 |
| --- | --- |
| `wsl-start.sh` | WSL 里以 real 模式（有头）启动 solver，日志 `/root/ts-<PORT>.log` |
| `win-start.sh` | Windows（git-bash）同样启动，日志 `/tmp/ts-win-<PORT>.log` |
| `stub-start.sh` | 打桩模式启动，循环参数可用 `TURNSTILE_AUTO_CLICK` / `TURNSTILE_CLICK_INTERVAL_MS` / `TURNSTILE_CLICK_MAX_ATTEMPTS` 覆盖 |
| `wsl-clean.sh` / `wsl-cookies.sh` | 清进程 / 清浏览器 profile |

## 测通过率

```bash
# cuttty（写死的 url+sitekey）
PORT=460 N=10 bash tools/ltest.sh

# 任意目标
PORT=460 N=10 URL=https://example.com SITEKEY=0x... bash tools/ltest2.sh
```

## 取证

| 脚本 | 用途 |
| --- | --- |
| `page-dump.js` | 打印落地页结构：表单打分、挂件位置、iframe 嵌套 |
| `noclick-probe.js` | 不点击纯等，验证目标是不是 invisible Turnstile |
| `real-click-test.js` | 独立跑一次真点击流程，排除 solver 本身 |
| `fp-dump.js` + `fp-*.json` | 26 项指纹快照，Linux/Windows 对拍 |
| `webgl-probe.js` | 单独验 WebGL 可用性 |
| `bisect*.sh` | 启动旗标二分（结论：旗标是累加效应，不是单一元凶） |
| `stub-probe.js` | 独立复现桩页面，直接看 `window.turnstile` / iframe / token 是否起来 |
| `matrix.sh` | 桩模式矩阵：sitekey × headless/headed |
| `ab-headed.sh` / `ab-action.sh` / `recheck.sh` | 单变量对照：headless 开关、action/cData |

## 自建 Turnstile 靶站

`test-sites/` 下有两个可部署到 CF Worker 的测试站，Turnstile 配置全走环境变量：

- `site-a` —— 无 action / 无 cData，服务端不校验
- `site-b` —— 带 `action` + `cData` 且服务端强校验

用途：把「打桩失败是站特殊 / 环境 / 参数」这三种可能拆开，且**反复打不会污染自己的出口 IP**。
部署与实验矩阵见 `test-sites/README.md`；矩阵实测结果见 `test-sites/RESULTS-matrix.md`，部署后先跑 `node tools/test-sites/check.mjs <worker地址>` 自检。

## 已知坑

- `pkill -f "chrome-linux64"` 会把自己这行命令也匹配掉（命令行里含该字符串），
  一律写成 `chrome-linu[x]64`。
- 打桩模式默认每 30ms 点一下、最多 240 下，7 秒 240 次会把 CDP 点到不响应。
