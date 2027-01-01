# 环境变量参考

> 默认值都编译进程序，不在镜像里 —— 改环境变量不需要重新构建镜像，重建容器即可生效。
> 全部可选，不设就用默认值。客户端请求参数优先于这里的服务端设置（例如 `?timeout=`）。

## 鉴权与端口

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `API_KEY` | 未设置 | 求解端点所需的密钥。**未设置/为空 = 开放接口**（启动时打印警告）。支持逗号分隔多 key 轮换：`new-key,old-key`。`/health` 始终公开 |
| `PORT` | `3000` | 容器内 HTTP 监听端口。改这里要同步改 compose 的端口映射右侧 |
| `DYNO` | `local` | 只影响 `/health` 响应里的 `dyno` 字段 |

## 并发

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `MAX_BROWSERS` | `2` | 最大浏览器数（含默认浏览器），clamp 1..16。`>=2`：1 个「默认浏览器」（直连 / `DEFAULT_PROXY` / `WARP`，只接无自带代理的请求）+ `MAX_BROWSERS-1` 个「代理浏览器」；`1`：没有默认浏览器，所有请求走代理车道。旧名 `BROWSERS` 仍可用 |
| `TABS` | `4` | **每个浏览器进程**的最大同时求解任务数，clamp 1..50。总并发 = `MAX_BROWSERS × TABS`（也是 `/health` 的 `capacity`）。一个名额 = 一个独立 `browserContext` + 一个标签页 |
| `PREWARM_BROWSER` | `1` | 启动时先拉起每台 Chrome。设 `0` 可跳过预热，让第一个请求承担启动开销 |
| `QUEUE_TIMEOUT_MS` | `20000` | 没有空闲名额时排队等多久，超时该任务失败为 `ERROR_NO_SLOT_AVAILABLE`（HTTP 仍 200，错误在 `/result` 里） |

> **代理车道按「代理信息」分组**：同一条 `proxy`（scheme/host/port/凭据完全相同）的多个任务会被
> 派到**同一个浏览器**里并行求解（最多 `TABS` 个，超了在这台浏览器上排队），共用同一条出口；
> 不同代理之间互不影响 —— 代理挂在每个任务的 `browserContext` 上（CDP `Target.createBrowserContext`
> 的 `proxyServer`），不是浏览器启动参数，所以同一台浏览器上可以同时跑多个不同代理的标签页。
>
> `MAX_BROWSERS=1` 不再是串行模式：单浏览器也按代理分组并行，上限是 `TABS`（不是 1）。

## 超时

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `timeOut` | `29000` | 默认失败时间（毫秒）。客户端可用 `?timeout=<秒>`（10–180）覆盖。是**每个阶段**的预算，不是整条链路硬上限 |
| `PROXY_PROBE_TIMEOUT_MS` | `5000` | 代理探活超时，clamp 1000..30000。失败直接返回 `ERROR_PROXY_UNREACHABLE`，不占并行名额 |
| `IP_FETCH_TIMEOUT_MS` | `2500` | IUAM 顺带探测出口 IP 的预算，`0` = 跳过 |

## 代理

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `DEFAULT_PROXY` | 空（直连） | 默认出口代理：`http://`、`https://`、`socks4://`、`socks5://`，可带 `user:pass@`。所有**没显式传 `proxy`** 的请求走它；客户端传了则用客户端的。**启用 WARP 时被忽略** |
| `PROXY_TLS_INSECURE` | 关 | 仅影响 `https://`（TLS）代理：置 `1` 时**不校验代理证书**（自签/错位证书的脏代理）。默认严格校验 |

> `https://` 代理是**真的 TLS 握手**（不是把 https 当 http 用）：带凭据时本程序在 context 的
> 本地桥上做 TLS，带鉴权的也支持。

