# 矩阵实验结果（2026-12-05）

打桩 vs 真页面 × 靶站 A/B × headless/headed。

**方法**：每格 3 次、**轮转交错**执行（第 1 轮跑完 10 个格再跑第 2 轮），
让时间轴上的 CF 降级对所有格均匀作用，不偏袒先跑的格。`ITER=6`（每格最多 15s 判定）。
打桩探针用极简旗标（仅 `--no-sandbox --window-size`，headed 时去掉 `--headless=new`）。

## 主矩阵（10 格 × 3 次，共 30 次运行）

| cell | render | token | verify | 耗时 ms |
| --- | --- | --- | --- | --- |
| `real-A-headed` | 3/3 | **3/3** | 3/3 | 7913 / 8397 / 8481 |
| `real-A-headless` | 3/3 | **0/3** | — | — |
| `real-B-headed` | 3/3 | **3/3** | 3/3 | 5607 / 8108 / 10842 |
| `real-B-headless` | 3/3 | **0/3** | — | — |
| `stub-A-headed` | 3/3 | **3/3** | — | 7578 / 7623 / 10095 |
| `stub-A-headless` | 3/3 | **0/3** | — | — |
| `stub-B-headed`（带 action+cData） | 3/3 | **3/3** | — | 5096 / 7606 / 7574 |
| `stub-B-headless` | 3/3 | **0/3** | — | — |
| `stubB2-headed`（不带 action/cData） | 3/3 | **3/3** | — | 5190 / 7558 / 7580 |
| `stubB2-headless` | 3/3 | **0/3** | — | — |

**headless 合计 0/15，headed 合计 15/15。零例外。**

## 补测：action / cData 影响哪一步（site-B，服务端强校验）

| 打桩时传的 | token | `/verify` | siteverify 回传 |
| --- | --- | --- | --- |
| 不传 action/cData | **3/3 拿到** | **0/3 通过** | `action:""` `cdata:""` |
| `action=test-login` `cdata=trace-v1` | **3/3 拿到** | **3/3 通过** | `action:"test-login"` `cdata:"trace-v1"` |

## 结论

### 1. 站点不特殊，headless 才是决定因素

同一套探针、同一批 sitekey、同一个出口 IP、轮转交错：

- **headless → 15 格全部拿不到 token**（打桩和真页面都一样）
- **headed → 15 格全部拿到 token**

所以之前「cuttty 这个站特殊」的判断**没有依据**。cuttty headed 打桩只有 2/6，
更可能是它自己的站点信誉/广告页干扰，不是「打桩原理不通」。

### 2. 打桩完全可行，包括真 sitekey

headed 下打桩在 A 站、B 站都是 3/3，token 773–816 字符，**5–10 秒，零点击**。
此前「打桩对真 key 不行」的判断撤回。

### 3. action / cData 只影响站点校验，不影响 token 签发

B 站不传 action/cData 时，token **照样签得出来**（3/3），但 `/verify` 全拒。
所以「桩必须知道正确 action/cData」这件事，取决于目标站点是否校验，
与 CF 是否签发无关。

### 4. 更正：`rch` 请求一直返回 200

全部 30+ 次运行里 `rchStatus=200` 都成立 —— **不是「不返回」**。
差别在返回内容：headless 下 `bodyLen` 只有 268（仅容器），headed 下涨到 1041–1084。
此前「rch 卡住不返回」的结论是错的（当时只在等 `[req]` 出现，没读状态码）。

headless 下真实挂件还会明确走到别的分支：

| cell | `__tsEvents` |
| --- | --- |
| `real-A-headless` | `render,error`（挂件报错） |
| `real-B-headless` | `render,before-interactive`（要求交互） |
| 所有 headed | `render,token` |

## 由此得到的两条硬约束

1. **真页面模式绝不能跑 headless** —— 与 solver 现状一致（`HEADLESS=0`，95% / 26s）。
2. **打桩模式可以复活，但必须 headed + 极简旗标**。目前 `clean_profile`（极简旗标）
   被硬绑在 `TURNSTILE_PAGE_MODE=real` 上，桩路径用不到，这是下一步要解的耦。

## 还没回答的

