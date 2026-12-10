# Turnstile 打桩 / 真页面 攻坚记录

> 本文记录这一轮从「WSL 一直过不了」到「靶站 8/8 全过」的全过程：
> 用过的方法、踩到的坑、每个坑的根因与解法、以及仍然没解决的东西。
>
> 相关代码提交：`e6c1c40` → `460b17a` → `e6ef02f` → `984b32d` → `643355b` → `db1ba51` → `709ada9`

---

## 0. TL;DR

| 结论 | 依据 |
| --- | --- |
| **headless 是硬门槛** | 受控矩阵：headless **0/15** 拿到 token，headed **15/15**，零例外 |
| **默认改成有头** | `should_run_headless()` 反转，`HEADLESS=1` 才无头 |
| **容器里用 Xvfb 替代显示器** | 镜像装 `xvfb`，entrypoint 在 `HEADLESS=0` 时起 `:99` |
| **打桩能过，但必须「桌面 profile + 极简旗标 + 关掉 UA/headers/指纹」** | 靶站 A：**3/3，3.1-3.9s**，`/verify` 全 true |
| **真页面模式覆盖交互型挂件** | 靶站 A 3/3（4.3s）、B 2/2（16.7s） |
| **cuttly 的打桩数字已不可信** | 探针通过率在同一会话内 1/2 → 0/4（`bodyLen` 退回 259） |
| **token 不绑 IP、不绑 clearance，但一次性** | A 出口解、B 出口提交仍 `success:true`；复用报 `timeout-or-duplicate` |
| **clearance 强绑 IP/UA/浏览器栈** | 同出口重放 200，换出口同 cookie 仍 403 |
| **桩模式对「前置 cf_clearance」免疫** | 前置 WAF 的站桩模式下 5.0s 出真 token；real 模式才报 `no widget` |
| **`https://` 上游是真 TLS 代理** | `-x http://` 秒断、`-x https://` 200；桥内已用 rustls 支持 |

---

## 1. 方法论：为什么结论可信

这一轮最大的教训不是某个 bug，而是**「怎么测」**。前期大量时间浪费在拿真站做实验上，得出了一堆互相矛盾的结论。

### 1.1 三条纪律

1. **单变量**。每次只改一个东西：旗标集、headless 开关、action/cData、视口、CDP 覆盖……
2. **受控靶站**。自建两个 Cloudflare Worker（`tools/test-sites/`），sitekey 是自己的，
   可以反复打而不会把出口 IP 打脏。
3. **轮转交错**。多格矩阵不要「跑完 A 全部再跑 B」，而是
   「A/B/C 各跑一次 → 再来一轮」。这样时间轴上的 CF 降级对所有格均匀作用，
   不会偏袒先跑的格子。

### 1.2 为什么必须自建靶站

真站（cuttly）有两个不可控因素：

- **站点信誉**：同一 sitekey 反复从同一 IP 请求，CF 会逐步降级直到直接不渲染挂件。
  实测：这次会话里 cuttly 探针从 1/2 掉到 0/4，`bodyLen` 从 1020 退回 259。
- **页面干扰**：cuttly 是广告落地页，点击会命中 `target=_blank` 广告链接把页面切到后台。

靶站把这两个变量都消除了，所以靶站上的数字才能归因到代码。

### 1.3 一个关键的观测指纹

排查过程中最有用的信号是 **`bodyLen`（挂件容器内 HTML 长度）**：

| `bodyLen` | 含义 |
| --- | --- |
| **259 ~ 268** | 只有空容器，Turnstile 拒绝渲染/签 token |
| **1020 ~ 1084** | 挂件真的渲染出来了，随后会签 token |

这个数字比「有没有 token」更快、更早地告诉我们 CF 的态度。
凡是 `bodyLen` 卡在 259 的，都是**环境/信誉**问题；凡是 `bodyLen` 上到 1000+ 却拿不到 token 的，
才是**代码/等待逻辑**问题。

---

## 2. 用过的工具与脚本（`tools/`）

### 2.1 自建靶站

| 文件 | 作用 |
| --- | --- |
| `test-sites/worker.js` | 一份实现，两个站差异全在环境变量 |
| `test-sites/site-a/` | non-interactive、无 action/cData、服务端不校验 |
| `test-sites/site-b/` | managed、带 `action=test-login` + `cData=trace-v1`、服务端强校验 |
| `test-sites/check.mjs` | 部署自检：用假 token 的错误码类型判断 secret 是否配对 |
| `test-sites/README.md` / `RESULTS-matrix.md` | 部署说明 / 实测数据 |

已部署：

- https://ts-test-a.850183221.workers.dev — sitekey `0x4AAAAAAGg8trPhRqBSgTLj`
- https://ts-test-b.850183221.workers.dev — sitekey `0x4AAAAAAGg8t0iSYSdezuny`

关键设计：`POST /verify` 会把 **siteverify 的原始返回**一并回传，并单独给出
`actionMatch` / `cdataMatch`。这样能区分：

- 「token 根本没拿到」→ 卡在签发阶段
- 「token 拿到了但站点不认」→ 卡在校验阶段

### 2.2 探针

| 脚本 | 作用 |
| --- | --- |
| `stub-probe.js` | **独立**复现打桩（假页面 + Fetch 拦截 + fulfill api.js），不经过 solver |
| `events-probe.js` | 加载真实页面，读页面记录的 `__tsEvents`，拿完整 token 并调 `/verify` |
| `ts-action-probe.js` | hook `turnstile.render`，抓真实站点的 action/cData |
| `state-probe.js` | 在真实页面里跑 solver 的 `REAL_PAGE_JS_STATE`，看是否抛异常 |
| `page-dump.js` / `noclick-probe.js` / `fp-dump.js` / `webgl-probe.js` | 页面结构 / 零点击 / 指纹快照 / WebGL |

### 2.3 压测与矩阵

| 脚本 | 作用 |
| --- | --- |
| `ltest.sh` / `ltest2.sh` | 打固定 url / 任意 url，只统计通过率与耗时 |
| `matrix.sh` / `matrix2.sh` | sitekey × headless 矩阵、打桩 vs 真页面矩阵 |
| `stub-bisect-emu.sh` / `stub-bisect2.sh` | 用 `TURNSTILE_NO_EMU` 分组二分 CDP 覆盖 |
| `stub-flags-test.sh` / `stub-desktop-test.sh` / `stub-nofp-test.sh` | 旗标 / 桌面 profile / 指纹脚本 单变量 |
| `cuttly-*.sh` | cuttly 的对照与衰减测量 |
| `final-check.sh` | 最终 8/8 确认 |

### 2.4 启动脚本

| 脚本 | 作用 |
| --- | --- |
| `wsl-start.sh` | WSL 有头 + real 模式 |
| `win-start.sh` | Windows（git-bash） |
| `stub-start.sh` | 打桩模式（循环参数可覆盖） |
| `native-ab.sh` / `native-b.sh` | WSL 原生跑靶站 / 单站 |

---

## 3. 问题清单：现象 → 根因 → 解法

> 每一条都是实测确认过的，不是推测。

### 3.1 真页面模式（cuttly）

| # | 现象 | 根因 | 解法 |
| --- | --- | --- | --- |
| 1 | 每次请求白等满 25s | `Page.domContentEventFired` 是一次性事件，先触发被消费后再 `wait_for_event` 只会干等到超时 | 改成轮询 `document.readyState`（幂等） |
| 2 | 29s 预算不够 | 一次干净通过要 14-25s，余量只有 4s | real 模式默认预算放宽到 90s |
| 3 | 窗口在两个尺寸间跳变，挂件被反复重置 | `--window-size` 写成 `1380x1000`（Chrome 要 `WIDTH,HEIGHT` 逗号格式）被静默忽略，随后 `Browser.setWindowBounds` 又改尺寸 | 用逗号格式固定窗口；`setWindowBounds` 默认不动 |
| 4 | 每次点击耗时 10.3s | 2 个 `Input.dispatchMouseEvent` 各打满 5s CDP 超时 | 由 #5/#6 消除 |
| 5 | 点击预算恒为 0，**一次点击都不发生**，必然超时 | `TURNSTILE_REAL_MAX_CLICKS` 的 `unwrap_or(0)`（一次批量替换改错了位置） | 默认改 8 |
| 6 | 点击后状态永远停在 `interactive` | 点击命中了 cuttly 的 `target=_blank` 广告链接，**用户手势**触发的新标签抢走前台 → `visibilityState=hidden` → Turnstile 暂停验算 | 每次点击后 `Page.bringToFront`，判定窗内每 2s 纠正 |
| 7 | 冷启动第一次必挂 | 前 4 次点击时挂件还没起来（`unsolved`），每轮却白等 8s，51s 后才 interactive，预算已耗尽 | 判定窗按状态分流：只有 `interactive` 那一下等 8s，其余 2s |
| 8 | 自动签发的挂件被点击「点坏了」 | 靶站 A/B 0 点击 3-12s 就签 token，连点 8 次反而拿不到 | 新增 `TURNSTILE_REAL_PASSIVE_MS`（默认 15s）：先静等只看 token，过窗才动鼠标 |

修复后真页面模式：**21/22 = 95%，多数 26s**（Windows 6/6，18-21s）。

### 3.2 headless 与容器

| # | 现象 | 根因 | 解法 |
| --- | --- | --- | --- |
| 9 | Linux 上通过率远低于 Windows | headless 是强自动化信号：挂件直接走到 `render,error`（A）或 `render,before-interactive`（B），CF 不签 token | 默认改成 headed；受控矩阵 headless 0/15 vs headed 15/15 |
| 10 | 容器里没显示器，headed 起不来 | 无 X server | 镜像装 `xvfb`，`docker/entrypoint.sh` 在 `HEADLESS=0` 时起 `Xvfb :99 -screen 0 1920x1080x24` |
| 11 | `docker build` 卡在下载 Chrome（`curl exit 56`） | WSL2 容器 bridge 传大文件会断 | 用 `docker build --network host`；Dockerfile 里改成下载失败自动降级到 Debian chromium，不再中断构建 |

容器实测：headed+Xvfb → 靶站 A 4.9s/4.1s、B 16.4s；headless → 90s 超时。

### 3.3 打桩模式

| # | 现象 | 根因 | 解法 |
| --- | --- | --- | --- |
| 12 | 打桩全 0，`websocket read timed out` | 默认点击参数是**每 30ms 一下、最多 240 下**，7 秒点 240 次把 CDP 点到不响应 | 收敛点击参数（实测建议 ≥1000ms、≤15 次） |
| 13 | 靶站上打桩也 0/6，而独立探针 3/3 | 假页面 + **多层 CDP 身份覆盖叠加**成可检测的不一致（UA 覆盖 + client hints 头 + 指纹脚本 + 设备度量） | 新增 `TURNSTILE_NO_EMU` 分组开关；桩模式默认 `fp,ua,headers` |
| 14 | 移动指纹 + 假页面 + 真 sitekey 拿不到 token | 移动模拟与假页面组合更易被识别（`bodyLen` 停在 268） | 新增 `TURNSTILE_DEVICE_PROFILE=desktop` |
| 15 | 极简旗标被硬绑在 real 模式上，桩路径用不到 | `clean_profile` 一个变量管两件事 | 拆出 `TURNSTILE_MINIMAL_FLAGS` 独立开关 |

