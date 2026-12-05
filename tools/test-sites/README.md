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

```bash
# A 站
cd tools/test-sites/site-a
# 编辑 wrangler.toml，把 TURNSTILE_SITEKEY 换成真的 sitekey
npx wrangler deploy
npx wrangler secret put TURNSTILE_SECRET     # 粘贴 Secret Key

# B 站
cd ../site-b
# 同样替换 TURNSTILE_SITEKEY（建议单独建一个 key，方便区分）
npx wrangler deploy
npx wrangler secret put TURNSTILE_SECRET
```

验证：

```bash
curl -s https://ts-test-a.<子域>.workers.dev/api/config
curl -s https://ts-test-a.<子域>.workers.dev/health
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

| 站 | URL | sitekey | 模式 |
| --- | --- | --- | --- |
| A | https://ts-test-a.850183221.workers.dev | `0x4AAAAAAGg8trPhRqBSgTLj` | non-interactive |
| B | https://ts-test-b.850183221.workers.dev | `0x4AAAAAAGg8t0iSYSdezuny` | managed |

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
node tools/test-sites/check.mjs https://ts-test-a.850183221.workers.dev
node tools/test-sites/check.mjs https://ts-test-b.850183221.workers.dev

# 端到端：真浏览器拿 token + 调 /verify（WSL，headed）
bash tools/events-run.sh
```
