# Node.js 迁移功能文档（Rust → Node.js + Patchright）

> 本文档先于实现落盘：把当前 Rust 版本的全部对外行为与内部机制列清楚，
> 作为 Node.js 版本的功能清单和验收依据。Node.js 版驱动层使用 `patchright`。
> 源实现：`src/*.rs`（Rust）；接口/配置说明见 `docs/api.md`、`docs/environment-variables.md`、`docs/architecture.md`。

---

## 1. 项目定位与总体行为

- 常驻 HTTP 服务：接收目标 `url`（以及 `sitekey` 等参数），驱动真实浏览器完成：
  1. **Turnstile** 求解，返回 token
  2. **cf_clearance / IUAM** 整页 Cloudflare 挑战，返回 `cf_clearance` 及完整 cookie jar
  3. **reCAPTCHA v3**（经典版 / Enterprise）求解，返回 token
- 对外是**异步任务接口**：提交立即返回 `taskId`，再轮询 `/result?id=<taskId>`。
- 认证可选：设置 `API_KEY` 后除 `/health` 外都需要令牌。
- 默认端口 `3000`；默认无头（`HEADLESS=1`）；默认启用 WARP 出口（部署模板层，代码层需显式 `WARP=1`）。
- 并发容量 = `MAX_BROWSERS × TABS`，`/health` 的 `capacity` 返回该值。
- 浏览器永远使用真实浏览器进程（不是 HTTP 伪造/纯算法）；每个任务使用隔离的 `browserContext`，任务结束即销毁。

---

## 2. HTTP API

### 2.1 路由

所有路由支持 GET 和 POST；其他方法或未知路径 → `404`，响应体仍为 errorId 结构，`errorCode = ERROR_WRONG_PAGEURL`。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET/POST | `/health` | 公开健康检查，返回容量信息 |
| GET/POST | `/turnstile` | 提交 Turnstile 任务，立即返回 `taskId` |
| GET/POST | `/cf_clearance` | 提交整页 Cloudflare 挑战任务，立即返回 `taskId` |
| GET/POST | `/recaptcha_v3` | 提交 reCAPTCHA v3（经典版 key）任务，立即返回 `taskId` |
| GET/POST | `/recaptcha_enterprise_v3` | 提交 reCAPTCHA v3（Enterprise key）任务，立即返回 `taskId` |
| GET/POST | `/result` | 查询任务结果（处理中 / 成功 / 失败） |

响应头包含：

- `Content-Type: application/json; charset=utf-8`
- `X-Dyno: <DYNO 或 local>`
- `Content-Length`
- `Connection: close`
- 401 额外带 `WWW-Authenticate: Bearer realm="turnstile-solver"`

请求体上限 10 MiB；头解析失败/非 UTF-8/超大 body 按连接错误处理。

### 2.2 认证

把 `API_KEY` 按逗号拆分为多个 key（trim、去空）。任一 key 均可。

三种提交方式（优先级从高到低）：

1. `X-API-Key: <key>`
2. `Authorization: Bearer <key>`（scheme 不区分大小写，key 区分）
3. `?api_key=<key>`

- `API_KEY` 未设置或拆分后为空 → 开放接口（启动时打印警告）。
- 未授权/错误 key → HTTP 401，`{"errorId":1,"errorCode":"ERROR_KEY_DOES_NOT_EXIST","errorDescription":"Unauthorized"}`。
- `/health` 永远公开。
- key 比较采用常量时间比较（Node 用 `timingSafeEqual` 或等长循环）。
- 任务按「请求携带的 key」隔离；开放模式下所有任务属于公共池（owner 为空）。

### 2.3 通用参数

GET 从 query 读取；POST 从 JSON body 读取同名参数；POST 若字段缺失可回退到 query。query 需要 URL 解码（`+` 视为空格）。

| 参数 | 必填 | 规则 |
|---|---|---|
| `url` | 是 | 必须以 `http://` 或 `https://` 开头，否则提交时即失败 `ERROR_WRONG_PAGEURL` |
| `sitekey` | Turnstile / reCAPTCHA 必填 | Turnstile 普通字符串；reCAPTCHA 只允许 `[A-Za-z0-9_-]` 且长度 ≤ 128 |
| `action` | 否 | reCAPTCHA 只允许 `[A-Za-z0-9_/]`，非法在提交时拒绝 |
| `cdata` | 否 | 仅 Turnstile 使用 |
| `proxy` | 否 | 支持 `http://`、`https://`、`socks5://`、`socks://`、`socks4://`，可带 `user:pass@`（密码/用户名做 percent-decode）；不写 scheme 默认 http；必须有端口且非 0 |
| `timeout` | 否 | 秒；能解析为整数的值会 clamp 到 `10..180` 并转为毫秒；缺失/非法则用服务端 `timeOut` |

参数校验失败统一返回 HTTP 200、`errorId: 1`、`errorCode: "ERROR_WRONG_PAGEURL"`，`errorDescription` 为具体原因（如 `missing url parameter`、`missing sitekey parameter`、`bad proxy: ...`）。

### 2.4 提交响应

成功受理：

```json
{"errorId": 0, "taskId": "16 位时间戳 hex + 16 位自增 hex 共 32 位"}
```

`taskId` 生成规则可改为 Node 版 `randomBytes`，但必须唯一、字符串形式；保留结果 10 分钟。

### 2.5 `/result` 响应

参数 `id`（或 POST JSON `id`）。缺失 → `ERROR_WRONG_CAPTCHA_ID`。

- 处理中：`{"errorId":0,"status":"processing"}`
- 成功：`{"errorId":0,"status":"ready","solution":{...},"elapsed_time":"<秒，两位小数>"}`
- 失败：`{"errorId":1,"errorCode":"...","errorDescription":"..."}`
- 不存在 / 不属于当前 key / 过期：`ERROR_WRONG_CAPTCHA_ID`，描述 `task not found, not yours, or expired`

`solution` 字段按模式：

**Turnstile**：`{"token":"1...."}`
**reCAPTCHA v3**：`{"token":"03AF..."}`
**cf_clearance**：

```json
{
  "cf_clearance": {"name":"cf_clearance","value":"...","domain":"","path":"/"},
  "userAgent": "...", "user_agent": "...",
  "ip": "1.2.3.4",
  "cookies": [
    {"name":"cf_clearance","value":"...","domain":"","path":"/"},
    {"name":"__cf_bm","value":"...","domain":"","path":"/"}
  ]
}
```

- `cf_clearance` 仅在拿到时输出；若页面已经进站但目标站不下发 clearance，也按成功返回，但不带 `cf_clearance` 字段。
- `cookies` 是整个 cookie jar 的 `name/value` 列表（空则不输出）。
- `userAgent` 和 `user_agent` 同时输出同一个真实 UA。
- `ip` 来自浏览器访问出口 IP 探测接口；探测失败时用 `127.0.0.1` 占位（Node 版可保留该行为）。

### 2.6 `/health` 响应

```json
{"status":"ok","dyno":"local","capacity":8,"available":8,"active":0}
```

- `capacity = MAX_BROWSERS × TABS`
- `available = capacity - min(active, capacity)`
- `active`：当前正在执行的任务数（包含排队/求解中的任务，最大显示到 capacity）
- `dyno` 取 `DYNO` 环境变量，默认 `local`

### 2.7 错误码表

| errorCode | HTTP | 说明 |
|---|---|---|
| `ERROR_KEY_DOES_NOT_EXIST` | 401 | 缺少/错误 API key |
| `ERROR_WRONG_PAGEURL` | 200 / 404 | 参数错误、未知路径等 |
| `ERROR_WRONG_CAPTCHA_ID` | 200 | taskId 缺失/不存在/不属于当前 key/过期 |
| `ERROR_CAPTCHA_UNSOLVABLE` | 200 | 求解超时、页面错误、浏览器内部错误等 |
| `ERROR_NO_SLOT_AVAILABLE` | 200 | 排队超过 `QUEUE_TIMEOUT_MS` |
| `ERROR_PROXY_UNREACHABLE` | 200 | 客户端带 proxy 的探活失败（不占用求解名额） |