**走过场的排除项**（都做过单变量，都不是原因）：假页面结构、启动旗标、`device.js` 指纹脚本、
窗口/屏幕尺寸不一致、等待方式（阻塞 `awaitPromise` vs 25ms 轮询）。

### 3.4 工具自身的 bug（排查过程中被自己坑过）

| # | 现象 | 根因 | 解法 |
| --- | --- | --- | --- |
| 16 | 第一版矩阵打桩格全部 `no-output` | 探针连 browser 端再 `attachToTarget`，但 `Fetch.*` 命令**漏传 sessionId** | 所有页面域命令都带 sessionId |
| 17 | 同上，事件被处理两遍 | 同时挂了 `ws.onmessage` 和 `ws.on('message')` | 只留一个 handler |
| 18 | 桩页面 token 读不到（`len=0`） | 探针读 `window.__tsToken`，而 solver 假页面用 `__tsTokens` | 兼容三种约定：`__tsToken` / `__tsTokens` / `input[name=ts-response]` |
| 19 | 靶站「找不到挂件」 | 靶站容器是 `<div id="widget">`，solver 靠 `.cf-turnstile` 定位 | 改成与 cuttly 同构：`id="turnstile-container" class="cf-turnstile" data-sitekey=…` |
| 20 | 脚本变量在 wsl 里被吞（`$s` 为空） | `wsl -- bash -c '...$var...'` 透传会丢变量 | 一律写成脚本文件执行 |
| 21 | 脚本里的 `cd()` 覆盖了 shell 内建 `cd` | 函数名撞名 | 改名 `cc_arg` |

---

## 4. 关键实测数据

### 4.1 headless vs headed（10 格 × 3 次 = 30 次，轮转交错）

| cell | render | token | 耗时 ms |
| --- | --- | --- | --- |
| `real-A-headed` | 3/3 | **3/3** | 7913 / 8397 / 8481 |
| `real-A-headless` | 3/3 | **0/3** | — |
| `real-B-headed` | 3/3 | **3/3** | 5607 / 8108 / 10842 |
| `real-B-headless` | 3/3 | **0/3** | — |
| `stub-A-headed` | 3/3 | **3/3** | 7578 / 7623 / 10095 |
| `stub-A-headless` | 3/3 | **0/3** | — |
| `stub-B-headed` | 3/3 | **3/3** | 5096 / 7606 / 7574 |
| `stub-B-headless` | 3/3 | **0/3** | — |

**headless 合计 0/15，headed 15/15，零例外。**

> 「到底是没点中、还是点了被拒」已在 §21 用取证（截图 + AX + 页内回调 + 绝对时间对齐）定案：
> **点击确实送达挂件，CF 判定失败并不发 token（error 600010）**。

### 4.2 action / cData 的作用位置（site-B 服务端强校验）

| 打桩时传的 | token | `/verify` | siteverify 回传 |
| --- | --- | --- | --- |
| 不传 | **3/3 拿到** | **0/3 通过** | `action:""` `cdata:""` |
| `action=test-login` `cData=trace-v1` | **3/3 拿到** | **3/3 通过** | 回传一致 |

→ **action / cData 只影响站点侧校验，不影响 CF 是否签发。**

### 4.3 最终确认（8/8）

| 路径 | 站 | 结果 |
| --- | --- | --- |
| 桩模式（desktop + minimal + `no=fp,ua,headers`） | ts-test-a | **PASS 3.9 / 3.1 / 3.3s**，`/verify` 全 true |
| 真页面（移动指纹 + minimal） | ts-test-a | **PASS 4.5 / 4.2 / 4.3s**，`/verify` 全 true |
| 真页面 | ts-test-b | **PASS 16.6 / 16.8s**，`/verify` 全 true |

### 4.4 cuttly 打桩的衰减（同一会话内）

| 阶段 | 结果 |
| --- | --- |
| 会话早期 | 探针 PASS 5s |
| 中期 | 1/3、1/2 |
| 末期 | **0/4**（`bodyLen` 全部退回 259） |

三个对照排除了代码因素：dummy `1xAA` @ cuttly 域名 → PASS 6.9s；
**探针 + solver 自己 dump 的 cuttly 假页面 → 2/2 PASS ~10s**；同配置打靶站 → 3/3。

---

## 5. 被推翻的结论（重要：别再重复这些弯路）

| 曾经的说法 | 实际 |
| --- | --- |
| 「WebGL / 字体 / GPU 是 Linux 过不了的原因」 | **错**。26 个指纹字段全是无辜的，null WebGL 也能过 |
| 「`rch` 请求永远不返回」 | **错**。`rchStatus=200` 在全部运行里都成立，差别在返回**内容**（`bodyLen` 259 vs 1020） |
| 「cuttly 是 invisible 模式，不需要点击」 | **错**。真实页面需要点击（95% 靠点击达成）；零点击实测 0/5 |
| 「打桩对真 sitekey 原理上不可行」 | **错**。靶站上 3/3，3 秒拿到 token 且 `/verify` 通过 |
| 「cuttly 这个站特殊」 | **无依据**。headless 单独就足以让任何站失败 |
| 「headless 是元凶」→ 撤回 → 再确认 | 先被 n=1 的过拟合骗了，撤回；随后受控矩阵（0/15 vs 15/15）确认它**确实**是决定性变量 |
| 「点击预算是 8」 | **错**。代码里是 `unwrap_or(0)`，cuttly 的 95% 是靠启动脚本显式传 8 才成立的 |

---

## 6. 当前默认行为

| 项 | 默认 | 说明 |
| --- | --- | --- |
| `HEADLESS` | **关（有头）** | headless 会让 Turnstile 变「要求交互」；容器里由 entrypoint 起 Xvfb |
| `timeOut` | real 模式 90s，其他 29s | |
| `TURNSTILE_REAL_MAX_CLICKS` | 8 | 被动窗过期后的点击预算 |
| `TURNSTILE_REAL_PASSIVE_MS` | 15000 | 先静等只看 token，过窗才动鼠标 |
| `TURNSTILE_NO_EMU`（桩模式） | `fp,ua,headers` | 关掉指纹脚本、UA 覆盖、额外请求头 |
| `TURNSTILE_REAL_WINDOW` | `1380x1000` | 自动转成 Chrome 的逗号格式 |
| `XVFB_SCREEN` | `1920x1080x24` | 必须不小于 `TURNSTILE_REAL_WINDOW` |

### 新增开关一览

| 环境变量 | 用途 |
| --- | --- |
| `TURNSTILE_MINIMAL_FLAGS` | 极简启动旗标（不再绑在 real 模式上） |
| `TURNSTILE_DEVICE_PROFILE=desktop` | 桌面指纹（Windows UA / `sec-ch-ua ?0` / Win32 / 1920×1080 / 无触控） |
| `TURNSTILE_NO_EMU=metrics,ua,headers,fp,locale,tz,media,touch\|all` | 分组关闭 CDP 覆盖（排查用） |
| `TURNSTILE_DUMP_PAGE=1` | 把生成的假页面写到 `/tmp/stub-page.html` |
| `TURNSTILE_REAL_PASSIVE_MS` | 真实页面模式的被动等待窗口 |
| `TURNSTILE_REAL_MAX_CLICKS` | 真实页面模式的点击预算 |

---

## 7. 未解决 / 已知限制

### 7.1 桩模式 × 交互型挂件（site-b）不通

一次点击都没发生。`find_turnstile_click_targets` 按「`div` 宽 290-310px」找点击目标，
即使把假页面挂件固定成真实的 300×65，**Turnstile 渲染后仍覆盖了容器尺寸**，找不到目标。
这种场景目前只能走真页面模式（靶站 B 实测 16.7s 稳定通过）。

### 7.2 cuttly 打桩 0/3，且最后一个差异没分离

已排除：假页面（dump 出来喂探针 2/2 过）、启动旗标、`device.js`、CDP 覆盖（`NO_EMU=all` 仍 0/3）、
等待方式（阻塞 `awaitPromise` 与 25ms 轮询都失败）。

唯一未分离的差异：

- solver 走 `Target.createBrowserContext` + **受限 Fetch patterns**（`host` / `*challenges.cloudflare.com*` / `*turnstile*`）+ **25ms 高频 token 轮询**
- 探针是直连 page target + `*` patterns + 2.5s 轮询

这个差异**只在 cuttly 这种敏感站上放大**，在靶站上两种都用不出差别。

### 7.3 cuttly 的数字目前不可用

出口 IP 已被自己打脏（探针 1/2 → 0/4，`bodyLen` 退回 259）。
要真正评估打桩对真站的能力，需要换一条干净出口（代理）。

### 7.4 被动窗带来的延迟没在 cuttly 上验证

`TURNSTILE_REAL_PASSIVE_MS=15000` 把 cuttly 的首次点击从 ~2s 推迟到 15s，
总耗时可能从 26s 涨到 ~40s。**这一改动还没在 cuttly 上回归验证过。**

### 7.5 容器内存

WSL 只有 1.9GB。headed Chrome + Xvfb 比 headless 吃更多内存，
矩阵压力大时出现过 `no-cdp`（chrome 启动超时）。已用「每轮之间 sleep 2s」缓解，
但低内存设备上仍需调小 `BROWSERS` / `TABS`。

---

## 8. 复现步骤

```bash
# 1) 靶站（已部署，如需重建见 tools/test-sites/README.md）
node tools/test-sites/check.mjs https://ts-test-a.850183221.workers.dev

# 2) 最终确认：桩路径 + 真页面
bash tools/final-check.sh          # 在 WSL 里跑

# 3) 矩阵（sitekey × headless）
bash tools/matrix2.sh

# 4) 排查 CDP 覆盖
bash tools/stub-bisect-emu.sh

# 5) 容器（WSL 里）
docker build --network host -t turnstile-solver .
docker run -d -p 3000:3000 -e API_KEY=t -e HEADLESS=0 -e TURNSTILE_PAGE_MODE=real turnstile-solver
```

### 一个通用排查顺序（下次遇到「拿不到 token」按这个走）

1. 看 `bodyLen`：259~268 = 环境/信誉问题；1020+ 且无 token = 代码/等待问题
2. 换 **headed**（最常见）
3. 换 **干净出口 IP**（信誉）
4. 减旗标（`TURNSTILE_MINIMAL_FLAGS=1`）
5. 减 CDP 覆盖（`TURNSTILE_NO_EMU=all` 再逐组加回）
6. 换桌面 profile（`TURNSTILE_DEVICE_PROFILE=desktop`）
7. 换受控靶站对比，确认是「机制」还是「站点」

---

## 9. 代理实验（换出口 IP 后的结论）

用一条 HTTPS 代理（`bringyour.com`，`:7131`）复测。代理本身健康：直连出口
`89.185.24.30` → 经代理 `31.94.18.81`。

### 9.1 关键对照：同一代理出口

| 打的是谁 | 结果 |
| --- | --- |
| **独立探针** @ cuttly 真 sitekey | **2/3 PASS**（7.5s / 10.0s，`bodyLen=1020`） |
| **solver 桩路径** @ cuttly 真 sitekey | **0/3**（30s `websocket read timed out`） |
| solver 桩路径 @ 自建靶站 A（健全性） | **2/2 PASS**（9.1-12.8s） |

### 9.2 由此确定的两件事

