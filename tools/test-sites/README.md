# Turnstile 测试站（CF Worker）

两个**完全可控**的 Turnstile 靶站，用来把「打桩失败到底是站特殊、还是环境/参数问题」拆开。

代码只有一份（`worker.js`），两个站的差异**全部来自环境变量**，不需要改代码。

| 站 | 形态 | 用来回答 |
| --- | --- | --- |
| `site-a` | 无 action / 无 cData，服务端不校验 | 打桩对**真 key** 能不能出 token（排除 action/cData 干扰） |
| `site-b` | 带 `action=test-login` + `cData=trace-v1`，服务端**强校验** | action / cData 到底影响哪一步（签发 or 校验） |

> reCAPTCHA 的靶站（`site-rc-v2` / `site-rc-v3`）见后面「reCAPTCHA 靶站」一节。

## 路由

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
pattern = "ts-a.example.com"
zone_name = "example.com"
custom_domain = true     # 自动建 DNS 记录与证书
```

部署完再在面板加规则（wrangler 管不到 WAF）：

1. `example.com` zone → **Security → WAF → Custom rules**（或 Security Rules）
2. 表达式 `http.host eq "ts-a.example.com"`（B 站同理），动作选 **Managed Challenge**
3. 想方便调试 `/verify`，可在同一条规则里加 `and not http.request.uri.path contains "/api/"`

**⚠️ 必做的一步（否则打不出 token）**：把自定义域加进对应 widget 的 **Domains**。
Turnstile 的 sitekey 是**按域名白名单**签发的，只写 workers.dev 子域时，从自定义域发起的
widget 请求会被拒 —— 现象是桩模式打码一直等到超时（`websocket read timed out`），非常像
“CF 风控”。命令行改（需要 `challenge-widgets.write` 权限）：

```bash
# 读出 account id：npx wrangler whoami
# 再把自定义域加进去（保留原有 workers.dev 子域）
curl -X PUT "https://api.cloudflare.com/client/v4/accounts/<ACCT>/challenges/widgets/$TS_KEY_A" \
     -H "Authorization: Bearer <OAUTH_TOKEN>" -H "Content-Type: application/json" \
     -d "{\"domains\":[\"$TS_URL_A\",\"<靶站 A 的自定义域>\"]}"
```

这样四种组合就齐了：

| 站 | 挂件模式 | 前置 WAF |
| --- | --- | --- |
| `ts-a.example.com` | non-interactive | ✓（加了规则之后） |
| `ts-b.example.com` | managed | ✓（加了规则之后） |

验证：

```bash
# 没加 WAF 规则时应是 200 直通
curl -s https://ts-a.example.com/api/config
curl -s https://ts-a.example.com/health
# 加了规则后应变成 403 + cf-mitigated: challenge
curl -sI https://ts-a.example.com/ | head -8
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
| `ENFORCE_ACTION` | vars | `0` | `1` = siteverify 的 `action` 必须等于 `WIDGET_ACTION` |
| `ENFORCE_CDATA` | vars | `0` | `1` = siteverify 的 `cdata` 必须等于 `WIDGET_CDATA` |

## 配套的观测点

页面把挂件的生命周期全部打进了 `window.__tsEvents`（`render` / `before-interactive` / `after-interactive` / `token` / `error` / `expired`），带毫秒时间戳。用 CDP 直接读：

```js
JSON.stringify(window.__tsEvents)
```

这比只看「有没有 token」有用得多 —— 能区分「挂件压根没 render」「render 了但一直 interactive」「token 来了又 expired」。

## 建议的实验矩阵

固定 `url` 为本站首页，把下面每个格子都跑一遍（打桩探针）：

| 站 | headless | headed | 观察点 |
| --- | --- | --- | --- |
| A（无绑定） | ? | ? | 是否有 token、`__tsEvents` 走到哪一步 |
| B（强校验） | ? | ? | `/verify` 的 `ok` 与 `actionMatch` / `cdataMatch` |

判读规则：

- **A 出 token、B 也出 token 但 `cdataMatch=false`** → 打桩能签 token，但 action/cData 必须填对才被站点接受。
- **A 出 token、B 完全不出 token** → 卡点在 CF 签发阶段，而且**与 action/cData 有关**（B 多传了参数就挂了）。
- **A、B 都不出 token** → 卡点在 CF 风控，与 action/cData 无关；此时去查出口 IP / 浏览器指纹。
- **headless 和 headed 结果不一致** → 先确认 headless 那一格是不是关掉了修补（`TURNSTILE_HEADLESS_TELLS=0` 只用于对照）；默认修补下两者应当一致（`docs/turnstile-investigation.md` §22）。