- 靶场很轻（无广告、无站点信誉包袱）。cuttty headed 打桩 2/6 是否纯信誉问题，尚未验证。
- solver 那 ~45 个 `--disable-*` 旗标在 **headed** 下是否也会把 CF 推向 interactive？
  探针用的是极简旗标、5.6–8.5s 零点击；solver real 模式要 26s 且点 3 次。
  这个差距很可能就是旗标造成的 —— 下一个该测的单变量。

---

# Docker（容器内 headed via Xvfb）验证

镜像：`debian:bookworm-slim` + Chrome for Testing 158 + `xvfb`，由 `docker/entrypoint.sh`
在 `HEADLESS=0` 时自动起虚拟屏幕（默认 `XVFB_SCREEN=1920x1080x24`，`DISPLAY=:99`）。

WSL2 Debian 13，Docker 26.1.5，`docker build --network host`（bridge 下载大文件会断）。

| 容器模式 | 站 | 结果 |
| --- | --- | --- |
| `HEADLESS=0` + `TURNSTILE_PAGE_MODE=real`（Xvfb） | ts-test-a | **PASS 4.9s / 4.1s** |
| `HEADLESS=0` + `TURNSTILE_PAGE_MODE=real`（Xvfb） | ts-test-b | **PASS 16.4s** |
| `HEADLESS=1` | ts-test-a | **FAIL 90s**（8 clicks） |

结论：**容器里 headed + Xvfb 与 WSL 原生 headed 行为一致**，headless 容器仍然拿不到 token。
所以「headless 收不到 token」不是 WSLg 的特性，而是 headless 本身的问题，Xvfb 能替代真实显示器。

## 期间修掉的两个真 bug

1. **`TURNSTILE_REAL_MAX_CLICKS` 默认值误写成 0**
   `clicks >= max_clicks` 恒成立 → 循环每轮直接 `continue`，**一次点击都不会发生**，
   必然卡到超时。表现就是 `token not issued before timeout (0 clicks)`。
   此前的 95% 是启动脚本里显式传了 `TURNSTILE_REAL_MAX_CLICKS=8` 才成立的，默认值是坏的。
   已改为默认 8。

2. **点击对「自动签发」的挂件有害**
   靶站 A/B 在 0 点击下 3-12s 就签 token，而 solver 连点 8 次反而拿不到。
   新增 `TURNSTILE_REAL_PASSIVE_MS`（默认 15000）：先静等只看 token，
   过了窗口还没 token 才动鼠标。修后 A 9.9s、B 32.7s 均通过。

## 当前默认行为

- `HEADLESS` 默认**关闭**（有头）。headless 会把 Turnstile 推向「要求交互」——
  实测 headless 0/15、headed 15/15。
- `TURNSTILE_REAL_PASSIVE_MS=15000`：先被动等，不上来就点。
- `TURNSTILE_REAL_MAX_CLICKS=8`：被动窗过期后的点击预算。

---

# 桩路径排查（定位到根因）

补测发现：**solver 的打桩路径在自建靶站上也是 0/6**（29s 超时），
而同一站、同一机器用独立探针 `stub-probe.js` 是 3/3（5-10s）。
所以缺口在 solver 自己的桩路径配置，不在 CF、不在靶站。

## 逐层排除（每一步都是单变量）

| 假设 | 做法 | 结果 |
| --- | --- | --- |
| 假页面本身有问题 | 把 solver 生成的假页面 dump 出来喂给能过的探针 | **token=1，5.06s** → 假页面没问题 |
| 启动旗标累加 | `TURNSTILE_MINIMAL_FLAGS=1` | 仍 0/5 |
| 指纹脚本 device.js | `TURNSTILE_NO_FP=1` | 仍 0/5 |
| 窗口与屏幕不一致 | `TURNSTILE_REAL_WINDOW=1920x1080` 对齐 | 仍 0/5 |
| CDP 覆盖叠加 | `TURNSTILE_NO_EMU=<组>` 分组关 | 见下 |

## CDP 覆盖分组的二分结果

| `TURNSTILE_NO_EMU` | 结果 |
| --- | --- |
| （不关） | FAIL 30s |
| `all` | **PASS 4.4s** |
| `metrics` / `ua` / `headers` / `locale,tz` / `media,touch` 单独关 | 全部 FAIL |
| `ua,headers` | FAIL |
| `ua,headers,metrics` | **PASS 5.6s** |
| `fp,ua,headers` | **PASS 5.3s** |