1. **不是我们出口 IP 的信誉**。换成全新出口，探针在 cuttly 上立刻能过（2/3）。
   之前"IP 被打脏"的判断需要修正为：**衰减是 (zone × IP × 指纹) 组合级的**，
   换一个维度就从零开始评分。
2. **cuttly 打桩在原理上是可行的** —— 探针在同一出口拿到 752 字符真 token，
   `bodyLen=1020`（挂件确实渲染了）。

### 9.3 仍然没解决的：solver 桩路径 @ cuttly

在代理出口下已排除：

| 排除项 | 做法 | 结果 |
| --- | --- | --- |
| CDP 身份覆盖 | `TURNSTILE_NO_EMU=all` | 仍 0/3 |
| 等待方式（阻塞 `awaitPromise`） | 改成外部轮询（`TURNSTILE_TOKEN_POLL_MS`，默认 400ms） | 仍 0/3 |
| 轮询频率压垮渲染进程 | `TURNSTILE_TOKEN_POLL_MS=2500`（与探针一致） | 仍 0/3 |

错误始终是 `websocket read timed out`，即 **CDP evaluate 在这条路径上挂死**
（而同一台机器、同一代理、同一 sitekey，探针的 evaluate 正常返回）。

剩余未分离的差异（按嫌疑排序）：

1. `Target.createBrowserContext` + 在该 context 内 `createTarget`
   （探针是在默认 context 上 `createTarget`）
2. **受限 Fetch patterns**（`host` / `*challenges.cloudflare.com*` / `*turnstile*`）
   vs 探针的 `*`
3. real 模式之外仍固定追加的几个旗标：
   `--disable-blink-features=AutomationControlled`、`--ignore-certificate-errors*`、
   `--disable-notifications`、`--force-webrtc-ip-handling-policy=…`（探针一个都没有）
4. 求解器对每个请求新建 context 并丢弃（探针复用同一个 browser 进程）

### 9.4 因此的工具结论

- 要**判断真站能不能打** → 用独立探针（`tools/stub-probe.js`），它是可信的基准。
- 要**在真站上批量跑** → 目前只有真页面模式可靠（靶站 A 3/3、B 2/2）。
- 桩路径在**自建靶站**上完全可用（3/3，3s），适合做回归。

---

## 10. 后续三项单变量（全部为 opt-in 开关，默认不改行为）

### 10.1 用户观察：打桩渲染出来的组件比真站小很多？

实测：**不是「小」，是根本没画出来**。

| 场景 | 容器尺寸 | 页面 HTML 长度 |
| --- | --- | --- |
| 靶站 A 真实页面（渲染成功后） | `620x70` | **4558** |
| cuttly 的打桩假页面（CF 拒绝时） | `300x65` | **339** |

真实站点上容器是块级 div 撑满（620x70），但 **Turnstile 挂件本身一直是 300×65**。
假页面把容器设成 `300x65` 是对的（尺寸和点击目标启发式都匹配）。
看起来「很小」的那一刻，其实是 `bodyHtmlLen≈339` 的**空盒子** —— CF 没让挂件渲染。
对照：探针成功那次 `bodyLen=1020~1049`，才是有内容的。

### 10.2 拉长超时窗口有用吗？

**没用。** `timeOut=120000`，cuttly 打桩 × 代理 **0/3**，而且每次都完整跑满 120 秒
才报 `websocket read timed out`。所以不是「CF 算得慢」，是 **CDP evaluate 完全无响应**
（120 秒内渲染进程一个字节都没回）。

### 10.3 拦截所有请求（`TURNSTILE_FETCH_ALL=1`）有用吗？

**单独用没用。** 靶站 A 仍 4.3s 通过；cuttly 直连 0/2、代理 0/3。

### 10.4 关掉所有身份痕迹（`TURNSTILE_NO_EXTRA_FLAGS=1` + `NO_EMU=all` + `FETCH_ALL=1`）

| 目标 | 结果 |
| --- | --- |
| cuttly 直连 #1 | **PASS 9.1s，tokenLen=752**（solver 桩路径首次成功） |
| cuttly 直连 #2 | FAIL 29.6s |
| cuttly 代理 #1/#2/#3 | FAIL ×3 |
| 靶站 A 直连 | **FAIL 29.7s**（回归） |

→ **不是单一确定性因素**：能让 cuttly 过的那套配置会把靶站搞挂，反之亦然。
剩余波动更像概率性判定，不是某个开关的确定性效果。

### 10.5 当前建议

- **真站**：用真页面模式（靶站 A 3/3、B 2/2 稳定；cuttly 历史 21/22）
- **判断「打桩能不能打某站」**：用独立探针 `stub-probe.js`（cuttly 经代理 2/3）
- **打桩路径**：只在自建靶站上稳定（3/3，3-4s），不要默认开上述三个 opt-in 开关

新增 opt-in 开关（默认关闭，不影响现有行为）：

| 开关 | 作用 |
| --- | --- |
| `TURNSTILE_FETCH_ALL=1` | 桩模式拦截**所有**请求（与独立探针一致），非 CF 请求直接失败 |
| `TURNSTILE_NO_EXTRA_FLAGS=1` | 不追加 `--disable-blink-features=AutomationControlled`、`--ignore-certificate-errors*` 等常驻旗标 |
| `TURNSTILE_TOKEN_POLL_MS` | 桩模式 token 轮询间隔（默认 400ms，clamp 100-10000） |

---

## 11. 最终结论：三层身份伪造就是元凶（默认值已改）

### 11.1 glados.one 打桩测试（用户指定的新目标）

`https://glados.one/console/checkin` / `0x4AAAAAAFF5pkT0bg7fX7nw`

| 配置 | 结果 |
| --- | --- |
| 旧默认（`NO_EMU=fp,ua,headers`） | **0/4**（30s `websocket read timed out`） |
| `bare`（`NO_EMU=all` + `NO_EXTRA_FLAGS=1` + `FETCH_ALL=1`） | **4/4 PASS**（3.1-6.3s） |

### 11.2 为什么会这样

桩路径一直在同时伪造**三层身份**：

1. **启动旗标**（~45 个 `--disable-*` + `--disable-blink-features=AutomationControlled`）
2. **CDP 覆盖**（UA override + `sec-ch-ua` 请求头 + `device.js` 指纹脚本 + 设备度量 + locale/tz/media/touch）
3. **移动设备指纹**（412×915 + Android UA）

单独关掉任何一层都不够（实测每一层单独关都仍失败），**三层全关才过**。
这与之前「启动旗标是累加效应」的结论一致 —— 假页面上任何一层伪造都是可检测的不一致。

另外还有第四个坑：**默认自动点击（30ms × 240 次）** 会把 CDP 点到不响应。

### 11.3 新的默认值（实测 16/17 通过）

| 项 | 新默认 | 依据 |
| --- | --- | --- |
| `TURNSTILE_MINIMAL_FLAGS` | **默认开**（`TURNSTILE_FULL_FLAGS=1` 才用完整集） | 完整旗标集让 CF 推向「要求交互」 |
| `TURNSTILE_EXTRA_FLAGS` | **默认关**（不追加 AutomationControlled / ignore-certificate-errors / hide-scrollbars 等） | 桩模式必须关；real 模式关掉后 B 站 16.7s → 4.0s |
| `TURNSTILE_DEVICE_PROFILE` | **默认 desktop**（`=mobile` 可切回） | 移动模拟 + 假页面 + 真 sitekey 拿不到 token |
| `TURNSTILE_NO_EMU`（桩） | **默认 `all`** | 关掉全部 CDP 覆盖才稳 |
| `TURNSTILE_FETCH_ALL`（桩） | **默认开** | 非 CF 请求直接失败，避免挂住拖死渲染进程 |
| `TURNSTILE_AUTO_CLICK` | **默认关**（IUAM 仍为开） | 0 点击就能 3-5 秒拿到 token |
| `TURNSTILE_CLICK_INTERVAL_MS` | 800（原来 30） | 开启点击时也不至于点死 |
| `TURNSTILE_CLICK_MAX_ATTEMPTS` | 20（原来 240） | 同上 |

### 11.4 验证结果

**桩模式（全新默认值，不传任何调参）**

| 目标 | 结果 |
| --- | --- |
| 自建靶站 A | **5/5**，3.5-5.1s |
| glados.one（真站） | **5/6**，3.5-4.3s |
| cuttly（真站） | **6/6**，3.1-4.3s |

合计 **16/17 = 94%**，全部 3-5 秒（旧默认是 0/N 且 30 秒超时）。

**真页面模式（全新默认值）**

| 目标 | 结果 |
| --- | --- |
| 自建靶站 A | **2/2**，5.0s（冷启动首次 47.8s） |
| 自建靶站 B | **2/2**，4.0s（旧默认 16.7s，**快 4 倍**） |

### 11.5 一个重要的附带结论

`--disable-blink-features=AutomationControlled` 和 `--hide-scrollbars` 这两个「业界标配」的
反检测旗标，在本项目里是**净负面**的：

- 桩模式：加了就拿不到 token
- real 模式：去掉后 B 站从 16.7s 降到 4.0s

所以「堆反检测旗标」本身就是特征。这与最初读到的 `Cloudflare-challenge` 仓库注释一致：
*piling on `--disable-*` / stealth flags only adds a detectable fingerprint.*

---

## 12. 默认值速查（新部署直接生效）

```bash
# 桩模式（默认）：什么都不用设
# 实测 靶站A 5/5、glados 5/6、cuttly 6/6，全部 3-5 秒

# 真页面模式（交互型挂件 / 需要点击的页面）
TURNSTILE_PAGE_MODE=real

# 容器里要有头（镜像 entrypoint 自动起 Xvfb）
HEADLESS=0
```

如果哪天某站点突然 0 通过，按这个顺序回退排查（见第 8 节）：

1. `bodyLen` 是 259~268 还是 1020+（环境/信誉 vs 代码/等待）
2. `DEBUG=1 TURNSTILE_DUMP_PAGE=1` 看桩页面长什么样
3. 换 `TURNSTILE_PAGE_MODE=real` 试
4. 换出口 IP
5. `TURNSTILE_FULL_FLAGS=1` / `TURNSTILE_EXTRA_FLAGS=1` / `TURNSTILE_DEVICE_PROFILE=mobile`
   逐个加回去，确认是不是某个「优化」反而害事

---

## 13. 容器里 0 通过的真正原因：默认「0 点击」（2026-12-05 定案）

### 13.1 现象

GHCR 镜像（arm64，Oracle aarch64，4C/24G）跑桩模式：

| 目标 | 容器 | 同一份代码在 WSL 原生 |
|---|---|---|
| 靶站 A（自建） | PASS 3.8s | PASS 3.5s |
| glados.one | **0/6，29.5s `websocket read timed out`** | PASS 3.9-4.7s |
| cuttly | **0/6，29.5s** | PASS 3.1-4.3s |

### 13.2 一条条排除掉的假设

