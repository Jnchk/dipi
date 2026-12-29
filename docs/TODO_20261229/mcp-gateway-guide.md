# mcp-gateway 使用、客户端接入与故障记录（统一文档）

日期：2026-12-29
适用对象：nb 主机上运行的 Rust `mcp-gateway`（`~/.me/bin/mcp-gateway` 0.1.0，systemd user `mcp-gateway.service`），
仓库 `/home/jinchk/jinchk/mcp-gateway-rust`（Cargo workspace，核心在 `crates/gateway-core` 与 `crates/mcp-gateway`）。
性质：说明 + 排查 + 历史事件记录；本文档不含新的代码改动。

---

## 0. 摘要

1. gateway 不是普通 MCP server：
   - 只暴露 3 个元工具 `list_servers` / `list_tools` / `call_tool`，上游真实工具不出现在 `tools/list` 里；
   - 文件上传不是 MCP 工具，而是 HTTP 路由 `POST /upload/<server>`，返回 `gwup_...`，`call_tool` 时惰性替换；
   - 工具级权限在网关 `config.json` 的 `allow`/`deny`，不在客户端；
   - 管理面是另一个端口（`127.0.0.1:8933`）+ 另一个 token，不是 MCP 端点；
   - HTTP 传输支持有状态会话（协议 2025-06-18 / 2024-11-05，需要 `Mcp-Session-Id`）和协议 `2026-07-28` 的无状态请求（不需要会话头）；
   - 另有 `--stdio` 模式，但生产配置下不能和运行中的 HTTP 服务同机直接起（管理端口冲突，见 §2.6）。
2. “agent 不认识 gateway”已定位到三类可复现原因（§3）：
   - 连接/认证/头不合规：401、403 Host、406 Accept、400/404 会话；
   - 连上了但模型不会用：只有 3 个元工具，且 `instructions` 多数客户端不传给模型；
   - 旧配置残留（死端口 8931、不存在的 opencode 插件）。
3. 已确认两次具体故障：
   - `self-working-panel` 的 Obsitrace 403：Host 头白名单导致，已修（§5.1）；
   - Trae 的会话状态失效：客户端重启后不重新 `initialize`，网关重启清空内存会话后暴露（§5.2）。

---

## 1. 当前部署事实（2026-12-29 实测）

| 项 | 值 | 证据 |
|---|---|---|
| 进程 | `/home/jinchk/.me/bin/mcp-gateway --config ~/.config/mcp-gateway/config.json` | `/proc/<pid>/cmdline` |
| MCP 端点 | `http://127.0.0.1:8930/mcp`、`http://192.168.101.91:8930/mcp` | `ss -ltnp`、`config.json` |
| 管理端点 | `http://127.0.0.1:8933/api/v1/*` + SSE | 启动日志 `management listening 127.0.0.1:8933` |
| 上传端点 | `POST /upload/<server>?filename=...`（同 MCP 端口、同 MCP token） | `crates/mcp-gateway/src/main.rs` |
| 鉴权 | `Authorization: Bearer <MCP_GATEWAY_TOKEN>`；无 token→401；MCP token 调管理面→401；管理 token→200 | curl 实测 |
| 传输 | Streamable HTTP：`POST /mcp`，要求 `Accept: application/json, text/event-stream` | curl 实测 |
| 协议版本 | `2025-06-18`、`2024-11-05`（有状态会话）；`2026-07-28`（无状态，见 §2.5）| curl 实测 |
| 网关工具 | 仅 `list_servers`、`list_tools`、`call_tool` | `tools/list` 实测 |
| 上游（11） | chalkline, mail, obsitrace, outline, redmine, redmine-sh-issue, redmine-sh-signature, reviewboard, rustwright, tokensave, trae | initialize 的 `instructions` |
| 本机客户端配置 | dipi：`~/.dipi/mcp.json`（`mcpServers.gateway.url`+headers）；pi：`~/.pi/agent/mcp.json` 同内容；opencode：`~/.config/opencode/opencode.json`（`mcp.servers.gateway.type=remote`），日志见 `mcp connected server=gateway tools=3` | 文件 + 日志 |
| 已知文档偏差 | `docs/02_management_api.md`、`config.example.json`、`PROGRESS.md` 写管理端口 8931；生产 `config.json` 用 8933。`deploy/mcp-gateway.service` 与 `AGENTS.md` 描述的 `ProtectHome`/`ReadWritePaths` 也不一致 | grep / 文件对比 |

