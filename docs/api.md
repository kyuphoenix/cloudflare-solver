# 接口文档

Cloudflare Solver 的 HTTP 接口。求解是**异步**的：提交任务立即拿到 `taskId`，再轮询 `/result` 取结果。

> 当前实现覆盖三类：**Turnstile token**、**cf_clearance**（整页挑战）和 **reCAPTCHA v3 token**。

## 接口地址

部署后默认监听容器内 `3000` 端口，对外地址取决于你的映射，例如：

```
http://localhost:3000
```

## 认证方式

设置 `API_KEY` 后，除 `/health` 外的端点都需要凭据。任选其一：

- 请求头 `Authorization: Bearer <令牌>`
- 请求头 `X-API-Key: <令牌>`
- 查询参数 `?api_key=<令牌>`

支持 GET 和 POST（POST 用 JSON body）。`API_KEY` 未设置 = 开放接口（启动时会打印警告）。
支持逗号分隔多 key 轮换：`API_KEY="new-key,old-key"`。

key 错误或缺失 → `401`，响应体 `{"errorId":1,"errorCode":"ERROR_KEY_DOES_NOT_EXIST","errorDescription":"Unauthorized"}`。

## 通用参数

GET 用查询参数，POST 用 JSON body 里的同名字段。

| 参数 | 必填 | 说明 |
|------|------|------|
| url | 是 | 出现验证码的页面地址（http/https） |
| sitekey | Turnstile、reCAPTCHA 必填 | Turnstile sitekey（`0x4` 开头）或 reCAPTCHA sitekey |
| action | 否 | 页面设置的 action（reCAPTCHA 只允许 `A-Z a-z 0-9 _ /`） |
| cdata | 否 | 页面设置的 cData（仅 Turnstile） |
| proxy | 否 | 代理串，如 `http://user:pass@host:port`、`https://host:port`（HTTPS/TLS 代理，桥内做 TLS 握手）、`socks5://host:port`。**不传时**：服务端配置了 `DEFAULT_PROXY` 就用它；启用了 `WARP`（部署模板默认开）则走 WARP 出口；都没有才直连。**传了**则用客户端指定的，忽略默认出口 |
| timeout | 否 | 单次求解总预算，10–180 秒（越界自动 clamp）。**不传时**用服务端默认（`timeOut` 环境变量，默认 29s）；**传了**则覆盖本次预算 |

---

## 默认代理

服务端可用环境变量 `DEFAULT_PROXY` 配置一个默认出口代理（`http://` / `https://` / `socks4://` / `socks5://`，
`https://` 是真正的 TLS 代理，证书默认严格校验，脏代理可用 `PROXY_TLS_INSECURE=1` 关闭校验；
可带 `user:pass@`）。规则：

- `DEFAULT_PROXY` 非空 → 所有**没显式传 `proxy`** 的请求都走这个默认代理；
- 服务端启用 `WARP` 时 `DEFAULT_PROXY` 被忽略，改走内置 WARP 出口；
- 请求里**传了 `proxy`** → 用客户端指定的代理，忽略默认代理（客户端优先）；
- `DEFAULT_PROXY` 为空 → 直连（若服务端启用了 `WARP`，无自带代理的请求改走 WARP 出口，见下）。

---

## GET/POST /turnstile

提交 Turnstile 任务，**立即**返回 `taskId`：

```json
{"errorId": 0, "taskId": "18ee9164f540b6a4..."}
```

```bash
curl "http://localhost:3000/turnstile?url=https://example.com&sitekey=0x4AAAAAAA..." \
  -H "Authorization: Bearer $API_KEY"

# POST JSON
curl -X POST "http://localhost:3000/turnstile" -H "Authorization: Bearer $API_KEY" \
  -H "content-type: application/json" \
  -d '{"url":"https://example.com","sitekey":"0x4AAAAAAA..."}'
```

## GET/POST /cf_clearance

提交 cf_clearance 任务（加载真实页面、通过整页 Cloudflare 挑战），返回 `taskId`。