---

## 3. 配置项（环境变量）

实现时尽量保持同名同默认值；默认值写死在代码中，环境变量优先。

### 3.1 服务与鉴权

| 变量 | 默认 | 行为 |
|---|---|---|
| `PORT` | 3000 | HTTP 监听端口 |
| `API_KEY` | 空 | 逗号分隔多个 key；空 = 开放 |
| `DYNO` | local | `/health` 的 dyno 字段及响应头 `X-Dyno` |
| `DEBUG` | 关 | 任意值开启详细日志（请求路由、阶段耗时、浏览器/代理信息等） |

### 3.2 并发与队列

| 变量 | 默认 | 行为 |
|---|---|---|
| `MAX_BROWSERS` | 2 | 浏览器进程数，clamp 1..16；旧别名 `BROWSERS` |
| `TABS` | 4 | 每浏览器最大同时求解任务数，clamp 1..50 |
| `PREWARM_BROWSER` | 1 | 启动后预热浏览器（布尔） |
| `QUEUE_TIMEOUT_MS` | 20000 | 获取每浏览器名额的等待上限；超时 `ERROR_NO_SLOT_AVAILABLE` |

`MAX_BROWSERS >= 2`：1 个默认浏览器 + `MAX_BROWSERS-1` 个代理车道浏览器；`MAX_BROWSERS=1`：不设默认浏览器，直连/默认代理请求也走代理车道。

### 3.3 超时

| 变量 | 默认 | 行为 |
|---|---|---|
| `timeOut` | 29000 | 默认求解预算（毫秒）；客户端 `timeout` 秒优先 |
| `PROXY_PROBE_TIMEOUT_MS` | 5000 | 代理探活超时，clamp 1000..30000 |
| `IP_FETCH_TIMEOUT_MS` | 2500 | cf_clearance 探测出口 IP 的预算；0 = 跳过 |

### 3.4 代理与出口

| 变量 | 默认 | 行为 |
|---|---|---|
| `DEFAULT_PROXY` | 空 | 默认出口代理；仅作用于无自带 proxy 的请求；解析失败打印警告并忽略 |
| `PROXY_TLS_INSECURE` | 关 | `https://` 代理不校验证书（Node/Patchright 版尽力支持） |
| `WARP` / `WARP_EXIT` | 部署模板默认 1；代码层默认 0 | 启用 WARP：无自带代理的请求走 usque 本地 HTTP 代理；启用时忽略 `DEFAULT_PROXY` |
| `WARP_CONFIG` | `./warp-config.json` | usque 配置路径；旧别名 `WARP_STATE` |
| `USQUE_BIN` | 自动查找 | 顺序：`USQUE_BIN` → PATH 的 `usque` → `/app/usque` → `/usr/local/bin/usque` |
| `WARP_DEVICE_NAME` | cloudflare-solver | 匿名注册设备名 |
| `WARP_IPV6` | 关 | 传 `-6` 给 usque，只走 IPv6 |
| `WARP_CONNECT_PORT` | 443 | usque 连接 MASQUE 端点的 UDP 端口 |
| `WARP_PORT` | 0 | 本地代理监听端口；0 自动挑空闲端口 |

WARP 行为：配置文件不存在/无 `private_key`/`access_token` → `usque register -a -n <device>`；启动 `usque l4-http-proxy`；等待本地端口；严格探测出口 IP；最多 5 次重试，第 4 次前重新注册账号；全部失败 → **进程退出（fail-closed）**；运行期对 usque 做看门狗重启。启用 WARP 时 `DEFAULT_PROXY` 被忽略；代理车道任务的自带 proxy 不受影响。

### 3.5 浏览器

| 变量 | 默认 | 行为 |
|---|---|---|
| `HEADLESS` / `headless` | 1 | 默认无头；0 有头（容器 entrypoint 负责 Xvfb） |
| `CHROME_BIN` / `CHROME_PATH` | 自动查找 | 浏览器可执行文件；Patchright Node 版使用 `executablePath` |
| `TURNSTILE_WINDOW` | 1380x1000 | 窗口尺寸；极简/默认旗标集下固定窗口 |
| `TURNSTILE_FULL_FLAGS` | 0 | 1 = 使用旧的完整旗标集 |
| `TURNSTILE_MINIMAL_FLAGS` | 0 | 与 FULL_FLAGS 同设时拉回极简旗标 |
| `TURNSTILE_EXTRA_FLAGS` | 0 | 1 = 追加旧「标配」反检测旗标（默认不加） |
| `TURNSTILE_HEADLESS_TELLS` | 全开 | headless 痕迹修补：`ua` / `screen` / `pointer` / `scrollbars` / `audio` 或逗号列表；`0` 全关 |
| `HEADLESS_SCREEN` | 1920x1080 | headless 虚拟屏幕尺寸 |
| `TURNSTILE_DEVICE_PROFILE` | desktop | `desktop` / `mobile`（其它值回落 desktop） |
| `TURNSTILE_NO_EMU` | all | 关闭哪些 CDP/指纹覆盖：`ua,headers,fp,metrics,locale,tz,media,touch` 或 `all` |
| `DEVICE_TIMEZONE` | Asia/Kolkata | 指纹时区（仅启用相应覆盖时生效） |
| `XVFB_SCREEN` | 1920x1080x24 | 容器有头模式 entrypoint 的虚拟屏 |
| `TURNSTILE_DUMP_PAGE` | 关 | 把生成的桩页面写到 `/tmp/stub-page.html` 并打日志 |

> Patchright 版说明：Patchright 负责反 CDP 检测；Node 版仍保留上述参数解析/兼容，但默认 `TURNSTILE_NO_EMU=all`（不叠加 Playwright 指纹覆盖）。

### 3.6 Turnstile 与 reCAPTCHA

| 变量 | 默认 | 行为 |
|---|---|---|
| `TURNSTILE_NAV_WAIT_MS` | 0 | 导航后额外等待时间 |
| `TURNSTILE_AUTO_CLICK` | 1 | 自动点击兜底 |
| `TURNSTILE_CLICK_DELAY_MS` | 4000 | 首次点击前静默窗口，clamp 0..60000 |
| `TURNSTILE_CLICK_TIMEOUT_MS` | 8 | 初始点击探测（毫秒）；0 = 关闭 |
| `TURNSTILE_CLICK_ACTION_TIMEOUT_MS` | 250 | 单次点击动作超时预算 |
| `TURNSTILE_CLICK_MAX_ATTEMPTS` | 20 | 最大点击次数，clamp 1..1000 |
| `TURNSTILE_TOKEN_POLL_MS` | 400 | 桩模式 token 轮询间隔，clamp 100..10000 |
| `TURNSTILE_PARALLELISM` | 1 | 同一请求多个 sitekey 时并行渲染数，clamp 1..8 |
| `TURNSTILE_STAGGER_MS` | 0 | 多挂件渲染错峰，上限 500 |
| `TURNSTILE_FETCH_ALL` | 桩模式 1 / IUAM 0 | Fetch 拦截范围（调试） |
| `RECAPTCHA_TOKEN_POLL_MS` | 250 | reCAPTCHA 桩页面 token 轮询间隔，clamp 50..10000 |

### 3.7 IUAM / cf_clearance