## 注意

- 这两个站是**自建靶场**：sitekey 是自己的，可以放开做实验，不用拿别人的站（cuttly）当对照 ——
  这正是不直接用 cuttly 的原因。但它们的 sitekey 同样是真 sitekey，短时间打多了同样会被 CF 衰减
  （2026-12-19 实测，排查文档 §7.2）；评估代码前先用官方 dummy key（`1x00000000000000000000AA`）打一次对照。
- `/api/config` 永远不返回 secret；如需排查 secret 是否配对，看 `/verify` 的 `siteverify.error-codes`（`invalid-input-secret` 就是配错了）。
- `wrangler tail` 能看到每次 `/verify` 的 `accepted / tokenLen / action / cdata / hostname`，建议开着跑矩阵。

---

## reCAPTCHA 靶站（`site-rc-v2` / `site-rc-v3`）

和上面的 Turnstile 靶站同一套做法：代码只有一份（`recaptcha-worker.js`），各站的差异**全部来自
环境变量**。`site-rc-v3` 是 solver `/recaptcha_v3`、`/recaptcha_enterprise_v3` 的靶站；`site-rc-v2` 目前只是靶站（solver 不解 v2）。

| 站 | 形态 | 用来回答 |
| --- | --- | --- |
| `site-rc-v2` | v2 复选框（`RECAPTCHA_SIZE` 可切成 `compact` / `invisible`），服务端只看 token 是否有效 | 用户完成验证后拿到的 token 能不能被服务端接受 |
| `site-rc-v3` | v3 评分，带 `action=test_login`，服务端校验分数下限与 action | score / action 到底影响哪一步（签发 or 校验） |

### Enterprise 和经典版的差别

reCAPTCHA 有两种 key，页面脚本、校验接口和凭据都不一样，由 `RECAPTCHA_EDITION` 选择。
自己的 key 属于哪种，以控制台给的接入代码为准（Enterprise 的示例是 `grecaptcha.enterprise.execute`）。

| | Enterprise | 经典版（classic） |
| --- | --- | --- |
| 页面脚本 | `www.google.com/recaptcha/enterprise.js`（接口在 `grecaptcha.enterprise` 下） | `www.google.com/recaptcha/api.js`（接口在 `grecaptcha` 下） |
| 校验接口 | `POST recaptchaenterprise.googleapis.com/v1/projects/<项目 ID>/assessments` | `POST www.google.com/recaptcha/api/siteverify` |
| 凭据 | 项目的 API key（`RECAPTCHA_API_KEY`，走请求头 `x-goog-api-key`）和项目 ID（`RECAPTCHA_PROJECT_ID`） | sitekey 对应的 secret（`RECAPTCHA_SECRET`） |
| 原始返回 | `tokenProperties.valid` / `riskAnalysis.score` / `tokenProperties.action` | `success` / `score` / `action` |

两个模板默认按 Enterprise 配置。用经典版的 key 时把 `RECAPTCHA_EDITION` 改成 `classic`，
再按下面的环境变量表换凭据。

> 评分类型的 key 不能当复选框用：Google 会在挂件里显示「密钥类型无效」。

### 和 Turnstile 靶站的差别

| | Turnstile（`worker.js`） | reCAPTCHA（`recaptcha-worker.js`） |
| --- | --- | --- |
| 页面脚本 | `challenges.cloudflare.com/turnstile/v0/api.js` | `www.google.com/recaptcha/enterprise.js` 或 `api.js` |
| token 字段 | `cf-turnstile-response` | `g-recaptcha-response`（`/verify` 也接受 `token`） |
| `/verify` 里的原始返回 | 字段名 `siteverify` | 字段名 `raw` |
| 页面观测点 | `window.__tsEvents` / `__tsToken` | `window.__rcEvents` / `__rcToken` |