---

## 2. gateway 的特殊用法

### 2.1 元工具模式（3-tool meta pattern）

普通 MCP server 的 `tools/list` 返回上游全部工具；gateway 永远只返回 3 个工具，上游工具按需发现：

```text
1) list_servers                       → 上游状态/工具数（只读快照，不联网）
2) list_tools(server, q?, full=true)  → 默认紧凑索引；要调用的工具用 full=true 拿 JSON Schema
3) call_tool(server, tool, arguments) → 参数原样透传
```

实测 `list_servers` 输出：

```text
# server | transport | state | tools | latency_ms | last_error
chalkline | http | up | 0 | 207 | -
mail | stdio | unknown | 0 | - | -
obsitrace | stdio | up | 0 | 2 | -
redmine | stdio | up | 10 | 90 | -
rustwright | stdio | unknown | 0 | - | -
```

- `unknown` = 从未使用；`idle` = 用过、空闲已关闭；`down` 才带 `last_error`。
- 结果超过 256 KiB 截断并带标记；上游 `IsError` 加 `[server/tool]` 前缀。
- 上游配置名以 `list_servers` 为准：是 `redmine`、`redmine-sh-issue`、`redmine-sh-signature`，没有 `redmine-sh`。

### 2.2 `instructions` 是给 agent 的使用说明，但多数客户端不传给模型

`initialize` 返回的 `instructions`（实测原文）：

```text
Upstream MCP servers behind one endpoint.
- list_servers: state, tool count, latency and last error of every upstream.
- list_tools(server, q?, full?): compact index; full=true returns the JSON Schema needed to call a tool.
- call_tool(server, tool, arguments): arguments pass through unchanged.
Servers: chalkline, mail, obsitrace, outline, redmine, ...
```

- 事实：dipi 只用 `instructions` 的首行作为 server 摘要（`crates/dipi-mcp/src/naming.rs:35 mcp_server_summary`；`crates/dipi-core/src/agent.rs:920 mcp_section` 只输出 `name: description`），完整说明不进模型上下文；本会话系统提示里只有 3 个工具短描述。
- 后果：模型看到 `call_tool`，但不知道“先 `list_tools` 拿 schema”。需在 skill / `description` / AGENTS.md 里写三步流程；现有 `redmine`、`outline`、`obsitrace`、`reviewboard`、`mcp-upload` skill 已写 gateway 段落。

### 2.3 上传暂存：HTTP 路由 + skill，不是 MCP 工具

```sh
python3 /home/jinchk/jinchk/mcp-gateway-rust/skills/mcp-upload/scripts/mcp_upload.py \
  --server redmine --path ./report.pdf
```

- `POST http://127.0.0.1:8930/upload/<server>?filename=...`，MCP token；不联系上游；文件放网关缓存（`~/.cache/mcp-gateway/uploads`），`upload_ttl` 默认 15 分钟。
- `call_tool` 解析 `{"$gateway_upload":"gwup_..."}` 或裸 `gwup_...` 字符串，按 `upload.mode` 替换：`http_upload`（redmine/redmine-sh）、`inline_text`（obsitrace/outline/reviewboard）、`inline_base64`、`local_path`。
- 只存在于 MCP 的 HTTP 模式；`--stdio` 模式没有该路由（§2.6）。
- 客户端配置只需 `~/.config/mcp-gateway/client.json`（url + token），不需要含上游凭据的 `config.json`。

### 2.4 权限在网关侧

- 客户端按工具名的 allow/deny 对 gateway 无效：所有上游调用都是 `gateway_call_tool`（dipi 侧为 `mcp__gateway__call_tool`）。
- 策略在 `config.json` 的 `servers.<name>.allow/deny`；`deny` 优先，且在连接上游前检查。
- 所有客户端共用一个 MCP token，没有 per-agent 权限；要分权只能拆 token/端口或依赖上游自身只读模式。

### 2.5 会话、协议版本与状态码语义

`Mcp-Session-Id` 是 MCP Streamable HTTP 规范（协议 2025-03-26 起，含 2025-06-18）的一部分，不是本项目自定义：

- 服务端在 `initialize` 响应头返回 `mcp-session-id`；
- 客户端后续所有请求必须带 `Mcp-Session-Id`（`initialize` 除外）；
- 会话未知/终止时返回 `404`，客户端必须重新 `initialize`；客户端可用 `DELETE` 结束会话；
- 官方 SDK 的 streamable-http 客户端自动处理；手写 HTTP 才容易错。

