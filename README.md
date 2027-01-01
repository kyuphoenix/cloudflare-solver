# Cloudflare Solver

用真实的 Chrome（默认**无头**；也可设 `HEADLESS=0` 切有头，容器内由 Xvfb 提供虚拟屏幕）
通过 Cloudflare 的 Turnstile 与 IUAM 挑战。当前主实现为 **Node.js + Patchright**（分支
`feat/nodejs`；旧的 Rust 实现保留在 `legacy-rust/` 供对照），返回 `1.` 开头的 token 或
`cf_clearance` cookie。同一套机制也能出 reCAPTCHA v3 token（`/recaptcha_v3`、`/recaptcha_enterprise_v3`）。

求解是**异步**的：提交拿 `taskId`，再轮询 `/result`。下面的示例都假设服务端设了 `API_KEY`
（未设置时接口开放，去掉 `Authorization` 头即可）。

## 快速开始

```bash
cp docker-compose.example.yml docker-compose.yml
cp .env.example .env            # 编辑，至少填一个 API_KEY（openssl rand -hex 24）
docker compose up -d            # 首次会自动拉取多架构镜像
# 更新到最新构建：
docker compose pull && docker compose up -d
```

只想跑一个容器也行：

```bash
docker run -d -p 3000:3000 -e API_KEY=<你的密钥> ghcr.io/kyuphoenix/cloudflare-solver:latest
```

> 关于无头/有头：历史 Rust 版本通过启动参数修补 headless 特征，但在 2026-12 的 Turnstile 检测更新后，
> Windows 上 Patchright + `HEADLESS=1` 实测真 sitekey 拿不到 token（挂件 iframe 不出现）；
> `HEADLESS=0` 有头模式可以正常过。生产环境请按实际出口与 Cloudflare 行为选择，
> 需要稳定通过时优先 `HEADLESS=0`（容器里 entrypoint 会自动起 Xvfb）。详见
> [`docs/nodejs-migration.md`](docs/nodejs-migration.md) 与 [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md) §22、§23。
> [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md) §22、§23。

### 本地运行（Node.js）

```bash
pnpm install
# 需要 Node.js >= 20；默认查找系统 Chrome/Chromium，也可用 CHROME_BIN 指定
PORT=3000 API_KEY=<你的密钥> pnpm start
# 需要真 Turnstile 时建议有头模式（尤其 Windows）：
HEADLESS=0 PORT=3000 API_KEY=<你的密钥> pnpm start
```

- **Linux / macOS / Windows 桌面**：可直接运行 Node 服务，或在 WSL2 / Docker 里运行镜像。
- **本地构建镜像**：`docker build -t turnstile-solver .`（arm 设备上原生构建最快；
  x86 上交叉构建 arm64 走 qemu，较慢）。Dockerfile 会自动按目标架构选浏览器。
- 需要 Node.js 20+。

## 接口

```bash
# Turnstile：提交 → 拿 taskId → 轮询拿 token
curl "http://localhost:3000/turnstile?url=https://example.com&sitekey=0x4AAAAAAA..." \
  -H "Authorization: Bearer $API_KEY"
curl "http://localhost:3000/result?id=<taskId>" -H "Authorization: Bearer $API_KEY"
# → {"status":"ready","solution":{"token":"1.kMLfH4VM8kCMP..."},"elapsed_time":2.94}

# 整页挑战：拿 cf_clearance
curl "http://localhost:3000/cf_clearance?url=https://nowsecure.nl" \
  -H "Authorization: Bearer $API_KEY"
# → {"solution":{"cf_clearance":{"name":"cf_clearance","value":"<cf_clearance>"},"userAgent":"...","ip":"203.0.113.20"}}

# reCAPTCHA v3：拿 token（只用到 url 的主机名，目标页面本身不加载）
curl "http://localhost:3000/recaptcha_enterprise_v3?url=https://example.com/login&sitekey=6Le...&action=login" \
  -H "Authorization: Bearer $API_KEY"
# → {"solution":{"token":"03AFcWeA..."},"elapsed_time":5.12}
```

| 端点 | 作用 |
| --- | --- |
| `GET/POST /turnstile` | 提交 Turnstile 任务，返回 `taskId` |
| `GET/POST /cf_clearance` | 提交整页挑战任务，返回 `taskId` |
| `GET/POST /recaptcha_v3` | 提交 reCAPTCHA v3 任务（经典版 key），返回 `taskId` |
| `GET/POST /recaptcha_enterprise_v3` | 提交 reCAPTCHA v3 任务（Enterprise key），返回 `taskId` |
| `GET/POST /result?id=` | 轮询结果（`processing` / `ready` / 失败） |
| `GET /health` | 公开端点，返回容量信息 |