路由与 Turnstile 靶站一致（`/`、`/verify`、`/api/config`、`/health`、`/api/session`、
`/api/clearance`、`/api/clearance-check`、`/api/protected`），只是 `/verify` 的判定字段换成
`actionMatch` / `scoreOk`（没有 `cdataMatch`）。以 Enterprise 评分站为例（`raw` 里省略了其余字段）：

```json
{
  "ok": false,
  "raw": {
    "riskAnalysis": { "score": 0.3 },
    "tokenProperties": { "valid": true, "action": "test_login", "hostname": "localhost" }
  },
  "actionMatch": true,
  "scoreOk": false,
  "expected": { "action": "test_login", "minScore": 0.5 }
}
```

→ token 有效、action 也对，只是**分数不够**。v2 站没有分数和 action，这两个字段恒为 `null`。

> action 只能含字母、数字、`_`、`/`。带连字符的值（比如 `test-login`）会被 Google 拒绝，而且要等十几秒才报错。

页面行为：

- **v2 `normal` / `compact`**：渲染复选框；勾完的 token 写进隐藏域，点「提交校验」才调 `/verify`。
- **v2 `invisible`**：页面不显示挂件；点「执行校验」触发挑战，拿到 token 后自动调 `/verify`。
- **v3**：脚本加载后自动执行一次 `execute(sitekey, {action})`，点「重新执行」可再来一次；
  拿到 token 后同样要点「提交校验」。token 两分钟后过期，且只能校验一次。

页面上的观测点（用 CDP 读）：

```js
JSON.stringify(window.__rcEvents)   // v2：render / render-error / token / expired / error；v3：ready / execute / token / error。带毫秒时间戳
window.__rcToken                     // 最近一次拿到的 token
window.__rcWidget                    // 仅 v2：render 返回的 widget id
window.__rcExecute()                 // 仅 v3：手动再执行一次
```

### 部署

先建 key 和凭据：

- **Enterprise**：在 Google Cloud 控制台的 reCAPTCHA 页面建 key（评分或复选框类型），记下 Site Key
  和项目 ID；再准备一个有 **reCAPTCHA Enterprise API** 权限的 API key。
- **经典版**：在 reCAPTCHA 控制台建 v2 / v3 key，记下 Site Key 和 Secret Key。

两种都要把 **Domains** 加上 `<name>.<子域>.workers.dev` 和自定义域 —— reCAPTCHA 同样按域名白名单，
没加的域名上会报 `Invalid domain for site key`。然后：

```bash
# v3 站（评分）
cd tools/test-sites/site-rc-v3
cp wrangler.example.toml wrangler.toml
# 编辑：RECAPTCHA_SITEKEY、RECAPTCHA_PROJECT_ID 换成自己的；[[routes]] 里的自定义域换成你自己的 zone
npx wrangler deploy
npx wrangler secret put RECAPTCHA_API_KEY     # Enterprise：项目的 API key
npx wrangler secret put COOKIE_SECRET         # 可选：给 target_pass 签名
# 用经典版 key 时：RECAPTCHA_EDITION 改成 classic，并换成 npx wrangler secret put RECAPTCHA_SECRET

# v2 站（复选框）
cd ../site-rc-v2
cp wrangler.example.toml wrangler.toml
npx wrangler deploy
npx wrangler secret put RECAPTCHA_API_KEY
```

判读 `/verify` 的失败时要小心：

- token 本身有问题时两种接口都返回正常响应，不报 HTTP 错误：Enterprise 看
  `raw.tokenProperties.invalidReason`，经典版看 `raw["error-codes"]`。
- 经典版里 secret 配错和 token 不合法返回的都是 `invalid-input-response`（实测），分不出来。
  要确认 secret 是否配对，只能拿一枚刚取到的真 token 调 `/verify`，看 `ok`。
- 接口层面的错误（例如 API key 没权限）按 Google 的惯例在 `raw.error` 里。

### 环境变量