本网关（rmcp 3.16.0 + `LocalSessionManager`）实测行为：

| 请求情况 | HTTP | 响应 | 含义 |
|---|---|---|---|
| 无 `mcp-session-id`（非 initialize，2025-06-18/2024-11-05） | 400 | `Bad Request: Session ID is required` | 客户端没带会话头 |
| 带未知/过期 `mcp-session-id` | 404 | `Not Found: Session not found` | 客户端带旧 id（如网关重启后） |
| 带有效 `mcp-session-id` | 200 | SSE 帧 | 正常 |
| 协议 `2026-07-28` + 无会话头 + 逐请求元数据 | 200 | `application/json` | 无状态路径，不需会话 |
| `Host` 不在白名单 | 403 | `Forbidden: Host header is not allowed` | 与 session 无关，在会话校验前拒绝 |
| `Accept: application/json` 单值 | 406 | `Not Acceptable: Client must accept both application/json and text/event-stream` | 头不完整 |
| 无 `Authorization` / 错 token / 用管理 token | 401 | `unauthorized` | 鉴权失败 |

协议 `2026-07-28` 无状态请求（实测，也是 `self-working-panel` 当前用法）：

```text
POST /mcp
Authorization: Bearer <MCP token>
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: <body 中 params.name 的值，必须一致>
body: {"jsonrpc":"2.0","id":9,"method":"tools/call",
       "params":{"name":"list_servers","arguments":{},
                 "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                          "io.modelcontextprotocol/clientCapabilities":{}}}}
```

- 实测 `Mcp-Name: list_servers` 返回 200 `application/json`；`Mcp-Name` 与 body 不一致返回 400（`Mcp-Name header ... does not match body value ...`）。
- 协议 2025-06-18 / 2024-11-05 走有状态路径（rmcp `legacy_session_mode` 默认 `true`）。客户端用哪套协议决定它是否需要会话头。

会话生命周期关键事实：

- 会话只在进程内存（`LocalSessionManager`，未配置 `session_store`）。**网关进程重启清空全部会话**；本机 2026-12-29 重启过三次：11:37:04、16:25:13、16:31:26。
- 仅改 `servers` 的热加载不重建 MCP 会话（会话属于客户端连接层，与上游 registry 独立）。
- `stdio` 模式下没有 HTTP 会话概念，也没有上传路由（§2.6）。
- 网关目前不记录被拒的 400/403/404 请求，排障依赖客户端报错原文。

### 2.6 管理面：独立端口、独立 token、热加载

- `management.listen = 127.0.0.1:8933`，`management.token` 与 MCP token 不同（实测 MCP token→401，admin token→200）。
- 改 `config.json` 的 `servers` 约 500ms 热生效；改 `listen/path/token/management/超时/上传设置` 只标 `restart_required`，需 `systemctl --user restart mcp-gateway`。
- 配置中 `${VAR}` 来自 `~/.config/mcp-gateway/env`；变量缺失启动失败并报变量名（手跑 `--stdio` 前需 `set -a; . ~/.config/mcp-gateway/env; set +a`）。

### 2.7 stdio 模式：存在，但生产配置下不能与运行中的 HTTP 服务同机直接起

```sh
mcp-gateway --config <config> --stdio
```

- 给只支持 stdio 的 MCP 客户端用；stdout 是 JSON-RPC，日志走 stderr。
- 实测用生产配置直接跑 `--stdio` 失败：

  ```text
  mcp-gateway: listen 127.0.0.1:8933: Address in use (os error 98)
  ```

  原因：`run_stdio`（`crates/mcp-gateway/src/main.rs`）仍绑定 `management.listen`，与生产服务冲突。
- 正确做法：复制一份 config，把 `management.listen` 置 `[]`；此时无 `/upload/<server>`（同机可由运行中的 HTTP 实例暂存 `gwup_...`，共享缓存目录可解析）。

---

## 3. “agent 不认识 gateway”：症状 → 机制 → 检查 → 处理

> 以下机制均在本机 curl 复现过；`$TOK` 取自 `~/.config/mcp-gateway/client.json` 的 `token`。

### 3.1 完全看不到工具（连不上/被拒）