| 参数 | 必填 | 说明 |
|------|------|------|
| url | 是 | 需要获取 cf_clearance 的目标页面地址 |
| proxy | 否 | 代理串。不传时用服务端 `DEFAULT_PROXY`（若已配置）、或 `WARP` 出口（若启用），否则直连；传了用客户端的 |
| timeout | 否 | 单次求解总预算，10–180 秒（越界 clamp）。不传用服务端默认（`timeOut`）；传了覆盖本次预算 |

```bash
curl "http://localhost:3000/cf_clearance?url=https://example.com&proxy=http://user:pass@host:port" \
  -H "Authorization: Bearer $API_KEY"
```

> **重要：** cf_clearance 绑定解题时的出口 IP 和 User-Agent。重放请求必须走**同一个代理**、
> 带**同一个 User-Agent**，否则仍会 403。不传 proxy 时 Cookie 绑定在打码节点自身的出口上，
> 你的机器无法使用。
>
> **只有页面真的进了站才会返回 success。** CF 在挑战未完成时也会先下发一个中间态的 `cf_clearance`，
> 所以服务端不看「有没有 cookie」，而是看页面标题：标题还像挑战页（`Just a moment...`、
> `Verify you are human` 等）就继续点挂件、必要时刷新，直到标题变成目标站的，才把当时的 cookie 返回。
> 超时仍没过则返回 `ERROR_CAPTCHA_UNSOLVABLE`（`errorDescription`：期间见到过 clearance 时是
> `IUAM clearance obtained but challenge never cleared`，否则是 `IUAM timed out waiting for cf_clearance`）。
> 有的站点（实测 pixiv）页面进了站却不发 `cf_clearance`，这时连续两轮确认已进站后同样返回 success，
> 只是 `solution.cookies` 里没有 `cf_clearance`。

## GET/POST /recaptcha_v3、/recaptcha_enterprise_v3

提交 reCAPTCHA v3 任务，**立即**返回 `taskId`，结果在 `solution.token` 里。两个端点的参数、返回和
轮询流程完全一样，只是对应的 key 类型不同，按 key 的类型选端点：

- `/recaptcha_v3`：**经典版** v3 key（页面加载 `api.js`，接口在 `grecaptcha` 下）。
- `/recaptcha_enterprise_v3`：**reCAPTCHA Enterprise** 的评分 key（页面加载 `enterprise.js`，接口在
  `grecaptcha.enterprise` 下）。

目标页面本身**不会被加载**：服务端在 `url` 的源下放一个桩页面，只执行一次
`grecaptcha.execute(sitekey, {action})`。v3 是打分不是挑战，分数看的是浏览器环境，和页面内容无关。

| 参数 | 必填 | 说明 |
|------|------|------|
| url | 是 | 只用到它的**主机名**：必须是 sitekey 允许的域名（端口和 http/https 无所谓）。主机名不被允许时 Google 直接拒绝 `execute`，任务失败 |
| sitekey | 是 | reCAPTCHA v3 sitekey |
| action | 否 | 传给 `execute` 的 action。只允许 `A-Z a-z 0-9 _ /`，其它字符在提交时就被拒绝（Google 遇到非法 action 不会报错，只会一直不返回）。要和站点后端校验的 `expectedAction` 一致 |
| proxy | 否 | 同 `/cf_clearance` |
| timeout | 否 | 同 `/cf_clearance` |

```bash
# 提交（Enterprise key；经典版 key 把路径换成 /recaptcha_v3）
curl "http://localhost:3000/recaptcha_enterprise_v3?url=https://example.com/login&sitekey=6Le...&action=login" \
  -H "Authorization: Bearer $API_KEY"
# → {"errorId": 0, "taskId": "18ee9164f540b6a4..."}

# 轮询结果，和其它任务一样
curl "http://localhost:3000/result?id=<taskId>" -H "Authorization: Bearer $API_KEY"
# → {"errorId": 0, "status": "ready", "solution": {"token": "03AFcWeA..."}, "elapsed_time": 5.12}
```

