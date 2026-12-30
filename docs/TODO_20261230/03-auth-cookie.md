# 修复 03：浏览器会话鉴权（2A：token → HttpOnly cookie）

Status: 已实现（在 `dipi-for-web` 工作副本），patch 导出并验证可干净应用到 `dipi/` HEAD `c696052`（需先应用 01、02）。
- Patch：`dipi-work/patches/03-auth-cookie.patch`
- 工作副本提交：`dipi-for-web` 分支 `web-fixes` commit `c5ac1e3`（基于 `eaebbd3`）
- 应用：`git -C dipi apply 01-command-catalog.patch && git -C dipi apply 02-prompt-payload-validation.patch && git -C dipi apply 03-auth-cookie.patch`

## 问题

`dipi serve --http` 的鉴权只有 `Authorization: Bearer <token>` 或 `?token=<token>`（`server.rs` `handle_http_connection`）。浏览器原生 `WebSocket` 无法设置请求头，静态 Web UI（由 nginx 托管）需要一个可被浏览器自动携带的凭据；同时页面本身需要知道"是否已登录"。直接把 token 放进 `localStorage`/URL 会被 JS 读取或出现在日志/历史里，不符合 2A 决策（token 换 HttpOnly cookie、12h 滑动续期）。

## 修改方案

在 `dipi-cli` 内新增一个小模块 `web_auth.rs`，并在 `server.rs` 的 HTTP 处理里接三个端点（不改 `/ws` 协议语义、不改 UDS、不改 Bearer/`?token=` 兼容、不托管静态文件）：

- `POST /auth/login`：接受 JSON `{"token":"..."}` 或 `application/x-www-form-urlencoded` 的 `token=...`；用**常量时间比较**校验 token；成功签发 32 字节随机票据（64 hex），返回 `200 {"ok":true}` + `Set-Cookie: dipi_session=<ticket>; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=43200`；错误/缺 token 返回 `401 {"error":"invalid token"}` 且无 `Set-Cookie`；body 上限 8 KiB（超限 400）。
- `GET /auth/session`：从 `Cookie` 头解析 `dipi_session`，校验并更新 `last_seen`（滑动续期），成功返回 `200 {"ok":true}` 并重发同票据的 `Set-Cookie`（刷新浏览器端 Max-Age）；缺失/过期/伪造返回 `401 {"error":"unauthorized"}`（并清 cookie）。
- `POST /auth/logout`：吊销对应票据（若带有效 cookie），总是返回 `200 {"ok":true}` + `Set-Cookie: dipi_session=; ... Max-Age=0`。
- `GET /ws`：鉴权顺序 `Authorization: Bearer` → `?token=` → `Cookie: dipi_session`，任一有效即放行；Bearer/query 同样改为常量时间比较。
- 票据表只存内存（`Mutex<HashMap<ticket, last_seen>>`）：serve 重启即全部失效；容量上限 1024（满时淘汰 `last_seen` 最旧者）；TTL 12h（`SESSION_TTL`），任何 cookie 鉴权成功都会 touch，空闲 12h 后失效。
- HTTP 解析改造：`read_http_request` 现在返回 `HttpRequest { method, path, headers, body_prefix }`（保留头终止符之后已读到的 body 字节）；新增 `read_http_body`（按 `Content-Length` 读取、上限参数化）；`write_http_response_with_headers` 支持额外响应头（`Set-Cookie`）；路由改为按 `(method, route)` 分派：已知路由方法不符返回 405，未知路径返回 404。
- `serve --help` 文本补充 `/auth/*` 与 cookie 说明。

## 动手点（逐文件）

基线：dipi HEAD `c696052`；提交 `c5ac1e3`（dipi-for-web `web-fixes`）。