| 变量 | 默认 | 行为 |
|---|---|---|
| `IUAM_AUTO_CLICK` | 1 | 自动点击挂件 |
| `IUAM_CLICK_INTERVAL_MS` | 1500 | 桩模式循环点击间隔，clamp 200..10000 |
| `IUAM_CLICK_OFFSET` | 21,33 | 挂件内点击偏移（调试） |
| `IUAM_QUIET_MS` | 12000 | 导航后静默窗口，clamp 0..120000 |
| `IUAM_NO_FETCH` | 0 | 诊断用：1 强制开启 IUAM Fetch 拦截（变量名与效果相反） |
| `IUAM_STUB_API_JS` | 0 | 用缓存 api.js 顶掉真请求（默认走网络） |
| `IUAM_DEBUG_DOM` | 关 | dump 挑战页 DOM |
| `IUAM_DEBUG_SHOT` | 关 | dump 截图 |

### 3.8 其他

| 变量 | 默认 | 行为 |
|---|---|---|
| `COLUMNS` | 终端宽度 | 日志换行宽度（Node 版可忽略/用于格式化） |
| `TURNSTILE_UPDATE_INTERVAL_MS`（Node） | 21600000 | 启动时拉取 Turnstile api.js，之后按此间隔更新；对应 Rust 内部 6h 常量 |

---

## 4. 运行时架构

### 4.1 模块划分（Rust 现状）

| 模块 | 职责 |
|---|---|
| `main.rs` | 环境变量、WARP 启动、SolverPool 创建、预热、脚本更新、HTTP server、信号处理 |
| `server.rs` | HTTP 解析、路由、鉴权、参数解析、响应拼装、内置 JSON |
| `tasks.rs` | taskId → Processing/Ready/Failed，10 分钟 TTL，owner 隔离 |
| `solver.rs` | SolverPool、车道调度、并发门、三种求解、桩页面、Fetch 拦截、代理探活 |
| `browser.rs` | Chrome 启停、启动旗标、headless 修补、CDP、click/AX、页面上下文创建 |
| `proxy.rs` | ProxyConfig 解析、LocalProxyBridge、代理探活、SOCKS 握手 |
| `warp.rs` | usque 注册/启动/探活/看门狗 |
| `fingerprint.rs` | 桌面/移动 profile、UA/Client Hints、指纹覆盖脚本 |
| `ws.rs` | 手写 WebSocket 客户端（Rust 专用） |
| `tui.rs` | 启动 banner 与日志格式化 |
| `docker/entrypoint.sh` | headless 或 Xvfb 启动包装 |

### 4.2 请求生命周期

1. HTTP 连接 → 先读 headers → 鉴权（未授权不读 body）→ 读 body（≤10MB）→ 路由。
2. 提交路由解析参数（`build_job`）→ `TaskStore` 登记 `Processing`（记录 owner、创建时间、清理过期任务）→ 立即返回 `taskId`。
3. 后台执行 `SolverPool.solve(job)`：
   - 若请求无自带 proxy 且有默认浏览器 → 默认浏览器车道
   - 否则 → 代理车道（按有效 proxy identity 分组）
   - 确定 timeout：客户端 `timeout*1000` 优先，否则池默认 `timeOut`
   - 获取该浏览器自己的 `TABS` 名额（FIFO 等待，超时 `QUEUE_TIMEOUT_MS`）
   - 代理车道且请求带 proxy：先独立探活，失败立刻返回 `ERROR_PROXY_UNREACHABLE`
   - 为任务创建隔离 `browserContext`（context 级 proxy）+ 页面；执行求解；`finally` 销毁 context
   - 成功产出 `SolveOutcome`；失败映射错误码
4. `/result` 查任务：Processing / Ready / Failed / NotFound；TTL 10 分钟，按 owner 隔离。

### 4.3 浏览器池与并发

- 每个浏览器进程对应一个 Patchright `Browser`/持久化 context 实例（Node 版建议使用持久化 browser 或浏览器实例，任务级 `newContext`）。
- 每个浏览器单独有一个「名额池」= `TABS`；同一浏览器最多同时跑 `TABS` 个任务。
- 默认浏览器处理无自带 proxy 的请求（直连 / `DEFAULT_PROXY` / WARP）。
- 代理车道有 `MAX_BROWSERS-1` 个浏览器（`MAX_BROWSERS=1` 时用 1 个）：
  - 选择优先级：① 已绑定该 proxy identity 的浏览器；② 空闲且未绑定；③ 空闲（改绑）；④ 全部忙 → 选择负载最低者。
  - 同 proxy identity 的任务聚在同一浏览器并行；但 proxy 实际挂在 **context** 上，因此同浏览器混用不同代理不会串味。
- `MAX_BROWSERS=1` 时无默认浏览器，直连/默认代理请求也走代理车道，identity 为 `"direct"` 或默认代理 identity。
- 容量：`capacity = MAX_BROWSERS × TABS`；`active` 记录所有求解中任务数；`/health` 的 `available = capacity - min(active, capacity)`。
- 名额释放必须放在 `finally`，保证异常/超时也归还。

### 4.4 代理

- 解析规则：`scheme://[user[:pass]@]host:port[/...]`；scheme 为空默认 http；`socks`/`socks5` 统一 `socks5`；支持 IPv6 `[::1]:port`；凭据 percent-decode。
- identity：`scheme://host:port|username|password`。
- Chrome 不支持内联凭据代理，Rust 版对「带 username」或 `socks*` 启动本地代理桥，把带凭据/socks 上游转成 `127.0.0.1` 无鉴权 HTTP 代理。
- Node/Patchright 版优先使用 Patchright/Playwright 的 `context`/`proxy` 参数；若目标环境不支持带凭据/socks 的 context 级代理，则用 Node 实现等价本地代理桥（HTTP CONNECT / SOCKS4/5）。
- `DEFAULT_PROXY` 与 WARP 只作用于默认浏览器/无自带 proxy 的任务。
- 代理探活：对客户端自带 proxy（包括 http/https/socks）做独立短连接探测，超时 `PROXY_PROBE_TIMEOUT_MS`；失败不占并发名额。
- 交互协议：HTTP CONNECT 隧道、SOCKS4/5 握手；`https://` 代理需 TLS 到代理再 CONNECT，证书校验默认严格，`PROXY_TLS_INSECURE=1` 关闭校验。

### 4.5 WARP 出口

- 启动顺序：`find_usque_binary()` → 配置可用性检查 → 必要时 `usque register -a -n <device>` → 循环（最多 5 次）：找空闲本地端口 → 启动 `usque l4-http-proxy`（带配置/监听端口/IPv6/连接端口参数）→ 等待端口日志/连接就绪 → 严格探活（访问出口 IP）→ 成功则设 `defaultProxy = http://127.0.0.1:<port>`；第 4 次尝试前强制重新注册；全失败则退出。
- 看门狗：usque 子进程退出后自动重启（重启时使用同一配置/端口或重新选端口）；停止时杀掉子进程。
- Node 版用 `child_process.spawn` 管理 usque，保持相同日志与 fail-closed 行为。

---

## 5. 三种求解流程

### 5.1 Turnstile（桩模式）

1. 生成桩页面 `build_challenge_html(sitekeys, action, cdata)`：
   - 每个 sitekey 渲染 `parallelism` 个 `div.cf-turnstile`（300x65），加载
     `https://challenges.cloudflare.com/turnstile/v0/api.js?onload=__tsRenderTurnstile&render=explicit`
   - `window.turnstile.render` 回调写入 `window.__tsTokens[index]` 和 `input[name="ts-response"]`
   - 所有 token 到齐后 resolve `window.__tsTokenPromise`。
2. 用 Patchright `page.route`/`context.route` 拦截：
   - 目标 URL 的主文档（匹配 host/路径，允许 query/fragment、尾部斜杠、scheme 差异）→ `route.fulfill` 返回桩页面（HTML）。
   - `api.js` 可用本地缓存脚本 fulfill（Rust 版默认缓存，失败回退网络）；其他 Cloudflare 请求放行；
     非 Cloudflare 且非目标请求默认 abort（对应 `TURNSTILE_FETCH_ALL=1` 行为；可由环境变量调整）。
   - 对于不具备路由拦截的浏览器/驱动，退化为直接加载桩页面（但优先路由拦截）。