说明：

- 分数由 Google 结合出口 IP、浏览器环境等打出来，服务端不做任何打分或保证。拿到 token 后请**立刻**
  交给站点后端去验证：token 2 分钟后失效，且只能验证一次。
- 参数错误（缺 `url` / `sitekey`、`action` 非法）→ 提交时即返回 `ERROR_WRONG_PAGEURL`。
- `execute` 被拒或超时 → `ERROR_CAPTCHA_UNSOLVABLE`；超时时的 `errorDescription` 会带上页面现场
  （脚本是否就绪、有没有 iframe、页面内事件时间线），方便判断卡在哪一步。
- 实测：仓库自带的 `site-rc-v3` 靶站（reCAPTCHA Enterprise 评分 key）在本机 WSL、无头 Chrome for Testing 159
  下两个端点各 3/3 成功，单浏览器 4 并发 12/12，分数均为 0.9，单次 4–7 秒。

## GET/POST /result?id=taskId

轮询任务结果，建议每 1 秒一次。结果保留 10 分钟，且按 API key 隔离（不同 key 看不到彼此任务）。

**处理中：**

```json
{"errorId": 0, "status": "processing"}
```

**Turnstile 成功：**

```json
{"errorId": 0, "status": "ready",
 "solution": {"token": "1.xxxx..."},
 "elapsed_time": 4.23}
```

**reCAPTCHA v3 成功：**

```json
{"errorId": 0, "status": "ready",
 "solution": {"token": "03AFcWeA..."},
 "elapsed_time": 5.12}
```

**cf_clearance 成功：**

```json
{"errorId": 0, "status": "ready",
 "solution": {
   "cf_clearance": {"name": "cf_clearance", "value": "u1Lq...", "domain": "", "path": "/"},
   "userAgent": "Mozilla/5.0 ...",
   "user_agent": "Mozilla/5.0 ...",
   "ip": "1.2.3.4",
   "cookies": [
     {"name": "cf_clearance", "value": "u1Lq...", "domain": "", "path": "/"},
     {"name": "__cf_bm", "value": "...", "domain": "", "path": "/"}
   ]
 },
 "elapsed_time": 12.5}
```

> `cf_clearance.domain` 目前返回空串（内部只保存 cookie 的 name/value，拿不到 domain）。
>
> `solution.cookies` 是出题时那个浏览器 **cookie jar 的全部内容**。重放时建议整包带上：
> CF 的 clearance 可能依赖同 jar 里的 `__cf_bm`（设备指纹），只带 `cf_clearance` 有可能被重新挑战。
> 另外重放必须**和出题同一个出口 IP**、同一个 UA，否则一样会被重新挑战。

**失败（可直接重试）：**

```json
{"errorId": 1, "errorCode": "ERROR_CAPTCHA_UNSOLVABLE", "errorDescription": "..."}
```

```bash
curl "http://localhost:3000/result?id=<taskId>" -H "Authorization: Bearer $API_KEY"
```

## GET /health

公开端点（无需凭据），供容器 healthcheck 与负载均衡探活：

```json
{"status": "ok", "dyno": "local", "capacity": 8, "available": 8, "active": 0}
```

`capacity` = 并行求解上限 = **`MAX_BROWSERS × TABS`**。默认 `2 × 4 = 8`：
默认浏览器最多 4 个、代理浏览器最多 4 个，合计 8。
`TABS` 是「**每个浏览器进程**」的上限，不是全局上限。

---

## 调用示例

### Python