请求参数：`url` 必填（`/turnstile`、reCAPTCHA 各端点另需 `sitekey`）；可选 `action`、`cdata`、`proxy`、`timeout`（秒，10–180）。
reCAPTCHA 按 key 的类型选端点：经典版 key 用 `/recaptcha_v3`，Enterprise key 用 `/recaptcha_enterprise_v3`。
认证三选一：`Authorization: Bearer <key>`、`X-API-Key: <key>`、`?api_key=<key>`。

> 完整参数、响应结构、错误码与多语言示例见 [`docs/api.md`](docs/api.md)。

## 主要环境变量

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `API_KEY` | 未设置 | 求解端点密钥；为空 = 开放接口。支持用逗号分隔多个 key 进行轮换 |
| `PORT` | `3000` | 容器内 HTTP 端口 |
| `MAX_BROWSERS` | `2` | 最大浏览器数（含默认浏览器）：`>=2` = 1 个默认浏览器 + `MAX_BROWSERS-1` 个代理浏览器；`1` = 没有默认浏览器，所有请求走代理车道 |
| `TABS` | `4` | **每个浏览器进程**的最大同时求解任务数；总并发上限 = `MAX_BROWSERS × TABS`（= `/health` 的 `capacity`）。同一条代理的任务会进同一个浏览器并行求解（最多 `TABS` 个） |
| `timeOut` | `29000` | 默认失败时间（毫秒），即 29 s；请求里的 `timeout`（秒）可以覆盖 |
| `DEFAULT_PROXY` | 空 | 默认出口代理（`http/https/socks4/socks5`，可带 `user:pass@`） |
| `WARP` | **`1`（默认启用）** | 无自带代理的请求统一走内置 WARP 出口；设 `0` 关闭，回到直连 / `DEFAULT_PROXY` |
| `HEADLESS` | `1` | 默认无头，自动修补 headless 可检测特征（`TURNSTILE_HEADLESS_TELLS`，默认全开）；设 `0` = 有头（容器内由 entrypoint 自动起 Xvfb）。甲骨文生产 compose 当前使用 `HEADLESS: "0"` |
| `AUTO_TIMEZONE` | `1` | 启动时按当前出口 IP（WARP / `DEFAULT_PROXY` / 直连）自动探测并设置浏览器时区；`DEVICE_TIMEZONE` 可固定覆盖 |
| `WEBRTC_LEAK_PROTECTION` | `1` | 默认禁用非代理 UDP，防止 WebRTC 泄漏真实 IP |

**全部变量（含超时、指纹与旗标、打桩与 IUAM 微调、调试）见
[`docs/environment-variables.md`](docs/environment-variables.md)**，`.env.example` 里已列出可选项。

### `https://` 代理

`proxy` / `DEFAULT_PROXY` 支持**真正的 HTTPS(TLS) 代理**（先与代理做 TLS 握手，再在 TLS 里发
`CONNECT`），带凭据时由 context 的本地代理桥内置 TLS 客户端（rustls + 内置 Mozilla 根证书）完成，
带鉴权也支持。代理证书默认严格校验；自签证书的脏代理设 `PROXY_TLS_INSECURE=1`。

## WARP 出口

**默认启用**：没有配置 `DEFAULT_PROXY` 时，无自带代理的请求统一走内置 Cloudflare WARP 出口
（一条不容易被判成「机房 IP」的出口）。确实不需要就设 `WARP=0`，回到直连 / `DEFAULT_PROXY`。

```bash
# .env 里默认 WARP=1；改成 0 即可关闭
docker compose up -d
```

- 无自带代理的请求统一走 WARP；**自带 `proxy` 的请求完全不受影响**；启用 WARP 时 `DEFAULT_PROXY` 被忽略。
- 用镜像内置的 usque 把 WARP 隧道（MASQUE / QUIC）转成本地 HTTP 代理，
  **不需要 TUN / NET_ADMIN**，容器普通权限即可。
- 首次启动自动匿名注册（无需邮箱密码，也不需交互），写入 `WARP_CONFIG`，之后复用。
  默认启用下建议把 compose 里那段 `warp-config` 卷的注释放开（并在 `.env` 设
  `WARP_CONFIG=/app/warp/warp-config.json`）：否则每次 `docker compose up -d` 重建容器都会
  重新注册一个新设备，Cloudflare 后台的设备列表会积少成多。
- 启动自检是硬条件：必须真的取到出口 IP；失败重启并重试，第 4 次换新账号重注册，
  5 次都不通直接退出，不会带着死隧道运行。