## WARP 出口

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `WARP` | **`1`（默认启用）** | `1` 开启、`0` 关闭（`WARP_EXIT` 同义）。部署模板（`.env.example` / compose）默认就是 `WARP=1`，所以**默认走 WARP**；直接跑二进制、没带配置时要显式 `WARP=1`（代码层不自动启动，fail-closed）。无自带代理的请求统一走 Cloudflare WARP：用镜像内置的 usque 把 WARP 隧道（MASQUE / RFC 9484 CONNECT-IP over QUIC）转成本地 HTTP 代理，**不需要 TUN/NET_ADMIN**。启用时 `DEFAULT_PROXY` 被忽略；自带 `proxy` 的请求不受影响 |
| `WARP_CONFIG` | `./warp-config.json` | usque 自己的配置文件（`private_key` / `endpoint_v4` / `access_token` / `ipv4` / `ipv6`）。不存在时自动跑 `usque register` 匿名注册（无需邮箱密码）。想跨容器复用就挂数据卷 |
| `USQUE_BIN` | 自动查找 | usque 可执行文件。顺序：本变量 → `PATH` → `/app/usque` → `/usr/local/bin/usque` |
| `WARP_DEVICE_NAME` | `cloudflare-solver` | 注册出来的设备名（在 Cloudflare 后台可见，方便区分/清理） |
| `WARP_IPV6` | 关 | `1` = 让 usque 只用 IPv6 去连 MASQUE 端点（`-6`）。双栈线路漂移时用来钉死线路 |
| `WARP_CONNECT_PORT` | `443` | 连 Cloudflare MASQUE 端点用的 UDP 端口。有的网络只放行个别 UDP 端口（实测一例：UDP/443、2408 握手超时，4500 能通），启动自检一直取不到出口 IP 时可以换端口试 |
| `WARP_PORT` | `0` | 本地代理监听端口，`0` = 自动挑空闲端口 |
| `WARP_STATE` | — | 旧名字，仅作 `WARP_CONFIG` 的兼容别名。新部署请用 `WARP_CONFIG` |

> 启动自检是硬条件：本地端口就绪**不算**成功，必须真的从隧道取到出口 IP。取不到就重启 usque
> 重试；第 4 次仍不通会换一个全新账号重注册；5 次都不通直接 `exit(1)`，不会带着死隧道运行。

## 浏览器

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `HEADLESS` | `1` | 默认 = 无头，会自动带上 `TURNSTILE_HEADLESS_TELLS` 的修补（不修补时会被 Turnstile 识别，根因是 UA 里的 `HeadlessChrome`），并配合 GPU/WebGPU 指纹修补；甲骨文 WARP 下 headless 实测真实 Turnstile A/B 6/6 通过。`0` = 有头，容器内由 entrypoint 自动起 Xvfb。也接受小写的 `headless`。Dockerfile 默认 `ENV HEADLESS=1` |
| `TURNSTILE_HEADLESS_TELLS` | 全开 | 仅 `HEADLESS=1` 时生效。headless 痕迹修补的分量：`ua`（UA 里的 `HeadlessChrome` → `Chrome`，落在启动参数上）/ `screen`（虚拟屏幕，见 `HEADLESS_SCREEN`）/ `pointer`（`(pointer: fine)`、`(hover: hover)`）/ `scrollbars`（保留滚动条）/ `audio`（不静音）。`0` = 全关，即原始 headless（过不了，只留作对照）；也可以逗号列表只开几项做单变量实验 |
| `HEADLESS_SCREEN` | `1920x1080` | 仅 headless：虚拟屏幕尺寸（`宽x高`）。headless 自带的屏幕固定是 800x600；有头时屏幕尺寸来自显示服务器 |
| `CHROME_BIN` | 自动查找 | 浏览器可执行文件。镜像内置 `/opt/chrome/chrome`；只有自挂别的 Chrome/Chromium 才需要覆盖。别名 `CHROME_PATH` |
| `AUTO_TIMEZONE` | `1` | 启动时通过当前默认出口（WARP 优先，其次 `DEFAULT_PROXY` / 直连）查询出口 IP 的 IANA 时区，并写入浏览器 context 的 `timezoneId`。默认开启；设为 `0` 关闭自动探测（回到旧固定值）。自带 `proxy` 的任务如需匹配对应地区，请设 `DEVICE_TIMEZONE` 或等待后续按代理探测 |
| `GEO_TIMEOUT_MS` | `5000` | 自动时区查询每个 provider 的超时，clamp 1000..30000；失败依次尝试 `ipinfo.io` / `ipwho.is` / `ipapi.co`，全部失败则不覆盖浏览器原生时区并 warn |
| `DEVICE_TIMEZONE` | 未设置（自动探测） | 固定浏览器时区（IANA，如 `America/Phoenix`）；设置后跳过 `AUTO_TIMEZONE` 自动探测，并即使 `TURNSTILE_NO_EMU=all` 也会应用到 context |
| `XVFB_SCREEN` | `1920x1080x24` | 仅容器且 `HEADLESS=0`（有头）：entrypoint 起的虚拟屏幕尺寸，**必须不小于 `TURNSTILE_WINDOW`** |