→ 又是**累加效应**：假页面 + 一层层 CDP 身份覆盖（UA 覆盖、client hints 请求头、
指纹脚本、设备度量…）会累积成可检测的不一致。关掉 UA+headers 是必要的，
但还要再关掉 fp 或 metrics 之一才能过。

## 落地的默认值

桩模式（`mode=turnstile` 且非 real）默认 `TURNSTILE_NO_EMU=fp,ua,headers`。
真实页面模式不会走到这段（`run_solve_on_cdp` 一开始就分流），IUAM 也不受影响。

配合新增的 `TURNSTILE_DEVICE_PROFILE=desktop`：移动指纹 + 假页面 + 真 sitekey
同样拿不到 token（`bodyLen` 停在 268），桌面指纹可以。

## 最终确认（8/8 全过）

| 路径 | 站 | 结果 |
| --- | --- | --- |
| 桩模式（desktop + minimal flags + no=fp,ua,headers） | ts-test-a | **PASS 3.9 / 3.1 / 3.3s**，`/verify` 全 true |
| 真页面模式（移动指纹 + minimal flags） | ts-test-a | **PASS 4.5 / 4.2 / 4.3s**，`/verify` 全 true |
| 真页面模式 | ts-test-b | **PASS 16.6 / 16.8s**，`/verify` 全 true |

## 仍未通的

**桩模式 × managed/交互型挂件（site-b）**：一次点击都没发生。
`solve_turnstile` 的点击目标是按「div 宽 290-310px」找的（`find_turnstile_click_targets`），
即使把假页面挂件固定成真实的 300x65，Turnstile 渲染后仍覆盖了容器尺寸，找不到目标。
这种场景目前只能走真页面模式（实测 16s 稳定通过）。

---

# cuttly 打桩实测（同一会话内的衰减）

用「桩模式 + desktop profile + 极简旗标 + no=fp,ua,headers」打 cuttly：

| 配置 | 结果 |
| --- | --- |
| solver 桩路径（默认 no=fp,ua,headers） | 0/3，全是 30s `websocket read timed out`，0 点击 |
| solver 桩路径（`TURNSTILE_NO_EMU=all`，等同探针环境） | 0/3 |
| solver 桩路径（`NO_EMU=all` + 轮询式点击 2000ms×6） | 0/3，2 次点击 |
| 独立探针（桌面、无指纹注入） | 1/2（run2 12.5s，token 752 字符，bodyLen=1020） |
| 独立探针，几分钟后同一配置 | **0/4**（bodyLen 全部 259，挂件不再渲染） |

对照（这些是稳定的）：

| 对照 | 结果 |
| --- | --- |
| solver 桩 + dummy `1x…AA` @ cuttly 域名 | **PASS 6.9s** → 假页面在 cuttly 域名下加载正常 |
| 探针 + solver 自己 dump 的 cuttly 假页面 | **2/2 PASS，约 10s** → 假页面本身无辜 |
| solver 桩 @ ts-test-a（同配置） | **3/3 PASS，3.1-3.9s** |

## 结论

1. **cuttly 的打桩通过率在本次会话内从「能过」衰减到 0**（探针 1/2 → 0/4），
   与「反复打同一 sitekey 会把出口 IP 打脏」的判断一致。现在的 cuttly 数字不可用于判断代码好坏。
2. **排除项已经很清楚**：不是假页面（dump 出来喂探针 2/2）、不是旗标、不是指纹脚本、
   不是 CDP 覆盖（`NO_EMU=all` 仍失败）、不是等待方式（阻塞 await 与轮询式都失败）。
3. 唯一还没分离的差异是 **solver 用 `Target.createBrowserContext` + 受限 Fetch patterns
   + 25ms 高频 token 轮询**，而探针是直连 page target + `*` 模式 + 2.5s 轮询。
4. **可信结论只在受控靶站上**：桩路径 3/3（3s）、真页面 A 3/3（4.3s）、B 2/2（16.7s）。

## 建议

cuttly 现阶段不要再打。要判断打桩对真站的真实能力，得换一条干净出口 IP
（代理），或者干脆用靶站做结论 —— 靶站已经能稳定区分「机制不通」和「站点敏感」。