| 假设 | 实验 | 结果 |
|---|---|---|
| 资源不够 | `BROWSERS=1 TABS=2`（capacity 2，机器 24G） | 仍 0/3 |
| 网络/NAT | `--network host` | 仍 0/2 |
| DNS/IPv6 | `--dns 1.1.1.1` + 禁用 IPv6（容器内 curl CF 85ms 正常） | 仍 0/4 |
| `/dev/shm` 太小（默认 64M） | `--shm-size=1g` | 仍 0/4 |
| 缺 GL 驱动（WebGL=null） | 镜像补 `libgl1-mesa-dri`（llvmpipe） | 仍 0/4 |
| 缺窗口管理器，窗口没焦点 | 容器内热装 openbox | 仍 0/4 |
| Chrome 版本（CfT 158 vs 本地 Chromium 159） | 把镜像里的 CfT 158 抠出来在 WSL 上跑 | **PASS 5/5** |
| Xvfb 本身是元凶 | WSL 装 Xvfb，`DISPLAY=:99` 跑本地二进制 | **PASS 5/5** |
| CI 编译出的二进制有问题 | 抠出镜像里的 `/app/turnstile-solver` 在 WSL+Xvfb 跑 | **PASS 4/4** |
| 启动旗标 | `TURNSTILE_FULL_FLAGS=1` | 仍 0/4 |
| 指纹覆盖 | 只开 fp（`NO_EMU=ua,headers,metrics,...`） | 仍 0/4 |

两条交叉验证特别关键：**同一个二进制 + 同一个 Chrome + 同一个 Xvfb，在宿主机上过、在容器里不过**。
说明不是代码、不是浏览器、不是显示服务器，而是容器环境被 CF 判成了「需要交互」。

### 13.3 抓屏定位（决定性证据）

在容器里请求 glados 的同时对 Xvfb 抓屏（`import -window root`）：

- 桩页面加载正常，**挂件完整渲染成桌面尺寸 300x65**
- 显示「Verify you are human」+ Cloudflare logo，**复选框是空的**
- 也就是：CF 要求交互，而当时默认 `TURNSTILE_AUTO_CLICK=0` —— 代码从不点击，只能等 30 秒超时

对照组：同一 sitekey 在 WSL 上 CF 直接静默签发（3-5 秒出 token，从未需要点击）。

### 13.4 结论与修法

「0 点击通过率最高」这个结论**只在开发者本机成立**：CF 会根据出口信誉 / 环境信号决定
「静默签发」还是「要求交互」。所以默认值不能写死成「永不点击」。

修法——**先被动、后点击**：

```
先静等 TURNSTILE_CLICK_DELAY_MS（默认 4000ms）只轮询 token
  → CF 自己签了：直接返回，一个点击都没发（靶站 A、WSL 上的站点）
  → 没签：按 TURNSTILE_CLICK_INTERVAL_MS（默认 800ms）点击，
          最多 TURNSTILE_CLICK_MAX_ATTEMPTS（默认 20）次
```

实测（Oracle 容器，默认值、不带任何 env）：

| 目标 | 结果 |
|---|---|
| glados.one | PASS 5.3s / 3.9s |
| cuttly | PASS 5.1s / 3.6s |
| 靶站 A | PASS 3.6s |

### 13.5 顺带发现的另一个坑（已修）

`applied_for_mode(request.mode == "turnstile", ...)` 的第一个参数叫 `randomize`，桩模式恒为
`true`，于是每次请求都随机挑一个 **Android 移动端 profile**（日志里的 `Honor 90`、
`Infinix Hot 30`）。`TURNSTILE_DEVICE_PROFILE=desktop` 这条分支在桩模式下是死代码。

当时因为桩模式 `NO_EMU=all` 关掉了设备覆盖，实际不生效、不影响通过率，但日志严重误导 ——
排查容器问题时会误以为「桌面默认值已经生效了」。

**已修复**：

| 改动 | 之前 | 之后 |
|---|---|---|
| 档位来源 | `randomize` 入参（桩模式恒 true） | 只看 `TURNSTILE_DEVICE_PROFILE` |
| `TURNSTILE_DEVICE_PROFILE` 取值 | `desktop` / `mobile`（桩模式下无效） | `desktop`（默认）/ `mobile` / `random` |
| 无法识别的值 | 落到 desktop | 仍落到 desktop，但不再静默退回随机 |
| 日志 | 硬写 `(Chrome X, Android Y)`，桌面档位也打 "Android 10" | `ActiveProfile::describe()` 如实描述 |
| `mobile` 档位的 UA | `Android 16; K)`（占位符漏了） | `Android 16; Pixel 9 Pro)` |
| `ActiveProfile.ua_model` | 只写不读，编译告警 | 删掉（UA 仍由 `apply_profile` 拼） |

实测四个档位的日志：

```
[默认/desktop] Windows Desktop (desktop, Windows NT 10.0, Chrome 159)
[mobile]       Pixel 9 Pro (mobile, Android 16, Chrome 159)
[random]       Samsung Galaxy S21 FE (mobile, Android 11, Chrome 138, randomized)
[bogus]        Windows Desktop (desktop, Windows NT 10.0, Chrome 159)
```

并补了单元测试 `fingerprint::tests::device_profile_follows_env` 锁住这些行为。

---

## 14. 桩模式下「改 UA」单独就是致命的（2026-12-05 实测）

### 14.1 实验

WSL 原生 + 有头 + 默认启动旗标，桩模式，只动 `TURNSTILE_NO_EMU`，
让「UA 覆盖」成为唯一变量（每次 3 个目标各打一次）：

| 配置 | UA 覆盖 | 其它覆盖 | 靶站 A | glados | cuttly | 合计 |
|---|---|---|---|---|---|---|
| 默认（`NO_EMU=all`） | ❌ | ❌ | PASS 7.4s | PASS 2.9s | PASS 3.5s | **3/3** |
| 全开（`NO_EMU=`） | ✅ | ✅ | FAIL 29.8s | FAIL 29.3s | FAIL 29.3s | **0/3** |
| 只关 fp（`NO_EMU=fp`） | ✅ | 除 fp 外全开 | FAIL 29.4s | FAIL 29.4s | FAIL 29.3s | **0/3** |
| 关 fp+headers | ✅ | metrics+locale+tz+media+touch | FAIL 29.8s | FAIL 29.4s | FAIL 29.3s | **0/3** |
| **只开 UA** | ✅ | **无** | FAIL 30.2s | FAIL 29.3s | FAIL 29.3s | **0/3** |

结论：**UA 覆盖开 / 关，与通过率完全相关**（UA on → 0/12，UA off → 3/3）。
而且「只开 UA」这一行是最干净的隔离实验 —— 只发一条
`Network.setUserAgentOverride`，连 client hints 头和指纹脚本都没有，照样 0/3。

所以「改 UA 打桩成功过吗」的答案是：**没有，一次都没有**。
历史记录里 UA 开着的那几组（`NO_EMU=fp,ua,headers` 之前的各种组合）也全是 0/N。

### 14.2 为什么 UA 覆盖比别的覆盖更致命

`Network.setUserAgentOverride` 会同时改三处：

1. 请求头 `User-Agent`
2. JS 的 `navigator.userAgent`
3. 若带 `userAgentMetadata`，还会改 `navigator.userAgentData` 和 `sec-ch-ua*`

它改的都是**跨域可读、且被 CF 的挑战脚本大量采样**的表面。而桩页面本身是个
没有真实站点上下文的文档 —— 真实站点上有大量「环境自洽」的旁证（同源 cookie、
真实渲染的布局、站点自己的 JS 行为），假页面上一个都没有，于是任何一处
身份不一致都更容易被单独揪出来。

这也解释了为什么「三层身份伪造」是累加效应：单独关 UA 不够、单独关 fp 不够，
必须全关。

### 14.3 不是「改 UA 必死」

IUAM（`cf_clearance`）路径的默认值是 `NO_EMU=`（全开，含 UA 覆盖），代码上并没有
把它当成禁忌 —— 因为那条路径加载的是**真实页面**，环境自洽的旁证都在。
本次实验只覆盖桩模式，IUAM 没有实测，不下结论。

### 14.4 日志改为如实汇报

`Applied device profile: ...` 这行以前是**无条件**打印的，但 `NO_EMU=all` 时
一条覆盖都不会发出去 —— profile 算了、记了，却没用上，排查时会误以为桌面指纹已生效。

现在改成在 `setup_calls` 组装完成之后打印，如实区分：

```
默认(未设)   Windows Desktop (desktop, Windows NT 10.0, Chrome 159) — 未应用（NO_EMU=all），浏览器使用自身的真实指纹
只开UA       Windows Desktop (desktop, Windows NT 10.0, Chrome 159) — 已应用: ua
关fp+headers Windows Desktop (desktop, Windows NT 10.0, Chrome 159) — 已应用: ua,metrics,locale,tz,media,touch
全开         Windows Desktop (desktop, Windows NT 10.0, Chrome 159) — 已应用: ua,headers,fp,metrics,locale,tz,media,touch
```

---

## 15. real 模式去站点化（2026-12-05）

### 15.1 删掉了什么

real 模式（`TURNSTILE_PAGE_MODE=real`）原来有一段 cuttty 专属逻辑：

| 位置 | 内容 | 处理 |
|---|---|---|
| `REAL_PAGE_JS_SUBMIT` 常量 | 表单打分硬编码 `data-ladder-target`、`id` 含 `free`、`name="to"` 扣分 | **删除** |
| 「落地页没挂件就提交页面自带表单」整段 | 只为 cuttty 的「Continue with Ads」选择页存在 | **换成通用启发式** |
| 各处注释里的 cuttty 描述 | viewport / 点击预算 / bringToFront / 被动窗口 | 中性化 |

### 15.2 换成什么

cuttty 这类站点的落地页确实需要「先提交一个表单才出挂件」，这是**通用形态**（选择页 /
过渡页），不该被当成站点专属丢掉。所以改成一个不含任何站点特征的启发式
（`REAL_PAGE_JS_SUBMIT_FORM`）：

> 落地页没有挂件时，提交「**action 指回当前页面路径**」的那个**可见 POST 表单**。
> 命中零个或多个都不动手（宁可报 no widget，也不乱点）。

为什么用「action 指回本页」而不是「恰好一个可见 POST 表单」：cuttty 页面上有 3 个可见
POST 表单 —— 两个语言切换（`action=/locale`，带 `name="to"`）+ 一个
`#free-submit-form`（`action=` 当前路径）。跳去别的路径的表单天然被排除，
只剩真正「提交给本页处理」的那个。这是语义判据，不是特征匹配。

### 15.3 实测（WSL 原生 + 有头）

| 目标 | real 模式 | 说明 |
|---|---|---|
| cuttty | **2/2 PASS**（17.6s / 17.7s） | 走通用表单提交 → 挂件页 → 点击 |
| 靶站 A | **2/2 PASS**（4.0s / 4.6s） | 落地页直接有挂件，不触发提交 |
| glados | 0/2（no widget） | 登录后才出挂件，real 模式只加载落地页，与本次改动无关 |

桩模式回归 6/6（A / glados / cuttty 全过，3.0-4.1s），单测通过。

### 15.4 仍然存在的通用能力缺口

real 模式只加载 `url` 指向的**一个页面**，没有：cookie 注入、登录动作、
「等某选择器出现再操作」。所以「登录后才出现的 Turnstile」「需要先点几下才展开的挂件」
仍然处理不了 —— 这是能力缺口，不是站点专属逻辑能补的。要支持得给 `SolveJob` 加字段
（cookies / headers / 前置动作），属于另一件事。

---

## 16. 接口改造：兼容「异步任务 + errorId」文档（2026-12-05）

### 16.1 背景