### 指纹与旗标

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `TURNSTILE_DEVICE_PROFILE` | `desktop` | `desktop` / `mobile`（无法识别的值一律按 `desktop`）。参数都是代码内置常量；早期那个「从 devices.json 随机挑手机」的 `random` 档已删除 |
| `TURNSTILE_NO_EMU` | `all` | 关掉哪几路 CDP 覆盖（`ua,headers,fp,metrics,locale,tz,media,touch` 或 `all`）。**默认全关**，桩模式和 IUAM 都用浏览器真实指纹；桩模式下**改 UA 单独就是致命的**，见排查文档 §14 |
| `TURNSTILE_MINIMAL_FLAGS` | 关 | 极简旗标集本来就是默认，平时不用设。只有同时设了 `TURNSTILE_FULL_FLAGS=1` 时才有意义：再设本项（`=1`）就把旗标拉回极简集，留作单变量对照 |
| `TURNSTILE_FULL_FLAGS` | `0` | 置 1 改用「业界标配」的完整旗标集（关 GPU、关站点隔离等）。实测净负面：完整旗标集会让 Turnstile 从「静默签 token」变成「要求交互」 |
| `TURNSTILE_WINDOW` | `1380x1000` | 窗口尺寸（`宽x高`）。极简旗标集下会显式传 `--window-size` 把窗口固定住：不传时 Chrome 用显示服务器的默认大小，每次 resize 都会让 Turnstile 挂件重新初始化。设了 `TURNSTILE_FULL_FLAGS=1` 时不生效 |
| `TURNSTILE_EXTRA_FLAGS` | `0` | 置 1 追加一组旧的「标配」旗标（`--disable-blink-features=AutomationControlled`、`--ignore-certificate-errors`、`--hide-scrollbars`、`--enforce-webrtc-ip-permission-check` 等）。默认不追加 —— 实测加了反而拿不到 token；要走自签证书的 MITM 代理时才需要 |
| `WEBRTC_LEAK_PROTECTION` | `1` | 默认给 Chrome 加 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` 与 `--webrtc-ip-handling-policy=disable_non_proxied_udp`，阻止通过代理时 WebRTC 泄漏真实 IP。Chrome 159 实测只加前者仍会泄漏 `srflx`，必须两者同时加；设为 `0` 可关闭 |
| `GPU_SPOOF` | `1` | 默认在每个页面注入 GPU 指纹修补：WebGL `UNMASKED_VENDOR_WEBGL` / `UNMASKED_RENDERER_WEBGL` 与 WebGPU adapter info 使用选择的配置，并保留 `getParameter` 的 native `toString`。设为 `0` 关闭 |
| `GPU_PROFILE` | `random` | 启动时选择的 GPU 配置：`random` = 每次服务启动从通过 Turnstile 的列表随机选一套（启动日志 `[GPU] 使用 GPU 指纹配置：...`）；也可固定 id：`intel-uhd-620` / `intel-uhd-630` / `intel-iris-xe-tgl` / `intel-iris-xe-adl` / `amd-radeon-780m` / `amd-radeon-renoir` / `nvidia-rtx-4060-laptop` |
| `TURNSTILE_FETCH_ALL` | 桩模式 `1` / IUAM 模式 `0` | Fetch 拦截范围（调试用）：`1` = 拦所有请求 |

## Turnstile（打桩）

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `TURNSTILE_NAV_WAIT_MS` | `0` | 导航后额外等待 domContentEventFired 的时间 |
| `TURNSTILE_AUTO_CLICK` | `1` | 自动点击兜底。默认「先被动后点击」：先静等 `TURNSTILE_CLICK_DELAY_MS` 让 CF 自己签，等不到才点 |
| `TURNSTILE_CLICK_DELAY_MS` | `4000` | 首次点击前的静默窗口，clamp 0..60000。**别设成 0** |
| `TURNSTILE_CLICK_TIMEOUT_MS` | `8` | 挂件渲染后，先用 DOM 找一次挂件 iframe、找到就点一下；这是那几条 CDP 命令各自的超时预算（毫秒）。`0` = 关掉这一步（`DOM.enable` 也随之不开）。之后的循环点击由 `TURNSTILE_AUTO_CLICK` 管，不受它限制 |
| `TURNSTILE_CLICK_ACTION_TIMEOUT_MS` | `250` | 单次点击动作（移动/按下/抬起）预算，打桩和 IUAM 共用 |
| `TURNSTILE_CLICK_MAX_ATTEMPTS` | `20` | 最多点几次，clamp 1..1000（打桩的循环点击和 IUAM 共用） |
| `TURNSTILE_TOKEN_POLL_MS` | `400` | 桩模式 token 轮询间隔，clamp 100..10000 |
| `TURNSTILE_PARALLELISM` | `1` | 一次请求含多个 sitekey 时的并行渲染数，clamp 1..8 |
| `TURNSTILE_STAGGER_MS` | `0` | 多个挂件渲染之间的错峰间隔，上限 500 |
| `TURNSTILE_DUMP_PAGE` | 关 | 把生成的桩页面 dump 到 `/tmp/stub-page.html` 便于对照排查 |

## reCAPTCHA v3（`/recaptcha_v3`、`/recaptcha_enterprise_v3`）

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `RECAPTCHA_TOKEN_POLL_MS` | `250` | 桩页面 token 轮询间隔，clamp 50..10000。`TURNSTILE_DUMP_PAGE` 对 reCAPTCHA 桩页面同样生效 |

## IUAM / cf_clearance

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `IUAM_AUTO_CLICK` | `1` | IUAM 是否自动点击挂件（与 `TURNSTILE_AUTO_CLICK` 各自独立） |
| `IUAM_CLICK_INTERVAL_MS` | `1500` | **打桩模式**循环点击的间隔（毫秒），clamp 200..10000。变量名是历史遗留（原来的 `TURNSTILE_CLICK_INTERVAL_MS` 已并入这里）；IUAM 自己的点击节奏不用它，是写死的：挂件位置变了、或距上次点击 ≥10s 才再点 |
| `IUAM_CLICK_OFFSET` | `21,33` | 点击坐标偏移（调试） |
| `IUAM_QUIET_MS` | `12000` | 导航后一次 CDP 命令都不发的静默窗口（毫秒），clamp 0..120000，给 CF 把托管挑战初始化完。挑战页里**执行任何 JS 都会立即换发新挑战**，见排查文档 §16 |
| `IUAM_NO_FETCH` | `0` | 仅诊断用。IUAM 默认就**不开** Fetch 拦截（只有挂了需要 CDP 注入鉴权的代理时才开）。注意**实际效果与名字相反**：置 `1` 是强制打开 IUAM 的 Fetch 拦截，用来复现「开了拦截挂件不出来」的老问题 |
| `IUAM_STUB_API_JS` | `0` | 用启动时缓存的 api.js 顶掉真请求。`1` 会让挂件停在「Just a moment...」，默认走网络 |
| `IUAM_DEBUG_DOM` | 关 | dump 挑战页 DOM（调试） |
| `IUAM_DEBUG_SHOT` | 关 | dump 截图（调试） |

## 日志与调试

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `DEBUG` | 关 | 任意值即开启：每次求解打日志与分阶段耗时，`Device profile:` 一行会如实标明档位和实际生效的覆盖组 |
| `COLUMNS` | 终端宽度 | 覆盖日志的终端宽度（换行计算用） |

---

## 关于「哪些不该动」

- `TURNSTILE_FULL_FLAGS=1`、`TURNSTILE_EXTRA_FLAGS=1`、随意改 `TURNSTILE_NO_EMU`，都属于**实测净负面**，
  具体数据见 [`turnstile-investigation.md`](turnstile-investigation.md)。
- 排查「拿不到 token」按 [`turnstile-investigation.md`](turnstile-investigation.md) §8 的顺序走：
  先用官方 dummy key 和「换个浏览器环境打同一个真 key」做两个对照，分清是代码问题还是 CF 不给这个客户端
  环境签（短时间打了几十上百次挑战之后会这样，连 headed 也会掉，通常过一阵自己恢复），再看 `DEBUG=1`
  的日志和挂件的 `bodyLen`，
  然后查 sitekey 的**域名白名单**（自定义域忘了加进 widget 的 Domains 时，表现是 `websocket read timed out`）。