3. 导航到目标 `url`（实际主文档被替换为桩页面）。
4. 等待 token：
   - 先检查 `window.turnstile` 和 token；轮询间隔 `TURNSTILE_TOKEN_POLL_MS`。
   - 默认先静默 `TURNSTILE_CLICK_DELAY_MS`（4s）让 Turnstile 自动签发；等不到再点击。
   - 点击前先找挂件目标（iframe/Turnstile 容器/隐藏 input 所在父元素/宽 290-310 的 div），计算点击坐标（中心/左侧偏移 +30px），用鼠标移动→按下→随机 50-99ms→抬起。
   - 最多点击 `TURNSTILE_CLICK_MAX_ATTEMPTS` 次，间隔 `IUAM_CLICK_INTERVAL_MS`；`TURNSTILE_AUTO_CLICK=0` 不点击。
   - 超过预算（客户端 timeout 或 timeOut）→ 返回 `ERROR_CAPTCHA_UNSOLVABLE`，错误信息包含诊断。
5. 返回 token（单 sitekey 取 `solution.token`）。

兼容/细节：
- `TURNSTILE_CLICK_TIMEOUT_MS=0` 关闭初始点击探测。
- `TURNSTILE_NAV_WAIT_MS` 导航后额外等待。
- `TURNSTILE_PARALLELISM` / `TURNSTILE_STAGGER_MS` 控制多挂件并行与错峰。
- `TURNSTILE_DUMP_PAGE` 输出桩页面。
- 解析 URL 主机名要兼容 `http`/`https` 与端口；主文档匹配要剥离 query/fragment 和尾部 `/`（已合并 PR #2 的行为）。

### 5.2 reCAPTCHA v3（`/recaptcha_v3` 与 `/recaptcha_enterprise_v3`）

1. 路由决定 edition：`/recaptcha_v3` = classic（`api.js` + `grecaptcha`）；`/recaptcha_enterprise_v3` = enterprise（`enterprise.js` + `grecaptcha.enterprise`）。
2. 参数校验：sitekey `[A-Za-z0-9_-]{1,128}`；action 若传入则 `[A-Za-z0-9_/]*`；url 必填 http/https。
3. 只拦截目标 host 的 Document 请求并替换为桩页面：
   ```html
   <script src="https://www.google.com/recaptcha/{api.js|enterprise.js}?render=SITEKEY&onload=__rcExecute" async defer></script>
   ```
   桩页面定义 `__rcExecute` → `api.ready(() => api.execute(SITEKEY, {action}))` → `window.__rcToken` / `window.__rcErrors` / `__rcEvents`。
4. 其他请求（Google 脚本/iframe/CSP 等）必须正常联网，不拦截；只对目标主文档 fulfill。
5. 轮询 `window.__rcToken`（T:）或 `__rcErrors`（E:），间隔 `RECAPTCHA_TOKEN_POLL_MS`（250ms）；超时错误信息包含页面现场诊断（readyState、href、api 是否可用、iframe 数、事件时间线、错误）。
6. 不点击、不做点击探测、不开启 DOM/Accessibility 特化。
7. 成功后返回 `solution.token`；不做本地分数校验/不调用 siteverify。

### 5.3 IUAM / cf_clearance

目标：加载真实页面，通过 Cloudflare 整页挑战（Just a moment... / Verify you are human），拿到 `cf_clearance` 及 cookie jar。

1. 导航到目标 URL；默认不做指纹/UA 覆盖（`TURNSTILE_NO_EMU=all`）。
2. 静默窗口 `IUAM_QUIET_MS`（默认 12s）内不发额外评估命令，让托管挑战初始化。
3. 检查循环（约每 900ms，直到 deadline）：
   - 读取页面标题（可用 Patchright `page.title()` / 无 JS 方式；Node 版需注意挑战页不要频繁 evaluate）。
   - 标题不像挑战（非空且不含 `Just a moment`、`Verify you are human` 等标志）→ 视为进站：
     - 读取 `context.cookies()` 得到 `cf_clearance` 与整个 cookie jar。
     - 连续两轮进站且无 `cf_clearance`（部分站点不发）也返回成功（不带 cf_clearance）。
   - 否则查找可见挂件 iframe（宽≥150 高≥40，取面积最大者），按 `IUAM_CLICK_OFFSET` 默认 `(21,33)` 点击；挂件位置变化 >4px 或距上次点击 ≥10s 才重点；最多 `TURNSTILE_CLICK_MAX_ATTEMPTS` 次；`IUAM_AUTO_CLICK=0` 禁用。
   - 长时间（~30s）无挂件 → reload 一次（最多 2 次）。
4. 成功时：
   - 取当前页面 UA（`browser.version()`/页面真实 UA；Rust 用 `Browser.getVersion`），保留该 UA。
   - 探测出口 IP（`api.ipify.org?format=json` / `api64.ipify.org?format=json` / `icanhazip.com` / `checkip.amazonaws.com`），超时 `IP_FETCH_TIMEOUT_MS`，失败填 `127.0.0.1`。
   - 返回 `cf_clearance`、完整 cookie jar、`userAgent`/`user_agent`、`ip`。
5. 失败：
   - 期间见到过 clearance 但挑战始终未清除 → `ERROR_CAPTCHA_UNSOLVABLE`，描述 `IUAM clearance obtained but challenge never cleared`。
   - 否则超时描述 `IUAM timed out waiting for cf_clearance`。
6. 限制：cf_clearance 绑定出口 IP + UA；客户端重放必须用同一出口和 UA。

---

## 6. 浏览器启动与 Patchright 映射

Rust 版（Chromium CDP）要点：

- 默认无头；`HEADLESS=0` 有头。
- 默认极简旗标（不关 GPU、不关站点隔离、不加 `--disable-*` 群）；`TURNSTILE_FULL_FLAGS=1` 才回旧完整集（含 `--disable-site-isolation-trials`、`--disable-gpu` 等）。
- 固定窗口 `TURNSTILE_WINDOW`（默认 1380x1000，逗号格式）。
- Linux 容器：`--no-sandbox --no-zygote --ignore-gpu-blocklist --use-gl=angle --use-angle=gl-egl`（WebGL 必须可用，参考 investigation §24）。
- headless 修补：UA 中的 `HeadlessChrome` → `Chrome`（进程级 `--user-agent`）；`--screen-info` 固定屏幕；Blink pointer/hover 修补；保留滚动条、不静音。
- 不启用指纹覆盖（默认 `TURNSTILE_NO_EMU=all`）；`TURNSTILE_DEVICE_PROFILE=desktop/mobile` 仅用于 profile 计算。
- Chrome 可执行文件搜索：`CHROME_BIN`/`CHROME_PATH` → 常见路径 → 报错提示。

Node.js + Patchright 版映射：

- 使用 `patchright` 的 `chromium.launch({ headless, executablePath, args })`（或 `launchPersistentContext`，按并发/context 需求选择）。
- Patchright 自身提供反 CDP 检测（`Runtime.enable` 等）；保留关键旗标：
  - Linux 容器加 `--no-sandbox --no-zygote --disable-dev-shm-usage --ignore-gpu-blocklist --use-gl=angle --use-angle=gl-egl`。
  - 窗口尺寸 `--window-size=...`（逗号）。
  - 默认极简旗标；兼容 `TURNSTILE_FULL_FLAGS`/`TURNSTILE_MINIMAL_FLAGS`/`TURNSTILE_EXTRA_FLAGS` 解析（可保留行为）。
  - 无头 UA 修补：Patchright/Playwright 的无头 UA 通常已非 HeadlessChrome；仍需检查 `browser.version()` 与页面 UA；保留 `TURNSTILE_HEADLESS_TELLS` 开关至少控制窗口/屏幕/滚动条/pointer 修补。