- 默认启用落在部署模板（`.env.example` / compose）这一层；直接跑 Node 服务、没带 `.env` 时需要显式
  `WARP=1` —— 因为 WARP 是 fail-closed 的，起不来会直接退出，不该悄悄拉裸机进 WARP。

```
[WARP] 出口已就绪 127.0.0.1:41234  exit_ip=104.28.225.103
```

## 并发与扩容

两个旋钮：`TABS` 管**每个浏览器进程**能跑多少并发，`MAX_BROWSERS` 管**开几个 Chrome 进程**。

- **`TABS`（默认 4）= 每个浏览器进程的最大同时求解任务数**。一个名额 = 一个任务
  = 一个独立 `browserContext` + 一个标签页（跑完即销毁）。
- **总并发上限 = `MAX_BROWSERS × TABS`**（默认 `2 × 4 = 8`），就是 `/health` 的 `capacity`。
- **`MAX_BROWSERS`（默认 2）**：
  - `>=2` → 1 个**默认浏览器**（只接「无自带代理」的请求，顺序排队、最多 `TABS` 个并发）
    + `MAX_BROWSERS-1` 个**代理浏览器**（每个也是 `TABS` 个并发）；
  - `1` → 没有默认浏览器，所有请求（含直连）都走代理车道，单进程内仍能跑满 `TABS`。
- **代理车道按「代理信息」分组**：同一条 `proxy` 的多个任务会被放在**同一个浏览器**里
  并行求解（最多 `TABS` 个，超了就在这台浏览器上排队），彼此共用同一个出口环境；
  不同代理即使落到同一个浏览器也互不串味 —— 代理挂在**每个任务的 `browserContext`** 上，
  而不是浏览器启动参数上。分组亲和性只是打包策略：代理浏览器都在跑别的组时，
  新组会用负载最低的那台，绝不阻塞。

所以：`MAX_BROWSERS=2 TABS=4` = 2 个 Chrome 进程、同一时刻最多 8 个任务
（默认浏览器 4 + 代理浏览器 4）。**单浏览器本身就能多并发**，只有 CPU 打满时才需要多实例
（多实例用不同宿主机端口，前面挂个轮询/负载均衡）。

`MAX_BROWSERS=1` 不再是「串行模式」：单浏览器也按代理分组并行求解，上限同样是 `TABS`（不是 1）。
适合 1–2 GB 内存的小板子 —— 内存不够时降 `TABS`，别降分组能力。

## 压测结果（2026-12-19）

有头（`HEADLESS=0`）与无头（`HEADLESS=1`）两种模式各跑 62 个挑战（同一套 5 个场景，
`MAX_BROWSERS=2`、`TABS=4`，capacity 8），均为 **62/62 通过（100%，0 失败）**。
展开查看各模式结果：

<details>
<summary>有头模式（HEADLESS=0，Xvfb）· 62/62</summary>

| 场景 | 客户端并发 | 任务数 | 成功 | 吞吐 | p50 | p95 |
|---|---|---|---|---|---|---|
| 非交互式 Turnstile | 1 | 4 | 4/4 | 15.0 次/分 | 4.01 s | 4.38 s |
| 非交互式 Turnstile | 6 | 20 | 20/20 | 28.8 次/分 | 9.46 s | 16.70 s |
| 非交互式 Turnstile | 8（= capacity） | 8 | 8/8 | 29.9 次/分 | 11.93 s | 16.04 s |
| 托管式 Turnstile（managed） | 6 | 20 | 20/20 | 23.8 次/分 | 11.58 s | 19.83 s |
| cf_clearance（整页 Cloudflare 挑战） | 4 | 10 | 10/10 | 12.1 次/分 | 17.00 s | 17.47 s |

资源占用（压测期间每 2 s 采样 `docker stats`）：

| 场景 | 容器 CPU（p50 / 峰值） | 容器内存（p50 / 峰值） |
|---|---|---|
| 非交互式 Turnstile · c1 | 177.2% / 192.0% | 690.4 / 764.4 MiB |
| 非交互式 Turnstile · c6 | 390.2% / 397.1% | 1181.7 / 1379.3 MiB |
| 非交互式 Turnstile · c8 | 390.6% / 393.8% | 1232.9 / 1326.1 MiB |
| 托管式 Turnstile · c6 | 384.4% / 395.4% | 1288.2 / 1590.3 MiB |
| cf_clearance · c4 | 296.5% / 393.3% | 1371.1 / 1928.2 MiB |

</details>

<details>
<summary>无头模式（HEADLESS=1）· 62/62</summary>