| 子原因 | 机制/证据 | 检查 | 处理 |
|---|---|---|---|
| 客户端只支持 stdio | 早期客户端只支持 `command/args` | 配置 schema 是否只有 command | §2.7 stdio 方案（独立 config、`management.listen: []`） |
| 客户端只支持旧 HTTP+SSE | `GET /mcp`（Accept: text/event-stream）→400；`GET /sse`→404；只实现 Streamable HTTP | 报 404/405/“SSE failed” | `supergateway` 桥接（`~/.config/rustwright-mcp/node_modules/supergateway` 已装）或 stdio |
| 不下发自定义 `Authorization` 头 | 非 loopback 强制 token；本机 8930 也需 token | 客户端是否支持 headers | 换支持 headers 的客户端或 stdio |
| 配置字段/类型不对 | dipi：`mcpServers.<n>.url+headers`；opencode(2.6.3)：`mcp.servers.<n>.type=remote+url+headers`（日志 `mcp connected server=gateway tools=3`）；部分客户端要 `type:"streamableHttp"` | 对照客户端文档校验后重启 | §4 片段 |
| 连错端口 | 8931 实测 `Connection refused`；管理面 8933 不是 MCP | `ss -ltnp \| grep 893` | 一律 `:8930/mcp` |
| 用主机名而非 IP | `Host: nb:8930` → `403 Forbidden: Host header is not allowed`；默认 `allowed_hosts` 只有 `localhost/127.0.0.1/::1` + `listen` 中的 `192.168.101.91:8930` | HTTP 状态码 | 用 `127.0.0.1`/`localhost`/`192.168.101.91:8930`，或把主机名加入 `allowed_hosts`；详见 §5.1 |
| token 错/用管理 token | 401 | 比对 `client.json` 与 `env` | 用 `client.json` 的 token |

### 3.2 能连上但请求被拒

| 现象 | 机制/证据 | 处理 |
|---|---|---|
| `400 Bad Request: Session ID is required` | 客户端没带 `mcp-session-id`（实测）；常见于重连后未重新 `initialize` 或手写 HTTP 不保存会话头 | 重启客户端或改用合规 SDK；或客户端改用 §2.5 的 2026-07-28 无状态请求 |
| `404 Not Found: Session not found` | 带旧 `mcp-session-id`（网关重启后内存会话已清空） | 客户端重新 `initialize`（合规 SDK 自动） |
| `406 Not Acceptable: Client must accept both application/json and text/event-stream` | 实测 `Accept: application/json` 单值被拒 | 客户端发双值 |
| `403 Forbidden: Host header is not allowed` | 与会话无关：Host 不在 `allowed_hosts`；根因与修复见 §5.1 | 核对 URL 与 `allowed_hosts`/`listen` |
| 协议 `2024-11-05` | 不是问题：可协商到 2024-11-05 并正常返回 | — |

### 3.3 连上了、只有 3 个工具，但模型不会用/用错

| 子原因 | 机制/证据 | 处理 |
|---|---|---|
| 模型找 `redmine_*` 类工具，找不到就认为“没接入” | `tools/list` 只有 3 个元工具 | skill / AGENTS.md 写三步流程（已有 5 个 skill 写明） |
| 不知道要 `list_tools(full=true)` 拿 schema | 工具描述只有一句；`instructions` 在 dipi 没进 prompt（§2.2） | 同上；或在 prompt/description 加规则 |
| `server` 名写错 | 报错列出已配置名：`unknown server ... (configured: ...)` | 用 `redmine`、`redmine-sh-issue`、`redmine-sh-signature` |
| 上传文件直接塞 base64/路径 | 上传是 HTTP 路由，不是工具；`local_path` 仅对 `local_path` 上游成立 | 用 `mcp-upload` skill |

### 3.4 客户端权限/白名单不生效

- 现象：客户端按工具名配置的 allow/deny 拦不住或全被拦。
- 机制：工具名统一为 `mcp__gateway__call_tool`，规则区分不到上游工具（dipi 侧见 `crates/dipi-core/src/tools_registry.rs` 对 `mcp__` 前缀的处理）。
- 处理：策略放网关 `servers.<name>.allow/deny`；客户端只对 `mcp__gateway__call_tool` 整体放行。

### 3.5 旧配置残留

实测发现（未修改）：