- 每个任务 `browser.newContext({ proxy?, userAgent?, viewport?, screen?, locale?, timezoneId?, ... })`；context 关闭即释放 cookie。
- 代理：优先用 `newContext({ proxy: { server, username, password } })`；如需本地桥则 Node 实现（`net`/`tls` 连接上游，HTTP CONNECT / SOCKS 握手），并把 context 的 proxy server 指向 `127.0.0.1:<port>`。
- 任务级点击/等待使用 Playwright API：
  - `page.route('**/*', handler)` + `route.fulfill` / `route.continue` / `route.abort`
  - `page.mouse.move` / `down` / `up` / `click`（可加随机 50–99ms 按住）
  - `page.waitForTimeout` / 轮询 `page.evaluate`
  - cookies：`context.cookies()`
  - UA：`page.evaluate(() => navigator.userAgent)` 或 `browser.version()`；注意 IUAM 避免过度 evaluate，可优先用 `page.title()`、`page.locator`/`frame` 等。
- 进程信号：SIGINT/SIGTERM 关闭浏览器和 usque，退出码 0。
- 日志：尽量对齐 Rust 关键日志前缀（`[System]`、`[WARP]`、`[Browser]`、`[Solve]`、`[StubPage]`、`[Updater]`、`[HTTP]`、`[IUAM]`、`[Recaptcha]`、`[Click]`、`[Input]`），便于排障。

---

## 7. 部署与构建（现状与 Node 迁移）

Rust 现状：

- `Dockerfile`：debian bookworm-slim 多阶段构建；运行层安装官方 Google Chrome（amd64/arm64 下载 google-chrome-stable，armv7 回退 Debian chromium）与 Mesa/LLVM/ICU 等依赖；内置 usque；`EXPOSE 3000`；`HEALTHCHECK` 访问 `/health`；默认 `CHROME_BIN=/opt/chrome/chrome`（指向 `/opt/google/chrome/chrome`）；ENTRYPOINT `/app/entrypoint.sh`。
- `docker/entrypoint.sh`：`HEADLESS=1` 直接运行；`HEADLESS=0` 启动 Xvfb（清理残留锁）再运行。
- `docker-compose.example.yml`：镜像 `ghcr.io/kyuphoenix/cloudflare-solver:latest`，`env_file: .env`，端口 `3000:3000`，`init: true`，`shm_size: 1gb`，`restart: unless-stopped`；`.env.example` 列出全部变量（含 WARP 默认开启注释）。
- `.github/workflows/docker.yml`：手动 `workflow_dispatch`，构建 linux/amd64+arm64 并推 GHCR；`latest` 仅默认分支打，附加 `sha-<commit>` 和自定义 tag。

Node 迁移要求：

- 提供 `package.json`（pnpm 管理）、`src/` JS 模块、启动脚本 `pnpm start`。
- 依赖 `patchright`（npm），可附带 `patchright` 浏览器安装说明（`npx patchright install chromium` 或 `CHROME_BIN` 指向系统 Chrome）。
- Docker 化可作为后续步骤：基于 Node 镜像安装 Chromium/Patchright 浏览器与 usque，保留 `/health`、`EXPOSE 3000`、`entrypoint` 有头 Xvfb 逻辑。
- 保留靶站与测试脚本目录 `tools/test-sites`（不迁移）。

---

## 8. 非目标 / 已知限制（与 Rust 版一致）

- 不实现前置 WAF + Turnstile 的组合自动求解（需客户端先 `/cf_clearance` 再同出口/UA 重放）。
- 不支持 reCAPTCHA v2（交互复选框）。
- 不提供余额/计费系统。
- 不保证 Turnstile 分数、不乐观预测 Cloudflare 风控；失败返回 `ERROR_CAPTCHA_UNSOLVABLE`。
- 不自动推送 git/远程；部署与构造发布由外部完成。
- `cf_clearance` 返回的 cookie `domain` 目前为空串、`path` 为 `/`（兼容保持）。
- Turnstile 多 sitekey 属于内部/高级能力（接口目前单 sitekey），保留桩页面多 token 逻辑但 Node API 先对齐单 sitekey。


---

## 9. Node.js 实现验收清单

- [x] 端口/健康检查：`GET /health` 返回 `status/dyno/capacity/available/active`；响应头 `X-Dyno`。
- [x] 鉴权：三种钥匙、多 key、开放模式、401 响应与 `WWW-Authenticate`。
- [x] 路由：GET/POST 全部端点；404/未知方法 errorId 结构。
- [x] 参数校验：url/sitekey/action/cdata/proxy/timeout 全部规则；POST body 与 GET query；错误码。
- [x] 任务：立即 taskId；processing/ready/failed；TTL 10 分钟；按 owner 隔离；过期清理。
- [x] 并发：`MAX_BROWSERS`/`TABS`、默认浏览器/代理车道、`MAX_BROWSERS=1`、同 proxy 分组、队列超时。
- [x] 代理：http/https/socks4/socks5 解析；带凭据；context 级代理；探活失败 `ERROR_PROXY_UNREACHABLE` 且不占名额。
- [x] WARP：usque 查找/注册/启动/就绪/严格探活/失败退出/看门狗；`WARP=1` 覆盖 DEFAULT_PROXY。
- [x] Turnstile：桩页面、路由拦截、token 轮询、静默窗口、点击兜底、超时错误。
- [x] reCAPTCHA v3：classic/enterprise 两路由、只拦目标文档、execute 桩页面、token/错误诊断。
- [x] IUAM：真实页面、静默窗口、标题检测、挂件点击、reload、cf_clearance+cookie jar+UA+ip；两种失败错误描述。
- [x] 环境变量：上面列出的全部变量解析/默认值/边界 clamp。
- [x] 日志：关键前缀与 DEBUG 模式；启动 banner/容量信息（文本可调整）。
- [x] 测试：用本地靶站/现有 targets.env 至少验证 `/health`、鉴权、参数错误、Turnstile/reCAPTCHA 任务流程与 task 生命周期。
- [x] 文档：`docs/nodejs-migration.md` 与实际实现一致；README 增补 Node 运行说明（可选）。


---

## 10. Node.js 实现备注（实际落地情况）

- 实现目录：`package.json`、`pnpm-lock.yaml`、`src/`（ESM JavaScript）；旧 Rust 源码移入 `legacy-rust/` 供对照。
- 驱动：`patchright`（npm 1.66.1），API 与 Playwright 兼容；每个浏览器 worker 常驻，每个任务 `browser.newContext()` 隔离，结束关闭。
- **Patchright 的 `page.evaluate` 运行在隔离世界**（看不到页面 `window.__tsTokens` / `window.__rcToken` 等全局变量）：
  - Turnstile 桩页面原本就写 `input[name="ts-response"]`，可直接读 DOM 验证 token。
  - reCAPTCHA 桩页面增加了 `input[name="rc-token"]`、`input[name="rc-errors"]`、`pre#rc-events`，通过 DOM 读 token/错误/诊断；`window.__rcToken` 仍保留。
- 路由拦截使用 `page.route('**/*')` + `route.fulfill/continue/abort`：
  - Turnstile 只对主文档 fulfill 桩页面，`api.js` 用启动时抓取/缓存的脚本 fulfill；
  - reCAPTCHA 只对目标 host 的 `document` 请求 fulfill 桩页面，其它（Google 脚本/iframe）全部 continue；
  - IUAM 默认不注册路由，只有 `IUAM_STUB_API_JS=1` 时才拦截 api.js。