原接口是**同步**的：`POST /turnstile` 直接阻塞到出 token 再返回。目标文档描述的是
**异步任务平台**：提交立即返回 `taskId`，再 `GET /result?id=` 轮询。两者不兼容。

按需求只做 **cf 打码部分**的接口兼容，**不做 reCAPTCHA、不做计费系统**。

### 16.2 改动

| 维度 | 之前 | 之后 |
|---|---|---|
| 协议 | 只有 POST | GET + POST |
| 认证 | X-API-Key / Bearer | 再加 `?api_key=` 查询参数 |
| 模式 | 同步阻塞返回 token | 异步：立即返回 `{"errorId":0,"taskId":"..."}` |
| 端点 | /health /cloudflare /turnstile /iuam | /health /turnstile /cf_clearance /result |
| 响应 | `{"success":true,"token":...}` | `{"errorId":0,"status":"ready","solution":{...},"elapsed_time":...}` |
| 错误 | `{"success":false,"message":...}` | `{"errorId":1,"errorCode":"ERROR_XXX","errorDescription":...}` |
| timeout | `timeOut`（毫秒） | `timeout`（秒，10-180，默认 90） |

映射关系：
- `/turnstile` → turnstile 模式
- `/cf_clearance` → iuam 模式（返回 cf_clearance Cookie 对象 + user_agent + ip）

> 早期版本曾提供一个占位 `/balance` 端点（全部返回 0）。按「不做任何计费系统」的
> 要求，该端点与所有计费/余额/限额字段已**整体删除**，接口里不再有任何计费相关内容。

### 16.3 实现

- 新增 `src/tasks.rs`：`TaskStore`，taskId → {Processing/Ready/Failed}，10 分钟 TTL，
  按 API key 隔离（不同 key 看不到彼此任务）。提交时起后台线程跑同步的 `SolverPool::solve`，
  主线程立即返回 taskId。
- `HttpHead` 保留 query string，新增 `query_param()`（含 percent-decode）。
- `route()` 重写：GET/POST 都走同一套参数解析（`param()`：GET 读 query，POST 读 body 再退回 query）。
- 响应层 `solution_json()` 把 `SolveOutcome` 转成文档的 solution 结构。
- 删掉旧的同步响应链（`SolveOutcome::to_json/to_token_json/to_clearance_json`、
  `SolveJob::from_json_with_mode`、`proxy::parse_from_request_body` 等），零编译警告。

### 16.4 实测（WSL 原生 + 有头）

| 测试 | 结果 |
|---|---|
| 错 key | ERROR_KEY_DOES_NOT_EXIST |
| ?api_key= 认证 | 通过 |
| GET /turnstile 立即返回 taskId | 通过 |
| /result 轮询 → ready + token | 3.5s |
| 不存在 taskId | ERROR_WRONG_CAPTCHA_ID |
| 缺 url | ERROR_WRONG_PAGEURL |
| POST JSON /turnstile | 通过 |
| /cf_clearance 提交 | 返回 taskId（靶站非整页 CF，轮询到 UNSOLVABLE，属站点性质） |
| timeout 越界 | 不报错（clamp） |
| 未知路径 | 404 ERROR_WRONG_PAGEURL |

### 16.5 未做（明确排除）

- reCAPTCHA v3 / Enterprise：无此端点
- cf_clearance 的 domain 字段：cookies 只存 name/value，拿不到 domain，返回空串

---

## 17. IUAM 一直过不去的真正原因：挑战页里的 `Runtime.evaluate`（2026-12-07 定案）

### 17.1 现象

IUAM（整页 Cloudflare 挑战 / `cf_clearance`）在容器里**永远过不去**：

- 点完勾选框后 CF **立刻换发一个新的挑战**（`__cf_chl_rt_tk` 变了），死循环；
- 日志里能看到 `cf_clearance` 拿到了，但页面标题一直是 `Just a moment...`；
- 换出口 IP 没用；换代理类型（浏览器级 / 系统级 / 透明）没用。

之前一直怀疑是「出口 IP 信誉差」（第 13 节的思路），**那是误判**。

### 17.2 决定性对照实验

同一台机、同一份 Chrome for Testing 158、同一法国出口（Scaleway 62.210.90.50）：

| # | 场景 | 调试端口 | CDP 客户端 | 页面内执行 JS | 结果 |
|---|------|:---:|:---:|:---:|------|
| 1 | 裸 Chrome + **人工**点击 | 无 | 无 | 无 | ✅ 过（标题变 `CF Target`） |
| 2 | 裸 Chrome + **人工**点击 | 有 | **无** | 无 | ✅ 过 |
| 3 | 裸 Chrome + **人工**点击 | 有 | 有 | **有（evaluate）** | ❌ 换发新挑战 |
| 4 | CDP 客户端 + **只截图 / 只读 cookie** + 人工点击 | 有 | 有 | 无 | ✅ 过 |
| 5 | CDP 客户端 + 只截图 / 只读 cookie + **合成点击** | 有 | 有 | 无 | ✅ 过（15~25s） |

结论（3）×（4）的唯一差异就是「页面里有没有跑过 `Runtime.evaluate`」：
**只要 evaluate 过一次，哪怕只是读 `document.title`，CF 就会把这次挑战判成机器人并换发新挑战**，
人在同一个浏览器里手动点也一样过不去。调试端口、代理方式、点击方式全都不是原因。

> 这也是为什么之前那些「按坐标点中勾选框、CF 也下发了 cf_clearance」的观察会误导方向：
> 那个 clearance 是**中间态**，CF 紧接着就重新挑战了。

### 17.3 新实现：全程不执行页面 JS

IUAM 现在只允许四个 CDP 域：

| CDP 域 | 用途 | 为什么不用别的 |
| --- | --- | --- |
| `Accessibility.getFullAXTree` | 页面标题（RootWebArea 的 name）+ 挂件 iframe 节点 | 挂件 iframe 在**闭源 shadow DOM** 里，`DOM.getDocument` / `DOM.querySelector` 根本看不到，只有 AX 树有 |
| `DOM.getBoxModel(backendNodeId)` | 挂件 iframe 在视口里的坐标 | 不用 `DOM.getDocument`（避免老 Chrome 的 `cdc_` 属性泄漏） |
| `Input.dispatchMouseEvent` | 带移动轨迹的点击 | 凭空出现的一次点击本身就是自动化特征 |
| `Network.getCookies` | 读 `cf_clearance` | 不需要读页面 JS |

配套细节：

- 页面状态判定（还在挑战页 / 已进站）从「evaluate 探针」改成读 **AX 根节点标题**；
  空标题（加载中）不算「已通过」。
- UA 改用 `Browser.getVersion` 读浏览器真实 UA（IUAM 不做 UA 伪装），
  不再 evaluate `navigator.userAgent`。
- Chrome 启动旗标去掉 `--disable-renderer-accessibility` —— 否则 AX 树是空的。
- 挂件坐标 = iframe 原点 + `(21, 33)`（CF 的挂件 iframe 固定 300×65，
  复选框在左侧内缩 ~13px、垂直居中），可用 `IUAM_CLICK_OFFSET` 覆盖。
- 挂件长时间不出现才 reload（reload 会把跑了一半的挑战整个重置）。
- `solution` 里额外返回**整个 cookie jar**（`cookies` 数组），下游重放要用。

### 17.4 实测

| 环境 | 结果 |
| --- | --- |
| WSL 法国透明代理 | 7/7 拿到 clearance；同出口同 UA 用 curl 重放 **200**（`CF Target`） |
| WSL 直连出口 | ✅（那次 CF 直接自动签发，不用点） |
| Oracle aarch64 容器（新镜像） | 3/3，19s 内完成，日志 `clicked widget at (263,337)` → `PASSED` → 正式 clearance |
| Oracle 容器 + 代理出口 | ✅ 同出口同 UA 用 curl_cffi 重放 **200 / `CF Target`** |

### 17.5 重放端的两条硬规矩（不是 solver 的锅）

1. **重放必须和出题同一个出口 IP**。Oracle 直连那个机房 IP（129.146.x）连**不带 cookie** 的
   curl 都会被 CF 挑战；出题浏览器过了、拿到的 clearance 也是真的，但换成本机直连去重放
   仍会被重新挑战（403 + `Just a moment...`）。走同一个代理（解题 + 重放同出口）就正常。
2. **重放端要像浏览器**。用 curl_cffi `impersonate="chrome"` 能过；裸 curl 在有些 IP 上也能过，
   但不保证（CF 会把 clearance 和 UA / TLS 指纹 / 出口 IP 关联）。

### 17.6 客户端视角的完整链路（按请求传 proxy + 客户端同代理重放）

产品主链路是**调用方自己指定出口代理**，实测（客户端 WSL → 公网入口
`https://solver.kyuhou.org`（caddy → 容器 3000）→ 客户端本地重放）：

```
POST https://solver.kyuhou.org/cf_clearance
{"url":"https://t.kyuhou.org/","proxy":"socks5://user:pass@host:port","timeout":120}
→ ready，solution.ip = 62.210.90.50   ← 出题确实走了请求里指定的代理
→ 客户端用**同一个代理**重放 → 200 "CF Target"   ✅
→ 客户端直连（换一个出口）重放 → 403 "Just a moment..."  ❌
```

3/3 轮都是 18~24s 通过。结论：

1. **请求里的 `proxy` 参数生效**：返回的 `solution.ip` 是代理的出口 IP，不是服务器自身 IP。
2. **重放必须和出题同一个出口**：同一个 clearance，换出口立刻 403。
3. 顺带发现：公网入口在 Cloudflare 后面，**用 python `urllib` 调 API 会被 CF 403**
   （curl 同一个请求 200 正常）—— 客户端用 curl / curl_cffi / fetch（带正常浏览器头）更稳。

---

## 18. HTTPS（TLS）代理在桥里的支持（2026-12-08）

### 18.1 现象

一条干净的「脏代理」（高风险 IP，TLS 端口）在**宿主机** `curl -x` 能通，程序里却稳定报
`代理不可用`；日志：

```
[Solve] 代理探活失败(proxy connection closed before headers)
[13:37] | FAIL | 代理不可用: proxy connection closed before headers
```

### 18.2 根因（两层，必须分开看）

1. **那条代理本身是 HTTPS(TLS) 代理**，不是明文 HTTP 代理。同一台机器、同一容器内实测：

   | 用法 | 结果 |
   | --- | --- |
   | `curl -x http://host:7155` | `code=000`，0.04s 被断（`Proxy CONNECT aborted`） |
   | `curl -x https://host:7155` | **`code=200`**，3.0s |

   它要求**先与代理本身做 TLS 握手**，再在 TLS 通道里发 `CONNECT`。

2. **程序把 `https://` 当 `http://` 用**。`connect_to_target` 里
   `"http" | "https" => connect_via_http_proxy(...)`，而 `connect_via_http_proxy` 是
   裸 `TcpStream` + 明文 `CONNECT`，没有任何 TLS 实现。所以探活必然秒断 → 请求还没进浏览器就被拒。

### 18.3 修法

- 引入 `rustls`（ring 后端，避开 aws-lc 的 cmake/nasm）+ `webpki-roots`（内置 Mozilla 根证书）；
- 新增 `Conn { Plain(TcpStream), Tls(StreamOwned<ClientConnection, TcpStream>) }`，
  桥的收发、`CONNECT` 握手、探活统一按 `Read + Write` 处理；
