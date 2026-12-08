# Turnstile 测试站（CF Worker）

两个**完全可控**的 Turnstile 靶站，用来把「打桩失败到底是站特殊、还是环境/参数问题」拆开。

代码只有一份（`worker.js`），两个站的差异**全部来自环境变量**，不需要改代码。

| 站 | 形态 | 用来回答 |
| --- | --- | --- |
| `site-a` | 无 action / 无 cData，服务端不校验 | 打桩对**真 key** 能不能出 token（排除 action/cData 干扰） |
| `site-b` | 带 `action=test-login` + `cData=trace-v1`，服务端**强校验** | action / cData 到底影响哪一步（签发 or 校验） |

## 三个路由

| 路由 | 作用 |
| --- | --- |
| `GET /` | 落地页，显式 `turnstile.render()`，参数全部来自 env |
| `POST /verify` | 调 `siteverify`，按配置比对 `action` / `cdata`，**把 siteverify 原始返回一并回传** |
| `GET /api/config` | 返回非敏感配置（sitekey / 期望的 action / cdata），测试脚本用它对齐 |
| `GET /health` | 存活探针 |
| `GET /api/session` | 会话状态：`target_pass` 是否成立、`cf_clearance` 在不在、`ip` / `colo` / `ua` |
| `GET /api/clearance` | 回显收到的 `cf_clearance`（长度 + sha256 前 16 字节，不泄露整串） |
| `GET /api/clearance-check?target=&cookie=` | 反查：带（或指定）cookie 去请求**外部** target，报告 `cf-mitigated`（不能是本站，Worker 自请求会 1042） |
| `GET /api/protected` | 必须 `/verify` 拿到 `target_pass` 才返回的业务数据 |

`/verify` 返回里 `ok` 与 `siteverify` 是分开的，这是关键：

```json
{
  "ok": false,
  "siteverify": { "success": true, "action": "test-login", "cdata": "", "hostname": "...", "error-codes": [] },
  "actionMatch": true,
  "cdataMatch": false,
  "expected": { "action": "test-login", "cdata": "trace-v1" }
}
```

→ 这种结果说明 **token 是有效的，只是 cData 没对上**，和「token 根本没拿到」是两回事。

## 部署

先建 sitekey（Cloudflare 面板 → Turnstile → Add widget）：

- **Domains** 填 `<你的子域>.workers.dev`（或 `*.workers.dev`）
- **Widget Mode**：`site-a` 选 Non-interactive 或 Managed；`site-b` 必须选 **Managed**（否则 CF 可能静默签发，测不到交互路径）
- 记下 Site Key 和 Secret Key

然后：

仓库里只放**配置骨架**（`wrangler.example.toml`），真实的 `wrangler.toml` 已被 `.gitignore` 忽略：

```bash
# A 站
cd tools/test-sites/site-a
cp wrangler.example.toml wrangler.toml
# 编辑：TURNSTILE_SITEKEY 换成真 sitekey；[[routes]] 里的自定义域换成你自己的 zone
npx wrangler deploy
npx wrangler secret put TURNSTILE_SECRET     # 粘贴 Secret Key
npx wrangler secret put COOKIE_SECRET        # 可选：给 target_pass 签名

# B 站
cd ../site-b
cp wrangler.example.toml wrangler.toml
# 同样替换 TURNSTILE_SITEKEY（建议单独建一个 key，方便区分）
npx wrangler deploy
npx wrangler secret put TURNSTILE_SECRET
```

> `workers_dev = true` 与 `[[routes]] custom_domain` 可以同时在：前者用来测纯挂件，
> 后者用来测「前置 WAF 挑战」。

### 自定义域 + WAF 前置挑战（测 clearance 必须）

`*.workers.dev` 是 **Cloudflare 共享域，加不了 WAF 规则**。要做「前置整页挑战」，
必须把同一个 Worker 挂到自己的 zone 上 —— `wrangler.toml` 里已经写好了：

```toml
[[routes]]
pattern = "ts-a.kyuhou.org"
zone_name = "kyuhou.org"
custom_domain = true     # 自动建 DNS 记录与证书
```

部署完再在面板加规则（wrangler 管不到 WAF）：

1. `kyuhou.org` zone → **Security → WAF → Custom rules**（或 Security Rules）
2. 表达式 `http.host eq "ts-a.kyuhou.org"`（B 站同理），动作选 **Managed Challenge**
3. 想方便调试 `/verify`，可在同一条规则里加 `and not http.request.uri.path contains "/api/"`

**⚠️ 必做的一步（否则打不出 token）**：把自定义域加进对应 widget 的 **Domains**。
Turnstile 的 sitekey 是**按域名白名单**签发的，只写 workers.dev 子域时，从自定义域发起的
widget 请求会被拒 —— 现象是桩模式打码一直等到超时（`websocket read timed out`），非常像
“CF 风控”。命令行改（需要 `challenge-widgets.write` 权限）：

```bash
# 读出 account id：npx wrangler whoami
# 再把自定义域加进去（保留原有 workers.dev 子域）
curl -X PUT "https://api.cloudflare.com/client/v4/accounts/<ACCT>/challenges/widgets/0x4AAAAAAGg8trPhRqBSgTLj"   -H "Authorization: Bearer <OAUTH_TOKEN>" -H "Content-Type: application/json"   -d '{"domains":["ts-test-a.850183221.workers.dev","ts-a.kyuhou.org"]}'
```

这样四种组合就齐了：

| 站 | 挂件模式 | 前置 WAF |
| --- | --- | --- |
| `ts-a.kyuhou.org` | non-interactive | ✓（加了规则之后） |
| `ts-b.kyuhou.org` | managed | ✓（加了规则之后） |

验证：