- 代理：使用 Patchright context 级 `proxy: {server, username, password}`；`probeProxy` 用 Node `net`/`tls` 独立实现 HTTP CONNECT / SOCKS4 / SOCKS5 探活，返回出口 IP；未额外实现 Rust 版本地代理桥（先依赖 Patchright/Chromium 自身代理实现；如遇 `https://` 代理兼容问题再在 Node 侧补桥）。
- WARP：`src/warp.js` 使用 `child_process` 调 usque，流程/重试/第 4 次重注册/严格探活/fail-closed/看门狗与 Rust 版对齐。
- 指纹：在 `src/browser.js` 保留 `TURNSTILE_DEVICE_PROFILE`、`TURNSTILE_NO_EMU`、`DEVICE_TIMEZONE` 等解析与 context 覆盖映射；默认 `NO_EMU=all` 不叠加覆盖，依赖 Patchright 与真实浏览器指纹。
- headless 启动修补（`f049669` 补回）：`TURNSTILE_HEADLESS_TELLS` 默认全开；`TURNSTILE_HEADLESS_TELLS=ua` 时先无头探测浏览器自身 UA，把 `HeadlessChrome` 替换为 `Chrome` 后通过进程级 `--user-agent` 重启（覆盖顶层、OOPIF iframe 和请求头）；`screen` 传 `--screen-info`；`pointer` 传 `--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2`。
- Turnstile 点击：通过 DOM（`.cf-turnstile` / iframe / token input 父元素）计算挂件坐标，`page.mouse` 移动→按下→50–99ms 随机→抬起；默认先静默 `TURNSTILE_CLICK_DELAY_MS` 再点，最多 `TURNSTILE_CLICK_MAX_ATTEMPTS` 次。
- IUAM：`page.title()` / `page.locator('iframe')` 读取标题与挂件盒子，`context.cookies()` 读整个 cookie jar；出口 IP 用同 context 新页面访问 ipify/icanhazip/checkip 探测；成功/失败错误文案与 Rust 版一致。
- 2026-12-31 本机 Windows 实测（Patchright + 本机 Chrome 159）：
  - `HEADLESS=0`：Turnstile 假 key ✅、真 key A/B ✅、reCAPTCHA classic/enterprise v3 ✅、cf_clearance ✅（约 32s）；
  - `HEADLESS=1`：Turnstile 假 key ✅、reCAPTCHA classic/enterprise v3 ✅；真 Turnstile A/B ❌（挂件 iframe 未出现，超时）；
  - 结论：在 Windows 上真实 Turnstile 需要 `HEADLESS=0` 有头窗口；生产容器请通过 Xvfb 走有头模式（`HEADLESS=0`）。


### 10.1 2026-12-31 甲骨文 arm64 复测

- 构建：在甲骨文 aarch64 本机执行 `docker build --platform linux/arm64` 成功（`cf-node-headless:arm64`），非 x86 交叉构建。
- `HEADLESS=1` + 显式测试代理（`TEST_PROXY`）：`/turnstile` 真 sitekey A 通过，11.1s 返回 `1.` token；证明 headless 启动修补生效。
- `HEADLESS=1` + `WARP=1`：当前外网侧的 Turnstile 挂件显示 `Verification failed / Troubleshoot`，等待 token 超时失败；轮换到 `104.28.237.111`、`104.28.205.111`、`104.28.237.112` 三个 WARP 出口均失败。同一时刻旧 Rust `latest` 镜像经 WARP 也失败，说明不是 Node 版独有。
- `HEADLESS=0` + WARP：同样失败；`HEADLESS=0` + `TEST_PROXY`：11s 级成功。

### 10.2 2026-12-31 甲骨文出口迭代结论

- WARP（免费 WARP，AS13335）所有已测出口（104.28.x，含不同 MASQUE endpoint 与账号重注册）均触发 Turnstile 客户端错误 **600010**；widget 直接显示 `Verification failed / Troubleshoot`，网页搜索确认 2026-12-25 后 Cloudflare 检测更新导致大量 600* 循环，共享 WARP/VPN/机房 IP 属于高风险。旧 Rust `latest` 镜像同一时刻经 WARP 也失败。
- 甲骨文直连（AS31898）同样失败；`HEADLESS=0` 有头也失败，排除 headless 单独因素。
- 使用 URnetwork/BringYour 住宅代理出口成功：`edge-1` 出口为英国 BT 住宅 IP（31.94.72.110），`HEADLESS=1` 下真 sitekey A/B 约 9–11s 通过；同一 token 的可用 edge 还有 0/3/4/7/8（不同住宅 IP）。原先的 `edge-0` 在多轮测试后也被 600010 标记，需要轮换 IP。
- 住宅代理仅作为对照实验验证浏览器链路，不是目标方案；按用户明确要求，目标必须是 **WARP 出口 IP 拿 token**，因此已撤回住宅代理配置。
- 生产当前配置（甲骨文）：镜像本地 tag 指向 f049669 的 arm64 构建，`HEADLESS=1`、`WARP=1`、未设置 `DEFAULT_PROXY`。

### 10.3 2026-12-31 WARP 出口专项迭代（全部失败，错误 600010）

目标：只接受通过 WARP 出口 IP 获取 Turnstile token，不以住宅代理成功替代。

已尝试的方法：

1. **WARP MASQUE / QUIC（l4 HTTP 代理）直连**
   - 出口 IP：`104.28.205.111`、`104.28.205.112`、`104.28.237.111`、`104.28.237.112`
   - 多次匿名重新注册 WARP 账号轮换出口
   - 结果：Turnstile 回调 `600010` / 页面 `Verification failed`

2. **不同 MASQUE endpoint**
   - `162.159.198.2`、`162.159.198.3`、`162.159.199.2`、`162.159.199.3`
   - 以及其它 `162.159.x` endpoint 探测
   - 结果：可连通的 endpoint 出口仍落在 WARP 同一地址池，仍是 `600010`

3. **WARP HTTP/2 over TCP**
   - `usque http-proxy --http2`，出口 `104.28.205.111`
   - 结果：`600010`

4. **WARP SOCKS5（支持 UDP）**
   - `usque socks`，出口 `104.28.205.111` / `104.28.205.112`
   - 结果：`600010`

5. **不同地区 WARP 出口（英国）**
   - 通过英国代理转发 WARP HTTP/2
   - 出口 IP：`104.28.192.66`、`104.28.192.67`、`104.28.218.24`、`104.28.224.66`、`104.28.250.24`
   - 结果：仍全部 `600010`

6. **强制 IPv4-only WARP**
   - 自建 DNS 过滤 AAAA，避免 IPv6 出口
   - 出口 `104.28.205.112`
   - 结果：约 5 秒即 `600010`

7. **WARP 账号 / 设备模型差异**
   - 默认 PC 模型、Android 模型分别注册
   - 结果：出口仍是 `104.28.205.112` / `2a09:bacx::`，仍 `600010`

8. **浏览器与页面矩阵（同一 WARP 出口）**
   - Patchright Chromium：`HEADLESS=1`（含 UA/screen/pointer 修补）与 `HEADLESS=0` + Xvfb
   - Camoucat Firefox：有头 Xvfb
   - Turnstile stub 页面与真实原型页面
   - 结果：全部 `600010`；其中 Camoucat 也在约 6.3 秒收到 `error 600010`

9. **旧 Rust 镜像对照**
   - 甲骨文旧 Rust `latest` 镜像经 WARP 同时失败

10. **网络与对照证据**
    - WARP 隧道正常：`api.ipify.org` 返回 WARP IP，`cdn-cgi/trace` 显示 `warp=on`
    - Turnstile 的 `/pat/` 请求返回 401，随后 widget 报 `600010`
    - 同一浏览器、同一时间换非 WARP 对照出口可以成功，说明浏览器链路本身可用，失败来自 WARP 出口被 Turnstile 拒绝

结论：当前可获得的免费 Cloudflare WARP 出口（多账号、多 endpoint、QUIC/HTTP2/SOCKS、IPv4/IPv6、不同地区、Chromium/Firefox、headless/headed、真实/stub 页面）均被 Turnstile 判定为 `600010`，尚未通过 WARP IP 拿到 token。后续若继续 WARP 方向，需要尝试 WARP+、Zero Trust WARP（team token / JWT）或其它地区的独立 WARP 出口。