1. `~/.config/opencode/opencode.json` 的 `mcp.servers.browser` 指向 `http://127.0.0.1:8931/mcp` → 连接拒绝（日志有 `failed to terminate MCP session server=browser ... Not Found`）。
2. `~/.config/opencode/cli.json` 的 plugin `/home/jinchk/.config/opencode.plugins/mcp-gateway-status` 目录不存在；其中 token 与当前 `MCP_GATEWAY_ADMIN_TOKEN` 不一致（不复述值）。
3. `self-working-panel` 备注（见 §5.1）：面板 mcp 状态卡用的 `gateway_url`（`/status`）在新网关不存在，`gateway_token` 已过期（本地 conf 该块已隐藏）；opencode stats 接口 404，与 403 无关。

---

## 4. 各 agent 接入片段（最小可用）

> token 一律占位 `<MCP_GATEWAY_TOKEN>`，本机从 `~/.config/mcp-gateway/client.json` 读。

### 4.1 dipi / pi（`~/.dipi/mcp.json`，`~/.pi/agent/mcp.json` 同内容）

```json
{
  "mcpServers": {
    "gateway": {
      "url": "http://127.0.0.1:8930/mcp",
      "headers": { "Authorization": "Bearer <MCP_GATEWAY_TOKEN>" },
      "timeout": 600,
      "description": "MCP gateway on nb: list_servers → list_tools(server, full=true) → call_tool"
    }
  }
}
```

`description` 会进 mcp 段摘要，建议直接写三步用法。

### 4.2 opencode（`~/.config/opencode/opencode.json`，2.6.3 实测可用）

```json
{
  "mcp": {
    "servers": {
      "gateway": {
        "type": "remote",
        "url": "http://127.0.0.1:8930/mcp",
        "headers": { "Authorization": "Bearer <MCP_GATEWAY_TOKEN>" }
      }
    }
  }
}
```

删掉/停用指向 8931 的 `browser` 项；skill 目录保留 `mcp-upload`。

### 4.3 只支持 stdio 的客户端

```json
{
  "mcpServers": {
    "gateway": {
      "command": ["/bin/sh", "-c",
        "set -a; . /home/jinchk/.config/mcp-gateway/env; set +a; exec /home/jinchk/.me/bin/mcp-gateway --config /home/jinchk/.config/mcp-gateway.stdio.json --stdio"]
    }
  }
}
```

前置：复制 `config.json` 为 `mcp-gateway.stdio.json`，`management.listen` 改 `[]`（否则 8933 冲突，§2.7）；此模式无上传路由。

### 4.4 只支持旧 SSE 的客户端

用 `supergateway` 把 Streamable HTTP 转 SSE，或用 §4.3 stdio。

### 4.5 自写 HTTP 客户端（如 `self-working-panel`）

用协议 `2026-07-28` 无状态请求（§2.5）：带 `Accept` 双值 + `MCP-Protocol-Version` + `Mcp-Method` + `Mcp-Name` + `_meta`，不需要 `initialize` 和 `mcp-session-id`。

### 4.6 其它机器接入

- `http://192.168.101.91:8930/mcp` + MCP token；Host 头必须正好 `192.168.101.91:8930`（默认白名单）。
- SSH 转发到本机其它端口（如 `-L 18930:127.0.0.1:8930`）可用：`127.0.0.1` 在白名单且不限定端口（rmcp Host 匹配规则见 `rmcp-3.16.0/src/transport/streamable_http_server/tower.rs:1103`）。

---

## 5. 故障记录

### 5.1 Obsitrace 403（`self-working-panel`，2026-12-29，已修复）

**现象**

`self-working-panel`（Windows 面板）拉取 obsitrace 任务时报错：

```text
obsitrace: HTTP status client error (403 Forbidden) for url (http://192.168.101.91:8930/mcp)
```

**根因**

1. 2026-12-29 11:36 网关由 Go 版切换为 Rust 版（`mcp-gateway-rust`，基于 rmcp）。
2. rmcp 的 Streamable HTTP 服务默认校验 `Host` 头（防 DNS rebinding），默认只允许 `localhost`、`127.0.0.1`、`::1`；`mcp-gateway` 直接用了 `StreamableHttpServerConfig::default()`。面板访问局域网 IP，`Host: 192.168.101.91:8930` 在 token 校验之前被 403 拒绝。
3. 次生问题：面板 `fetch_tasks` 只发裸 `tools/call`，没有 `Accept` 头也没有 MCP 无状态元数据，即使 Host 通过也会被新网关以 406/400 拒绝。

