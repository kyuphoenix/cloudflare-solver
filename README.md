# Cloudflare Solver

用真实的 Chrome（默认**有头**，容器内由 Xvfb 提供虚拟屏幕）通过 Cloudflare 的 Turnstile 与
IUAM 挑战：直接走 CDP 协议，不带 driver、不带 Node。依赖极少（TLS 用 rustls，其余手写），
单文件约 2.3 MB，返回 `1.` 开头的 token 或 `cf_clearance` cookie。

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

> 为什么必须有头：headless 下 Turnstile 会从「静默签 token」变成「要求交互」，
> 实测 headless 0/15、headed 15/15。详见 [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md)。

### 其它平台

- **Linux / macOS / Windows 桌面**：Linux 与 macOS 都能直接用镜像；Windows 桌面可直接跑二进制
  （`cargo build --release`，设 `CHROME_BIN` 指向本机 Chrome），或在 WSL2 里用 Docker。
- **本地构建镜像**：`docker build -t turnstile-solver .`（arm 设备上原生构建最快；
  x86 上交叉构建 arm64 走 qemu，较慢）。Dockerfile 会自动按目标架构选浏览器。
- **需要 Rust 1.88+**（依赖链里有 crate 用了 edition2024）。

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
# → {"solution":{"cf_clearance":{"name":"cf_clearance","value":"155jEz2B..."},"userAgent":"...","ip":"45.152.31.27"}}
```

| 端点 | 作用 |
| --- | --- |
| `GET/POST /turnstile` | 提交 Turnstile 任务，返回 `taskId` |
| `GET/POST /cf_clearance` | 提交整页挑战任务，返回 `taskId` |
| `GET/POST /result?id=` | 轮询结果（`processing` / `ready` / 失败） |
| `GET /health` | 公开端点，返回容量信息 |

请求参数：`url`、`sitekey` 必填；可选 `action`、`cdata`、`proxy`、`timeout`（秒，10–180）。
认证三选一：`Authorization: Bearer <key>`、`X-API-Key: <key>`、`?api_key=<key>`。

> 完整参数、响应结构、错误码与多语言示例见 [`docs/api.md`](docs/api.md)。

## 主要环境变量

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `API_KEY` | 未设置 | 求解端点密钥；为空 = 开放接口。支持用逗号分隔多个 key 进行轮换 |
| `PORT` | `3000` | 容器内 HTTP 端口 |
| `MAX_BROWSERS` | `2` | 最大浏览器数（含默认浏览器）：`>=2` = 1 个默认浏览器 + `MAX_BROWSERS-1` 个代理浏览器；`1` = 没有默认浏览器，所有请求走代理车道 |
| `TABS` | `4` | **每个浏览器进程**的最大同时求解任务数；总并发上限 = `MAX_BROWSERS × TABS`（= `/health` 的 `capacity`）。同一条代理的任务会进同一个浏览器并行求解（最多 `TABS` 个） |
| `timeOut` | 29 s / 90 s | 默认失败时间（毫秒）：桩模式 29 s，真页面模式 90 s |
| `DEFAULT_PROXY` | 空 | 默认出口代理（`http/https/socks4/socks5`，可带 `user:pass@`） |
| `WARP` | **`1`（启用）** | `1` = 无自带代理的请求统一走内置 WARP 出口；`.env.example` 默认开启，不想要就改成 `0` |
| `HEADLESS` | `0` | 有头；设 1 省内存但拿不到 token |

**全部变量（60+ 项，含超时、指纹、桩/真页面、IUAM 微调、调试）见
[`docs/environment-variables.md`](docs/environment-variables.md)**，`.env.example` 里已列出可选项。

### `https://` 代理

`proxy` / `DEFAULT_PROXY` 支持**真正的 HTTPS(TLS) 代理**（先与代理做 TLS 握手，再在 TLS 里发
`CONNECT`），带凭据时由 context 的本地代理桥内置 TLS 客户端（rustls + 内置 Mozilla 根证书）完成，
带鉴权也支持。代理证书默认严格校验；自签证书的脏代理设 `PROXY_TLS_INSECURE=1`。

## WARP 出口