- `connect_plain_upstream()`：`https` 上游先 TLS 握手（超时先设在裸 socket 上），再发 `CONNECT`；
- `tunnel()` 分派：
  - 明文上游 → 原实现（两线程对拷，零改动）；
  - TLS 上游 → **单线程非阻塞轮询**（rustls 连接对象不能拆成读写两半；每轮推进
    socket→TLS、客户端→TLS、TLS→socket、TLS→客户端四件事，空闲 1ms 睡眠，避免半双工死锁）；
- `PROXY_TLS_INSECURE=1` 可关闭代理证书校验（脏代理常自签）。

### 18.4 实测

| 场景 | 结果 |
| --- | --- |
| WSL amd64，`MAX_BROWSERS=2`（代理浏览器） | `代理探活通过 exit_ip=82.22.105.83` → `status=ready` + 真 clearance |
| 甲骨文 arm64，`MAX_BROWSERS=2` | ready **19.0s**，`cf_clearance` ✓，出口 = 该脏代理 IP |
| 甲骨文 arm64，`MAX_BROWSERS=1`（串行，同一个桥） | ready **20.0s**，同一 IP ✓ |
| 回归：明文 `http://` 代理 / 无代理直连 / WARP | 全部 ready（27.1s / 15.0s / 15.0s） |

### 18.5 教训：探活必须真的取到出口 IP

同一批实验里还暴露了一个更隐蔽的坑：`probe_proxy` 的兜底分支只验证「`CONNECT` 隧道建立」，
而**死隧道**（WireGuard 握手没人应答）同样能秒回 `200 Connection established` —— 于是把一个
坏出口判成好的。修法是新增 `probe_proxy_strict`：过隧道发一条明文 HTTP，**必须拿回出口 IP**
才算通（`api.ipify.org` / `icanhazip.com` / `ifconfig.me` 任一成功）。这条现在用于 WARP 启动自检。

---

## 19. 前置 cf_clearance 校验 与 Turnstile token 的绑定关系（2026-12-08 决定性实验）

这一节的结论直接决定「打桩拿到的 token 到底能不能用」。

### 19.1 WAF 整页挑战的 HTTP 特征（可稳定探测）

直连被挑战的站点，抓包：

```
HTTP/2 403
cf-mitigated: challenge            ← 最硬的判据（值 = challenge 才可解；block 是硬拦）
server: cloudflare
```

body（约 4.9 KB）稳定含：`<title>Just a moment...</title>`、`challenge-platform`、
`Enable JavaScript and cookies`。

### 19.2 桩模式对「前置挑战」是免疫的（所以不会有错误特征）

默认桩模式下，`Fetch` 拦截把**顶层 document 换成我们自己的桩页**
（`solver.rs` 的 `RouteState`：document → `fulfillRequest` 桩页；`api.js` → 缓存；
`challenges.cloudflare.com` 其它 → 放行；其余全部 `failRequest`），目标站的 HTML 一次都不会下载。

实测（当时的线上靶站 `t.kyuhou.org`，前置 WAF 挑战 + `managed` 真 sitekey；
该靶站 2026-12-08 已退休，等价能力现在由 `tools/test-sites/` 的 `ts-a` / `ts-b` 自定义域 + WAF 规则提供）：

| 模式 | 结果 |
| --- | --- |
| 桩模式（默认） | **ready 5.0s**，拿到**真 token**（`1.sC2EmSfs…`），`/verify` → `success: true` |
| 真页面模式 `TURNSTILE_PAGE_MODE=real` | 11.1s 后 `ERROR_CAPTCHA_UNSOLVABLE: real-page mode: no Turnstile widget on page` |

结论：**桩模式下不会出现任何「需要代理 / 需要 clearance」的错误特征**；只有真页面模式才会以
「页面上没有挂件」的形式暴露出来。想按错误特征自动切换，就必须改成**主动探测**目标 URL。

### 19.3 clearance 是强绑定的（同出口才重放得通）

| 步骤 | 出口 | 结果 |
| --- | --- | --- |
| 解 clearance（WARP） | `104.28.205.117` | ready 14.0s，`cf_clearance` 418 字符 |
| 同出口 + 同 UA 重放首页 | `104.28.205.117` | **200**，2151 B，含 `data-sitekey=…` + `CF Target` |
| 不带 cookie 重放 | 同上 | 403 `Just a moment...` |
| 换出口（甲骨文本机 `129.146.103.60`）+ cookie 重放 | 不同 | **403**（同 UA、同 cookie 也不放行） |

→ clearance 绑定**出口 IP + UA + 浏览器 TLS 栈**，裸 curl 换出口重放一律失败。

### 19.4 token 不绑 IP、也不绑 clearance（决定性对照）

设计：**token 在 A 出口解、提交发生在 B 出口**。

- A（不带 WARP，直连）= `129.146.103.60` → `/turnstile` ready **5.0s**，730 字符真 token
- B（`WARP=1`）= `104.28.205.117` → `/cf_clearance` ready 14.0s，拿 cookie
- 在 B 里用 B 的 cookie 重放首页 → **200**（真网页，`CF Target`）
- **在同一个重放会话里提交 A 解出的 token** → **`200 {"success": true}`**

补充对照：

| 提交方式 | 结果 |
| --- | --- |
| token 直接向靶站的 `/verify` 提交（无 clearance、跨 IP） | `200 success: true` |
| 同一 token 再提交一次 | `403 {"success": false, "error-codes": ["timeout-or-duplicate"]}` |
| 不带 cookie 向**自定义域** `/api/verify` 提交 | `403` + HTML 挑战页（**WAF 挡在门外，请求没到 Worker**） |

### 19.4b 靶站迁移时踩到的坑：sitekey 的域名白名单

把靶站从 `worker/`（`t.kyuhou.org`）换成 `tools/test-sites/` 的自定义域
（`ts-a.kyuhou.org` / `ts-b.kyuhou.org`）后，桩模式打码**一直等到超时**
（`ERROR_CAPTCHA_UNSOLVABLE: websocket read timed out`，150s），看起来像 CF 风控。

真因：Turnstile 的 sitekey 是**按域名白名单**签发的，widget 的 `domains` 里只有
`*.workers.dev`，从自定义域发起的挂件请求被拒 → 挂件永远不 callback。
修法是给 widget 的 `domains` 追加自定义域（`PUT /accounts/<acct>/challenges/widgets/<sitekey>`），
之后立刻恢复：A 站 **4.0s**、B 站 **5.0s** 出 token。

**判读要点**：`websocket read timed out` 是 solver 侧「CDP 命令等不到应答」的通用超时，
既可能是浏览器挂了，也可能是挂件被域名策略静默拒绝 —— 先查 sitekey 的域名白名单，别急着怀疑 IP。

### 19.5 判读规矩：两种 403 必须分开

| 现象 | 含义 |
| --- | --- |
| `403` + `text/html` + `Just a moment...` | **WAF 整页挑战**：请求没进业务代码，要 clearance / 换出口 |
| `403` + JSON `{"success": false, "error-codes": [...]}` | **token 被 siteverify 拒**：`timeout-or-duplicate` = 已用过/过期；`invalid-input-response` = 假 token |

### 19.6 结论

| 断言 | 是否成立 | 依据 |
| --- | --- | --- |
| token 绑定 clearance | **不成立** | 无 clearance、跨 IP 提交仍 `success: true` |
| token 绑定出口 IP | **不成立** | A 出口解、B 出口提交仍 `success: true` |
| token 一次性 | **成立** | 复用 → `timeout-or-duplicate` |
| clearance 绑定 IP/UA | **成立** | 换出口重放 403，同出口 200 |

对产品的影响：

1. 「先解 clearance 再打桩」的**必要性不是为了 token 有效性**，而是为了让调用方能**进站提交**
   （WAF 在前，没有 clearance 连 `/api/verify` 都到不了）。
2. 因此串行两阶段应输出 `token + cf_clearance(cookie 对象) + user_agent` 三件套，三者取自同一
   context / 同一出口 / 同一 UA —— 保证 clearance 可用，而不是保证 token 可用。
3. 前置挑战的检测**只能靠主动探测**（`cf-mitigated: challenge` / `Just a moment` /
   `challenge-platform`），不能依赖打桩过程中的报错。

---

## 20. 同批运维侧变更（2026-12-08）

- **默认端口 407 → 3000**（`main.rs`、`Dockerfile` EXPOSE/healthcheck、compose、文档全同步）；
- **启动横幅去掉** `Cf Turnstile Solver v3.2 | By @B00H0 | t.me/HK407` 那行（ASCII 大字与
  `Server:` 行保留）；
- **镜像精简**：删的是「跑完一次 Turnstile + IUAM 双求解后从未被任何进程映射」的系统库，
  rootfs **834 MB → 553 MB**（amd64 实测；Chrome 资源另删 ~72 MB）。删除动作必须与
  `apt-get install` 同一个 `RUN`，否则被删文件仍留在上一层；
  会直接坏的三项：`/usr/share/X11/xkb`（Xvfb 编译键位失败）、`chrome_crashpad_handler`（Chrome 起不来）、
  `libnss3`/`libgl1`/`libdrm`/`gbm`；
- **WARP 出口启动自检**：端口就绪 ≠ 隧道能用（复用账号时偶发 CF 侧旧会话未释放，现象是代理秒回
  `CONNECT 200` 但所有连接 establishment 超时）。现在启动必须**探到真实流量**（取到出口 IP），
  失败重启 usque，第 4 次换新账号重注册，5 次都不通 `exit(1)`；
- **compose 示例改名** `docker-compose.example.yml`（拉取后先 `cp` 再启动，本地副本已入 `.gitignore`）；
- **并发压测**（甲骨文 4 OCPU，单 WARP 出口，Turnstile）：串行 1 并发 **15.8/min**（3.7s/任务）；
  单浏览器 4 并发 **28.5/min**（8.3s）；8 并发 25.3/min（18.2s）；16 并发 23.8/min（36.7s）。
  即 **4 并发是这台机器的甜点**，再高只增延迟不增吞吐（CPU 打满，`cpu≈398%`、`mem≈2.2 GiB`）。

---

## 21. headless 到底是「没点中」还是「点了被拒」：600010 取证（2026-12-09 定案）

之前只记了「headless 0/15、headed 15/15」，没回答一个更关键的问题：headless 下是
**点击根本没送到挂件**，还是**点击送到了、CF 判机器不给 token**？这两件事的修法完全不同
（前者改坐标/输入通道，后者改可观测特征）。这次加了取证通道，直接看证据。

### 21.1 取证通道（`src/trace.rs`，`TURNSTILE_TRACE_DIR` 开启，默认关闭零开销）

| 产物 | 拿到什么 | 为什么必须用它 |
|---|---|---|
| `trace.log` | 带**相对 + 绝对毫秒（`@epoch`）**的时间线 | 把「我们点下去的时刻」和「页面回调的时刻」逐毫秒对齐 |
| `shot-*.png` | 每一步截图 | headless 下唯一能直接看到「CF 看到的那一帧」的证据 |
| `ax-*.txt` | Accessibility 树裁剪（含 `checked` 等属性） | 挂件在**闭源 shadow root + 跨域 iframe** 里，`querySelector` 拿不到；AX 树能 |
| `events-*.log` | `Runtime.consoleAPICalled` / `Runtime.exceptionThrown` / `Log.entryAdded` / `Network.loadingFailed` | 挑战平台自己的报错是「CF 主动拒绝」的直接证据 |
| `hit-*.txt` | `elementsFromPoint` 栈 | 证明点击坐标下面到底是哪个元素 |
| `page-events` | 靶站自己的 `window.__tsEvents`（`render` / `before-interactive` / `after-interactive` / `error <code>` / `token`，都带 `Date.now()`） | 事件时刻是**绝对毫秒**，可跟本机时钟直接相减 |