| 变量 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `RECAPTCHA_EDITION` | vars | `classic` | `enterprise` / `classic`；两个模板都设成 `enterprise` |
| `RECAPTCHA_VERSION` | vars | `v2` | `v2` / `v3`，决定页面形态和校验方式 |
| `RECAPTCHA_SITEKEY` | vars | — | **必填**，公开值，可写进 `wrangler.toml` |
| `RECAPTCHA_SECRET` | secret | — | 经典版**必填**，只走 `wrangler secret put`，绝不进代码 |
| `RECAPTCHA_PROJECT_ID` | vars | — | Enterprise **必填**，key 所在的 Google Cloud 项目 ID |
| `RECAPTCHA_API_KEY` | secret | — | Enterprise **必填**，项目的 API key，只走 `wrangler secret put` |
| `SITE_NAME` | vars | `reCAPTCHA Test Site` | 页面标题 |
| `SITE_TAG` | vars | 空 | 日志标记，`wrangler tail` 里好认 |
| `RECAPTCHA_SIZE` | vars | `normal` | 仅 v2：`normal` / `compact` / `invisible`，要和 sitekey 的类型一致 |
| `RECAPTCHA_THEME` | vars | `light` | 仅 v2：`light` / `dark` |
| `RECAPTCHA_ACTION` | vars | 空 | 仅 v3：`execute` 带的 action（字母、数字、`_`、`/`） |
| `MIN_SCORE` | vars | `0.5` | 仅 v3：放行分数下限，0.0–1.0 |
| `ENFORCE_ACTION` | vars | `0` | 仅 v3：`1` = action 必须等于 `RECAPTCHA_ACTION`；Enterprise 下会把 `expectedAction` 一起发给 Google |

> `check.mjs` / `e2e.mjs` 是按 Turnstile 靶站写的（比对的是 `action` / `cdata`、`api.js` 地址、
> `cf-turnstile-response`，`e2e.mjs` 还调 solver 的 `/turnstile`），不能直接用在 reCAPTCHA 靶站上。
> `verify-clearance.mjs` 只用 `/api/clearance`，和挂件类型无关，可以直接用。

### 接上 solver 测（v3）

solver 不加载靶站页面，只用 `url` 的**主机名**出 token，所以把 token 交给靶站的 `/verify` 看分数即可。
端点要和靶站的 `RECAPTCHA_EDITION` 对上：Enterprise 靶站提交到 `/recaptcha_enterprise_v3`，经典版靶站
提交到 `/recaptcha_v3`；`action` 要和靶站的
`RECAPTCHA_ACTION` 一致（靶站开了 `ENFORCE_ACTION=1` 时）：

```bash
TASK=$(curl -s "http://127.0.0.1:3000/recaptcha_enterprise_v3?url=http://my-rc-site.example/&sitekey=$RECAPTCHA_SITEKEY&action=test_login" \
  | sed -n 's/.*"taskId":"\([^"]*\)".*/\1/p')
TOKEN=$(curl -s "http://127.0.0.1:3000/result?id=$TASK" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')   # processing 时再轮询
curl -s "https://my-rc-site.example/verify" -H 'content-type: application/json' -d "{\"token\":\"$TOKEN\"}"
# → {"ok":true,"raw":{"tokenProperties":{"valid":true,...},"riskAnalysis":{"score":0.9}},...}
```

> 本机打 `localhost` 绑定的 key 时，`url` 用 `http://localhost:<端口>/` 即可（端口无所谓，Google 只看主机名）。
> 用 `127.0.0.1` 会被 Google 拒绝 `execute`。

---

## 实例对照（占位符）

> 下表里的地址和 sitekey 都是**占位符**（`*.example.*` / `<sitekey-*>`）：真实值是各自的部署信息，
> 不写在仓库里。脚本通过环境变量 `TS_URL_A` / `TS_KEY_A` / `TS_URL_B` / `TS_KEY_B` / `TS_URL_A_WAF` 读取，
> 导出方法见 [`../README.md`](../README.md)「自己的靶站地址、sitekey 和测试代理」一节。

| 站 | workers.dev | 自定义域（加 WAF 用） | sitekey | 模式 |
| --- | --- | --- | --- | --- |
| A | https://ts-test-a.example.workers.dev | https://ts-a.example.com | `<sitekey-A>` | non-interactive |
| B | https://ts-test-b.example.workers.dev | https://ts-b.example.com | `<sitekey-B>` | managed |

> 2026-12-08：原 `worker/`（cf-target，`t.example.com`）已退休，它的 clearance 观测端点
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
node tools/test-sites/check.mjs https://ts-a.example.com
node tools/test-sites/check.mjs https://ts-b.example.com

# 端到端：solver 出 token → 靶站 /verify（先起好 solver）
node tools/test-sites/e2e.mjs https://ts-test-a.example.com http://127.0.0.1:3000 $API_KEY
```