不想自备代理、又需要一条不容易被判成「机房 IP」的出口时用内置 WARP（**`.env.example` 已默认开启**，不想要就把它改成 `WARP=0`）：

```bash
# .env 里：WARP=1（默认；改成 0 = 直连 / 走 DEFAULT_PROXY）
docker compose up -d
```

- 无自带代理的请求统一走 WARP；**自带 `proxy` 的请求完全不受影响**；`DEFAULT_PROXY` 被忽略。
- 用镜像内置的 usque 把 WARP 隧道（MASQUE / QUIC）转成本地 HTTP 代理，
  **不需要 TUN / NET_ADMIN**，容器普通权限即可。不设 `WARP=1` 时它完全不会被启动。
- 首次启动自动匿名注册（无需邮箱密码，也不需交互），写入 `WARP_CONFIG`，之后复用。
  既然现在默认启用，建议把 compose 里那段 `warp-config` 卷的注释放开（并在 `.env` 设
  `WARP_CONFIG=/app/warp/warp-config.json`）：否则每次 `docker compose up -d` 重建容器都会
  重新注册一个新设备，Cloudflare 后台的设备列表会积少成多。
- 启动自检是硬条件：必须真的取到出口 IP；失败重启并重试，第 4 次换新账号重注册，
  5 次都不通直接退出，不会带着死隧道运行。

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

> 参考压测（4 OCPU + 单 WARP 出口，Turnstile）：串行约 **16 次/分**（3.7 s/次）；单浏览器 4 并发
> 约 **28 次/分**（8.3 s/次）；8 / 16 并发反而降到 24–25 次/分（CPU 打满，只增延迟）。
> 4 并发出现在这台机器上最划算。
>
> WARP 出口换成 usque（MASQUE）后在同型号机器上复测：串行 11–16 次/分、单浏览器 4 并发 8/8 成功
> 约 **17 次/分**（当时同机还跑着一个生产容器，CPU 被分掉一半）—— 与 sing-box 时期同量级，
> 换实现没有变慢；单次求解耗时 3–7 s，成功率和出口 IP 稳定性都没变。

## 生产压测结果（2026-12-10）

对生产入口 `https://solver.kyuhou.org/` 做的实测（不是本地靶机），目的是看这台机器的真实能力和瓶颈。

### 测试环境

| 项 | 值 |
|---|---|
| 机器 | 甲骨文云 Ampere A1（ARM **Neoverse-N1 × 4 OCPU**，aarch64），**24 GB** 内存，Ubuntu 24.04.5 |
| 同机负载 | 还跑着 caddy / komari / trss 等容器（常驻约 5.6 GB 内存），CPU 不是独占 |
| 服务 | 镜像 `ghcr.io/kyuphoenix/cloudflare-solver:latest`（revision `400ac9e`），`HEADLESS=0`（有头 + Xvfb），桩模式 |
| 并发配置 | `MAX_BROWSERS=2`、`TABS=4` → **capacity 8**（1 默认浏览器 + 1 代理浏览器） |
| 出口 | 内置 WARP（usque / MASQUE），全程同一个出口 IP `104.28.205.117` |
| 靶站 | A = `ts-test-a.850183221.workers.dev`（non-interactive widget）；B = `ts-test-b.850183221.workers.dev`（managed widget）；clearance = `ts-a.kyuhou.org`（WAF 整页挑战） |

### 结果

| 目标 | 类型 | 客户端并发 | 任务数 | 成功 | 吞吐 | p50 | p95 |
|---|---|---|---|---|---|---|---|
| site A | **非交互式 Turnstile** | 1 | 4 | 4/4 | 13.1 次/分 | **4.90 s** | 4.92 s |
| site A | 非交互式 Turnstile | 6 | 12 | **12/12** | **24.5 次/分** | 10.78 s | 18.53 s |
| site A | 非交互式 Turnstile | 8（= capacity） | 8 | 8/8 | 24.4 次/分 | 18.53 s | 19.64 s |
| site B | **交互式 Turnstile**（managed） | 6 | 20 | **20/20** | 23.1 次/分 | 12.77 s | 20.58 s |
| clearance | **cf_clearance**（IUAM 整页） | 4 | 10 | **10/10** | 12.0 次/分 | 17.07 s | 18.28 s |