### 10.4 2027-01-01 Obscura stealth 内核试验（失败，错误 300030）

目标：按用户要求把浏览器内核换成 [Obscura](https://github.com/h4ckf0r0day/obscura) 的 stealth 版本，验证能否完成 Turnstile。

环境与对照：

- 甲骨文 arm64，`obscura-aarch64-linux-stealth.tar.gz`（v0.3.0，73.9 MB）
- 使用 BringYou 住宅代理 `edge-4` 作为非 WARP 对照，避免把 WARP 出口变量混入引擎测试

CLI 实测（真实 Turnstile 测试站 A）：

- `obscura --proxy ... fetch "$TS_URL_A" --stealth --timeout 60 --wait 25 --screenshot ...`
  - 页面加载成功，`window.turnstile` 存在；`render` 执行并返回 widget id：`+0ms render cf-chl-widget-*`
  - 但 `.cf-turnstile` 容器内只有 `<div><div></div><input type="hidden" name="cf-turnstile-response"></div>`，`document.querySelectorAll('iframe').length === 0`
  - 约 43.2 秒后报 `[Cloudflare Turnstile] Error: 300030`，widget 空白卡住；日志中出现 `Ignored message from unexpected source ...`
  - 12 秒 / 15 秒时诊断：`iframes=[]`，说明 challenge iframe 从未创建
- 去掉 `--stealth` 复测：同样 `iframes=[]`、容器为空、只有 widget id 被创建，排除 stealth tracker 拦截因素
- 引擎指纹探针（example.com）：UA 伪装为 Windows Chrome 145，`navigator.webdriver=false`，`navigator.userAgentData` 有值；但 `canvas.getContext('webgl')` 与 `webgl2` 都返回空（WebGL 不可用），`platform=Win32`、`languages=en-US,en`

CDP / Patchright 兼容性：

- `obscura serve --port 9333 --stealth --proxy ...` 可启动；Patchright `chromium.connectOverCDP('ws://127.0.0.1:9333/devtools/browser')` 可以连接
- 用 `.tmp/obscura-cdp.mjs` 跑桩页面流程：connected 0.04s、goto 1.51s；`api.js`、`challenge-platform` 请求均 200
- 66 秒后 `outcome=TIMEOUT`：`iframes=0`、`tokenInputs=1`、`cfToken` 空、无 error-callback；因为始终没有 iframe，也无法执行点击兜底

原因与结论：

- 与 Obscura 上游已知问题一致：issue #844（WebGL 返回 null + Turnstile challenge iframe never created，v0.3.0 仍复现）以及 issue #2172（v0.3.0 Turnstile iframe 空、300030 / timeout）
- 失败点不在 WARP / 代理，也不在 stealth 拦截或 CDP 接入，而在 Obscura 引擎本身：`turnstile.render()` 没有创建 challenge iframe，且 arm64 构建无 WebGL，Challenge JS 无法推进，最终返回 `300030`
- 当前不适合改 `src/` 接入 Obscura；应等待上游修复 #844 / WebGL（#1507）后再复测

### 10.5 2027-01-01 环境真实性审计与修复（HEADLESS=0 + WebRTC + 自动时区）

审计基线（甲骨文生产镜像，`HEADLESS=1` + WARP）：

- BrowserLeaks WebGL：Unmasked Vendor `Google Inc. (Mesa/X.org)`，Unmasked Renderer `ANGLE (Mesa/X.org, llvmpipe (LLVM 15.0.6 128 bits), OpenGL ES 3.2)`，确认 Mesa 软件渲染；WebGL/WebGL2 支持，WebGL2 扩展 30 项；Canvas Signature 连续刷新 3 次均为 `D94A67780A85EF37404A89BA9A594163`（6636 bytes / 937 colors / 220×30），稳定无噪声。
- BrowserScan：初始指纹真实性 80%，报 `Different time zones -10%`（IP 为 `America/Phoenix`，浏览器为 `UTC`）和 `IP addresses are different -10%`；WebRTC/STUN 泄漏 Oracle 真实 IP `129.146.103.60`。
- CreepJS：Lies = 0（无 Hook 撒谎）；WebRTC 同样泄漏真实 IP。

修复：

- `HEADLESS=0`（生产 compose 显式设置 + `AUTO_TIMEZONE=1` + `WEBRTC_LEAK_PROTECTION=1`）；entrypoint 自动启动 Xvfb，Chrome 以有头模式运行。
- WebRTC：`src/browser.js` 默认同时追加 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` 与 `--webrtc-ip-handling-policy=disable_non_proxied_udp`。Chrome 159 实测只加 `force-` 仍会泄漏 `srflx`；两个同时加后 `RTCPeerConnection` 候选为空。`WEBRTC_LEAK_PROTECTION=0` 可关闭。
- 时区：新增 `src/geo.js` + `src/proxy.js::fetchTextViaProxy`；服务启动时通过当前默认出口（WARP → `DEFAULT_PROXY` → 直连）走代理查询 `ipinfo.io` / `ipwho.is` / `ipapi.co` 的 IANA 时区，写入所有 browser context 的 `timezoneId`（即使 `TURNSTILE_NO_EMU=all` 也生效）。`AUTO_TIMEZONE=1` 默认开启；`DEVICE_TIMEZONE` 可固定覆盖；`GEO_TIMEOUT_MS` 默认 5000；全部失败则 warn 并保留浏览器原生时区。

修复后复测（同一 WARP 出口）：

- BrowserScan：指纹真实性 **100%**；`Time Zone Based on IP` / `Time Zone` / `Time From Javascript` 均为 `America/Phoenix`（GMT-0700）；`WebRTC = disabled`、`WebRTC STUN = disabled`；Bot Detection `NoDetection`。
- `RTCPeerConnection` STUN 探针：候选数为 0。
- CreepJS：Lies = 0；WebRTC host/STUN 均 blocked；时区 `America/Phoenix` / Mountain Standard Time；Headless 区块仍显示 `chromium: true`、`44% like headless`、`0% headless`、`0% stealth`（无实际 HeadlessChrome UA/webdriver）。
- 生产部署：甲骨文 `cloudflare-solver` 重建后健康；日志显示 `[entrypoint] headed 模式，已启动 Xvfb`、`[Timezone] 根据当前出口 IP 自动设置时区：America/Phoenix`、`[Browser] Launching ... (headless=false)`，Chrome 进程参数包含两项 WebRTC 防泄漏旗标。

### 10.6 2027-01-01 官方 Google Chrome arm64 替换与 Web Scraper Bot Check

- 原镜像使用 Chrome for Testing arm64：Web Scraper Bot Check 的 `Popular Browser` 报 `Detected chromium browser`（`navigator.userAgentData.brands` 缺少 `Google Chrome` brand），总计 `Failed! (6 failed)`。
- 将 Dockerfile 改为安装官方 Google Chrome stable（amd64/arm64 官方 .deb；armv7 仍回退 Debian chromium），并补齐 `libgtk-3-0 libvulkan1 libxcb1 libglib2.0-0 libcurl4 libudev1 xdg-utils` 依赖；`/opt/chrome/chrome` 指向 `/opt/google/chrome/chrome`。
- 官方 Chrome arm64 版本：`159.0.8154.112`；`navigator.userAgentData.brands` 现为 `Google Chrome 159` / `Chromium 159` / `Not/A)Brand 8`；`fullVersionList` 含 `Google Chrome 159.0.8154.112`。
- Web Scraper Bot Check（WARP + `HEADLESS=0` + timezone America/Phoenix）：
  - `Popular Browser`：✅ `chrome`（由 fail 变 success）
  - `CDP detection with a click within cross domain iframe and screenX, screenY check`：✅ success；`page.mouse` 与 frame locator 点击均回传 `screenY≈497/498 (>100)`，未直接识别 Patchright/CDP
  - 整体：`Failed! (5 failed)`，剩余失败为 HTTP3（WARP 代理 HTTP/2）、OS Platform（Linux x86_64）、GPU vendor/renderer（Mesa llvmpipe 软件渲染）、WebGPU unavailable
- 生产镜像已重建并替换为官方 Chrome arm64 镜像，容器健康，启动日志仍为 Xvfb 有头 + 自动时区 America/Phoenix + 两项 WebRTC 防泄漏旗标。

### 10.7 2027-01-01 GPU/WebGPU 指纹修补：WARP 出口恢复拿到 Turnstile token

- 问题：容器内 Chrome 只能走 Mesa llvmpipe，Web Scraper Bot Check 报 `GPU vendor = Google Inc. (Mesa/X.org)`、`GPU renderer = ANGLE (Mesa/X.org, llvmpipe (LLVM 15.0.6 128 bits), OpenGL ES 3.2)`、`WebGPU unavailable`。
- 实现：新增 `src/gpu-spoof.js`，在 `BrowserWorker.newContext` 里通过 `context.addInitScript(buildGpuSpoofScript())` 注入（默认 `GPU_SPOOF=1`，可设 0 关闭）：
  - WebGL1/WebGL2 的 `getParameter` 对 `UNMASKED_VENDOR_WEBGL` (0x9245) / `UNMASKED_RENDERER_WEBGL` (0x9246) 返回 `Google Inc. (Intel)` / `ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6 (Core Profile) Mesa 23.3.6)`；其余参数与真实渲染不变。
  - 修补 `Function.prototype.toString`，让 `Function.prototype.toString.apply(gl.getParameter)` 仍精确返回 `function getParameter() { [native code] }`。
  - WebGPU：有真实 `navigator.gpu` 时包装 `requestAdapter()` 的 adapter.info；Linux 容器没有 `navigator.gpu` 时定义 `Navigator.prototype.gpu` 假对象，返回 `vendor=intel` / `architecture=gen-9` / `device=0x5917` / `description=Intel(R) UHD Graphics 620 (KBL GT2)` 的 adapter，并实现最小 `requestDevice()` 桩。
- 调试注意：Patchright 的 `page.evaluate()` 运行在隔离世界，直接读 `window.turnstile` / `window.__tsEvents` 会看不到主世界；主世界脚本能正常看到注入结果。验证 GPU/页面脚本应通过页面内联脚本写 DOM，再读 DOM 或看页面自身检查结果。
- Web Scraper Bot Check 复测（官方 Chrome arm64 + Xvfb + WARP + timezone America/Phoenix）：
  - `GPU vendor`：✅ `Google Inc. (Intel)`
  - `GPU renderer`：✅ `ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6 (Core Profile) Mesa 23.3.6)`
  - `GPU context getParameter.toString`：✅ `function getParameter() { [native code] }`
  - `WebGPU availability`：✅ `WebGPU available`
  - `WebGPU vendor`：✅ `intel`
  - 整体：`Failed! (2 failed)`，只剩 HTTP3（WARP 本地代理 HTTP/2）与 OS Platform（Linux x86_64）。
- Turnstile 真实 sitekey 复测（生产容器，WARP 出口 `104.28.205.112`，此前同一出口 0/4 失败）：
  - 临时容器：A 3/3、B 3/3 全部 `ready`，A 5.3–7.6s，B 7.3–7.6s；`/verify` 均 `ok=true`，B 的 `actionMatch=true` / `cdataMatch=true`。
  - 生产容器：A 2/2、B 2/2 全部 `ready`（4.8–8.2s），`/verify` 均 `ok=true`。
  - WAF 自定义域 `ts-a.kyuhou.org` / `ts-b.kyuhou.org` 也能在 4.9s / 7.4s 拿到 token（`/verify` 被 WAF 返回 HTML，未做 JSON 校验）。
- 生产镜像已重建并替换（备份 tag `ghcr.io/kyuphoenix/cloudflare-solver:nodejs-chrome-20270101`），容器 `healthy`；`/health` capacity=8 available=8。
- 结论：补齐 GPU/WebGPU 指纹后，**WARP 出口已能通过真实 Turnstile A/B 并拿到可验证 token**；此前 §10.3 的 WARP 全失败结论已被本版本覆盖。

### 10.8 2027-01-01 默认启动模式改回 headless

- 补齐 GPU/WebGPU 指纹后，headless 与 headed 都能通过真实 Turnstile；将默认启动模式改回 **headless**（`HEADLESS=1`）：
  - `src/config.js` 默认 `headless=true`、`docker/entrypoint.sh` 默认 `HEADLESS=1`；
  - Dockerfile 增加 `ENV HEADLESS=1`，容器默认无头启动；
  - 生产 compose 不再覆盖为 `HEADLESS: "0"`，改用默认/`HEADLESS: "1"`；需要排障时可显式设 `HEADLESS=0`（entrypoint 自动起 Xvfb）。
- 甲骨文临时容器 `HEADLESS=1` + `GPU_SPOOF=1` + `WARP=1`（出口 `104.28.205.111`）复测：
  - dummy sitekey：`ready`，3.88s；
  - site A 3/3、site B 3/3 全部 `ready`，耗时 4.79–7.30s；`/verify` 全部 `ok=true`，B 的 `actionMatch=true` / `cdataMatch=true`。
  - 日志确认 `[entrypoint] headless 模式（HEADLESS=1）`、`Launching default: /opt/chrome/chrome (headless=true)`、headless UA 修补生效、点击兜底触发。

### 10.9 2027-01-01 多套 GPU 配置与启动随机选择

- `src/gpu-spoof.js` 新增 GPU 配置列表 `GPU_PROFILES`，启动时由 `GPU_PROFILE` 选择（默认 `random`）：
  - `random`：每次服务启动随机选一套，并在启动日志打印 `[GPU] 使用 GPU 指纹配置：<id>（<name>）`；
  - 固定 id：`intel-uhd-620`、`intel-uhd-630`、`intel-iris-xe-tgl`、`intel-iris-xe-adl`、`amd-radeon-780m`、`amd-radeon-renoir`、`nvidia-rtx-4060-laptop`。
- 候选逐套测试（官方 Chrome arm64 + `HEADLESS=1` + `WARP=1`，每套测 site A + site B，全部经 `/verify` 校验）：

| GPU 配置 id | WebGL vendor / renderer | WebGPU vendor | Turnstile A + B 结果 |
| --- | --- | --- | --- |
| `intel-uhd-620` | Google Inc. (Intel) / UHD 620 (KBL GT2) | intel | ✅ A ok / B ok |
| `intel-uhd-630` | Google Inc. (Intel) / UHD 630 (CFL GT2) | intel | ✅ A ok / B ok |
| `intel-iris-xe-tgl` | Google Inc. (Intel) / Iris Xe (TGL GT2) | intel | ✅ 首轮 A 超时（偶发）；重试 A 2/2 + B 1/1 通过 |
| `intel-iris-xe-adl` | Google Inc. (Intel) / Iris Xe (ADL GT2) | intel | ✅ A ok / B ok |
| `amd-radeon-780m` | Google Inc. (AMD) / Radeon 780M | amd | ✅ A ok / B ok |
| `amd-radeon-renoir` | Google Inc. (AMD) / Radeon Graphics (Renoir) | amd | ✅ A ok / B ok |
| `nvidia-rtx-4060-laptop` | Google Inc. (NVIDIA) / RTX 4060 Laptop | nvidia | ✅ A ok / B ok |

- 7 套均通过 Turnstile，已全部加入 `GPU_PROFILES` 列表；`GPU_PROFILE=random` 启动测试随机选中 `intel-iris-xe-tgl`，A/B 均通过并校验 `ok=true`（B `actionMatch=true` / `cdataMatch=true`）。
- 启动随机选择发生在 `loadConfig()`，同一进程内所有浏览器 context 共用同一套配置。