> 顺带一个容易误读的点：`REAL_PAGE_JS_FRAMES` 打印的 `no-iframe/frames=0` **不代表挂件没渲染**。
> CF 把 iframe 放在**closed** shadow root 里，页面 JS（`querySelectorAll` + `shadowRoot`）看不见它，
> 而 AX 树看得到（`Iframe | Widget containing a Cloudflare security challenge`）。
> 这次 headless / headed 两边都打印 `no-iframe`，headed 却能过 —— 所以它只能当“JS 视角”看。

### 21.2 实验设置

- 环境：WSL2 / 2 vCPU / 1.9 GB，Chromium 1255（Chrome for Testing 版，~140），`--headless=new`；
  对照组 headed 用 `Xvfb :99`（1366x900x24）。
- 靶站：`https://ts-test-b.850183221.workers.dev/`（managed 模式，sitekey `0x4AAAAAAGg8t0iSYSdezuny`）。
  **不用自定义域**：`ts-b.kyuhou.org` 现在挂了 WAF 规则，直接返回 IUAM 整页挑战，落地页里根本没有 Turnstile 挂件。
- 参数（两组完全相同）：`TURNSTILE_PAGE_MODE=real MAX_BROWSERS=1 TABS=1
  TURNSTILE_REAL_PASSIVE_MS=3000 TURNSTILE_REAL_MAX_CLICKS=8 timeout=45s`，即约 3s 开始点。
- 点击坐标由挂件容器盒算出（`x+33, y+33`，加抖动），两边同一套代码、同一个 UA 覆盖、同一个出口 IP。

### 21.3 结果（一次代表性运行，时间单位 epoch ms）

**headed（对照组）：过**

```
+2.7s  widget found
+3.18s click1 (406,267)  dispatchMouseEvent ok
+4.99s token issued, len=816        → status ready
```

**headless：不过，而且能看清发生在哪一步**

```
+2.2s  widget found（页面日志此刻只有 render）
+3.10s click1 (407,267)  dispatchMouseEvent ok      ← 点击已经派发
+6.51s click2 (407,269)
  页内日志（绝对时刻）：
    render            t=428877
    before-interactive t=432021   ← click1（431016）之后 1.0s
    after-interactive  t=434822   ← click2（434418）之后 0.40s
    error 600010       t=435181   ← after-interactive 之后 0.36s
  再往后：click3..click8 只让挂件重复 before-interactive → after-interactive，
          error 600010 反复出现，token 一直不出现
```

**headless 零点击对照（38s，`TURNSTILE_REAL_MAX_CLICKS=0`）：**

```
页内日志只有：render t=…374625 → before-interactive t=…377393
38s 内没有 after-interactive、没有 error、也没有 token（一直停在「Verify you are human」）
```

截图对照（同一坐标）：

- 点击前：`Verify you are human` + 空复选框（正常交互态）；
- 点击后 250ms~1s：`⚠ Verification failed / Troubleshoot`，页面日志 `error 600010`。

### 21.4 判读

1. **点击确实送达挂件**，不是「没点中」：
   - CDP 三次 `Input.dispatchMouseEvent`（move/press/release）全部成功，无错误；
   - 命中测试显示点击点下方是 `DIV#turnstile-container.cf-turnstile` 的 shadow host
     （headed 用同一坐标同一样命中结果，而 headed 能过）；
   - **CF 自己的 `after-interactive` 回调在点击后 0.36~0.40s 触发** —— 说明挂件收到了这次交互；
   - 截图从「空复选框」变成「Verification failed」。
2. **不给 token 的原因是 CF 判定失败**：`error 600010` 属于官方文档里的 `600*` 家族
   （"generic challenge failure"：挑战看到了它认为是机器人的信号，直接不发 token；
   单个码的细分含义官方明确写了「其余数字为内部使用」）。
3. **失败不是点击“打断”了自动验算**：零点击对照 38s 内既不报错也不给 token（停在
   `before-interactive`）；错误只在**交互之后**出现。headless 下 managed 挂件会渲染出复选框、
   也接受点击，但一交互就判失败。
4. **同机同页同坐标同 UA，headed 5s 过** —— 差异只能来自 headless 本身可被 JS/渲染层观测到的特征，
   与 IP、出口、坐标、输入通道都无关。

### 21.5 结论与后续方向

- headless 过不了属于 **第二类：点了，CF 认机器、不下发 token（600010）**。
  改点击逻辑（坐标、抖动、悬浮时长、xdotool 真鼠标）**不会**有帮助 —— 这次已经证明点击到达了挂件。
- 要提 headless 通过率只能动「headless 的可观测特征」，候选按性价比：
  `--headless=new` 是否仍暴露 HeadlessChrome 系信号、UA-CH（`brands`/`fullVersionList`）与真实 UA 的一致性、
  WebGL/`webglrenderer`、`navigator.plugins`/`mimeTypes`、`Notification.permission`、
  屏幕/`window.outer*` 尺寸、字体与 canvas 指纹。逐项单变量验证，别一次改一堆。
- 生产默认仍然是 headed（本结论不改变默认值）。

---

## 22. 人类化指针轨迹（2026-12-09）：加了，但不是 headless 的瓶颈

按「轨迹不是 headed 的瓶颈，但可能是 headless 的瓶颈」这个假设做了实现 + A/B 实测。
**结论：轨迹已换成 minimum-jerk 曲线，headed 依旧全过，headless 依旧 100% 600010。**

### 22.1 实现（`src/browser.rs`，`TURNSTILE_POINTER=simple` 可退回旧行为）

旧行为（之前）：一次 `mouseMoved` 从「挂件下方 70px 的中点」直接跳到复选框，坐标 ±3px 抖动，
press 保持 50–99ms。在 CF 的 pointermove 遥测里就是「凭空出现的一次点击」，而且每次点击
起点完全相同。

新行为（`click_human`）：

| 要素 | 做法 |
|---|---|
| 起点 | 继承**上一次落点**（`DevTools::pointer`）；首次在视口里随机 |
| 路径 | minimum-jerk 速度剖面 `s(t)=10t³-15t⁴+6t⁵`（先加速后减速到零） |
| 采样 | ~60Hz（步长 = 时长/步数，16ms 量级），19 步 / 344px 实测量级 |
| 弯曲 | 垂直方向弓形偏移 = 位移的 2%~6%，方向随机 |
| 抖动 | 每个采样点 ±0.6px 亚像素噪声 |
| overshoot | 约 30% 次数冲到位移的 3%~10%（封顶 12px）再回修正 2–4 步；<25px 不算 |
| 落点 | 最终一帧 ±0.7px（不要求像素级精确） |
| hover | 按下前随机停 90–280ms |
| 按压 | 保持 50–99ms 抖动 |

实测轨迹日志（headed，344px 移动）：
`human path (149,496) -> (407,269) dist=344 steps=19 bow=-8.1 over=0.0`（耗时 ~300ms）。

IUAM（整页挑战）那条路的 `click_with_path` **故意没动** —— 它对 CDP 域有限制（只能
Accessibility / DOM.getBoxModel / Page / Input），改动风险大于收益。

### 22.2 A/B 实测（同一台 WSL 机、同一靶站 `ts-test-b.workers.dev`、同 UA、同出口）

| 组 | 参数 | 结果 |
|---|---|---|
| headed + 人类轨迹 | passive 3s，6 次点击上限，timeout 40s | **3/3 过**，5.82 / 5.92 / 6.04 s（旧实现是 4.99 s，多出来的 0.9s 是轨迹+hover） |
| headless + 人类轨迹 | passive 3s，8 次，timeout 45s | ✗ `600010`（page-events: `before-interactive` → `after-interactive` → `error 600010`） |
| headless + 人类轨迹 | passive 3s，6 次，timeout 40s ×2 | ✗ 两次都是 `600010`，各出现 2~3 个「before → after → 600010」循环 |
| headless + 人类轨迹 | passive **15s**（等挂件真的变成可交互再点），3 次，timeout 45s | ✗ `ERROR_CAPTCHA_UNSOLVABLE`（3 clicks），页内日志 `after-interactive` 后 0.42s 就 `error 600010` |

### 22.3 判读

- 轨迹各种“更像人”的维度（采样密度、速度剖面、弓形、overshoot、hover）**都补上了**，
  headless 仍然在**交互后 ~0.4s** 被判 `600010`（generic challenge failure）。
- 同一份代码、同一坐标、同一出口，headed 3/3 全过 —— 说明**差异不在指针输入**，
  而在 headless 浏览器本身可被 JS/渲染层观测到的特征。
- 也就是说：把「点击」这件事做得再像人，也补不上 headless 的环境特征缺口。
  下一步该做 **headless vs headed 的可观测面差分**（UA-CH、WebGL、`navigator.*`、
  屏幕/`outer*`、字体/canvas 指纹等），单变量逐项验证。

---

## 23. headless vs headed 可观测面差分（2026-12-09）：补平三处，仍是 600010

用同一台机器、同一个二进制、同一个靶站（`ts-test-b.workers.dev`），分别在 headless 与
headed（Xvfb :99）下把页面可观测面全量采一遍做差分。取证通道见 §21，快照 JS 在
`src/trace.rs`（`TURNSTILE_TRACE_DIR` 下产出 `fingerprint-*.json`）。

### 23.1 第一轮差分：只有 4 处不同（38 项里）

| 项 | headless | headed | 属性 |
|---|---|---|---|
| `navigator.userAgent` / `appVersion` | `... HeadlessChrome/159.0.0.0 ...` | `... Chrome/159.0.0.0 ...` | 根因① |
| `screen` | `800x600` | `1366x900` | 根因② |
| `headlessTells` | `uaHasHeadless=true ...` | `false` | 由前两项派生 |

**相同**（这才是关键信息）：`webgl1/webgl2` 的 VENDOR/RENDERER/UNMASKED 串、`canvas2d`
哈希、`fonts`、`plugins/mimeTypes`、`pdfViewerEnabled`、`notifPerm`、`uad`（UA-CH 低熵）、
`uadHigh`（UA-CH 高熵：brands / fullVersionList / architecture / bitness / platformVersion）、
`windowSize/outerSize`、`dpr`、`tz`、`chromeObj/chromeRuntime`、`webdriver`、`hardwareConcurrency`、
`deviceMemory`、`maxTouchPoints`。

### 23.2 第二轮（补上行为层探针）又暴露两处

| 项 | headless | headed |
|---|---|---|
| `matchMedia` | `hover=false anyHover=false pointerFine=false anyPointerFine=false` | 全 `true` |
| `raf` / `paint` / `connection` | 32 帧/500ms、fp=460ms、downlink=1.55 | 31 帧/500ms、fp=408ms、downlink=1.6 |