| 场景 | 客户端并发 | 任务数 | 成功 | 吞吐 | p50 | p95 |
|---|---|---|---|---|---|---|
| 非交互式 Turnstile | 1 | 4 | 4/4 | 15.6 次/分 | 3.92 s | 4.02 s |
| 非交互式 Turnstile | 6 | 20 | 20/20 | 31.2 次/分 | 9.01 s | 14.73 s |
| 非交互式 Turnstile | 8（= capacity） | 8 | 8/8 | 30.9 次/分 | 11.51 s | 15.54 s |
| 托管式 Turnstile（managed） | 6 | 20 | 20/20 | 26.6 次/分 | 10.61 s | 17.38 s |
| cf_clearance（整页 Cloudflare 挑战） | 4 | 10 | 10/10 | 12.2 次/分 | 16.79 s | 17.27 s |

资源占用（压测期间每 2 s 采样 `docker stats`）：

| 场景 | 容器 CPU（p50 / 峰值） | 容器内存（p50 / 峰值） |
|---|---|---|
| 非交互式 Turnstile · c1 | 175.1% / 190.3% | 580.4 / 634.9 MiB |
| 非交互式 Turnstile · c6 | 388.2% / 395.9% | 1049.6 / 1287.2 MiB |
| 非交互式 Turnstile · c8 | 391.1% / 393.9% | 1138.7 / 1337.3 MiB |
| 托管式 Turnstile · c6 | 386.5% / 392.9% | 1143.8 / 1384.4 MiB |
| cf_clearance · c4 | 322.0% / 395.6% | 1367.6 / 1739.8 MiB |

</details>

## 镜像

预构建多架构镜像（amd64 / arm64），由手动触发的工作流构建并推到 GHCR：

```
gh workflow run docker            # 或 Actions 页面 → docker → Run workflow
docker pull ghcr.io/kyuphoenix/cloudflare-solver:latest
```

标签规则：`sha-<commit>` 每次都打；`latest` **只在默认分支（`master`）上触发时才打**，
所以在功能分支上试构建不会动 `latest`。在其它分支上试构建时，用 `--ref` 指定分支，
`tag` 输入给一个自定义标签（或直接用 `sha-<commit>` 拉）：

```
gh workflow run docker --ref <分支> -f platforms=linux/amd64 -f tag=<自定义标签>
docker pull ghcr.io/kyuphoenix/cloudflare-solver:<自定义标签>
```

镜像体积主要就是浏览器：`/opt/chrome` 341 MB、系统依赖 + 库 ~320 MB（其中 Mesa/LLVM/ICU/z3/xml2
约 195 MB —— Cloudflare 新整页挑战会校验 WebGL，不能删）、`usque` 12 MB（仅 WARP 用），
程序本体 ~2 MB；容器 rootfs 约 740 MB（镜像约 980 MB，含各层残留）。
细节与「删了会坏的东西」清单见 [`docs/architecture.md`](docs/architecture.md)。

## 测试靶站

仓库自带可部署的 Cloudflare Worker 靶站（[`tools/test-sites/`](tools/test-sites/README.md)）：

| 站 | 用途 |
| --- | --- |
| `site-a` | non-interactive 挂件，无 `action`/`cData` |
| `site-b` | managed 挂件，带 `action`/`cData` 且服务端强校验 |
| `site-rc-v2` | reCAPTCHA v2 复选框挂件（可切 `compact` / `invisible`） |
| `site-rc-v3` | reCAPTCHA v3 评分，校验分数下限与 `action` |

前两站是 Turnstile 靶站，都能挂自定义域并加 WAF Managed Challenge，从而得到「挂件 × 前置整页挑战」
的四种组合，用来判定「打桩失败是站点特殊、还是环境/参数问题」。

后两站是 reCAPTCHA 靶站模板（共用 `recaptcha-worker.js`，支持 reCAPTCHA Enterprise 和经典版两种 key）。
`site-rc-v3` 就是 `/recaptcha_v3`、`/recaptcha_enterprise_v3` 的靶站（只解 v3 评分；v2 复选框需要交互，solver 不支持）。

## 文档

| 文档 | 内容 |
| --- | --- |
| [`docs/api.md`](docs/api.md) | 接口参数、响应、错误码 |
| [`docs/environment-variables.md`](docs/environment-variables.md) | 全部环境变量 |
| [`docs/architecture.md`](docs/architecture.md) | 架构、模块、请求生命周期、代理体系 |
| [`docs/nodejs-migration.md`](docs/nodejs-migration.md) | Node.js + Patchright 迁移的功能清单、环境变量与验收项 |
| [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md) | 攻坚记录：每个坑的根因与解法、已知限制 |
| [`tools/test-sites/README.md`](tools/test-sites/README.md) | 靶站部署与实验矩阵 |

## 社区
### [LINUX DO](https://linux.do/)