本次压测累计 **85 个挑战，成功率 100%，0 失败**（含表外的一次 20 任务 site A 复跑、一次 8 并发复跑和 3 个冒烟任务）；
所有 cf_clearance 的 `solution.ip` 都是同一个 WARP 出口 `104.28.205.117`。

### 实际资源占用（压测期间每 2 s 采样 `docker stats`）

| 并发 | 容器 CPU（p50 / 峰值） | 占 4 核的比例 | 容器内存（p50 / 峰值） | 宿主机 load（峰值） |
|---|---|---|---|---|
| 6 | **3.70 核 / 3.91 核** | 93% / 98% | **1.43 GiB / 1.54 GiB** | 3.85 |
| 8 | 3.58 核 / 3.95 核 | 90% / 99% | 1.41 GiB / 1.54 GiB | 4.37 |

### 结论

- **瓶颈是 CPU，而且到顶了**：6 并发和 8 并发吞吐都是 **≈25 次/分**，但 p50 从 11.7 s 涨到 18.5 s。
  即 4 核 × 100% ÷ ≈8.4 核·秒/任务 ≈ 0.48 次/秒 ≈ **28 次/分**是这台机器的理论上限，实测 25 次/分已达 ~88%。
- **内存完全不是瓶颈**：打满 8 并发也只有 **1.5 GiB / 23.4 GB（≈6.5%）**，每任务约 190 MB。
- **交互式（managed）比非交互式慢约 10%**；`cf_clearance`（整页 IUAM）最重，单任务 ~16.6 s、约 12 次/分。
- **容量别开太大**：`capacity=8` 只是把同一批 CPU 时间摊给更多任务 —— 想加吞吐只能加机器（多实例 + 不同出口），
  想稳延迟就按 4–6 并发跑。
- 同一出口 IP 连续 85 次挑战未出现成功率/延迟退化（对照 `docs/turnstile-investigation.md` §24.2 的 40+ 次退化现象）。

> 踩坑记录：这个域名挂在 Cloudflare 后面，**脚本客户端（`Python-urllib/3.12` 这类 UA）会被 CF 挡成 403**，
> 带上正常浏览器 User-Agent 才放行。自建客户端压测/对接时记得设 UA。

## 镜像

预构建多架构镜像（amd64 / arm64），由手动触发的工作流构建并推到 GHCR：

```
gh workflow run docker            # 或 Actions 页面 → docker → Run workflow
docker pull ghcr.io/kyuphoenix/cloudflare-solver:latest
```

镜像体积主要就是浏览器：`/opt/chrome` 341 MB、依赖库 81 MB、`usque` 12 MB（仅 WARP 用），
程序本体 2.3 MB，rootfs ≈ 490 MB（已按「从未被进程映射过的文件」做过精简）。
细节与「删了会坏的东西」清单见 [`docs/architecture.md`](docs/architecture.md)。

## 测试靶站

仓库自带两个可部署的 Cloudflare Worker 靶站（[`tools/test-sites/`](tools/test-sites/README.md)）：

| 站 | 用途 |
| --- | --- |
| `site-a` | non-interactive 挂件，无 `action`/`cData` |
| `site-b` | managed 挂件，带 `action`/`cData` 且服务端强校验 |

两站都能挂自定义域并加 WAF Managed Challenge，从而得到「挂件 × 前置整页挑战」的四种组合，
用来判定「打桩失败是站点特殊、还是环境/参数问题」。

## 文档

| 文档 | 内容 |
| --- | --- |
| [`docs/api.md`](docs/api.md) | 接口参数、响应、错误码 |
| [`docs/environment-variables.md`](docs/environment-variables.md) | 全部环境变量 |
| [`docs/architecture.md`](docs/architecture.md) | 架构、模块、请求生命周期、代理体系 |
| [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md) | 攻坚记录：每个坑的根因与解法、已知限制 |
| [`tools/test-sites/README.md`](tools/test-sites/README.md) | 靶站部署与实验矩阵 |

## 社区
### [LINUX DO](https://linux.do/)
