# Cloudflare Solver

用真实的 Chrome（默认**有头**，容器内由 Xvfb 提供虚拟屏幕）通过 Turnstile 与 IUAM 挑战：
直接用 CDP 协议，不带 driver、不带 node、零 Rust 依赖。单个约 850 KB 的可执行文件，
返回 `1.` 开头的 token 或 `cf_clearance` cookie。

> 为什么默认有头：实测无头（headless）下 Turnstile 会从「静默签 token」变成「要求交互」，
> 拿不到 token（headless 0/15、headed 15/15）。详见下文「工作原理」。

> 所有示例都假设服务端设置了 `API_KEY`（见 [鉴权](#鉴权与部署)）。若 `API_KEY` 未设置，服务是开放的，
> 去掉 `Authorization` 头即可。求解是**异步**的：先提交拿 `taskId`，再轮询 `/result`。

## Turnstile

```
$ curl "http://localhost:3000/turnstile?url=https://bypass.city&sitekey=0x4AAAAAAAGzw6rXeQWJ_y2P" \
    -H "Authorization: Bearer $API_KEY"
{"errorId":0,"taskId":"18ee9164f540b6a4..."}

$ curl "http://localhost:3000/result?id=18ee9164f540b6a4..." -H "Authorization: Bearer $API_KEY"
{"errorId":0,"status":"ready","solution":{"token":"1.kMLfH4VM8kCMPXvMy-QcrmUMz4HA4cM44y6qmbYfCgDF16nE1Dh2ExaYPB..."},"elapsed_time":2.94}
```

## IUAM / cf_clearance

```
$ curl "http://localhost:3000/cf_clearance?url=https://nowsecure.nl" -H "Authorization: Bearer $API_KEY"
{"errorId":0,"taskId":"18ee916a0b1c2d3e..."}

$ curl "http://localhost:3000/result?id=18ee916a0b1c2d3e..." -H "Authorization: Bearer $API_KEY"
{"errorId":0,"status":"ready","solution":{"cf_clearance":{"name":"cf_clearance","value":"155jEz2BCC8oFRCOu0x8...","domain":"","path":"/"},"userAgent":"Mozilla/5.0 ...","ip":"45.152.31.27"},"elapsed_time":2.87}
```

## 运行

三个平台都能跑：Linux / Windows / macOS，都是**有头**（headed）模式。Docker 是最省事的部署路径：
镜像自己下载浏览器，宿主机只需要装 Docker。想在宿主机直接跑二进制，需要 Rust 1.80+ 和本机的 Chrome。

> **关于无头（headless）**：无论哪个平台，headless 下 Turnstile 会从「静默签 token」变成
> 「要求交互」，拿不到 token（headless 0/15、headed 15/15）。所以默认走有头 —— 桌面系统直接用
> 本机显示即可；没有显示器的 Linux / 容器环境由 entrypoint 自动起 Xvfb 补一个虚拟屏幕。

**Windows：** 直接跑二进制（最早验证通过的平台就是 Windows 桌面 Chrome），或者用 WSL2 里的
[Docker Engine](https://docs.docker.com/engine/install/)。

```
# 原生 Windows（git-bash / PowerShell）
cargo build --release
set API_KEY=<你的密钥>
set CHROME_BIN=C:\Program Files\Google\Chrome\Application\chrome.exe
target\release\turnstile-solver.exe
```

> 在 WSL2 里构建时，如果卡在下载 Chrome for Testing（`curl exit 56`），加 `--network host`
> 绕开容器 bridge 的大文件传输问题；实在下不下来会自动降级到 Debian chromium：
> ```
> docker build --network host -t turnstile-solver .
> ```

**Linux / 容器内的有头模式：** 镜像里内置了 `xvfb`，entrypoint 在 `HEADLESS=0`（默认）时会自动
起一个 1920x1080 的虚拟屏幕并把 `DISPLAY=:99` 传下去。所以要在容器里跑真页面模式：
```
docker run -d -p 3000:3000 -e API_KEY=<你的密钥> \
  -e HEADLESS=0 -e TURNSTILE_PAGE_MODE=real turnstile-solver
```
实测（`tools/test-sites/RESULTS-matrix.md`）：同一份镜像，headless 拿不到 Turnstile token，
headed + Xvfb 正常拿到。屏幕尺寸可用 `XVFB_SCREEN` 调。

或者直接用仓库里的 compose 示例 —— 它拉取 GitHub Actions 构建好的多架构镜像
（`ghcr.io/kyuphoenix/cloudflare-solver:latest`），不在本地编译。
仓库里的文件名带 `.example`，**拉取后先复制一份再启动**：

```
cp docker-compose.example.yml docker-compose.yml
cp .env.example .env                  # 填好自己的 API_KEY
docker compose up -d                  # 首次会自动拉取镜像
```

更新到最新一次构建：`docker compose pull && docker compose up -d`。
想改成本地构建，把 compose 里的 `image` 换成 `turnstile-solver` 并取消 `build: .` 的注释。

**Linux：** 同样是上面两条命令。想直接跑二进制的话，需要 Rust 1.80+ 和本机的 chrome：

```
cargo build --release
API_KEY=<你的密钥> CHROME_BIN=/usr/bin/google-chrome ./target/release/turnstile-solver
```

**ARM（arm64 / armv7）：** 在 ARM 机器上直接构建，或用 buildx 交叉构建 —— 镜像会自己按
`$TARGETARCH` 选择浏览器：

```
# 在 arm 设备上原生构建（最快，无模拟开销）
docker build -t turnstile-solver .

# 在 x86 机器上构建 arm64 镜像（走 qemu，较慢）
docker buildx build --platform linux/arm64 -t turnstile-solver .

# 一次构建双架构
docker buildx build --platform linux/amd64,linux/arm64 -t turnstile-solver .
```

`linux/amd64` 与 `linux/arm64` 会下载对应的 Chrome for Testing
（`chrome-linux64` / `chrome-linux-arm64`）。其它架构（例如 `linux/arm/v7`）回退到 Debian 的
`chromium` 包。构建阶段会校验浏览器架构与目标架构是否一致，不一致直接失败，不会产出坏镜像。

无论哪种方式，API 都在 `http://localhost:3000`。

### 关于 `https://`（TLS）代理

`proxy` / `DEFAULT_PROXY` 支持真正的 **HTTPS 代理**（TLS 到代理，再在 TLS 里发 `CONNECT`），
不是把 `https://` 当 `http://` 用。本地代理桥内置了 TLS 客户端（rustls，内置 Mozilla 根证书），
所以串行模式（`MAX_BROWSERS=1`）和代理浏览器模式都能用：

```bash
curl "http://localhost:3000/cf_clearance?url=https://example.com&proxy=https://host:7155" -H "Authorization: Bearer $API_KEY"
```

- 代理证书默认**严格校验**；自签/错位证书的脏代理，加 `PROXY_TLS_INSECURE=1` 关掉校验。
- 探活同样走 TLS，因此不会再出现「宿主机 curl 通、程序说代理不可用」的不一致。

### ARM 常见问题

| 现象 | 原因 / 处理 |
|------|-------------|
| `/app/turnstile-solver` 报 `exec format error` | 镜像是 amd64 的。在 ARM 机器上重新构建，或用 `docker buildx build --platform linux/arm64`。 |
| `Chrome at '/opt/chrome/chrome' is built for x86_64 but this program runs on aarch64 (arm64)` | arm64 镜像里塞了 x64 浏览器（旧 Dockerfile 的固定行为）。用当前 Dockerfile 重新构建，或把 `CHROME_BIN` 指向 arm64 浏览器。 |
| `Chrome DevTools did not become ready` / 浏览器反复退出 | 一般与架构无关：给 chrome 更大 shm（`shm_size: 1gb` 或 `docker run --shm-size=1gb`），小内存板子下调 `MAX_BROWSERS`/`TABS`（2 GB 的 Pi 4 建议 `MAX_BROWSERS=2 TABS=2`）。 |
| 在 Pi / ARM 小板子上求解超时 | 挑战 JS 很吃 CPU：调大 `timeOut`（例如 `40000`），并接受每核并行数下降。 |

### 预构建镜像（GHCR）

仓库自带一个**手动触发**的工作流 `.github/workflows/docker.yml`：一次构建
`linux/amd64` + `linux/arm64` 并推送到 GitHub Container Registry（不做 push / PR 自动构建）。

```
gh workflow run docker            # 或 Actions 页面 → docker → Run workflow
```

也可以在触发时选目标平台（`linux/amd64,linux/arm64` / 单 amd64 / 单 arm64）和额外标签。
产物标签：`latest`、`sha-<短 commit>`，加上你手动填的额外标签。

拉取即用（ARM 设备不用自己编译，镜像包已设为 **Public**，无需登录）：

```
docker pull ghcr.io/kyuphoenix/cloudflare-solver:latest
docker run -d -p 3000:3000 -e API_KEY=<你的密钥> ghcr.io/kyuphoenix/cloudflare-solver:latest
```

用 compose 时无需再写 `build`，`docker-compose.example.yml` 已经是拉镜像的形态：
`docker compose pull && docker compose up -d` 即可更新。

#### 镜像里都是什么（arm64 实测）

镜像体积主要就是浏览器。构建时做了「系统依赖 + Chrome 资源」的精简，
把跑完一次 Turnstile + IUAM 双求解后**从未被任何进程映射过**的东西都删掉了
（方法：读 `/proc/<pid>/maps` 反查 `dpkg -S`，逐个删除并回归测试）。

| 内容 | 精简后 | 精简前 | 说明 |
|------|--------|--------|------|
| `/opt/chrome` | **341 MB** | 410 MB | Chrome 本体 286 MB + resources.pak + icudtl.dat + swiftshader；语言包只留 en-US/en-GB，WidevineCdm / 2x 资源包已删 |
| `/usr/lib` | **81 MB** | 281 MB | X11/NSS/drm 等真正用到的库；**Mesa(llvmpipe)+libLLVM 137 MB、系统 ICU 35 MB、libz3 23 MB 已删** —— Chrome 改用自带的 SwiftShader 做软件 GL |
| `/app/sing-box` | 73 MB | 73 MB | **仅 WARP 出口用**；不设 `WARP=1` 永远不会被启动 |
| `/usr/bin` + `/usr/share` | 37 MB | 51 MB | Xvfb、curl、xkb 数据、字体；perl/openssl/doc/man 已删 |
| `/app/turnstile-solver` | 1 MB | 1 MB | 本程序本体（Rust，`strip` + `lto`） |
| **rootfs 合计** | **≈ 553 MB** | ≈ 834 MB | `docker images` 显示 843 MB（原来 1.22 GB） |

**删了会直接坏的东西**（已在 Dockerfile 里注释标明）：`/usr/share/X11/xkb`
（删了 Xvfb 直接 `Failed to compile keymap` 退出）、`chrome_crashpad_handler`
（删了 Chrome 起不来）、`libnss3`/`libnspr4`、`libgl1`/`libglx0`、`libdrm2`/`libgbm1`、字体。

想再小只能换浏览器（如 distro chromium），但那会牺牲版本/指纹，实测影响通过率，不建议。

## API

求解是**异步**的：提交任务立即拿到 `taskId`，再轮询 `/result` 取结果。

| 端点 | 作用 |
|------|------|
| `GET/POST /turnstile` | 提交 Turnstile 任务，返回 `taskId` |
| `GET/POST /cf_clearance` | 提交 cf_clearance 任务（整页 Cloudflare 挑战），返回 `taskId` |
| `GET/POST /result?id=` | 轮询任务结果（`processing` / `ready` / 失败） |
| `GET /health` | 公开端点，返回容量信息 |

认证三选一：`Authorization: Bearer <key>`、`X-API-Key: <key>`、`?api_key=<key>`。
`API_KEY` 未设置 = 开放接口（启动时打印警告）。`/health` 始终公开。

```bash
# 提交 → 拿 taskId
curl "http://localhost:3000/turnstile?url=https://example.com&sitekey=0x4AAAAAAA..." \
  -H "Authorization: Bearer $API_KEY"

# 轮询 → 拿 token
curl "http://localhost:3000/result?id=<taskId>" -H "Authorization: Bearer $API_KEY"
```

请求参数：`url`、`sitekey` 必填，可选 `action`、`cdata`、`proxy`、`timeout`（秒，10-180）。

- `proxy`：不传时，若服务端设了 `DEFAULT_PROXY` 环境变量就走该默认代理，否则直连；传了则用客户端的。
>
> **IUAM 过不去的真正原因：挑战页面里跑过 `Runtime.evaluate`（2026-12 实测）**
>
> 之前这里写的是「出口 IP 信誉是决定性的」，**那是误判**。同一条法国机房 IP
> （Scaleway 62.210.90.50）、同一台机、同一份 Chrome 158，四个对照：
>
> | 场景 | 调试端口 | CDP 客户端 | 页面内执行 JS | 结果 |
> | :--- | :--- | :--- | :--- | :--- |
> | 裸 Chrome + 人工点击 | 无 | 无 | 无 | ✅ 过（标题变成 CF Target） |
> | 裸 Chrome + 人工点击 | 有 | 无 | 无 | ✅ 过 |
> | 本程序（旧实现） | 有 | 有 | **有（evaluate 探针）** | ❌ CF 换发新挑战，死循环 |
> | 本程序（新实现） | 有 | 有 | **无** | ✅ 过（15~25s） |
>
> 只要在挑战页里 evaluate 过一次（哪怕只是读 `document.title`），CF 就会把
> 这次挑战判成机器人并**立即换发一个新的挑战** —— 哪怕是人在同一个浏览器里
> 手动点也一样过不去。而调试端口本身、代理方式（浏览器级/系统级/透明）、
> 点击方式（合成事件/真人）全都不是原因。
>
> 所以 **IUAM 全程不允许在页面里执行任何 JS**，只允许四个 CDP 域：
> `Accessibility.getFullAXTree`（拿页面标题 + 挂件 iframe）、`DOM.getBoxModel`
> （拿 iframe 在视口里的坐标）、`Input.dispatchMouseEvent`（带轨迹点击）、
> `Network.getCookies`（读 clearance）。挂件 iframe 在**闭源 shadow DOM** 里，
> `DOM.getDocument` 看不见它，只有 AX 树有。
>
> 出口 IP 依然重要（IP 差会提高交互挑战概率），但它不是「过不去」的原因。
>
- `timeout`：不传时用服务端默认（`timeOut` 环境变量，桩模式 29s / 真页面 90s）；传了则覆盖本次预算。

> **完整接口文档（参数、响应结构、错误码、Python/Node/cURL 示例）见
> [`docs/api.md`](docs/api.md)。**

### 鉴权与部署

设置 `API_KEY` 后，所有求解端点都需要凭据。比较过程是常量时间的；鉴权在读取请求体之前完成，
未通过校验的请求不会被缓冲 body。

- `GET /health` 保持公开，方便容器 healthcheck 与负载均衡探活。
- `API_KEY` 未设置（或为空）= 开放的 API；服务启动时会打印警告。
- 逗号分隔的多个值全部有效，便于无停机轮换：`API_KEY="new-key,old-key"`。

```
docker run -d -p 3000:3000 -e API_KEY=$(openssl rand -hex 24) turnstile-solver
```

用 compose 时，`environment.API_KEY` 的默认值是一个**占位密钥**（见 `docker-compose.example.yml`
里的 `CHANGE_ME-...`）。它能让容器开箱即跑，但任何人都猜得到，所以正式部署前务必替换：

```
cp docker-compose.example.yml docker-compose.yml
cp .env.example .env
# 编辑 .env，填入 openssl rand -hex 24 生成的密钥
docker compose up -d
```

取值优先级：shell 环境变量 > 同级 `.env` > compose 里的占位值。
`.env` 已在 `.gitignore` 中，不会被提交。想恢复开放接口，把 compose 里改成 `API_KEY: ""`。

## 工作原理

> 想改代码？架构、模块职责、一次请求的完整流程、两种求解的实现、代理体系、设计约束，
> 见 **[`docs/architecture.md`](docs/architecture.md)**（开发文档）。本节目录只讲对外行为。

常驻两个 Chrome 进程（默认**有头** — 见下）。每次求解在其中之一上创建一个全新的隔离浏览器上下文
（独立 cookie jar，不同求解之间不串味），求解完直接丢弃。

有两条求解路径：

| | 桩模式（默认） | 真页面模式（`TURNSTILE_PAGE_MODE=real`） |
| --- | --- | --- |
| 做法 | 用 `Fetch` 拦截把目标 URL 的主文档替换成一个只渲染 Turnstile 挂件的本地页面 | 真的加载目标页面，找挂件、必要时点它 |
| 优点 | 快（实测 3-5 秒）、不碰目标站的广告 / 表单 / 跳转 | 能处理交互型挂件、需要先点几下的页面 |
| 缺点 | 交互型（managed）挂件点不到复选框 | 慢一些、依赖页面结构；只加载单个页面，处理不了「登录后才出挂件」 |
| 实测 | 靶站 A 5/5、glados 5/6、cuttly 6/6 | 靶站 A 2/2（5s）、B 2/2（4s） |

IUAM 模式思路相同，只是把桩页面换成真实目标页，完成后从 cookie jar 里读 `cf_clearance`。

> **IUAM 的硬规矩：挑战页面里不执行任何 JS。**
>
> 只要在挑战页里 evaluate 过一次（哪怕只是读 `document.title`），CF 就会把
> 这次挑战判成机器人并立即换发一个新的挑战 —— 这就是过去「一直过不去」的
> 根因（之前误判成「出口 IP 信誉差」，见上文对照表）。
>
> 所以 IUAM 的实现只用四个不执行页面 JS 的 CDP 域：
>
> | CDP 域 | 用途 |
> | --- | --- |
> | `Accessibility.getFullAXTree` | 页面标题（RootWebArea 的 name）+ 挂件 iframe 节点 |
> | `DOM.getBoxModel(backendNodeId)` | 挂件 iframe 在页面视口里的坐标 |
> | `Input.dispatchMouseEvent` | 带移动轨迹的点击（凭空出现的一次点击本身就是特征） |
> | `Network.getCookies` | 读 `cf_clearance` |
>
> 挂件 iframe 挂在**闭源 shadow DOM** 里，`DOM.getDocument` / `DOM.querySelector`
> 看不到它，只有 AX 树能看到。Chrome 启动时**不能**带
> `--disable-renderer-accessibility`（否则 AX 树是空的）。
>
> **改 IUAM 代码时的自查清单**：新增任何 `Runtime.*` / `evaluate_*` 调用前，
> 先想一遍「这条命令会不会让 CF 换发新挑战」。拿不到 clearance 时，
> 先用裸 Chrome 手动点一遍做对照 —— 手动能过说明是代码问题，不是 IP 问题。

> **为什么要默认有头**：实测同一批 sitekey、同一条出口 IP，headless 下 Turnstile 会直接走到
> `render,error` / `render,before-interactive`，**不签 token**（headless 0/15、headed 15/15）。
> 容器里没有显示器，镜像的 entrypoint 会自动起一个 Xvfb 虚拟屏幕（`DISPLAY=:99`）。
>
> **为什么不堆反检测旗标**：`--disable-blink-features=AutomationControlled`、
> `--hide-scrollbars` 这类「业界标配」在本项目里是净负面 —— 桩模式加了拿不到 token，
> 真页面模式去掉后靶站 B 从 16.7s 降到 4.0s。堆旗标本身就是特征。

## 环境变量

> 排查记录、方法论、每个问题的根因与解法、以及已知限制，见
> [`docs/turnstile-investigation.md`](docs/turnstile-investigation.md)。
> 下次遇到「拿不到 token」先看那份文档的第 8 节排查顺序。
>
> 架构 / 模块地图 / 请求生命周期 / 代理与指纹的实现细节，见
> [`docs/architecture.md`](docs/architecture.md)。

全部可选，默认值即可开箱使用。`docker-compose.example.yml` 与 `.env.example` 里已列出全部变量
（注释形式，取消注释即生效）。默认值编译进程序，不在镜像里，所以改 compose 不需要重新构建镜像。

**鉴权**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| API_KEY | 未设置 | 求解端点所需的密钥；为空/未设置则 API 开放。支持逗号分隔多 key 轮换 |

**端口与并发**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| PORT | 3000 | 容器内 HTTP 端口 |
| MAX_BROWSERS | 3 | **最大浏览器数**（含默认浏览器），clamp 1..16。1 个是「默认浏览器」（直连或 `DEFAULT_PROXY`）处理无自带代理的请求；剩下的 `MAX_BROWSERS-1` 个是「代理浏览器」（常驻，桥内热替换上游）处理自带代理的请求，**代理并发 = MAX_BROWSERS-1（默认 2）**。旧变量 `BROWSERS` 仍作为别名。**`MAX_BROWSERS=1` 进入串行模式**：单浏览器 + 单桥（上游热替换）+ 单队列，直连 / 自带代理 / `DEFAULT_PROXY` 都走同一个桥、排同一个队，总并发固定 1（详见「扩容」一节） |
| TABS | 10 | 默认浏览器的上下文数（决定「无代理请求」的并发），clamp 1..50 |

**超时与排队（毫秒）**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| timeOut | 桩模式 29000 / 真页面 90000 | **默认失败时间**（毫秒）。客户端请求没带 `timeout` 时用它。单个阶段的预算，不是整条链路硬上限；等 token / 等 `cf_clearance` 这两段是绝对 deadline。真页面模式实测一次干净通过要 15-25s，所以默认放宽到 90s。客户端可用 `?timeout=<秒>`（10-180）覆盖本次预算 |
| QUEUE_TIMEOUT_MS | 20000 | 没等到空闲名额时排队多久，超时返回 429。**代理请求每次含 Chrome 启动/探活开销，队列稍长时建议调大** |
| PROXY_PROBE_TIMEOUT_MS | 5000 | 代理探活超时（毫秒），clamp 1000..30000。自带代理的请求轮流到时先做一次独立短连接探活，失败直接返回 `ERROR_PROXY_UNREACHABLE`、不占浏览器名额 |
| IP_FETCH_TIMEOUT_MS | 2500 | IUAM 顺带探测出口 IP 的预算，0 = 跳过 |

**默认代理**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| PROXY_TLS_INSECURE | 关 | 仅影响 `https://` 代理：置 `1` 时**不校验代理的 TLS 证书**（脏代理常见自签证书）。默认严格校验 |
| DEFAULT_PROXY | 空（不启用） | 给一个代理串（`http://`、`https://`、`socks4://`、`socks5://`，可带 `user:pass@`）。非空时，**所有没显式传 `proxy` 的请求都走这个默认代理**。客户端请求里带了 `proxy` 参数则用客户端的，不用默认。**启用 WARP 时被忽略**（WARP 优先） |

**WARP 出口**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| WARP | 关 | `WARP=1` 开启（`WARP_EXIT` 同义）。开启后**没有自带代理的请求**统一走 Cloudflare WARP 出口：程序用镜像内置的 sing-box 把 WireGuard 协议**转成本地 HTTP 代理**（用户态 gVisor 栈，**不需要 TUN 网卡、不需要 NET_ADMIN**），再把默认浏览器指向它。启用时 `DEFAULT_PROXY` 被忽略；**自带 `proxy` 的请求照旧走各自的代理浏览器，不受影响**。镜像里已内置 `/app/sing-box` |
| WARP_STATE | `./warp-state.json` | 账号/密钥缓存。**文件不存在时自动匿名注册**一个 WARP 账号（无需邮箱/密码），把私钥、peer 公钥、endpoint、`reserved` 写进去，下次启动直接复用 |
| SING_BOX_BIN | 自动查找 | sing-box 可执行文件。查找顺序：本变量 → `PATH` 里的 `sing-box` → `/app/sing-box` → `/usr/local/bin/sing-box` |
| WARP_LOG_LEVEL | warn | sing-box 日志等级（`warn`/`info`/`debug`） |
| WARP_MTU | 1280 | 隧道 MTU，clamp 576..1500 |
| WARP_PORT | 0 | 本地代理监听端口，0 = 自动挑一个空闲端口 |
| WARP_API | Cloudflare 官方 | 匿名注册接口，一般不用改 |

WARP 出口的行为细节：

- 启动时就把隧道拉起来（注册 → 生成 sing-box 配置 → 绑定本地端口 → 探一次出口 IP 写日志），
  所以首请求不吃延迟；**启用了 WARP 但建立失败会直接退出**，不会静默用错出口。
- **启动自检**：本地代理端口就绪**不等于**隧道能用（复用同一账号时可能碰上 CF 侧旧会话
  还没释放，现象是代理秒回 `CONNECT 200`，但所有连接都在 establishment 阶段超时）。所以
  启动时会真探一次流量：探不通就重启 sing-box 重试，第 4 次仍不通就**换一个全新账号
  重新注册**，5 次都不通才报错退出。日志形如 `[WARP] 第 2/5 次探活未通过…`。
- 运行期有看门狗盯着 sing-box，进程挂了自动重启（重启后仍是同一个账号/同一出口）。
- `MAX_BROWSERS=1` 串行模式下同样生效：无代理请求走 WARP，自带代理请求走客户端代理。
- 换容器重建时容器内 `/app/warp-state.json` 会丢，于是会重新匿名注册（功能不受影响）。
  想跨容器复用就把数据卷挂到 `WARP_STATE`（`docker-compose.example.yml` 末尾有示例）。

**浏览器**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| HEADLESS / headless | 关（有头） | 默认有头。实测 headless 会让 Turnstile 从「静默签 token」变成「要求交互」（headless 0/15、headed 15/15），所以默认改成有头。容器里需要显示器：镜像的 entrypoint 会在 `HEADLESS=0` 时自动起 Xvfb。确实想走无头（省内存）就显式设 `HEADLESS=1` |
| PREWARM_BROWSER | 1 | 启动时预热每台 Chrome；0 = 跳过，首次请求承担启动开销 |
| CHROME_BIN / CHROME_PATH | 自动探测 | 浏览器路径，镜像内已内置 `/opt/chrome/chrome` |
| DEVICE_TIMEZONE | Asia/Kolkata | 浏览器时区（指纹的一部分） |
| TURNSTILE_MINIMAL_FLAGS | 1 | 极简启动旗标：只用必需项，不堆 `--disable-*`。实测完整旗标集会累积成可检测特征 |
| TURNSTILE_FULL_FLAGS | 0 | 设为 1 恢复到原来那套 ~45 个旗标（一般不需要） |
| TURNSTILE_EXTRA_FLAGS | 0 | 设为 1 追加 `--disable-blink-features=AutomationControlled`、`--ignore-certificate-errors*`、`--hide-scrollbars`、webrtc 等。**实测这些是净负面**：桩模式加了拿不到 token，真页面模式关掉后靶站 B 从 16.7s 降到 4.0s。只有要走自签证书的 MITM 代理才需要 |
| TURNSTILE_DEVICE_PROFILE | desktop | 三档：`desktop`（Windows UA / `sec-ch-ua ?0` / 1920x1080 / 无触控）、`mobile`（Android 竖屏，固定 Pixel 9 Pro 档案）、`random`（从 `devices.json` 随机挑手机 + 随机 Chrome 版本）。移动指纹 + 假页面 + 真 sitekey 拿不到 token，所以默认桌面。无法识别的值按 `desktop` 处理 |
| TURNSTILE_NO_EMU | 桩模式 all，真页面不生效 | 分组关闭 CDP 覆盖，逗号分隔：`fp,ua,headers,metrics,locale,tz,media,touch` 或 `all`。桩模式默认全关 |
| TURNSTILE_FETCH_ALL | 桩模式 1 | 桩模式拦截所有请求（非 CF 请求直接失败），避免有请求挂住把渲染进程拖死 |

**Turnstile 微调**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| TURNSTILE_NAV_WAIT_MS | 0 | 导航后额外等 `domContentEventFired` 的时间，0 = 不等 |
| TURNSTILE_CLICK_TIMEOUT_MS | 0 | 等待前先探测并点击 widget 的预算，0 = 关闭点击路径 |
| TURNSTILE_CLICK_ACTION_TIMEOUT_MS | 250 | 单次点击动作预算 |
| TURNSTILE_CLICK_INTERVAL_MS | 800 | 两次点击间隔，clamp 100..10000（原来是 30ms，会点死 CDP） |
| TURNSTILE_CLICK_MAX_ATTEMPTS | 20 | 最多点击次数，clamp 1..1000（原来是 240） |
| TURNSTILE_AUTO_CLICK | 1 | 桩模式自动点击。默认开但**先被动后点击**：先静等 `TURNSTILE_CLICK_DELAY_MS` 让 CF 自己签，等不到才点。CF 静默签发的站点一个点击都不会发 |
| TURNSTILE_CLICK_DELAY_MS | 4000 | 首次点击前的静默窗口，clamp 0..60000。**别设成 0**：容器里 CF 常要求交互，但也有些站点会自己签，先等一等能同时兼顾 |
| IUAM_AUTO_CLICK | 1 | IUAM 模式的自动点击开关（不受上一项影响） |
| IUAM_STUB_API_JS | 0 | IUAM 真页面是否用内置缓存的 `api.js` 顶掉真请求。默认 0（走网络）：缓存那份是按固定 sitekey 哈希抓的，顶掉会让挂件永远停在 `Just a moment...` |
| IUAM_VERIFY | 1 | **已废弃**（保留兼容）。IUAM 页面状态判定不再用 evaluate 探针，改成读 AX 树的根节点标题（RootWebArea 的 name）—— 读标题不执行页面 JS |
| IUAM_QUIET_MS | 12000 | 导航后**一次 CDP 命令都不发**的静默窗口，让托管挑战在无干扰下自己跑完。0 = 关闭 |
| IUAM_EVENT_POLL_MS | 5000 | **已废弃**。IUAM 现在固定每 ~900ms 做一次 AX 快照（读标题 + 挂件坐标），不再等事件 |
| IUAM_CLICK_OFFSET | 21,33 | IUAM 挂件里复选框相对 iframe 原点的偏移。CF 的挂件 iframe 固定 300x65，复选框在左侧内缩 ~13px、垂直居中，所以默认 (21,33) |
| IUAM_CLICK_INTERVAL_MS | 1500 | IUAM 模式下点 checkbox 的间隔，clamp 200..10000（比 Turnstile 桩模式的 800ms 更缓） |
| TURNSTILE_TOKEN_POLL_MS | 400 | 桩模式 token 轮询间隔，clamp 100..10000 |
| TURNSTILE_PAGE_MODE | （空） | 设为 `real` 启用真页面模式：加载真实页面并点真实挂件，而不是打桩 |
| TURNSTILE_REAL_PASSIVE_MS | 15000 | 真页面模式：先静等只看 token，超过这个窗口才动鼠标。避免把「自动签发」的挂件点坏 |
| TURNSTILE_REAL_MAX_CLICKS | 8 | 真页面模式的点击预算。**设成 0 会导致一次点击都不发生、必然超时** |
| TURNSTILE_REAL_WINDOW | 1380x1000 | 真页面模式窗口尺寸（内部会转成 Chrome 的逗号格式） |
| TURNSTILE_REAL_VIEWPORT | 1366x900 | 真页面模式视口（CDP emulation，只改视口不改 UA） |
| TURNSTILE_REAL_CLICK_OFFSET | 33 | 点击挂件时的坐标偏移（px） |
| TURNSTILE_REAL_SETBOUNDS | 1 | 是否调用 `Browser.setWindowBounds`。WSLg / Xvfb 上设 0 可避免窗口抖动 |
| TURNSTILE_DUMP_PAGE | 0 | 设为 1 把生成的桩页面写到 `/tmp/stub-page.html`，用于对照排查 |
| TURNSTILE_PARALLELISM | 1 | 一次请求多个 sitekey 时的并行渲染数，clamp 1..8 |
| TURNSTILE_STAGGER_MS | 0 | 多 widget 渲染错峰间隔，上限 500 |

**调试**

| 变量 | 默认值 | 说明 |
|------|--------|------|
| DEBUG | 关 | 设置为任意值即输出每次求解的日志与耗时。其中 `Device profile:` 一行会如实标明档位和**实际生效**的覆盖组（`已应用: ua,headers` / `未应用（NO_EMU=all）`），因为 profile 算出来不等于它会生效 |
| DYNO | local | 只影响 `/health` 响应里的 `dyno` 字段 |
| XVFB_SCREEN | 1920x1080x24 | 仅容器：entrypoint 起的虚拟屏幕尺寸，**必须不小于 `TURNSTILE_REAL_WINDOW`** |

## WARP 出口

不想自己准备代理、又需要一条不容易被 CF 判为「机房 IP」的出口时，用内置的 WARP 出口：

```bash
# 只开这一个开关就行（镜像里已经内置 sing-box）
docker compose run --rm -e WARP=1 -p 3000:3000 solver
# 或者写进 .env / compose：WARP: "1"
```

开启后的行为：

- **没有自带代理的请求**统一走 WARP。程序启动时用 sing-box 把 WireGuard 协议转成本地
  HTTP 代理（用户态 gVisor 栈，**不需要 TUN / NET_ADMIN**，容器普通权限即可），
  然后让默认浏览器指向它。
- **自带 `proxy` 的请求完全不受影响** —— 仍走各自的代理浏览器、用客户端的代理。
- **`DEFAULT_PROXY` 被忽略**（WARP 优先）。
- 首次启动没有配置时**自动匿名注册**一个 WARP 账号（无需邮箱/密码），写进
  `WARP_STATE`，以后直接复用；运行中 sing-box 挂了会被自动拉起。

怎么确认真的生效：启动日志里会有

```
[WARP] 已匿名注册 WARP 账号 xxxxxxxx-...，配置写入 /app/warp-state.json
[WARP] 出口已就绪 127.0.0.1:41234  exit_ip=104.28.225.103
```

`exit_ip` 是 `104.x` / `172.6x` 这类 Cloudflare 地址就说明出口真的是 WARP 了。

> 代价：镜像里多带一个 sing-box（二进制约 73 MB，arm64 实测），启动多几秒做注册/握手。
> 不设 `WARP=1` 时它完全不会被启动。

## 扩容

默认参数下 `MAX_BROWSERS=3`：1 个默认浏览器（`TABS=10`，最多 10 个无代理请求并发）+ 2 个代理浏览器（最多 2 个自带代理的请求并发）。两类是不同的资源，分开排队：

- **无代理请求** → 默认浏览器（直连或 `DEFAULT_PROXY`），靠 `TABS` 并发；
- **自带代理请求** → 空闲的代理浏览器（常驻，桥内热替换上游、不重启 Chrome），并发 = `MAX_BROWSERS-1`；探活失败的代理会被快速跳过（`ERROR_PROXY_UNREACHABLE`），不浪费名额。

### 单浏览器串行模式（`MAX_BROWSERS=1`）

设 `MAX_BROWSERS=1` 时不再区分「默认浏览器 / 代理浏览器」，而是退化成**一桥一浏览器、单队列、总并发 1**：

- 只启动 **1 个浏览器**，它**始终**指向一个本地代理桥（`LocalProxyBridge`）；
- 只保留 **1 个队列**，带不带 `proxy` 的请求都进同一个 FIFO，**按到达顺序排队，总并发固定 1**；
- 每个请求轮流改写桥的上游：**自带代理** → 先探活、通过后把上游换成该代理；**无代理** → 上游设为「直连」，若配置了 `DEFAULT_PROXY` 则设为该默认代理；
- 换上游只 `set_upstream` **不重启 Chrome**（浏览器只启动一次）；探活失败的代理直接返回 `ERROR_PROXY_UNREACHABLE` 并让位下一个，不占浏览器。
- `/health` 报 `capacity=1`。

适用场景：内存很小（如 1–2GB 的 ARM 小板）、或代理质量参差需要严格串行隔离出口的场合。代价是所有请求（含无代理）都被串成一条线，单次失败会拖慢后面的请求。

调大 `MAX_BROWSERS` 就线性放大代理并发。挑战 JS 很吃 CPU，想更快就横向扩展：

```
# 四个副本，各自一个端口（compose 无法把同一宿主机端口发布两次）
docker run -d --name solver-1 --shm-size=1g -p 3000:3000 -e API_KEY=<你的密钥> turnstile-solver
docker run -d --name solver-2 --shm-size=1g -p 3001:3000 -e API_KEY=<你的密钥> turnstile-solver
docker run -d --name solver-3 --shm-size=1g -p 3002:3000 -e API_KEY=<你的密钥> turnstile-solver
docker run -d --name solver-4 --shm-size=1g -p 3003:3000 -e API_KEY=<你的密钥> turnstile-solver
```

4 个容器占用 3000-3003 端口，每个各自一套浏览器池。请求在这几个端口间轮询，吞吐随核数近似线性增长。

单实例并行 20 次（2 浏览器 x 10 上下文）。真实 Linux 机器上约 2-3 秒/次；满载时平均约 5.7 秒
（24 核机器实测 CPM 566，200/200 成功）。

## 许可

MIT，见 LICENSE。本项目基于 [B00H0O/cloudflare-solver](https://github.com/B00H0O/cloudflare-solver)
修改（多架构 ARM 构建 + 接口鉴权）。
