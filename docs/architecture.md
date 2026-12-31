# 开发文档：架构与实现

> 面向要改代码的人。讲清楚三件事：**系统怎么搭起来的、一次请求怎么走完、三种求解各自怎么实现**，
> 以及**代理/指纹这两块最容易踩坑的地方**。
>
> 配套阅读：
> - `README.md` —— 怎么跑、API 怎么用、环境变量全表
> - `docs/api.md` —— 接口细节（参数、响应、错误码、示例）
> - `docs/turnstile-investigation.md` —— 每一个坑的排查过程与证据（改代码前强烈建议先扫一遍）

> **迁移说明（Node.js）**：当前主实现已迁移到 Node.js + Patchright，功能清单与实现映射见 [`nodejs-migration.md`](nodejs-migration.md)。本文档保留原 Rust 实现（源码在 `legacy-rust/`）的架构说明，用于对照。

---

## 目录

1. [一句话定位](#1-一句话定位)
2. [代码地图](#2-代码地图)
3. [运行时架构](#3-运行时架构)
4. [一次请求的完整生命周期](#4-一次请求的完整生命周期)
5. [求解模式一：Turnstile 桩模式（默认）](#5-求解模式一turnstile-桩模式默认)
6. [求解模式二：IUAM / cf_clearance](#6-求解模式二iuam--cf_clearance)
7. [代理体系](#7-代理体系)
8. [指纹 / 设备 Profile](#8-指纹--设备-profile)
9. [并发、容量与队列](#9-并发容量与队列)
10. [关键环境变量速查](#10-关键环境变量速查)
11. [代码导航：想改 X 去哪看](#11-代码导航想改-x-去哪看)
12. [设计约束与坑（DO / DON'T）](#12-设计约束与坑do--dont)
13. [调试与测试入口](#13-调试与测试入口)
14. [自建靶站（测试目标）](#14-自建靶站测试目标)

---

## 1. 一句话定位

一个**常驻 HTTP 服务**：收到 URL（+ sitekey）后，**驱动一个真实的 Chrome**去把
Cloudflare 的 Turnstile / 整页挑战（IUAM）过掉，返回 `token` 或 `cf_clearance` cookie；
同样的桩页面手法也能出 reCAPTCHA v3 token。

- 纯 Rust，**依赖极少**：JSON 解析、WebSocket、HTTP server、BASE64、SOCKS 握手仍是手写的；
  TLS 客户端用 `rustls` + `webpki-roots`（只为一个用途：跟 `https://` 代理握手），
  Cloudflare WARP 隧道交给镜像内置的 usque 进程。
- 原则：**能用经过检验的成熟依赖就别手写**（密码学尤其）；只有没有合适依赖、或实现确实简单时才自己写。
- Chrome 通过 **CDP（Chrome DevTools Protocol）**驱动，不是 Puppeteer/Playwright。
- 对外是**异步任务接口**：提交立即返回 `taskId`，再轮询 `/result`。

---

## 2. 代码地图

| 文件 | 行数级 | 职责 |
|---|---|---|
| `src/main.rs` | ~330 | 入口：读环境变量、建 `SolverPool`、预热浏览器、起 Turnstile 脚本定时更新器、起 HTTP server、装信号处理 |
| `src/server.rs` | ~1010 | HTTP server（手写）、路由、API key 鉴权、参数解析、`solution` 响应拼装、**内置 JSON 解析器（`mod json`）** |
| `src/tasks.rs` | ~140 | 异步任务层：`taskId → Processing/Ready/Failed`，10 分钟 TTL，按 API key 隔离 |
| `src/solver.rs` | ~3400 | **核心**：`SolverPool`（浏览器池/并发调度）、`run_solve_on_cdp`（一次求解的编排）、三种求解实现、桩页面生成、Fetch 拦截处理 |
| `src/browser.rs` | ~1590 | `ChromeWorker`（启停 Chrome、headless 特征修补、建/销毁上下文页）、`DevTools`（CDP 收发：`call`/`click`/`ax_snapshot`/`click_with_path` 等）、找 Chrome 可执行文件 |
| `src/proxy.rs` | ~1290 | `ProxyConfig` 解析；**本地代理桥 `LocalProxyBridge`**（把 Chrome 说不懂的代理转成 `127.0.0.1` 上的无鉴权代理，手写 SOCKS4/5、HTTP CONNECT）。一个桥固定服务一个上游代理，按需为某个 tab 的 `browserContext` 起一个 |
| `src/warp.rs` | ~480 | **WARP 出口**：调 `usque register` 匿名注册账号、拉起并看门狗看守 `usque l4-http-proxy`，把 WARP 隧道（MASQUE / QUIC）转成本地 HTTP 代理（无 TUN / 无 NET_ADMIN） |
| `src/fingerprint.rs` | ~440 | 设备 profile 库、UA / Client Hints / 指纹脚本生成（Turnstile 桩模式用；IUAM 不用） |
| `src/ws.rs` | ~304 | 手写 WebSocket 客户端（CDP 走它） |
| `src/tui.rs` | ~224 | 启动 banner |
| `docker/entrypoint.sh` | — | 容器入口：默认无头不起 Xvfb；`HEADLESS=0` 时自动起 Xvfb 虚拟屏 |

---

## 3. 运行时架构

```
                         ┌──────────────────────────── main thread ───────────────────────────┐
                         │  读 env → SolverPool::new → prewarm()                                │
                         │  spawn: Turnstile 脚本更新线程（每 6h curl 一次 api.js）             │
                         │  server::serve(port)                                                 │
                         └──────────────────────────────────┬──────────────────────────────────┘
                                                            │ accept
                                       ┌────────────────────▼────────────────────┐
                                       │  thread-per-connection（手写 HTTP）      │
                                       │  route: /health /turnstile /cf_clearance │
                                       │         /recaptcha_v3                    │
                                       │         /recaptcha_enterprise_v3 /result │
                                       └────────────────────┬────────────────────┘
                                                            │ submit
                                       ┌────────────────────▼────────────────────┐
                                       │  TaskStore（Mutex<HashMap>）             │
                                       │  taskId → {Processing|Ready|Failed}      │
                                       │  每个任务起一个后台 thread 跑 solve       │
                                       └────────────────────┬────────────────────┘
                                                            │ solve()
      ┌─────────────────────────────────────────────────────▼──────────────────────────────────────────────────┐
      │    SolverPool                                                                                          │
      │      default_gate: FairGate(TABS)          // 默认浏览器自己的 TABS 个名额                             │
      │      default_worker: Option<Mutex<ChromeWorker>>  // 默认浏览器（MAX_BROWSERS>=2；直连/默认代理/WARP） │
      │      proxy_lane: ProxyLane                  // MAX_BROWSERS-1 个代理浏览器（=1 时就是那唯一一个）      │
      │         └─ ProxyBrowser { manager, gate: FairGate(TABS), active, group }   // 每浏览器一份名额         │
      │                                                                                                        │
      │     solve(): 选车道 → acquire 该浏览器自己的名额 gate(TABS) → create_context_page(ctx 级 proxy)        │
      │      代理请求：先 probe_proxy 探活（失败直接 ERROR_PROXY_UNREACHABLE、当场让位）→ 按代理身份进组       │
      │      → DevTools.connect(页面 ws) → run_solve_on_cdp() → dispose_context_page()                         │
      └──────────────────────────────────────┬─────────────────────────────────────────────────────────────────┘
                                             │ 每个浏览器背后
                              ┌──────────────▼──────────────┐      ┌─────────────────────────────┐
                              │  Chrome 进程（--remote-debugging-port）│ ─── │  CDP over WebSocket（ws.rs） │
                              │  ├─ browser-level CDP（Target.*）      │      └─────────────────────────────┘
                              │  └─ 每个 tab 一个隔离 BrowserContext   │
                              └──────────────────────────────┘
```

**关键设计**

- **浏览器常驻、上下文一次性**：Chrome 进程启动一次就复用；每次求解在它上面
  `Target.createBrowserContext` 建一个**全新隔离上下文**（独立 cookie jar），求解完
  `disposeContextPage` 丢弃。这样并发请求之间 cookie 不串味，又不用反复启停 Chrome。
- **`TABS` 是「**每个浏览器进程的并发上限**」**：每个浏览器（默认浏览器 + 每个代理浏览器）
  各自一个 `FairGate(TABS)`；总并发上限 = `MAX_BROWSERS × TABS`，就是 `/health` 的 `capacity`。
- **代理是「上下文级」而不是「浏览器级」**：`create_context_page(Some(&proxy))` 把代理传给
  `Target.createBrowserContext` 的 `proxyServer` → 同一个浏览器里不同标签页可以走不同代理，
  互不串味。带凭据/socks 的代理在 context 内部再套一个 `LocalProxyBridge`（每个 context 一个）。
  （早期「不要给 createBrowserContext 传 proxyServer」的结论已被复审推翻，见 §7。）
- **同代理分组**：`ProxyLane::pick()` 按 `ProxyConfig::identity()` 把任务固定到某个代理浏览器上，
  同一条代理的多个任务因此**在同一个浏览器里并行求解**；分组只是打包策略，
  目标浏览器都在忙别的组时退化为「负载最低者」，**绝不阻塞**。
- **两条 CDP 连接**：`browser_cdp`（连 `browser` target，用于 `Target.*`）；每个 tab 一条
  `page_cdp`（连页面的 `devtools/page/<id>`，用于 `Page/Network/Input/...`）。

---

## 4. 一次请求的完整生命周期

以 `POST /cf_clearance` 为例：

```
1. HTTP 请求到达（server.rs）
   ├─ 鉴权：X-API-Key / Authorization: Bearer / ?api_key= 三者其一（constant-time 比对）
   └─ route → submit_task(mode="iuam")

2. build_job（server.rs::build_job）
   ├─ 解析 url / sitekey / action / cdata / proxy / timeout
   ├─ proxy 字符串 → ProxyConfig（proxy.rs::parse_proxy_string）
   └─ SolveJob::from_params(...)（solver.rs）

3. TaskStore::submit（tasks.rs）
   ├─ 生成 taskId，登记 Processing，绑定 owner(=API key)
   ├─ 起后台线程：pool.solve(job)
   └─ 立即返回 {"errorId":0,"taskId":"..."}

4. SolverPool::solve（solver.rs）
   ├─ 选车道：无自带代理且有默认浏览器 → 默认浏览器；否则 → 代理车道（MAX_BROWSERS=1 时全走车道）
   ├─ 确定本次 timeout（客户端 timeout 优先，否则池级默认）
   ├─ acquire 该浏览器自己的名额 gate(TABS)（FIFO；没等到 → 排队到 QUEUE_TIMEOUT，任务失败为 ERROR_NO_SLOT_AVAILABLE）
   ├─ （代理请求）probe_proxy 探活 → 失败即 ERROR_PROXY_UNREACHABLE、当场让出名额
   ├─ （代理车道）按代理 identity 分组选浏览器（同组 = 同一个浏览器，组内并行）
   ├─ create_context_page(ctx 级 proxy)：新隔离上下文 + 新 tab，拿到页面 ws_url
   └─ DevTools::connect(page ws) → run_solve_on_cdp(...)

5. run_solve_on_cdp（solver.rs，见 §5/§6）
   └─ 返回 SolveOutcome { token | cf_clearance, cookies, user_agent, ip, ... }

6. dispose_context_page()（丢弃上下文）；TaskStore 标记 Ready/Failed

7. 客户端轮询 GET /result?id=<taskId>
   └─ status=processing → ready(含 solution) → 过期/不存在 → NotFound
```

**注意点**

- `SolveOutcome` 在后台线程里产出，`/result` 只是取出来序列化，不阻塞。
- 结果保留 10 分钟（`TASK_TTL`），且**按 API key 隔离**：不同 key 看不到彼此的任务。
- 单个名额靠 `GatePermit` 的 `Drop` 归还，所以 panic/提前返回也会自动放回。

---

## 5. 求解模式一：Turnstile 桩模式（默认）

**目标**：给定 `sitekey`（不需要真实页面），拿到 Turnstile token。
**手段**：用 CDP 的 `Fetch` 域拦截目标 URL 的**主文档**，替换成一个只渲染 Turnstile 挂件的**本地假页面**。

### 流程（`run_solve_on_cdp` → `solve_turnstile`）

```
setup（一次性 burst）
  Page.enable / Network.enable / Network.setCacheDisabled
  [可选指纹覆盖：Emulation.* / Network.setUserAgentOverride / addScriptToEvaluateOnNewDocument]
  Fetch.enable(patterns=[ 目标host, *challenges.cloudflare.com*, *turnstile* ])   ← 桩模式默认拦全部
  Page.navigate(目标 url)

Fetch.requestPaused（browser.rs::read_message → solver.rs::handle_paused_request）
  ├─ 主文档？        → Fetch.fulfillRequest  换成 build_challenge_html() 生成的假页面
  ├─ .../turnstile/v0/api.js → 用**本地缓存的 api.js** 顶掉（不联网，稳定）
  ├─ challenges.cloudflare.com 其它 → continueRequest
  └─ 其它外站请求    → failRequest（直接失败，避免有请求挂住把渲染进程拖死）

假页面（build_challenge_html）会：
  window.turnstile.render('#cf-turnstile-i-k', { sitekey, callback })   // 真挂件，300x65
  同一 sitekey 可并行渲染 N 个（turnstile_parallelism），错峰 setTimeout 提交（turnstile_stagger_ms）
  任一拿到 token → 写进 <input name="ts-response">，并 resolve window.__tsTokenPromise

等待取 token（solve_turnstile → wait_turnstile_with_clicker）
  挂件渲染后先找一次可点的挂件并点一下：find_turnstile_click_target() → click()
    （TURNSTILE_CLICK_TIMEOUT_MS=0 时关掉，这时 DOM.enable 也不开）
  循环（每 25ms 一轮）：读 window.__tsTokens / input[name=ts-response]
  先静等 TURNSTILE_CLICK_DELAY_MS 让 CF「静默签发」（很多站 3~5s 自己就签了，0 点击）
  等不到才点击：find_turnstile_click_targets() → click()，间隔 IUAM_CLICK_INTERVAL_MS，
    最多 TURNSTILE_CLICK_MAX_ATTEMPTS 次
  凑齐 sitekey 数量的 token → 返回 SolveOutcome{token}
```

**为什么桩页面也能过**：`sitekey` 是公开的，Turnstile 的判定主要在 **CF 的 iframe 里**跑，
桩页面只是"宿主"。所以只要浏览器环境干净、出口 IP 不太差，挂件会正常签发 token。

**默认关掉指纹覆盖（`TURNSTILE_NO_EMU=all`）**：桩模式里「假页面 + 一层层 CDP 身份覆盖」
会累积成可检测的不一致（实测：默认 full = 30s 超时；全关 = 3~5s 过）。让浏览器用它**自己的
真实指纹**反而更稳。

### 变体：reCAPTCHA v3 桩模式（`/recaptcha_v3`、`/recaptcha_enterprise_v3`）

同一套「换主文档」的手法，只是这次要伺候的是 Google 的脚本而不是 Cloudflare 的。
两个入口进来的都是同一种求解模式（`mode = "recaptcha"`），key 版本由路径决定（`solve_target`）：
`/recaptcha_v3` 是经典版，`/recaptcha_enterprise_v3` 是 Enterprise。流程：

```
Fetch.enable(patterns=[ { 目标host, resourceType: Document } ])   ← 只拦目标主机上的文档请求
Page.navigate(目标 url)

Fetch.requestPaused
  ├─ 主文档？ → Fetch.fulfillRequest  换成 build_recaptcha_html() 生成的空页面
  └─ 其它     → continueRequest（Google 的脚本 / iframe / 上报必须原样走网络）

空页面只做一件事：
  <script src="https://www.google.com/recaptcha/{enterprise.js|api.js}?render=SITEKEY&onload=__rcExecute">
  __rcExecute → grecaptcha[.enterprise].ready(() => execute(SITEKEY, {action})) → window.__rcToken

等待取 token（solve_recaptcha）：每 RECAPTCHA_TOKEN_POLL_MS（默认 250ms）读一次
  window.__rcToken（"T:…"）或 window.__rcErrors（"E:…"）；超时时把页面现场写进错误信息
```

和 Turnstile 桩模式的差别：

- **只拦文档请求**。Turnstile 桩模式默认拦全部请求、非 CF 的一律 fail；这里 Google 的资源全都要联网，
  所以 Fetch 只匹配「目标主机 + Document」。页面里不该出现第二次暂停 —— 被暂停的请求只在 solver
  读 CDP 消息时才被处理，轮询间隙会把它们卡住。
- **只用 `url` 的主机名**。reCAPTCHA 校验的是 sitekey 绑定的域名；目标页面不加载、不执行站点 JS。
  换端口不影响，换成 `127.0.0.1` 这类没绑定的主机名则 `execute` 直接被拒。主文档匹配也不看 scheme
  （Chrome 的「HTTPS 优先」会把传入的 `http://` 改成请求 `https://`，带着 scheme 比会漏掉）。
- **路径决定脚本和全局对象**：`/recaptcha_v3` = `api.js` + `grecaptcha`，`/recaptcha_enterprise_v3` =
  `enterprise.js` + `grecaptcha.enterprise`。两者拿到的都是 v3 token，分数由 Google 打，solver 不参与。
- 不点击、不做点击探测、不开 `DOM.enable`（v3 没有交互）。
- 参数在 `SolveJob::from_params` 里就拦掉：`edition` 必须由路由给出（只接受 `classic`/`enterprise`）；`action` 只能是
  `[A-Za-z0-9_/]`（Google 遇到非法 action 不报错，只是一直不返回）；`sitekey` 只放行 `[A-Za-z0-9_-]`
  （它要原样拼进桩页面）。

实测（`tools/test-sites/site-rc-v3`，reCAPTCHA Enterprise 评分 key，WSL 无头 CfT 159）：单次 4.4–6.9s，
其中 solver 自身约 0.1–0.3s（首个请求约 0.9s），其余都在 Google 侧（脚本就绪 1.4–2.4s、`execute`
2.3–2.7s，随网络波动）；单浏览器 4 并发 12/12，分数均为 0.9。

---

## 6. 求解模式二：IUAM / cf_clearance

**场景**：整页 Cloudflare 挑战（`Just a moment...` / "Verify you are human"），要拿 `cf_clearance`。
**核心硬规矩**：**挑战页面里绝不执行任何 JS**（`Runtime.evaluate` 也不行）。

> 只要在挑战页里 evaluate 过一次（哪怕只读 `document.title`），CF 就会把这次挑战判成机器人并
> **立刻换发新挑战**，人工手动点也一样过不去。这是历史上「IUAM 一直过不去」的真正根因，
> 详见 `docs/turnstile-investigation.md` §16 的对照实验。

### 只用四个「不执行页面 JS」的 CDP 域

| CDP 域 | 用途 | 为什么不用别的 |
|---|---|---|
| `Accessibility.getFullAXTree` | 页面标题（`RootWebArea` 的 name）+ 挂件 iframe 节点 | 挂件 iframe 在**闭源 shadow DOM** 里，`DOM.getDocument` 看不到，只有 AX 树有 |
| `DOM.getBoxModel(backendNodeId)` | 挂件 iframe 在视口里的坐标 | 不用 `DOM.getDocument`（老 Chrome 的 `cdc_` 属性是检测点） |
| `Input.dispatchMouseEvent` | 带移动轨迹的点击 | 凭空出现的一次点击本身就是自动化特征 |
| `Network.getCookies` | 读 `cf_clearance` + 整个 cookie jar | 不需要读页面 JS |

实现位置：`browser.rs::ax_snapshot` / `click_with_path` / `click`，`solver.rs::wait_for_iuam_cookies`。
除此之外只用 `Page.*`（导航、reload、事件）和 `Browser.getVersion`（读真实 UA），同样不碰页面 JS。

### 流程（`run_solve_on_cdp` → `solve_iuam` → `wait_for_iuam_cookies`）

```
setup
  Page.enable / Network.enable
  [IUAM 默认 NO_EMU=all：不发任何 Emulation/UA/指纹覆盖]
  Fetch：IUAM **默认不开**（除非代理由 CDP 注入鉴权）。开拦截会把挑战 iframe 卡住。
  Accessibility.enable
  Page.navigate(目标 url)

静默窗口（IUAM_QUIET_MS，默认 12s）：一次 CDP 命令都不发，让托管挑战自己初始化

检查循环（每 ~900ms 一轮，直到 deadline）：
  1. ax_snapshot() → (title, iframes)
  2. title 不像挑战页（非空且不含 "Just a moment"/"Verify you are human"/…）→ 视为 PASSED：
        读 cookie（cf_clearance + 整个 jar）→ 返回
        连续两轮都「已进站却没有 cf_clearance」（有的站点不发）→ 也返回 success
  3. 否则在 iframes 里挑挂件盒子（宽≥150 高≥40，取面积最大）：
        点击坐标 = 盒子原点 + (21, 33)   ← CF 挂件固定 300x65，复选框左侧内缩 ~13px、垂直居中
        click_with_path(x, y)；挂件挪了位置（>4px）或距上次点击 ≥10s 才再点，
        次数上限 TURNSTILE_CLICK_MAX_ATTEMPTS（与打桩共用）
  4. 挂件长时间（~30s）不出现 → Page.reload 一次（最多 2 次；reload 会重置跑了一半的挑战）
```

**几个关键量**

- 挂件点击偏移 `IUAM_CLICK_OFFSET`（默认 `21,33`）。
- UA 用 `Browser.getVersion` 读浏览器**真实** UA（IUAM 不做 UA 伪装）。
- 返回的不只是 `cf_clearance`，而是**整个 cookie jar**（`solution.cookies`），因为下游重放可能
  还需要同 jar 里的 `__cf_bm` 等设备 cookie。
- **重放要求**（不是 solver 的锅）：必须**和出题同一个出口 IP + 同 UA + 像浏览器的客户端**，
  否则 CF 会重新挑战，见 `docs/turnstile-investigation.md` §16.5 / §16.6。

---

## 7. 代理体系

代理按「请求有没有自带代理」分成两条车道（见 §9）：

```
请求带 proxy=...   → 代理车道（MAX_BROWSERS-1 个浏览器，按代理身份分组；代理挂在每个任务的 context 上）
请求不带 proxy    → 默认浏览器（直连 / DEFAULT_PROXY / WARP 出口）
```

- **`DEFAULT_PROXY` 只作用于「没有自带代理」的请求**（默认浏览器）。设置了 `DEFAULT_PROXY`
  就没有「真直连」——默认浏览器统一走它。
- 单次请求参数 `proxy=...`（POST body / GET query）优先于一切：带了就走代理车道、用这个代理。
- **启用 WARP 时（部署模板默认开）`DEFAULT_PROXY` 被忽略**：默认浏览器改走 WARP 出口（见下），代理车道完全不受影响。

### WARP 出口（`src/warp.rs`）

**默认启用**（`.env.example` / compose 里 `WARP=1`）：把「无代理请求」的出口交给 Cloudflare WARP，`WARP=0` 才关闭。注意**不是自己实现 WireGuard**：
协议和账号都交给镜像里内置的 **usque**（WARP 官方客户端的开源重实现，走 MASQUE /
RFC 9484 CONNECT-IP over QUIC），我们只负责起进程、等端口、探活：

```
默认浏览器 ──HTTP 代理──▶ usque l4-http-proxy（127.0.0.1:随机端口）──QUIC/MASQUE──▶ Cloudflare WARP ──▶ 目标站
```

- `usque l4-http-proxy` 是 **TCP-only** 的 HTTP CONNECT 代理（每条流一路 HTTP/3 CONNECT），
  比完整 `http-proxy` 模式少一整套用户态网络栈，**不建 TUN、不需要 NET_ADMIN、不需要 `/dev/net/tun`**。
- **首次启动无配置时自动注册**：`usque register -a -n <name>`（`-a` 直接接受 ToS，无需交互）
  完成匿名注册 + 设备密钥 enroll，配置写 `WARP_CONFIG`（默认 `./warp-config.json`），以后直接复用。
- 之前那套「自己 POST `/reg` + 解 `client_id` 得 reserved + 拼 WireGuard 配置 + sing-box」的实现已经删掉：
  reserved 三字节在部分 POP 上必须精确匹配，维护成本远高于直接用成熟实现（详见 §12 纪律）。
- 启动阶段就等端口就绪并探一次出口 IP（日志 `[WARP] 出口已就绪 ... exit_ip=...`）；
  **启用 WARP 但建不起来会直接退出**，避免静默用错出口。运行期有看门狗，`usque` 挂了自动重启。
- usque 的隧道是「按需连接」的：空闲时不断开，断了下一次出站流量会重新握手（`exit_ip` 可能变），
  所以单次求解过程内的出口 IP 是稳定的，跨任务的出口 IP 不保证一致。
- 实现上 WARP 就是「默认代理 = 本地 usque」，所以所有车道自动兼容：浏览器级出口是 WARP，
  自带代理的任务在 context 级覆盖它；`MAX_BROWSERS=1` 时连直连请求也走车道，同样没问题。

### ProxyConfig 与三种落地方式

`ProxyConfig { scheme, host, port, username, password }`（`proxy.rs::parse_proxy_string`）。
支持的 scheme：`http` / `https` / `socks5`(=`socks`) / `socks4`。

Chrome 的 `--proxy-server` **不支持内联凭据**，所以分两条路（`ProxyConfig::requires_bridge`）：

| 代理类型 | 是否走本地桥 | 做法 |
|---|---|---|
| `http://host:port`（无凭据） | 否 | 直接 `--proxy-server=http://host:port` |
| `https://host:port`（无凭据） | 否 | Chrome 原生支持 HTTPS 代理 |
| **任何带 username 的** | **是** | 本地桥 → Chrome 指向 `127.0.0.1:<port>` |
| **任何 socks** | **是** | 本地桥 → Chrome 指向 `127.0.0.1:<port>` |

### 本地代理桥（`LocalProxyBridge`）

```
Chrome ──(无鉴权, 127.0.0.1:随机端口)──▶ LocalProxyBridge ──(带凭据/按 scheme)──▶ 上游代理
```

- 桥接受 Chrome 的 `CONNECT`（HTTPS 隧道）和明文 HTTP 代理请求，自己跟上游做
  **SOCKS5（含用户名/密码认证）/ SOCKS4 / HTTP CONNECT** 握手。SOCKS 握手是**手写**的
  （`connect_via_socks5` / `authenticate_socks5` / `append_socks_address`）。
- 上游是**启动时固定的一个 `Arc<ProxyConfig>`**：每个 context 一个桥，生命周期跟 tab 绑定
  （`TabHandle.proxy_bridge` 持有到 tab 销毁）。
- 桥的 `Drop` 会关监听线程。

### 为什么代理挂在 context 上（而不是浏览器启动参数）

早期实测「给 `Target.createBrowserContext` 传 `proxyServer` 后，紧跟的 `Target.createTarget` 一直
不返回」——那是早期「硬绑定集」的翻车结论。后来重新核对下来，当时卡死的根因不是 context 级代理
本身，而是那一轮用的桥上游是 `Unset`（空闲桥拒接），Chrome 在 context 创建阶段等代理应答就挂住了。

改成「桥启动即固定上游、绝不存在未设置态」之后重测（`docs/turnstile-investigation.md` §21）：

| 代理形式 | 结果 |
|---|---|
| `http://host:port`（无凭据） | 3/3 通过，全部流量经桥（隧道数 6–24） |
| `http://user:pass@host:port`（凭据 → 本地桥） | 2/2 通过 |
| `socks5://…` / `socks5://user:pass@…`（本地桥） | 2/2 + 2/2 通过 |
| 浏览器级 `--proxy-server` = A，context 级 = B | A/B 各走各的，互不串味 |
| 单浏览器混合：2 个直连 + 1 个带代理 | 3/3 并行通过（1 个浏览器）|

**因此现在的设计是：代理挂在 context 上。** 好处：

- 同一个浏览器可以同时跑**不同代理**的标签页 → `MAX_BROWSERS=1` 也能拿到 `TABS` 并发；
- 换代理只需要新 context，**永不重启 Chrome**，也不用维护浏览器的“当前上游”状态；
- 同一条代理的多个任务可以共享同一个浏览器并行求解（见 §9 的分组），连接/指纹环境一致。

### 出口一致性（最重要的运维约束）

`cf_clearance` **强绑定解题时的出口 IP**。所以：

- **客户端重放必须走解题时同一个代理**，否则 403 重新挑战。
- 一个常见的隐性坑：**Node 原生 `https.Agent({ proxyEnv })` 只支持 `http://`，不支持
  `socks5://`，而且不报错，会静默直连**。结果是「客户端以为在走代理、其实直连；solver 走了
  代理」→ 两端出口不一致 → clearance 必然失效。客户端要么用 `http://` 代理，要么自己实现
  socks 隧道，要么**断言 `solution.ip` 与实际出口一致**。

---

## 8. 指纹 / 设备 Profile

`fingerprint.rs` 提供一组设备 profile（桌面/移动，UA、Client Hints、screen、WebGL 等），
只在 **Turnstile 桩模式**里可能下发；档位由 `TURNSTILE_DEVICE_PROFILE` 指定，默认 `desktop`。

- 「算出来的 profile」≠「已应用」。`TURNSTILE_NO_EMU` 控制哪几路覆盖真正下发
  （`ua,headers,fp,metrics,locale,tz,media,touch` 或 `all`）。
- 桩模式**默认 `all`（全关）**：让浏览器用自己真实指纹，最稳（见 §5）。
- **IUAM 不做任何指纹覆盖**：整页挑战对「UA 伪装/多层 CDP 覆盖」极敏感，伪装成别的平台反而
  连交互挂件都不渲染。
- 也就是说**默认参数下 profile 只算不用**（结果被 `want()` 挡掉）；只有把 `TURNSTILE_NO_EMU`
  改成不跳过 `ua/fp/headers/...` 时才会真正下发。
- 档位只有 `desktop` / `mobile` 两档，参数都是 `fingerprint.rs` 里的内置常量 ——
  原先那套「550 台手机的 `devices.json` + 随机档」已经删除（诊断价值为负，还白占 198 KB）。

---

## 9. 并发、容量与队列

两个旋钮：`TABS` 管**每个浏览器进程**能跑多少并发，`MAX_BROWSERS` 管**开几个 Chrome 进程**。

| 车道 | 数量 | 处理什么 | 并发 |
|---|---|---|---|
| **默认浏览器** | `MAX_BROWSERS>=2` 时 1 个 | 无自带代理的请求（直连 / `DEFAULT_PROXY` / `WARP`） | `TABS`（自己一个 `FairGate`） |
| **代理车道**（`ProxyLane`） | `MAX_BROWSERS-1` 个（`MAX_BROWSERS=1` 时为 1 个） | 自带代理的请求；同代理分组后组内并行 | **每台** `TABS`（每浏览器一个 `FairGate`）|

- **每个浏览器进程各自一个 `FairGate(TABS)`**：`/health` 的 `capacity = MAX_BROWSERS × TABS`
  （默认 `2 × 4 = 8`）。
- `MAX_BROWSERS=1` → 没有默认浏览器，**直连/默认代理请求也走代理车道**（`identity` 记作
  `direct` 或默认代理的身份），所以单浏览器同样能跑到 `TABS` 并发。
- 分组规则（`ProxyLane::pick`）：① 已绑定该代理身份的浏览器；② 空闲且未绑定的；③ 空闲（改绑）；
  ④ 全在跑别的组 → 负载最低者。`group` 只是亲和性提示，正确性靠 context 级代理。
  同组的任务都进同一台浏览器后，超 `TABS` 的就在这台浏览器上排队（不会被撑到别的浏览器）。
- 拿不到名额就排队等，超 `QUEUE_TIMEOUT_MS`（默认 20s）→ 该任务失败为 `ERROR_NO_SLOT_AVAILABLE`（HTTP 仍 200，错误在 `/result` 里）。
- 名额在 `GatePermit` 的 `Drop` 里归还 —— 提前返回/出错也会释放。
- `MAX_BROWSERS` clamp `1..16`（默认 2），`TABS` clamp `1..50`（默认 4）。
- **代理请求的用前探活**：轮到它时先用一条独立短连接探上游（不经过浏览器），失败 → 立即返回
  `ERROR_PROXY_UNREACHABLE`、**不占并行名额**，腾出名额给下一个；
  超时 `PROXY_PROBE_TIMEOUT_MS`（默认 5s）。探活只能排除「连不上」，保证不了「能过 CF」。
- `prewarm()`：启动时把默认浏览器 + 所有代理浏览器都拉起来（浏览器级出口都是
  `DEFAULT_PROXY`/`WARP`；单个 tab 的代理挂在 context 上），避免首个请求吃启动开销。

## 10. 关键环境变量速查

> 完整表（含默认值、取值范围、坑）在 [`environment-variables.md`](environment-variables.md)。这里只列**改代码时最相关**的。

| 变量 | 作用 |
|---|---|
| `PORT` / `MAX_BROWSERS` / `TABS` | 监听端口 / 最大浏览器数（默认 2；=1 时没有默认浏览器，全部走代理车道）/ **每个浏览器进程**的最大同时求解任务数（默认 4；总容量 = MAX_BROWSERS×TABS） |
| `API_KEY` / `DEFAULT_PROXY` | 鉴权 key（逗号分隔可轮换）/ 默认浏览器用的代理（仅无自带代理的请求；启用 WARP 时被忽略） |
| `WARP` / `WARP_CONFIG` / `USQUE_BIN` | 是否启用 WARP 出口（模板默认 `1`）/ usque 配置缓存（默认 `./warp-config.json`）/ usque 可执行文件（默认找 `/app/usque`） |
| `WARP_DEVICE_NAME` / `WARP_IPV6` / `WARP_PORT` / `WARP_CONNECT_PORT` | 注册出来的设备名 / 只用 IPv6 连 MASQUE 端点 / 本地代理端口（0=自动）/ 连 MASQUE 端点的 UDP 端口（默认 443） |
| `QUEUE_TIMEOUT_MS` / `PROXY_PROBE_TIMEOUT_MS` | 排队超时 / 代理探活超时 |
| `HEADLESS` | 默认无头（`=1`，自动在**启动参数**上修补 headless 特征，`TURNSTILE_HEADLESS_TELLS`，见排查文档 §22、§23）；`=0` 有头（镜像里由 Xvfb 兜底） |
| `timeOut` | 单次默认预算（ms），默认 29s |
| `TURNSTILE_NO_EMU` | 关哪几路 CDP 指纹覆盖（默认 `all`，桩模式和 IUAM 都是） |
| `TURNSTILE_AUTO_CLICK` / `TURNSTILE_CLICK_DELAY_MS` | 桩模式点击开关 / 首次点击前静默窗 |
| `TURNSTILE_FULL_FLAGS` / `TURNSTILE_MINIMAL_FLAGS` | 默认极简 Chrome 旗标集；`FULL_FLAGS=1` 改用完整集，这时再设 `MINIMAL_FLAGS=1` 可拉回极简 |
| `IUAM_AUTO_CLICK` / `IUAM_CLICK_OFFSET` / `IUAM_QUIET_MS` | IUAM 点击开关 / 挂件点击偏移 / 静默窗口 |
| `IUAM_NO_FETCH` / `IUAM_STUB_API_JS` | IUAM 是否强制开 Fetch / 是否用缓存 api.js（**默认都不开**） |
| `RECAPTCHA_TOKEN_POLL_MS` | reCAPTCHA 桩页面读 token 的轮询间隔（默认 250ms） |
| `DEBUG=1` | 打详细日志（含每个阶段耗时、点击坐标、AX 标题） |

---

## 11. 代码导航：想改 X 去哪看

| 想做的事 | 看这里 |
|---|---|
| 加/改 HTTP 接口或参数 | `server.rs::route` / `solve_target` / `build_job` / `param` |
| 改鉴权方式 | `server.rs::authorize` / `presented_key` |
| 改任务生命周期/TTL | `tasks.rs`（`TASK_TTL`、`submit`、`view`） |
| 改并发/分组/容量 | `solver.rs::SolverPool`（`FairGate` 每浏览器名额 / `ProxyLane::pick` 代理分组 / `solve_on_default_browser` / `solve_on_proxy_lane`）、`queue_timeout`、`main.rs` 的 `MAX_BROWSERS/TABS` |
| 改 WARP 出口 | `warp.rs::WarpExit::start`（注册 → 起 usque → 等就绪 → 探出口 IP）、`spawn_proxy`、`main.rs` 里覆盖 `default_proxy` 的那几行 |
| 改一次求解的编排 | `solver.rs::run_solve_on_cdp` |
| 改 Turnstile 桩页面 | `solver.rs::build_challenge_html`、`handle_paused_request` |
| 改 Turnstile 取 token / 点击 | `solver.rs::solve_turnstile` / `wait_turnstile_with_clicker` / `browser.rs::find_turnstile_click_target(s)` |
| 改 IUAM 逻辑 | `solver.rs::solve_iuam` / `wait_for_iuam_cookies` / `iuam_widget_click_offset` / `pick_iuam_widget_box` |
| 改 reCAPTCHA 桩页面 / 取 token | `solver.rs::build_recaptcha_html` / `recaptcha_fetch_params` / `is_recaptcha_main_document` / `solve_recaptcha` |
| 改 AX 快照 / 轨迹点击 | `browser.rs::ax_snapshot` / `click_with_path` / `click` |
| 改代理解析/桥/探活 | `proxy.rs`（`parse_proxy_string` / `requires_bridge` / `LocalProxyBridge` / `probe_proxy` / `connect_via_socks5`） |
| 改 Chrome 启动旗标 | `browser.rs::ensure_started`（`disabled_features` / `enabled_features` / flags 段） |
| 改指纹 profile | `fingerprint.rs`（`applied_for_mode` / `user_agent_override_json` / `fingerprint_script`） |
| 改 CDP 收发/事件循环 | `browser.rs::DevTools::call` / `read_message`；`ws.rs`（底层 WebSocket） |

---

## 12. 设计约束与坑（DO / DON'T）

这些都是**踩过并写进代码注释**的，改代码前务必遵守：

**IUAM**

- ❌ **不要在挑战页里 `Runtime.evaluate`**（包括读 title）。一 evaluate，CF 就换发新挑战。
  → 用 `ax_snapshot` 读标题、用 AX + `DOM.getBoxModel` 找挂件。
- ❌ **IUAM 不要开 `Fetch` 拦截**（除非代理必须靠 CDP 注入鉴权）—— 开拦截会让挑战 iframe 卡住。
- ❌ **不要用缓存的 api.js 顶掉 IUAM 的真 api.js**（`IUAM_STUB_API_JS` 默认 0）—— 顶掉会让挂件
  永远停在 `Just a moment...`。
- ❌ **不要在 Chrome 启动旗标里加 `--disable-renderer-accessibility`** —— AX 树会变空，整个
  IUAM 定位逻辑失效。
- ✅ 页面是不是"真过了"，以**标题**为准（比 cookie 可靠：CF 在未通过时也先发中间态 clearance）。
- ✅ 空标题（加载中）**不算**通过。

**代理**

- ✅ **代理挂在 context 上**：`create_context_page(Some(&proxy))` → `Target.createBrowserContext{proxyServer}`。
  同一个浏览器可同时跑不同代理的标签页；带凭据/socks 在 context 内套 `LocalProxyBridge`。
  （旧结论「传 proxyServer 会让 createTarget 挂死」已被复审推翻：那是桥上游 `Unset` 拒接造成的，
  桥改成「启动即固定上游」后 http/凭据/socks 全部实测通过，见 §7。）
- ✅ 代理浏览器**常驻**，浏览器级出口统一为 `DEFAULT_PROXY`/`WARP`；单个任务的代理只改它自己的 context。
- ✅ Chrome 说不懂的代理（带凭据 / socks）走 `LocalProxyBridge`。
- ✅ 代理请求轮到前先 `probe_proxy` 独立探活；失败返回 `ERROR_PROXY_UNREACHABLE`，**当场让位、不占并行名额**。

**WARP 出口**

- ❌ **不要自己实现 WireGuard / 自研密码学**：用镜像内置的 usque 做协议转换。
- ❌ **不要建 TUN、不要用需要 `NET_ADMIN` + `/dev/net/tun` 的方案**：usque 的 `l4-http-proxy` 是
  纯用户态 TCP-only HTTP CONNECT 代理，容器普通权限即可。
- ❌ **不要引入 TLS/crypto crate 来做注册**：注册走 `curl`（与 Turnstile 脚本拉取同一套做法）。
- ✅ 启用 WARP 时 `DEFAULT_PROXY` 必须被忽略，且只影响「无自带代理」的请求；
  代理浏览器的行为一行都不能变。
- ✅ 建立失败要**直接退出**（详见 `main.rs`）：静默回退到直连会让 clearance 绑定到错误出口。

**Turnstile / 指纹**

- ❌ **不要堆反检测旗标**（`--disable-blink-features=AutomationControlled`、`--hide-scrollbars` 等）
  —— 实测是净负面：桩模式拿不到 token。
- ❌ **桩模式不要开指纹覆盖**（默认 `NO_EMU=all`）：假页面 + 多层覆盖 = 可检测的不一致。
- ✅ 裸 headless 拿不到 token，所以默认无头（`HEADLESS=1`）时必须在**启动参数**上修补
  （`--user-agent` / `--screen-info` / blink-settings），**不要用 CDP 仿真**：
  `Network.setUserAgentOverride` 之类只改得到顶层页面，到不了跨域的 OOPIF iframe —— 而 Turnstile
  的检测恰恰跑在那个 iframe 里。见排查文档 §22、§23。要切有头就设 `HEADLESS=0`（容器里由
  Xvfb 提供虚拟屏）。
- ✅ `--window-size` 是**逗号**格式（`WIDTH,HEIGHT`），写 `1380x1000` 会被静默忽略。

**通用**

- **优先用经过检验的成熟依赖，不要为了「少一个依赖」而手写**：手写要自己承担正确性、
  边界条件和安全责任，长期看比多一个依赖贵得多。密码学一律不自己实现。
- 反过来说，**简单且边界清楚的协议**（JSON、WebSocket 帧、HTTP 头、SOCKS 握手）继续自己写 ——
  它们代码量小、无状态、容易测；复杂或安全敏感的（TLS、WireGuard、压缩）交给成熟实现。
- 加依赖时在 `Cargo.toml` 里写清楚「为什么加」，并尽量关掉默认特性（例如 rustls 关掉
  aws-lc，用 ring 后端，避免 cmake/nasm 污染构建链）。
- 改动涉及"哪种求解方式"的开关时，优先用**单变量**方式验证（很多开关是叠加效应）。

---

## 13. 调试与测试入口

- `DEBUG=1`：开详细日志。IUAM 会打 `[IUAM] check -> PASSED/CHALLENGED | title=...`、
  `[IUAM] clicked widget at (x,y)`；请求层会打 timeout 来源、代理来源。
- `/health`：看 `capacity/available/active`，确认并发是否打满。
- `tools/`：历史测试脚本与实测矩阵（`tools/test-sites/`）、`verify-clearance.mjs` 等。
- `tools/test-sites/`：可部署的测试靶站（Turnstile 校验 + 签名 cookie + clearance 检查端点）
  回显 CF 看到的请求画像（ASN/colo/TLS），便于对比不同出口。
- `docs/turnstile-investigation.md`：**遇到"过不去"先按里面第 8 节的排查顺序走**，别从零试。

### 本地快速验证一次求解

```bash
# 起服务（默认无头；要跑有头设 HEADLESS=0，容器外需要自己有显示器或 Xvfb）
DEBUG=1 PORT=3000 API_KEY=k ./turnstile-solver &

# Turnstile 桩模式
curl -s "http://127.0.0.1:3000/turnstile?url=https://example.com&sitekey=0xAAAA..." -H "x-api-key: k"
# → {"errorId":0,"taskId":"..."}  然后轮询：
curl -s "http://127.0.0.1:3000/result?id=<taskId>" -H "x-api-key: k"

# IUAM / cf_clearance（建议带上同出口的 proxy）
curl -s -X POST "http://127.0.0.1:3000/cf_clearance" -H "x-api-key: k" -H "Content-Type: application/json" \
  -d '{"url":"https://nowsecure.nl","proxy":"socks5://user:pass@host:port","timeout":120}'
```

---

## 14. 自建靶站（测试目标）

排查「过不去」时，**第一件该做的事是把"站点特殊"和"环境/参数问题"拆开** —— 那就需要
一个**完全可控的靶站**：sitekey 是自己的、服务端逻辑是自己的、放行判定也是自己的。
仓库里自带两套 Turnstile 靶站，另有两套 reCAPTCHA 靶站模板，都是 Cloudflare Worker（免费、无需服务器）：

| 目录 | 是什么 | 用来回答 |
|---|---|---|
| `tools/test-sites/site-a` | **非交互（non-interactive）**靶站，无 action / 无 cData，服务端不校验 | 「打桩对**真 sitekey** 能不能出 token；action / cData 影响哪一步」 |
| `tools/test-sites/site-b` | **managed（可交互）**靶站，带 `action/cData` 且服务端强校验 | managed 挂件是不是必须点、action/cData 在哪一层生效 |
| `tools/test-sites/site-rc-v2` | **reCAPTCHA v2** 靶站（复选框 / 隐形），服务端判 `success` | v2 token 能不能被服务端接受 |
| `tools/test-sites/site-rc-v3` | **reCAPTCHA v3** 靶站，校验 `score` 下限与 `action` | score / action 影响哪一步 |

> 2026-12-08 起**不再单独维护一套 worker 靶站**（原 `worker/` 的 cf-target 已退休）：
> cf-target 里那些只读观测端点（`/api/session`、`/api/clearance`、`/api/clearance-check`、
> `/api/protected`、`target_pass` 签名 cookie）已经**并进 `tools/test-sites/worker.js`**，
> 两站共用一份代码，靠环境变量分化。
>
> reCAPTCHA 两站共用另一份 `tools/test-sites/recaptcha-worker.js`：路由与 `worker.js` 相同，
> 页面脚本和校验接口换成 Google 的（支持 reCAPTCHA Enterprise 和经典版两种 key）。
> solver 的 `/recaptcha_v3`、`/recaptcha_enterprise_v3` 就是对着 `site-rc-v3` 验证的；
> 部署与环境变量见 `tools/test-sites/README.md`「reCAPTCHA 靶站」一节。
> 下文 §14.1–§14.5 讲的都是 Turnstile 靶站。

### 14.1 部署（两站同一套流程）

```bash
cd tools/test-sites/site-a
npx wrangler login            # 首次
npx wrangler secret put TURNSTILE_SECRET   # 该 sitekey 的 secret
npx wrangler deploy           # 同时部署 workers.dev 子域 + 自定义域（见下）
```

`wrangler.toml`（从 `wrangler.example.toml` 复制，已被 gitignore）里已写好自定义域
（`custom_domain = true` 会自动建 DNS 记录与证书）：

| 站 | 自定义域 | sitekey | 模式 |
| --- | --- | --- | --- |
| A | `https://ts-a.example.com` | `<sitekey-A>` | non-interactive |
| B | `https://ts-b.example.com` | `<sitekey-B>` | managed |

**为什么要自定义域**：`*.workers.dev` 是 Cloudflare 共享域，**加不了 WAF 规则**；只有挂到
自己 zone 上，才能给该域名加「Managed Challenge」得到真实的**前置整页挑战**。两条规则都加好后，
就同时具备「非交互 / managed × 有无前置挑战」四种组合的测试能力。

关键端点（两站都有）：

| 端点 | 作用 |
|---|---|
| `GET /` | 带 Turnstile 挂件的落地页 |
| `POST /api/verify` | `{token}` → 调 CF `siteverify`，成功下发 HMAC 签名的 `target_pass` cookie |
| `GET /api/protected` | 无 `target_pass` → 403；有 → 200 业务数据 |
| `GET /api/clearance` | 回显收到的 `cf_clearance`（长度 + sha256 摘要），确认 cookie 真的送达 |
| `GET /api/clearance-check?cookie=<v>` | **反查**：用该 clearance 向一个**外部** CF 保护地址发子请求，报告 CF 是否放行（看 `cf-mitigated`） |
| `GET /api/cf` | 回显 CF 眼中的请求画像（`request.cf`：colo/asn/country/tls），对比不同出口 |

### 14.2 部署 `tools/test-sites/`（site-a / site-b，验桩 token 用）

同一份 `worker.js`，两个站的差异全部来自环境变量：

| 站 | 形态 | 用途 |
|---|---|---|
| `site-a` | 无 action / 无 cData，服务端不校验 | 打桩对真 key 能不能出 token（排除 action/cData 干扰） |
| `site-b` | `action=test-login` + `cData=trace-v1`，服务端**强校验** | action/cData 影响"签发"还是"校验" |

```bash
# 先在面板建 sitekey（Turnstile → Add widget → Domains 填 <子域>.workers.dev）
# site-b 必须选 Managed 模式（否则 CF 会静默签发，测不到交互路径）
cd tools/test-sites/site-a
#   编辑 wrangler.toml 把 TURNSTILE_SITEKEY 换成真 sitekey
npx wrangler deploy
npx wrangler secret put TURNSTILE_SECRET
# site-b 同理
```

`POST /verify` 会把 `siteverify` 的原始返回一并回传，且 `ok` 与 `siteverify` 分开：
于是能区分 **"token 有效但 cData 没对上"** 和 **"token 根本没拿到"** —— 这是拆解
桩模式失败原因的关键信号。

### 14.3 接上 solver 测

**A) 只测 Turnstile 链路（workers.dev 就能用）**

```bash
# 桩模式：url 用靶站，sitekey 用靶站的 sitekey
curl -s "http://127.0.0.1:3000/turnstile?url=https://<靶站>.workers.dev/&sitekey=1x00000000000000000000AA" \
  -H "x-api-key: $API_KEY"
# 拿到 token 后 POST /api/verify，再把 Set-Cookie 带上访问 /api/protected 应为 200
# 或用一键脚本：
node tools/test-sites/e2e.mjs https://ts-a.example.com http://127.0.0.1:3000 $API_KEY
```

**B) 测 cf_clearance（必须挂在「自己的域名」上并开 WAF 挑战）**

`*.workers.dev` 域名**无法配置 WAF**，所以真正测 clearance 需要：

1. 在 Cloudflare 给一个自己的子域（如 `target.example.com`）加 `routes` 指向这个 Worker；
2. 给该域名加一条 **WAF 自定义规则 → Managed Challenge**（或开 Bot Fight Mode）；
3. 这时 solver 打 `https://target.example.com/` 走的就是**真实的整页挑战**。

```bash
# solver 现场解 clearance，再用【同一出口 + 同一 UA】反查
node tools/test-sites/verify-clearance.mjs https://ts-a.example.com http://127.0.0.1:3000 $API_KEY "socks5://..."
```

判定：`ok: true`（200 且无 `cf-mitigated`）+ 不带 cookie 返回 403 挑战 ⇒ **clearance 真实有效**。
若 `cf_mitigated: "challenge"` ⇒ 假 cookie / 已失效 / **重放端出口或 UA 与出题不一致**。

> 文档里用 `ts-a.example.com`（非交互）和 `ts-b.example.com`（managed）代称两个验收站：它们是挂在
> 自己域名上、加了 WAF Managed Challenge 的自定义域，真实地址不写在仓库里（放进 `tools/targets.env`
> 或环境变量，见 `tools/README.md`）。`docs/turnstile-investigation.md` §16 / §19 的实测数据来自
> 历史靶站（文档里记作 `t.example.com`，已退休，结论不受影响）。

### 14.4 三个坑（都已写进 `tools/test-sites/README.md`）

1. **`error code: 1010`**：workers.dev 开了浏览器完整性检查，`curl`/`python` 默认 UA 打
   `/api/verify` 会被直接拦。**带浏览器 UA** 即可（`-A "Mozilla/5.0 ... Chrome/158..."`）。
2. **`error code: 1042`**：Worker **不能 fetch 自己所在的 zone**。所以
   `/api/clearance-check` 默认的 `target` 必须是**外部** CF 地址，本站自请求一定 1042。
3. **`workers.dev` 没有 WAF**：测 clearance 必须绑自定义域 + 开 WAF 挑战，否则永远是 200 直通，
   测不出 clearance 到底有没有用。

### 14.5 本地联调

```bash
cd tools/test-sites/site-a     # 先按 tools/test-sites/README.md 复制出 wrangler.toml
npx wrangler dev              # 本地跑，默认 http://127.0.0.1:8787（不经过 CF 的真实挑战）
```