```bash
# 没加 WAF 规则时应是 200 直通
curl -s https://ts-a.kyuhou.org/api/config
curl -s https://ts-a.kyuhou.org/health
# 加了规则后应变成 403 + cf-mitigated: challenge
curl -sI https://ts-a.kyuhou.org/ | head -8
```

## 环境变量

| 变量 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `TURNSTILE_SITEKEY` | vars | — | **必填**，公开值，可写进 `wrangler.toml` |
| `TURNSTILE_SECRET` | secret | — | **必填**，只走 `wrangler secret put`，绝不进代码 |
| `SITE_NAME` | vars | `Turnstile Test Site` | 页面标题 |
| `SITE_TAG` | vars | 空 | 日志标记，`wrangler tail` 里好认 |
| `WIDGET_APPEARANCE` | vars | `always` | `always` / `interaction-only` / `execution` |
| `WIDGET_THEME` | vars | `light` | `light` / `dark` / `auto` |
| `WIDGET_LANGUAGE` | vars | `en` | 挂件语言 |
| `WIDGET_ACTION` | vars | 空 | 传给 `render()` 的 `action` |
| `WIDGET_CDATA` | vars | 空 | 传给 `render()` 的 `cData` |
| `ENFORCE_ACTION` | vars | `0` | `1` = serviceverify 的 `action` 必须等于 `WIDGET_ACTION` |
| `ENFORCE_CDATA` | vars | `0` | `1` = siteverify 的 `cdata` 必须等于 `WIDGET_CDATA` |

## 配套的观测点

页面把挂件的生命周期全部打进了 `window.__tsEvents`（`render` / `before-interactive` / `after-interactive` / `token` / `error` / `expired`），带毫秒时间戳。用 CDP 直接读：

```js
JSON.stringify(window.__tsEvents)
```

这比只看「有没有 token」有用得多 —— 能区分「挂件压根没 render」「render 了但一直 interactive」「token 来了又 expired」。

## 建议的实验矩阵

固定 `url` 为本站首页，把下面每个格子都跑一遍（打桩探针 + 真页面探针各一组）：

| 站 | headless | headed | 观察点 |
| --- | --- | --- | --- |
| A（无绑定） | ? | ? | 是否有 token、`__tsEvents` 走到哪一步 |
| B（强校验） | ? | ? | `/verify` 的 `ok` 与 `actionMatch` / `cdataMatch` |

判读规则：

- **A 出 token、B 也出 token 但 `cdataMatch=false`** → 打桩能签 token，但 action/cData 必须填对才被站点接受。
- **A 出 token、B 完全不出 token** → 卡点在 CF 签发阶段，而且**与 action/cData 有关**（B 多传了参数就挂了）。
- **A、B 都不出 token** → 卡点在 CF 风控，与 action/cData 无关；此时去查出口 IP / 浏览器指纹。
- **headless 和 headed 结果一致** → 说明之前「headless 是元凶」是误判。

## 注意

- 这两个站是**自建靶场**，可以反复打，不会像打真站那样把自己的出口 IP 打脏 —— 这正是不直接用 `cuttty` 做对照的原因。
- `/api/config` 永远不返回 secret；如需排查 secret 是否配对，看 `/verify` 的 `siteverify.error-codes`（`invalid-input-secret` 就是配错了）。
- `wrangler tail` 能看到每次 `/verify` 的 `accepted / tokenLen / action / cdata / hostname`，建议开着跑矩阵。

---

## 已部署实例（2026-12-05）

| 站 | workers.dev | 自定义域（加 WAF 用） | sitekey | 模式 |
| --- | --- | --- | --- | --- |
| A | https://ts-test-a.850183221.workers.dev | https://ts-a.kyuhou.org | `0x4AAAAAAGg8trPhRqBSgTLj` | non-interactive |
| B | https://ts-test-b.850183221.workers.dev | https://ts-b.kyuhou.org | `0x4AAAAAAGg8t0iSYSdezuny` | managed |

> 2026-12-08：原 `worker/`（cf-target，`t.kyuhou.org`）已退休，它的 clearance 观测端点
> 已并入本目录的 `worker.js`，两站共用。配套脚本也搬到了本目录：
> `e2e.mjs`（端到端）、`verify-clearance.mjs`（clearance 重放验收）。

两个 widget 是通过 Cloudflare API（`challenges/widgets`）建的，secret 已用
`wrangler secret put` 写入，**不在仓库里**（本地副本在 `.tsw/`，已 gitignore）。

### 基线测量（headed Chromium 159，极简旗标，0 点击）

| 站 | render | token | siteverify | action | cdata |
| --- | --- | --- | --- | --- | --- |
| A | `+0ms` | `+2925ms` | `success:true` | `""` | `""` |
| B | `+0ms` | `+4177ms` | `success:true`，`actionMatch:true`，`cdataMatch:true` | `test-login` | `trace-v1` |

结论：**两站都能在 3-4 秒内零点击静默签发，且 token 被服务端接受。**
B 站证明 action / cData 会原样回传到 siteverify 并可与期望值比对 ——
所以「打桩要不要传 action/cData」这件事现在有了可判定的靶子：

- 桩方不传 action/cData → B 站 `ok:false`（`actionMatch:false`），但 token 本身仍有效 → **是校验层的问题**
- 桩方传对了 → `ok:true` → **action/cData 只影响站点校验，不影响 token 签发**

### 复现命令

```bash
# 部署自检（含 secret 配对判断）
node tools/test-sites/check.mjs https://ts-a.kyuhou.org
node tools/test-sites/check.mjs https://ts-b.kyuhou.org

# 端到端：真浏览器拿 token + 调 /verify（WSL，headed）
bash tools/events-run.sh
```