| 文件 | 改动 |
|---|---|
| `crates/dipi-cli/src/web_auth.rs` | **新增**（336 行）：`SESSION_COOKIE`/`SESSION_TTL=12h`/`MAX_TICKETS=1024`/`MAX_LOGIN_BODY_BYTES=8KiB`；`AuthState::{new,with_ttl,issue,issue_at,validate,validate_at,revoke,len,is_empty}`；`constant_time_eq`；`cookie_value`/`session_ticket`；`set_cookie_header`/`clear_cookie_header`；`parse_login_token`（JSON + form，`+`/`%XX` 解码）；7 个单测。 |
| `crates/dipi-cli/src/lib.rs` | 增加 `pub mod web_auth;`。 |
| `crates/dipi-cli/src/server.rs` | `read_http_request` 改为返回 `HttpRequest`（含 `body_prefix`）；新增 `read_http_body`、`write_http_response_with_headers`；`handle_http_connection(stream, hub, token, auth: Arc<AuthState>)` 按 `(method, route)` 分派 `/health`、`/auth/login`、`/auth/session`、`/auth/logout`、`/ws`，其他已匹配路径 405、未知 404；`run_serve` 在 `--http` 监听处创建并共享 `Arc<AuthState>`；`serve_help()` 补充鉴权说明；测试新增 `spawn_test_http`/`send_raw`/`read_head`/`cookie_from` 与两个集成测试 `http_auth_login_session_logout_and_cookie_hooks`、`ws_accepts_cookie_bearer_and_query_token`。 |
| `README.md` | `serve --http` 段落新增 `/auth/login`、`/auth/session`、`/auth/logout` 与 `/ws` cookie 接受顺序、票据内存态/上限说明。 |
| `DECISIONS.md` | 新增「Browser session auth for the HTTP listener (2A)」决策记录（cookie 属性、滑动续期、容量、兼容性、body 解析）。 |
| `SUMMARY.md` / `PROGRESS.md` | 记录实现与验证。 |

## 验证

在 `dipi-for-web` 执行，全部通过：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline      # 0 warning
cargo test --workspace --offline                      # 全通过（dipi-cli 143 lib + 37 integration 等）
cargo build --release --offline                       # 通过
bash scripts/check_legacy_brand.sh                    # clean
```

新增测试：

- `web_auth::tests`（7 个）：常量时间比较（等/不等/长度不同/空串）、票据签发/校验/吊销、TTL 过期与 touch 滑动续期、1049 张票据触发上限并淘汰最旧、混合/空白 cookie 解析、Set-Cookie 文案逐字、JSON 与 form 登录体解析（含空/畸形）。
- `server::tests`（2 个集成）：`POST /auth/login` 错/对 token 的 401/200 与 Set-Cookie 属性（HttpOnly/Secure/SameSite=Strict/Path=//Max-Age=43200）；`GET /auth/session` 有 cookie 200+刷新、无/伪造 cookie 401；`POST /auth/logout` 清 cookie 且之后 `/auth/session` 401；`/health` 200；未知路径 404；`GET /auth/login` 405；`/ws` 无凭证/伪造 cookie 401，cookie / Bearer / `?token=` 均 101，登出后 cookie 401。
- 兼容性：现有 `serve_uds_http_websocket_and_shared_sessions`、`tui_remote_host_websocket_client_and_auto_start_serve` 等集成测试全部照旧通过（Bearer/`?token=`/UDS 未受影响）。

补丁应用验证（`/tmp/apply-check` 的 dipi 克隆，不动 `dipi/`）：01 → 02 → 03 顺序 `git apply --check`/`git apply` 均成功。

## 回滚

`git revert c5ac1e3`（或 `git apply -R 03-auth-cookie.patch`）。纯新增路由与模块；回滚后 Bearer/`?token=`/UDS 行为完全恢复，无数据格式变化。

## 备注 / 已知边界

- 票据仅内存态：serve 重启后浏览器需重新登录（Web 端 401 自动回登录页）。
- `Secure` cookie 依赖 HTTPS（部署在 nginx TLS 8766）；本机 `http://127.0.0.1` 调试可用 `?token=` 或现代浏览器对 localhost 的例外。
- 登录失败 v1 不做限速（已确认 9A），仅记录 TODO。
- 未在日志中输出 token/cookie 值。