认证没有问题：面板配置里的 `mcp_token` 与运行中网关 token 一致（业务流量走 `/mcp`，不涉及管理 API）。

**修改**

网关侧（`/home/jinchk/jinchk/mcp-gateway-rust`）：

| 文件 | 修改 |
|---|---|
| `crates/gateway-core/src/config.rs` | 新增可选字段 `allowed_hosts`（支持 `${ENV}` 展开）；新增 `effective_allowed_hosts()`：显式配置时原样使用，否则为 loopback 默认值 + 每个非通配、非 loopback 的 `listen` 地址（如 `192.168.101.91:8930`）。补 2 个单元测试 |
| `crates/mcp-gateway/src/main.rs` | `StreamableHttpServerConfig::default()` 增加 `.with_allowed_hosts(cfg.effective_allowed_hosts())` |
| `README.md`、`config.example.json`、`docs/02_management_api.md` | 补充 `allowed_hosts` 文档/模板，并列入需重启生效字段 |

当前部署配置未显式加 `allowed_hosts`，由默认值自动放行已监听的 `192.168.101.91:8930`。

面板侧（`/home/jinchk/jinchk/self-working-panel`）：

| 文件 | 修改 |
|---|---|
| `src/api.rs` | `fetch_tasks` 改为 MCP `2026-07-28` 无状态请求：加 `Accept: application/json, text/event-stream`、`MCP-Protocol-Version`、`Mcp-Method: tools/call`、`Mcp-Name: call_tool`；`params._meta` 带 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`。抽出 `tasks_request_body()` 并补单测 |

未改 `gateway_url`/`gateway_token`，未接入管理 API。

**验证**

1. 网关：`cargo test --workspace` 全过；musl release 重编译并安装到 `~/.me/bin/mcp-gateway`，重启 `mcp-gateway.service`（active）。
2. 实测 `POST http://192.168.101.91:8930/mcp`：局域网 Host + 正确 token → 200 返回任务 JSON；局域网 Host + 错误 token → 401；`Host: localhost:8930` + 正确 token → 200。
3. 面板：`cargo test api::` 3 项通过；更新后的代码配 `dist/status-panel.conf` 跑 `--check` 输出 `tasks: 17 ongoing` 并列出任务，端到端可用。
4. Windows 交付物重新构建：`status-panel-windows-exe.zip`（仅 exe，升级时保留本机 conf）。

**备注（未改动，仅记录）**

- 面板 mcp 状态卡用的 `gateway_url`（`/status`）在新网关不存在且 `gateway_token` 已过期（本地 conf 该块已隐藏）。
- opencode stats 接口当前返回 404，与本次 403 无关。

### 5.2 Trae 会话状态失效（2026-12-29，客户端侧）

**现象**

Trae 连 gateway 后，连 `list_servers` 这种网关本地工具都统一报错；同一时段其它客户端（dipi）正常。此前另出现过一次 `Forbidden: Host header is not allowed`。用户确认：重启 Trae、不改任何配置即恢复。

**证据链（用户提供 + 本机复现）**

1. curl 从头 `initialize` → 200 并下发 `mcp-session-id`；带 id 调 `list_servers` 正常（redmine=up），说明网关、token、上游都正常。
2. 失败期间网关本地调用也报错 → 问题在 Trae 到网关的 MCP 连接，不在上游。
3. Trae 报的是 `Bad Request: Session ID is required`，对应**完全没带** `mcp-session-id` 头（本机实测无头请求即此响应）；不是带旧 id（那会是 `404 Session not found`，本机实测）。
4. 网关会话只在内存，进程重启清空全部会话；本机当天 11:37:04、16:25:13、16:31:26 三次重启，时间线与故障吻合。仅改 `servers` 的热加载不影响会话。
5. 结论（事实 + 推断）：Trae 在网关重启/连接重建后没有重新 `initialize`，或重连时丢了会话状态；合规 SDK 客户端（dipi/opencode）会自动重新握手。网关响应符合 MCP Streamable HTTP 规范，不是 token/上游/配置问题。
6. `Forbidden: Host header is not allowed` 与本条独立：实测 `Host: nb:8930` 即 403；入口 URL 固定时它不会时有时无，除非网关重启前后 `listen`/`allowed_hosts` 配置不同或中间反代改写了 Host。可能是网关重启过渡窗口或入口变更，属假设，未有抓包证据。

**未验证/缺口**