```python
import time
import requests

API = "http://localhost:3000"
HEADERS = {"Authorization": "Bearer sk-你的令牌"}


def solve_token(url: str, sitekey: str, timeout: int = 90) -> str:
    task = requests.get(f"{API}/turnstile",
                        params={"url": url, "sitekey": sitekey, "timeout": timeout},
                        headers=HEADERS, timeout=15).json()
    if task.get("errorId"):
        raise RuntimeError(task)
    deadline = time.time() + timeout + 30
    while time.time() < deadline:
        time.sleep(1)
        result = requests.get(f"{API}/result", params={"id": task["taskId"]},
                              headers=HEADERS, timeout=15).json()
        if result.get("status") == "processing":
            continue
        if result.get("errorId") == 0:
            return result["solution"]["token"]
        raise RuntimeError(result)
    raise TimeoutError("not solved in time")


print(solve_token("https://example.com", "0x4AAAAAAA..."))
```

### Node.js

```javascript
const API = "http://localhost:3000";
const headers = { Authorization: "Bearer sk-你的令牌" };
const sleep = ms => new Promise(r => setTimeout(r, ms));

async function solveToken(url, sitekey, timeout = 90) {
  const q = new URLSearchParams({ url, sitekey, timeout });
  const task = await (await fetch(API + "/turnstile?" + q, { headers })).json();
  if (task.errorId) throw new Error(JSON.stringify(task));
  for (let i = 0; i < timeout + 30; i++) {
    await sleep(1000);
    const r = await (await fetch(API + "/result?id=" + task.taskId, { headers })).json();
    if (r.status === "processing") continue;
    if (r.errorId === 0) return r.solution.token;
    throw new Error(JSON.stringify(r));
  }
  throw new Error("timeout");
}

solveToken("https://example.com", "0x4AAAAAAA...").then(console.log);
```

### cURL

```bash
# Turnstile
curl "http://localhost:3000/turnstile?url=https://example.com&sitekey=0x4AAAAAAA..." \
  -H "Authorization: Bearer $API_KEY"

# cf_clearance
curl "http://localhost:3000/cf_clearance?url=https://example.com&timeout=60" \
  -H "Authorization: Bearer $API_KEY"

# reCAPTCHA v3（版本由路径决定；经典版 key 用 /recaptcha_v3）
curl "http://localhost:3000/recaptcha_enterprise_v3?url=https://example.com/login&sitekey=6Le...&action=login" \
  -H "Authorization: Bearer $API_KEY"

# 轮询结果
curl "http://localhost:3000/result?id=<taskId>" -H "Authorization: Bearer $API_KEY"
```

---

## 错误码

| errorCode | HTTP | 说明 |
|-----------|------|------|
| ERROR_KEY_DOES_NOT_EXIST | 401 | 令牌无效或缺失 |
| ERROR_WRONG_PAGEURL | 200 | 缺少 url / sitekey 或格式错误（含 reCAPTCHA 的 `action` 非法）；也用于未知路径（404 时 errorCode 同此） |
| ERROR_WRONG_CAPTCHA_ID | 200 | taskId 不存在、不属于当前 key，或结果已过期 |
| ERROR_CAPTCHA_UNSOLVABLE | 200 | 打码失败，可直接重试 |
| ERROR_NO_SLOT_AVAILABLE | 200 | 暂无可用求解槽位（排队超 `QUEUE_TIMEOUT_MS`），稍后重试 |
| ERROR_PROXY_UNREACHABLE | 200 | 客户端自带代理探活失败，**不消耗求解槽位**；换代理重试 |

> 所有错误都是 `{"errorId":1,"errorCode":"...","errorDescription":"..."}` 形状。

---

## 未实现的部分

- **前置 Cloudflare 验证 + 组合求解**：`/turnstile` 不会自动先取 clearance。如果目标站有整页
  挑战（响应头 `cf-mitigated: challenge`、正文 `Just a moment...`），桩模式下 token 仍然打得出，
  但你去**提交**时会先被 WAF 403 挡住 —— 需要先用 `/cf_clearance` 取 cookie，并且**用同一个出口
  重放**（clearance 绑定出口 IP + UA，换出口立即 403；token 本身不绑 IP 也不绑 clearance）。
- **reCAPTCHA v2**：`/recaptcha_v3`、`/recaptcha_enterprise_v3` 只解 v3（纯评分、无交互）。v2 复选框需要人机交互，不在支持范围内。