`(pointer: fine)=false` 而页面又收到鼠标点击 —— 「没有指针设备的设备却在点鼠标」是经典
自动化特征。第三轮补测（scrollbar/`docClient`、`windowPos`/`availLeft`、`userActivation`、
`chrome.loadTimes/csi`、`AudioContext`、`document.fonts.size`、`colorGamut`）全部一致，
只剩时间戳类差异（`loadTimes/csi` 的绝对时间、`paint` 毫秒数、`downlink` 小数位）—— 都是
环境固有抖动，不构成特征。

### 23.3 三处已经补平（`TURNSTILE_HEADLESS_TELLS=1`，默认关）

1. **UA**：`Browser.getVersion`/页面读到的 UA 去掉 `HeadlessChrome` → `Chrome`；
   **必须两段式**：先在已加载的安全上下文里用 `getHighEntropyValues` 把真实 UA-CH 整份备份，
   再 `Network.setUserAgentOverride(userAgent + userAgentMetadata)`，然后 `Page.reload`。
   踩过的坑：只给 `userAgent` 会把 UA-CH 清空（`brands: []`、`platform` 变空），
   等于用一个更显眼的新矛盾换掉旧矛盾。
2. **screen**：`Emulation.setDeviceMetricsOverride` 补上 `screenWidth/screenHeight/
   positionX/positionY`（之前只给了 `width/height`，改的只是视口，`screen.*` 还是 800x600）。
3. **pointer/hover**：headless 启动旗标加
   `--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2`
   （Blink 枚举：PointerType none=1 coarse=2 fine=4；HoverType none=1 hover=2）。

补平后重新差分：**JS 可观测面 0 处实质差异**（只剩时间戳抖动）。

### 23.4 结果：仍然过不去

| 组 | 结果 |
|---|---|
| headless + 三处补平 ×3（passive 3s，8 次点击，45s） | ✗ 3/3 `ERROR_CAPTCHA_UNSOLVABLE`，页内日志仍是 `before-interactive → after-interactive → 0.4s 后 error 600010` |

### 23.5 判读：判别点在 JS 面之下

- DOM/JS 可观测面已经和 headed 逐项一致（UA、UA-CH、screen、pointer/hover、canvas、
  WebGL、字体、API 可用性、窗口几何全部相同），CF 还是给 `600010`。
- 所以剩下的判别维度只能是 **JS 读不到的东西**：输入事件的时间/合并特征（`pointermove`
  的间隔分布、`getCoalescedEvents`）、渲染/合成层的帧与绘制行为、以及挑战 iframe 自己
  发出的遥测请求内容。
- 这也解释了为什么「把点击做得更像人」和「把 DOM 指纹补齐」都不动结果：CF 在这两处
  都不是主要判据（针对本靶站的 managed 挂件）。
- 生产默认仍然是 **headed**；`TURNSTILE_HEADLESS_TELLS` 保持默认关，等把判别点定位
  之后再决定是否打开。

### 23.6 下一步（按性价比排序）

1. **输入事件时间线取证**：在靶站页面上挂 capture 监听，记录 `pointermove/pointerdown/up`
   的 `timeStamp`、`getCoalescedEvents().length`、`movementX/Y`，headed/headless 各采一份对比
   —— 这项 JS 可读，且和「人味」直接相关。
2. **挑战 iframe 的网络取证**：把 `Network.requestWillBeSent` 的 postData 与
   `Network.responseReceived` 的体积/端点按时间轴对齐（现在的 trace 只留了 URL 过滤后的
   CDP 事件，需要补 postData 采集），比较 headless 与 headed 是否走了不同的挑战分支。
3. 若两者仍无差异，则判别点很可能在**合成器/帧调度**（headless 没有真实 vsync 源），
   这条只能靠 headed + Xvfb 规避 —— 也就是维持现在的默认。

---

## 24. 原版点击 vs 拟人轨迹：site B 压测（2026-12-09）

问：把点击换成 §22 的 minimum-jerk 人类化轨迹，对成功率、速度有没有影响？
做法：headed（Xvfb :99）+ `ts-test-b.workers.dev`，串行压测，唯一变量是
`TURNSTILE_POINTER`（`simple` = 旧的一次直线跳变，默认 = 拟人轨迹）。两组各 45 个任务
（先各 20，再各 25；两组交替执行以摊平时间漂移）。

### 24.1 数据

| 组 | 任务 | 成功 | 成功率 | 干净任务（<10s）中位 | 慢成功（≥10s） | 成功均值 |
|---|---|---|---|---|---|---|
| simple（原版） | 45 | 39 | **86.7%** | **4.97 s**（21 个） | **18 / 39（46%）** | 13.29 s |
| human（拟人） | 45 | 37 | **82.2%** | 5.56 s（29 个） | **8 / 37（22%）** | **11.58 s** |

- **成功率**：39/45 vs 37/45，Fisher 精确检验 **p = 0.77 → 无差异**。
- **干净任务速度**：拟人比原版慢 **+0.59 s（约 +12%）**，就是轨迹（19 步 × 16ms）+
  hover（90–280ms）的硬开销，符合预期。
- **慢成功（≥10s 的拖尾）**：18/39 vs 8/37，**p = 0.03 → 拟人显著更少**。
  也就是拟人的点击「第一次就生效」的概率更高，少掉了 8 秒 settle 窗口的反复重试，
  所以**成功均值反而更快**（13.29 s → 11.58 s）。
- 吞吐（含失败）：2.9 次/分 vs 2.7 次/分，属于噪声。

### 24.2 一个必须记住的运维现象：单 IP 连续压测会整体退化

四轮里第二轮的 25 个任务**两种模式同时掉**（simple 19/25、human 18/25，失败集中在任务
8–23 之间连续出现），而第一轮（各 20 个，机器/IP「新鲜」时）是 20/20 与 19/20。
失败形态仍是 `ERROR_CAPTCHA_UNSOLVABLE`（页内 `600010`），且失败后紧接着的任务也变慢
（18–42 s 的成功）—— 这是**同一出口 IP 短时间内做了 40+ 次挑战之后 CF 侧的压力**，
和点击实现无关。生产上要按出口 IP 计预算、失败后降速/轮换出口，而不是硬重试。

### 24.3 结论

- **成功率：无差别**（p=0.77）。拟人轨迹不会提高 managed 挂件的通过率。
- **延迟：干净任务 +0.6 s，但拖尾减半**（p=0.03），整体成功均值更快。
- 收益不大但方向一致（更少的重试、更少的长尾），且没有成功率代价 → **保留拟人轨迹为默认**，
  `TURNSTILE_POINTER=simple` 留作回退/对照。

---

## 25. 调度重构：TABS 变成全局名额 + 同代理分组并行（2026-12-10）

### 25.1 改了什么

| 项 | 旧 | 新 |
|---|---|---|
| `TABS` | 「默认浏览器的上下文数」，和代理浏览器名额无关 | **所有浏览器共用**的最大同时求解任务数 = `/health` 的 `capacity` |
| 名额 | 两个 `FairGate`：`default_gate(TABS)` + `proxy_gate(MAX_BROWSERS-1)` | 一个 `FairGate(TABS)` |
| 代理并发 | 每个代理浏览器串行 1 个任务（`busy` 标志独占） | 同一条代理的多个任务进**同一个浏览器**并行（组内并行，上限仍是 TABS） |
| 代理落地 | 浏览器级 `--proxy-server` + 桥内热替换上游（`set_upstream`） | **context 级** `proxyServer`（每个任务一套上下文/代理，桥按 tab 起） |
| `MAX_BROWSERS=1` | 单浏览器 + 单桥 + 单队列，总并发固定 1 | 没有默认浏览器，所有请求走代理车道，同样能跑满 TABS |
| 默认值 | `MAX_BROWSERS=3`、`TABS=10` → capacity 12 | `MAX_BROWSERS=2`、`TABS=4` → capacity 4 |

### 25.2 为什么要重开「context 级代理」这个旧案

§8/§13 早期结论是「给 `Target.createBrowserContext` 传 `proxyServer` 会让 `createTarget` 挂死」。
复核后确认那是**当时桥的上游是 `Unset`（空闲态拒接）**造成的等待，不是 context 级代理本身的问题。
把桥改成「启动即固定上游」后重测（headed + Xvfb，靶站 `ts-test-b.workers.dev`，全部 DEBUG 日志在
`/tmp/solver-t*.log`，代理侧隧道日志在 `/tmp/proxy-*.log`）：

| # | 场景 | 配置 | 结果 |
|---|---|---|---|
| t1 | 2 个直连任务并行 | `MAX_BROWSERS=2 TABS=4` | 2/2，wall 8.3 s（并行） |
| t2 | 3 个任务同一条 http 代理 | 同上 | 3/3，wall 16 s，代理侧同时 13 条隧道 |
| t3 | 2 直连 + 1 带代理（**单浏览器**） | `MAX_BROWSERS=1 TABS=3` | 3/3，wall 9.5 s（真并行） |
| t4 | 2 个**不同**代理（单浏览器） | `MAX_BROWSERS=1 TABS=2` | 2/2，各自隧道计数分开，互不串味 |
| t5 | 2 直连 + 2 代理，`TABS=2` | `MAX_BROWSERS=2 TABS=2` | 4/4，wall 14.1 s（两波 → 全局名额生效） |
| t6 | 浏览器级出口 A + 任务代理 B | `DEFAULT_PROXY=18081`，任务 `proxy=18080` | 2/2，A 收到 11 条隧道、B 收到 6 条（**override 生效**）|
| t7 | 分组亲和性 | `MAX_BROWSERS=3 TABS=4`，5 个任务（3×18080 / 2×18081） | 5/5；日志 `浏览器#0` 全给 18080、`浏览器#1` 全给 18081 |
| t8 | 带凭据 http 代理（走本地桥） | `http://u:p@127.0.0.1:18082`（服务端 407 校验） | 2/2，无 AUTH-FAIL |
| t9 | socks5 / socks5+认证（走本地桥） | `socks5://[su:sp@]127.0.0.1:1108x` + 1 直连 | 3/3 |

### 25.3 4 OCPU 上的推荐配法

CPU 才是瓶颈（详见 §20：4 并发峰值 28.5 次/分 ≈ 8.4 核·秒/任务）：

```bash
MAX_BROWSERS=2 TABS=4     # 默认值：2 个 Chrome、全局 4 并发
# 内存吃紧的小机器：MAX_BROWSERS=1 TABS=3（单浏览器，代理照样并行）
```

`TABS` 超过 `核数/8.4 ≈ 4` 不会涨吞吐，只会让延迟线性上升（§20 的 8/16 并发实测）。

### 25.4 口径修正（2026-12-10 晚）

第一版把 `TABS` 做成了「所有浏览器共用的全局上限」——**这个理解是错的**。按需求，`TABS`
应当是「**每个浏览器进程**的最大同时求解任务数」，于是：

- 每个浏览器（默认浏览器 + 每一个代理浏览器）**各自一个 `FairGate(TABS)`**；
- 总并发上限 = `MAX_BROWSERS × TABS`（默认 `2 × 4 = 8`），也就是 `/health` 的 `capacity`；
- 同一条代理的任务仍进同一个浏览器，超过 `TABS` 就在**这台浏览器**上排队（不会被摊到别的浏览器）；
- `MAX_BROWSERS=1` 时那唯一一台浏览器就是 `TABS` 并发。

t1–t9 的结论不变（分组/context 级代理/带凭据/socks 全部照旧有效），只是并发口径从
「全局 TABS」换成「每浏览器 TABS」。