- 没有 Trae 的线上抓包，状态码信息来自用户转述。
- 网关不记录被拒请求（400/403/404），无法从服务端日志直接回放。

**可选处理方向**（见 §7 方案表）：A 重启受影响的客户端；B 网关持久化会话；C 客户端改用 2026-07-28 无状态请求或网关 `legacy_session_mode=false`。

---

## 6. 验证清单（不泄露 token）

```sh
TOK=$(python3 -c "import json;print(json.load(open('$HOME/.config/mcp-gateway/client.json'))['token'])")

# 1) 无 token 应 401；有 token 应 200 并返回 mcp-session-id
curl -sS -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:8930/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}'

curl -sS -D- -o /dev/null -X POST http://127.0.0.1:8930/mcp \
  -H "Authorization: Bearer $TOK" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}' | grep -i 'mcp-session-id'

# 2) 状态码自查：Accept 单值=406，Host: nb=403，8931=拒绝连接，8933+MCP token=401
# 3) 协议 2026-07-28 无状态请求应 200 且 Content-Type: application/json（见 §2.5）
# 4) 会话失效对照：无 session 头=400 "Session ID is required"；假 session=404 "Session not found"
```

---

## 7. 建议（本次未改动仓库与配置，仅列决策项）

### 7.1 Trae 等客户端的会话失效（§5.2）

| 方案 | 做法 | 代价/风险 | 适用 |
|---|---|---|---|
| A. 维持现状 + 流程约定 | 网关重启后重启依赖它的客户端（尤其 Trae）；改 `servers` 用热加载不重启 | 零代码；仍是兜底 | 立即采用 |
| B. 跨重启保留会话 | 给 rmcp `StreamableHttpServerConfig.session_store` 接持久化 `SessionStore`（rmcp 3.16 有接口，当前未配置） | 需代码改动 + 选存储（文件/sqlite）；属于掩盖客户端缺陷 | 网关频繁重启且客户端不配合时 |
| C. 无状态路径 | 现有已支持协议 `2026-07-28` 无状态请求（实测通过，`self-working-panel` 已在用）；若让 2025-06-18/2024-11-05 客户端也无状态，需改代码设 rmcp `legacy_session_mode=false`（**未实现、未验证**） | 客户端改协议版本是客户端侧改动；网关侧开关会失去有状态 SSE 可恢复流/主动通知，dipi/opencode/Trae 兼容性未知 | 客户端能自控协议版本时优先前者 |

推荐：先 A；B/C 交后续独立评估。另建议给网关加 warn 日志记录被拒请求状态码（400/403/404，不记 token）。

### 7.2 其它

1. 给接 gateway 的客户端补“三步用法”提示：dipi 的 `mcp.json` `description` 可直接写成 `list_servers → list_tools(full=true) → call_tool`；其它客户端放 skill。
2. 清理旧配置：opencode 的 `browser@8931`、`cli.json` 不存在的 `mcp-gateway-status` 插件与不匹配 token。
3. 需要 stdio 接入时新增 `~/.config/mcp-gateway.stdio.json`（`management.listen: []`）。
4. 文档/部署对齐：管理端口（文档 8931 vs 生产 8933）、`ProtectHome`/`ReadWritePaths` 描述与实际 unit 不一致，建议下次提交修正。
5. 不要为“像普通工具”展开全部上游工具：会让每个请求都付上游 catalog 的 token，违背 gateway 的设计目标（`docs/00_basic_design.md` §3）。

---

## 8. 未确认 / 待补充

- Trae 之外“另一个发生过会话问题的 agent”名称与具体报错未提供。
- 本机只有 dipi/opencode 的 MCP 配置（`~/.claude.json`、`~/.codex/config.toml` 不存在）；除 dipi/opencode/self-working-panel/Trae 外，其它第三方客户端对 `Accept` 双值、`mcp-session-id`、SSE 帧的兼容性未逐个实测。
- Trae 的 Host 403 是否发生在网关重启/config 变动窗口，无服务端日志或抓包证据（网关不记录被拒请求）。
- 方案 B（`SessionStore`）与方案 C 的网关侧开关（`legacy_session_mode=false`）仅在 rmcp 3.16.0 源码确认接口存在，未实现未验证；C 的协议 2026-07-28 无状态请求已实测可用（§2.5）。
- opencode 日志只更新到 2026-12-21，当前配置是否仍生效未做端到端验证（历史日志有 `mcp connected server=gateway tools=3`）。
