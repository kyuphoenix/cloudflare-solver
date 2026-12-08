# cf-target —— 打码/挑战链路的测试靶站

一个 Cloudflare Worker，用**Turnstile 校验**放行，并提供 **cf_clearance 检查端点**，
专门用来验证 solver 交回来的 cookie 是不是真的有效。

## 端点

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/` | 带 Turnstile 挂件的页面 |
| POST | `/api/verify` | `{ "token": "..." }` → 调 `siteverify`，成功下发签名 cookie `target_pass` |
| GET | `/api/session` | `{ passed, cf_clearance:{present,length}, ip, colo, ua }` |
| GET | `/api/protected` | 未放行返回 403，放行返回业务数据 |
| GET | `/api/clearance` | 回显收到的 `cf_clearance`（长度 + sha256 前 32 位） |
| GET | `/api/clearance-check` | **反查**：用当前（或 `?cookie=` 指定）的 cf_clearance 向本站发子请求，报告 CF 是否放行（看 `cf-mitigated`） |
| GET | `/api/cf` | 回显 Cloudflare 眼中的请求画像（`request.cf`：colo/asn/country/tls 等） |
| GET | `/api/ping` | 极简端点，给 clearance-check 用 |

## 部署

```bash
cd worker
npx wrangler deploy          # 首次会要求登录：npx wrangler login
```

默认用的是 Cloudflare **官方测试密钥**（始终通过），所以不注册 widget 也能跑通整条链路：

- sitekey `1x00000000000000000000AA`
- secret  `1x0000000000000000000000000000000AA`

想换成自己的 widget：

```bash
npx wrangler secret put TURNSTILE_SECRET   # 你的 secret
# 然后改 wrangler.jsonc 里的 TURNSTILE_SITEKEY
npx wrangler secret put COOKIE_SECRET      # 强烈建议：给 target_pass 签名用
npx wrangler deploy
```

## 两个容易踩的坑

1. **`error code: 1010`**：workers.dev 开了浏览器完整性检查，用 `curl`/`python`
   默认 UA 打 `/api/verify` 会被直接拦掉。带上浏览器 UA 即可
   （`-A "Mozilla/5.0 ... Chrome/158..."`）。
2. **`error code: 1042`**：Worker 不能 `fetch` 自己所在的 zone，`/api/clearance-check`
   必须用 `?target=` 指定一个**外部** URL，本站自请求一定 1042。

## 一键端到端自测

```bash
node worker/tools/e2e.mjs                       # 默认打已部署的靶站 + 本地 3000 solver
node worker/tools/e2e.mjs https://xxx.workers.dev http://127.0.0.1:3000 <API_KEY>
```

输出 `✅ 端到端通过` 就说明：solver 出的 token → 靶站 siteverify 通过 → 签名 cookie →
`/api/protected` 可访问。

## 验收跑法（已上线域名 t.kyuhou.org）

```bash
# solver 现场解 cf_clearance，再用同一出口+同一 UA 反查
node worker/tools/verify-clearance.mjs https://t.kyuhou.org http://127.0.0.1:3000 <API_KEY>
# 带代理（必须和 solver 用同一条，出口 IP 要一致）
node worker/tools/verify-clearance.mjs https://t.kyuhou.org http://127.0.0.1:3000 <API_KEY> "socks5://..."
```

判定：带 cookie 返回 200 JSON、不带 cookie 返回 403 挑战 => ✅ clearance 有效。

## 怎么配合 solver 测

### 1) 只测 Turnstile 链路（workers.dev 就能用）

```bash
# 让 solver 用 turnstile 模式，sitekey 用靶站的 sitekey，url 用靶站地址
curl -s "http://127.0.0.1:3000/turnstile" \
  -H "x-api-key: $API_KEY" \
  -H "content-type: application/json" \
  -d '{"sitekey":"1x00000000000000000000AA","url":"https://cf-target.<你的子域>.workers.dev/"}'
```

拿到 token 后自己 POST 到 `/api/verify`，再用返回的 `Set-Cookie` 访问 `/api/protected`
应为 200。

### 2) 测 cf_clearance（需要挂在**自己的域名**上并开 WAF 挑战）

`workers.dev` 域名无法配置 WAF，所以真正测 `cf_clearance` 需要：

1. 在 Cloudflare 里绑定一个你自己的子域（例如 `target.example.com`）到这个 Worker
   （`wrangler.jsonc` 里加 `routes`）。
2. 给该域名加一条 **WAF 自定义规则 → Managed Challenge**（或开启 Bot Fight Mode）。
3. 这时 solver 打 `https://target.example.com/` 走的就是真实的整页挑战。

验证 solver 交回的 clearance 是否有效：

```bash
# 用 solver 返回的 cf_clearance 值反查
curl -s "https://target.example.com/api/clearance-check?cookie=<cf_clearance>" | jq
```

- `ok: true`（status 200 且无 `cf-mitigated`）→ **这个 cf_clearance 是真的能用**
- `ok: false` + `cf_mitigated: "challenge"` → 假 cookie / 已失效

也可以直接 `curl /api/clearance` 看当前请求带的 cookie 长度与摘要，确认 cookie 真的送达了 Worker。

## 本地联调

```bash
cd worker
npx wrangler dev            # 本地跑，默认 http://127.0.0.1:8787
```
