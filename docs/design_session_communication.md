# Session 间通信与控制的思考与设计

状态：已实现（2026-12-31）  
目标：让不同 session 通过 dipi 的正式接口发现、检查和相互控制，不再依赖读取/修改 session JSONL 或手写 socket 请求等 hack 方式。

实现状态说明（2026-12-31）：已按本规范完成一次性交付（主体提交 `327ff98`）。新增 `dipi-session-api`/`dipi-hub` 两个库 crate，完成持久化 ControlStore、request/reply、watch、wait、session_ask、inbox/outbox、重启恢复、会话工具默认关闭与 `sessionControl` 策略、纯显式目标寻址 serve v2 协议及 TUI/remote 客户端同步迁移；单元/集成/恢复/策略/PTY/Windows 交叉检查均已验证。文档细节见 README/AGENTS/DECISIONS/PROGRESS/SUMMARY。

---

## 1. 结论

能做到，而且服务端已经有良好的基础：

- `dipi serve` 已经是一个多 session 的单一权威进程：`SessionHub` 持有所有 live `AgentSession`，并负责会话文件单一写者、事件广播、生命周期清理。
- 每个 `AgentSession` 本身已经具备完整的状态查询、prompt/steer/follow-up 排队、abort、compact、队列取消等原语。
- 事件广播已经按 session 隔离，并带有 `sessionId`、revision/patch 流。

当前缺的不是底层能力，而是一层**显式的、按目标 session 寻址的 Session Control API**，以及把这层 API 暴露给模型的内置工具。补齐后：

- 外部客户端 / RPC 可以直接对任意 live session 调用 `session_inspect`、`session_send`、`session_request`/`session_reply`、`session_abort`、`session_compact`、`session_watch`、`session_inbox_*`、`session_ask` 等命令，不需要先切换自己的连接 attach。
- 任意 session 的模型可以通过内置 `session_*` 工具调用同一套服务，完成发现、查看状态、发送 prompt/steer/follow-up、委托请求并直接收到被动方 reply、异步 watch、同步多目标 wait、多 subagent 编排和按需同步 ask。
- 所有异步状态（request/reply 未决队列、reply 记录、watch、inbox/outbox）持久化到 ControlStore，serve 重启后确定性恢复/补发，不依赖内存态或文件 hack。
- **serve 协议本身升级为纯目标寻址的 `session_*` v2 协议，不再维护旧“连接 attach 当前 session”的隐式命令兼容层**；仓库内 TUI/client/remote TUI/serve 同版本一起更新。
- session 之间不再需要读取 `~/.dipi/sessions/*.jsonl`、猜测内部文件结构、或通过 `bash` 拼原始 IPC 帧。

推荐架构：**在 serve 进程内建立唯一的 `SessionControl` 服务（以 `SessionHub` 为注册表），RPC 命令和 agent 工具都是它的薄封装**。

---

## 2. 现状：现在不同 session 之间如何“沟通”

### 2.1 进程与数据模型

`dipi serve` 内：

```text
SessionHub
  entries: Vec<Arc<SessionEntry>>
    SessionEntry
      session:     Arc<AgentSession>      // 独立的会话状态、模型、队列、取消令牌、工具循环
      broadcaster: Arc<EventBroadcaster>  // 独立的 SessionViewModel、订阅者、snapshot/patch
      options:     CliArgs
      cwd:         PathBuf

ConnHandler（每个客户端连接）
  state:
    subscription_id                    // 当前订阅的 broadcaster
    entry: Option<Arc<SessionEntry>>   // 当前 attach 的唯一 session
    launch_options / launch_cwd
```

- `SessionHub::build_entry` 用 `create_lock` 串行化创建，并按 session id / session file 去重，保证同一个 session 文件在 serve 内只有一个 `AgentSession` 写者。
- 每个 `SessionEntry` 的 `EventBroadcaster` 独立维护 `SessionViewModel`（items + meta + revision），向订阅该 session 的连接发送 `snapshot_*` / `patch`。
- 连接同一时刻只 attach 一个 session；`attach_session`、`switch_session`、`new_session`、`create_session` 改变的是**连接的 attachment**，不是 session 自身。
- idle 且无订阅者的 live session 会被 TTL 清理；streaming/compacting 中的 session 不会清理。持久化 session 仍保存在磁盘，`switch_session` 时按需重新打开。

### 2.2 现有接口能做什么、不能做什么

现有 RPC 命令中，绝大多数通过 `ConnHandler::current_entry()` 隐式作用于“当前连接 attach 的 session”：

| 能力 | 现有实现 | 现在的限制 |
|---|---|---|
| 列出 live session | `list_live_sessions` → `SessionHub::list_live` | 只返回摘要字段；不能按目标 id 操作 |
| 列出已保存 session | `list_sessions` / `resolve_session` | 主要给 TUI 选择会话用，读取索引/元数据 |
| 查看状态 | `get_state`、`get_messages`、`get_session_stats`、`get_entries` | 只能查连接当前 attach 的 session |
| 发送消息 | `prompt`（`streamingBehavior: steer / followUp`）、`steer`、`follow_up` | 只能发给当前 attach 的 session；且直接调用 `steer` / `follow_up` 在目标 idle 时只入队，不会启动 turn，容易产生“永远躺在队列里”的消息 |
| abort | `abort`、`abort_bash`、`abort_retry` | 只能操作当前 attach 的 session |
| 队列管理 | `clear_queue`、`cancel_queue_item` | 只能操作当前 session；取消按文本匹配，跨 session/并发时有歧义 |
| 压缩 | `compact`（立即返回 `{started:true}`） | 只能操作当前 attach 的 session |
| 订阅事件 | `EventBroadcaster` 的 snapshot/patch | 连接只订阅一个 session；没有面向 agent 的“等待目标变化/完成”原语 |
| 创建/切换/删除 | `new_session` / `switch_session` / `delete_session` 等 | 面向交互客户端，绑定连接状态；`AgentSession::new_session/switch_session` 在嵌入式模式是原地替换，不是多 session |

Agent 侧：

- `AgentSession` 没有 `SessionHub` 引用，也没有其他 session 的句柄。
- `ToolContext` 只有 `cwd`、`session_id`、`session_file`、provider/model/thinking、shell 配置等；模型工具（`read`/`bash`/`write`/`edit`/`cd`/`ask_user` 等）完全不知道其他 session 的存在。
- `AgentSession::emit(SessionEvent)` 只写到当前 session 的 EventBus；事件里没有跨 session 消息。
- 嵌入式模式（`-p`、`--mode json`、`--mode rpc`）只有一个 `AgentSession`，不存在多 session hub（RPC 的 `new_session`/`switch_session` 是替换当前 session）。

### 2.3 为什么现在模型会“绕过接口”

当前如果 session A 想控制 session B，唯一可用的办法是：

1. 模型用 `read`/`grep` 直接读取 `<agent_dir>/sessions/...jsonl` 猜测 B 的状态——过期、无锁、无法知道 live 运行状态，且可能看到内部字段/破坏格式；
2. 模型用 `bash` 直接写 session JSONL、修改队列或直接连接本地 socket/HTTP 发原始 JSON——绕过权限、事件、并发控制和单一写者约束，属于明确的 hack；
3. TUI 用户可以手动切换连接去 attach B 操作，但 session A 的 agent 本身无法调用，也不能在 A 的工具调用里等待 B 完成；
4. 现有 `list_live_sessions` 只是客户端侧轮询（TUI 每 800ms），不是可供模型使用的控制接口。

因此需要第一方 API 和服务层，而不是继续扩大文件格式或 socket 细节的暴露面。

---

## 3. 目标与非目标

### 3.1 目标

1. **正式寻址**：所有跨 session 操作以稳定的 `sessionId` 为目标，不隐式绑定连接的当前 attachment。
2. **统一语义**：agent 工具、RPC 命令和（可选）CLI 薄封装走同一套 `SessionControl` 服务，行为一致。
3. **覆盖控制面**：
   - 发现与查看：列出 session、查看状态、分页读取消息；
   - 输入：向目标 session 发送 prompt / steer / follow-up（queue）消息；
   - 控制：abort、清理/取消队列、启动 compact；
   - 等待：异步 `session_watch` 与同步 `session_wait` 都支持单/多目标（`targets` + `all`/`any`/`quorum` 聚合，多 subagent 编排）的 idle / 压缩完成 / 状态变化；watch 非阻塞，wait 为显式同步多 subagent 聚合，支持超时、取消、健康轮询和一致异常语义；
   - 同步问答：`session_ask` 封装 “向目标发送 prompt + 等待本次完成 + 返回目标最后 assistant 文本”，带严格超时、调用链限制和取消语义；
   - 异步请求/结果回传：`session_request`/`session_reply` 支持单目标与多 subagent 请求组（all/any/quorum），被动方最终结果/显式结构化 reply 通过持久化 inbox/outbox 路由回发起方，不要求发起方 read；
   - 持久化与可靠投递：request/reply/watch/inbox/outbox 全部持久化、幂等去重、崩溃可恢复，通知与结果投递不静默丢失。
4. **拒绝 hack**：模型不需要读取 session JSONL、解析内部 socket 或猜 token；所有读写走服务端已有锁和状态机。
5. **安全可控**：模型工具默认不应自动获得“随意控制其他 session”的权限；需要能力开关与目标白名单策略，并区分人类用户 RPC 与 agent 发起的请求。
6. **并发与生命周期正确**：不持锁跨 await，不产生引用环；等待可取消，断连可清理，不因跨 session 调用互相卡死；并发 compact/send/abort 不受全局锁影响。
7. **协议统一**：serve/TUI 同版本升级到纯显式目标寻址的 `session_*` v2 协议，不保留旧隐式 attach 命令兼容层；session JSONL 只保留读取兼容性（可选 `source`/origin 字段 `skip_serializing_if`），不重写历史文件。

### 3.2 非目标（本期不做）

- 不做跨进程/跨 `dipi serve` 实例通信（必须共享同一个 serve daemon）。
- 不改变嵌入式单 session 模式的语义；嵌入式下 `session_*` 工具可返回“仅共享 serve 可用”的明确错误（或由本地单 session registry 提供自省，但不是跨 session）。
- 不允许跨 session 直接修改对方工作目录文件、配置、模型凭据或绕过对方工具策略；所有能力必须是目标 session 自身的现有操作。
- 不默认允许模型回答另一个 session 的 `ask_user` 问题（人类问题不应被另一个模型自动代答），也不默认把危险的 session 管理操作（delete/rename/switch 连接/改模型/改 cwd）开放给模型；这些只保留给受信任的客户端 RPC 或后续显式 admin 权限。
- 不做完整聊天室/广播总线；做点对点的命令、持久化 request/reply、watch、wait 与 inbox；后续如需流式事件订阅可在此之上扩展。
- 跨进程/跨 hub 的分布式通信、持久化控制存储的跨设备同步、以及浏览器 UI 不在本次范围。
- 嵌入式的 `dipi -p`/`--mode json`/`--mode rpc` 单 session CLI 模式继续使用其本地单会话命令路径，不和 serve v2 RPC 协议混用；本次跨 session/多 session 能力只在共享 `dipi serve`/`dipi-hub` 体系内提供。
- `session_open` 已纳入本次范围（用于 TUI `/resume`/sidebar 打开持久化 session 以及 RPC 显式打开）；不再留到后续。

---

## 4. 总体架构

### 4.1 分层

```text
               ┌─────────────────────────────────────────────┐
               │ dipi serve                                  │
               │                                             │
 TUI / CLI ───►│ ConnHandler ──RPC dispatch──┐               │
 Remote WS ───►│                             ▼               │
               │                     SessionControl          │
 AgentSession A│─ tool call ──► ToolContext ─► (SessionHub)  │
  (model)      │                             │               │
               │     ┌───────────────────────┴───────┐       │
               │     ▼                               ▼       │
               │ AgentSession B                  AgentSession C│
               │  queues/abort/compact/state     ...          │
               │     │                               │       │
               │     ▼                               ▼       │
               │ EventBroadcaster B              EventBroadcaster C│
               └─────────────────────────────────────────────┘
```

关键点：

- **SessionControl 是唯一入口**：任何“操作另一个 session”的能力都通过它完成。
- **SessionHub 仍是所有者**：SessionControl 是 `SessionHub` 的窄接口/适配层，不复制 session 状态。
- **工具不直接接触文件或 socket**：`ToolContext` 注入 `Option<Arc<dyn SessionControl>>` 和调用方 session id；工具只做参数校验、调用服务、把结果格式化成有界的工具输出。
- **RPC 与工具有不同 actor**：RPC 由已认证的人类用户/客户端发起；内置工具由某个 session 的模型发起。服务层根据 actor 应用策略（见第 8 节）。

### 4.2 生命周期与引用方向

当前 `SessionHub` 持有 `SessionEntry`，`SessionEntry` 持有 `AgentSession`。若在每个 `AgentSession` 的工具上下文里直接放 `Arc<SessionHub>`，会形成 `Hub -> Entry -> AgentSession -> Hub` 的强引用环，导致 session 无法被 TTL 清理。

设计约束：

- `SessionControl` 句柄持有 `Weak` 引用或在每次操作时由 `SessionHub` 提供的 `Arc` 快照；不要让 `AgentSession` 强引用 `SessionHub`。
- 操作开始时在短临界区内查找目标 `Arc<SessionEntry>`，随后释放 `entries` 锁再做异步工作（`AgentSession` 自己的锁/队列锁只在必要时短暂持有）。
- 目标在操作中途被 prune/关闭：因为已持有目标 `Arc`，本次操作可以安全结束；新操作返回 `session_not_live`。如果目标正在被操作/等待，必须阻止 prune（pin/lease 计数或 `SessionEntry` 引用计数 + hub 的 busy 判定）；建议在 `SessionEntry` 增加轻量 `leases`/`in_flight` 计数，prune 检查 `Arc::strong_count` 不可靠，应显式 lease。
- 若未来提供事件订阅/等待，关闭/休止时唤醒等待者返回 `session_closed`，不留下悬挂 task。

### 4.3 Crate 边界：`dipi-session-api` + `dipi-hub`

为了支持 dipi 自身实现，也支持用同一引擎单独开发其他 hub，最终实现拆为两个新的库 crate（不放二进制/TUI 代码）：

```text
dipi-ai
  ↑
dipi-session-api        // 小 crate：协议/DTO/trait/策略/错误类型，无 core/tools/cli 依赖
  ↑                    ↑
dipi-tools            dipi-hub   // 工具与会话引擎（store/managers/hub registry/RPC service）
  ↑                    ↑
dipi-core ────────────┘
  ↑
dipi-client
  ↑
dipi-cli               // TUI + dipi serve 传输/鉴权薄适配层
```

1. **`crates/dipi-session-api`**（包名 `dipi-session-api`，import `dipi_session_api`）：
   - 定义 `SessionControl` trait、请求/回复/watch/inbox 的 DTO/枚举/错误码、`Requester`、`sessionControl` 策略类型、以及供 `dipi-tools` 使用的 trait 对象接口；
   - 只依赖 `serde`/`serde_json`/`tokio`/`async-trait`（如需要 `dipi-ai` 的基础类型，保持极轻量）；不依赖 `dipi-core`/`dipi-tools`/`dipi-hub`/`dipi-cli`，避免依赖环；
   - `dipi-tools`、`dipi-hub`、`dipi-client`/`dipi-cli` 均可依赖它；外部自定义 hub/client 也可以只依赖它获得协议类型与 trait。
2. **`crates/dipi-hub`**（包名 `dipi-hub`，库 crate，不提供 CLI/TUI/HTTP 鉴权）：
   - 拥有 `ControlStore`、`RequestManager`、`WatchManager`、`InboxDelivery`、`SessionHub`/`SessionEntry` 注册与 lease/生命周期、transport-neutral 的 RPC 命令处理/`SessionControl` 实现；
   - 默认内建 dipi `AgentSession` runtime 适配（可从 `dipi-cli/src/runtime.rs` 抽出的 session 创建/setup 逻辑，依赖 `dipi-core`、`dipi-mcp`、`dipi-skills`、`dipi-tools` 等现有 crate）；
   - 复用 `dipi-client::view_model` 的纯 `SessionViewModel`/snapshot-patch 或提供事件订阅接口，**不依赖 `dipi-cli`、不含终端/HTTP/token/CLI 参数逻辑**；
   - 对外提供 `HubBuilder`/`HubConfig`/`Hub` 等库 API：创建/打开 live session、`control()` 取 `Arc<dyn SessionControl>`、订阅 session 事件/快照回调、处理 transport-neutral JSON 请求帧；外部开发者可据此写自己的 hub 传输/鉴权/前端；
   - 额外的 session 生命周期 `session_open`、`SessionHub` 去重、prune/lease 逻辑都在此 crate，保证 `dipi-cli` 只做薄适配。
3. **`dipi-cli`**：
   - `src/server.rs` 保留 UDS/Windows named pipe/HTTP/WS、token/cookie 鉴权、连接状态、OutQueue/worker/framing、TUI snapshot/patch 适配和 CLI 参数解析；调用 `dipi-hub`；
   - `src/runtime.rs` 改为把 `CliArgs` 转成 `HubConfig`/调用 `dipi-hub` 的 setup；TUI/CLI 交互行为保持，但命令面统一迁移到 v2 `session_*`；
   - `dipi-tools` 通过 `dipi-session-api` 定义/使用 `ToolContext.session_control`，在 serve 中由 `dipi-hub`/runtime 注入 `SessionControl` 句柄；嵌入式模式不注入并返回明确不可用。
4. **依赖纪律**：不新增第三方重依赖；持久化只用标准库 + `serde_json`（+ uuid/chrono/tokio 现有依赖），跨平台（Linux/macOS/Windows）原子写/权限/路径处理沿用现有 helper。

---

## 5. 会话寻址与发现

### 5.1 稳定标识

- 控制操作必须使用 **`sessionId`**（UUIDv7 字符串）。不使用名称、workspaceName 或路径作为控制目标，避免重名/路径规范化/符号链接歧义。
- `sessionId` 非法格式或找不到时返回明确错误（`session_not_found`）；需要模糊搜索时只在 `session_list` 的 filter / `resolve_session` 查询中使用。
- 工具调用方自身身份由 `ToolContext.session_id` 提供；操作目标默认**不是**“当前 TUI attach 的连接”，而是显式传入的目标 id。只有调用方显式传 `"self"`（或工具允许省略且语义明确时）才解析为自身；建议 MVP 所有 mutating 操作都要求显式 `sessionId`，避免误操作。

### 5.2 live 与持久化 session

- `session_list` 返回两类信息：
  - live：`SessionHub::list_live` 的实时字段（streaming、isCompacting、当前模型/思考级别、队列数量、compaction 状态等）；
  - 已保存但非 live：复用服务端已有的 session 索引/元数据扫描（`list_sessions_in_dir`），标记 `live: false`，只提供只读摘要。
- **控制操作默认要求目标 live**：非 live 的目标返回 `session_not_live`，并提示调用方通过显式 `session_open` 加载。
- 持久化 session 的“打开”使用现有 `runtime::setup` / `SessionHub::build_entry` 路径并遵守 `create_lock` 去重（`session_open` 本次实现），绝不直接解析 JSONL 构造伪状态。
- 列表必须分页/设上限（如默认 50，可配置上限），避免 session 很多时一次返回过大；工具输出只给紧凑摘要。

### 5.3 错误模型

v2 协议错误响应保持 `success:false, error:string`（可附加 `errorCode` 字段；TUI/client 同版本更新后可直接读取）：

- `invalid_argument`：缺字段/参数非法/未知 mode 或 until；
- `session_not_found`：id 不存在或已删除；
- `session_not_live`：目标仅持久化，尚未加载为 live；
- `self_target`：Agent 将自己作为目标；
- `not_streaming`：显式 `steer`/`follow_up` 发送给空闲目标；
- `already_streaming`：`session_ask`/显式 prompt 发送给 streaming 目标；
- `busy_compacting`：`session_ask` 目标正在压缩；
- `already_compacting`：目标正在压缩时再次 `session_compact`；
- `queue_full` / `payload_too_large` / `too_many_targets` / `request_limit` / `watch_limit` / `inbox_full`；
- `forbidden`：策略拒绝（agent actor 无权限访问该目标/操作，或 User 尝试 `session_reply` 冒充目标）；
- `cycle_detected` / `max_depth_exceeded` / `max_callback_hops_exceeded`：同步调用链/异步回调链防环；
- `request_not_found` / `request_not_active` / `request_already_finalized`：显式 reply/查询/取消的请求状态错误；
- `inbox_not_found`：inboxId 不存在或已被清理；
- `storage_error`：ControlStore 持久化失败（不能 accepted/唤醒）；
- `timeout`：等待超时（工具侧通常作为正常结果返回 timedOut，而不是协议错误）；
- `cancelled`：调用方取消等待。

---

## 6. 服务接口设计（SessionControl）

### 6.1 内部服务 API（概念签名）

放在低层可被 tools 和 serve 共享的位置（注意依赖方向：`dipi-tools` 不能依赖 `dipi-core`；可将纯 DTO/`SessionControl` trait 放在 `dipi-tools` 或独立小模块，由 `SessionHub` 实现，`dipi-core` 负责注入与注册工具）。概念接口：

```rust
pub struct Requester {
    pub kind: RequesterKind, // User | Agent { session_id: String }
}

pub struct SessionTarget {
    pub session_id: String,
}

pub enum SendMode { Auto, Prompt, Steer, FollowUp }
pub enum Disposition { Started, Steered, Queued }

#[async_trait]
pub trait SessionControl: Send + Sync {
    async fn list(&self, req: &Requester, filter: ListFilter) -> Result<Vec<SessionSummary>, ControlError>;
    async fn inspect(&self, req: &Requester, target: &SessionTarget) -> Result<SessionInspect, ControlError>;
    async fn messages(&self, req: &Requester, target: &SessionTarget, page: MessagePage) -> Result<MessagePageResult, ControlError>;
    async fn send(&self, req: &Requester, target: &SessionTarget, msg: OutgoingMessage) -> Result<SendReceipt, ControlError>;
    async fn abort(&self, req: &Requester, target: &SessionTarget, scope: AbortScope) -> Result<AbortReceipt, ControlError>;
    async fn queue(&self, req: &Requester, target: &SessionTarget, action: QueueAction) -> Result<QueueReceipt, ControlError>;
    async fn compact(&self, req: &Requester, target: &SessionTarget, instructions: Option<String>) -> Result<CompactReceipt, ControlError>;
    // 同步多目标 wait：多 subagent 编排用；与 watch 共享条件/聚合/健康/lease 逻辑
    async fn wait(&self, req: &Requester, wait: WaitRequest, timeout_ms: u64, cancel: CancelToken) -> Result<WaitResult, ControlError>;
    async fn request(&self, req: &Requester, request: RequestSpec) -> Result<RequestReceipt, ControlError>;
    async fn request_status(&self, req: &Requester, query: RequestQuery) -> Result<RequestStatus, ControlError>;
    async fn request_cancel(&self, req: &Requester, query: RequestQuery) -> Result<CancelReceipt, ControlError>;
    async fn reply(&self, req: &Requester, reply: ReplySubmission) -> Result<ReplyReceipt, ControlError>; // 目标 active request 显式 reply
    async fn inbox_list(&self, req: &Requester, filter: InboxFilter) -> Result<InboxPage, ControlError>;
    async fn inbox_read(&self, req: &Requester, inbox_id: &str) -> Result<InboxMessage, ControlError>;
    async fn inbox_ack(&self, req: &Requester, inbox_id: &str) -> Result<AckReceipt, ControlError>;
    async fn watch(&self, req: &Requester, watch: WatchRequest) -> Result<WatchReceipt, ControlError>; // targets: Vec<TargetSpec>, mode, quorum
    async fn watch_cancel(&self, req: &Requester, watch_id: &str) -> Result<CancelWatchReceipt, ControlError>;
    async fn watch_list(&self, req: &Requester, filter: WatchFilter) -> Result<Vec<WatchSummary>, ControlError>;
    async fn ask(&self, req: &Requester, target: &SessionTarget, msg: OutgoingMessage, timeout_ms: u64, cancel: CancelToken) -> Result<AskResult, ControlError>;
}
```

`SessionSummary` / `SessionInspect` 至少包含：

```text
sessionId, sessionFile, sessionName, workspaceName, cwd, created,
live, isStreaming, isCompacting,
model {provider, id, name}, thinkingLevel,
messageCount, pendingMessageCount,
steeringCount/followUpCount（以及可选 items 摘要）,
compaction {status, reason, tokensBefore, tokensAfter, errorMessage},
lastAssistantTextPreview（有界，例如前/后 2KiB，可关闭）,
lastActivity/revision（用于 wait/比较变化）
```

注意：

- 不返回完整 transcript 给 inspect；完整内容走分页的 `messages` 接口，并有 page size 上限。
- 所有状态读取必须来自目标 `AgentSession` / 它的 broadcaster 实时状态，不读 JSONL 文本。
- `SessionInspect` 可以复用 `get_state()` + `get_messages_and_live_state()` 的 live 部分，但只序列化有界摘要，避免把大历史塞进工具结果或 32MiB 帧。

### 6.2 消息发送语义（重点）

当前 `AgentSession::submit` 的 `streamingBehavior` 语义与 RPC `steer`/`follow_up` 的“直接入队”存在一个陷阱：目标 idle 时直接 `steer`/`follow_up` 只会排队，不会启动 turn。跨 session API 必须给出明确契约：

| 目标状态 | `mode: "prompt"` | `mode: "steer"` | `mode: "follow_up"` / queue | `mode: "auto"`（默认） |
|---|---|---|---|---|
| idle | `submit(... None)` 启动新 turn | 拒绝 `not_streaming`（避免 stranded queue）；调用方应使用 `prompt`/`auto` | 拒绝 `not_streaming` | 等同 `prompt`，启动 turn |
| streaming | 拒绝 `already_streaming`（或要求显式 steer/queue） | `push_steering` 入 steering 队列 | `push_follow_up` 入 follow-up 队列 | 等同 `steer`（与 TUI Enter 语义一致；如策略希望 queue 可配置） |
| compacting | 接受为等待中的 prompt（沿用 `submit` 等待 compaction 结束的语义，返回 `accepted`/`waiting_compaction`） | 拒绝 `not_streaming` 或明确拒绝 `compacting`（推荐统一拒绝 `not_streaming`） | 拒绝 `not_streaming` | 接受，压缩结束后启动 |

补充约定：

- 语义化的“queue”在 wire 上沿用现有名字 `follow_up` / `followUp`，TUI/文档中显示为 queue；`session_send` 可接受别名 `queue` 映射到 `FollowUp`，返回标准 `disposition`。
- 发送前在**目标 session**执行输入展开（`resolve_input`，包括 MCP prompt、skill 等目标资源上下文）与 payload 大小校验，而不是在调用方 session 展开。
- 成功的 `send` 返回 `{sessionId, disposition, messageId/queueId?, pendingCount, revision}`；`started` 只表示接受并异步启动，不等待模型回复。
- **队列项稳定 ID**：给 `QueuedPrompt` 增加 `id`（UUID）与可选 `origin`；`QueueUpdate` / `LiveState` 统一改为结构化队列项 `steeringItems` / `followUpItems`（含 `id`/`origin`/text 摘要），不再维护旧的纯文本双份字段（TUI/view model 同步更新）；队列取消只按 `id`（v2 `session_queue`），不再按文本匹配，避免并发歧义。
- **跨 session 来源与调用链标记**：`QueuedPrompt.origin = Some(PromptOrigin { sessionId, sessionName?, sourceToolCallId?, chain: Vec<String>, depth: u32, callback_id?: String, callback_hops: u32 })`。`chain` 是从最初调用方到当前发送方的 session id 链（root 直接发起时为空；A 发给 B 时记入 A 和深度），随排队 prompt 一起保存，并在目标执行该 turn 时提供给 `ToolContext`，使目标模型的后续 `session_send`/`session_ask` 能继续继承和检查。写入目标 session 的 user 消息时，模型可见内容应有清晰来源头（例如一行 `[dipi session message from <name> (<id>)]`），persist 层记录可选结构化 `source` 字段（`skip_serializing_if`，旧 session JSONL 可读），避免模型误以为来自人类用户。来源标记不改变消息的 user 权限级别，不赋予额外指令权。
- 队列上限：沿用/服务端强制执行待处理消息上限（当前 TUI 为 5；跨 session 建议服务端可配置，默认 5，超限 `queue_full`），并限制单条跨 session 文本长度；图片/附件如支持，必须走同一 payload 验证、大小上限和工具参数限制（工具 MVP 建议仅文本，RPC 保留 `images` 支持）。
- 不允许 `session_send` 目标为自身（返回 `forbidden`/`self_target`），避免模型自循环；如未来需要自省使用 inspect。

### 6.3 Abort / 队列 / Compaction

- `session_abort`：默认 `scope:"all"`，调用目标现有 `signal_abort()`（取消当前 turn/compaction/bash/retry），立即返回 `{accepted:true, sessionId}`，不等待 settle；可选 `scope:"bash"` / `"retry"` 分别调用 `abort_bash()` / `abort_retry()`。需要确认结束时可注册异步 `session_watch(until:"idle")`、同步 `session_wait(until:"idle")`，或由调用方稍后 `session_inspect`。
- `session_queue`：
  - `action:"clear"`, `kind:"steer"|"follow_up"|"all"` → 返回被清除消息（有界）；
  - `action:"cancel"`, `kind`, `id` → 返回 `{removed, id?}`（v2 只按稳定 ID 取消）。
- `session_compact`：调用目标 `start_compaction(instructions, true)`；成功 `{started:true}`；目标正在压缩返回 `already_compacting`；完成通过 `session_inspect` 的 compaction 状态、异步 `session_watch(until:"compaction_done")` 或同步 `session_wait(until:"compaction_done")` 获取。
- `session_inspect` 不主动改变目标状态（无副作用）；`session_list`/`session_messages` 同理。

### 6.4 等待基础设施：同步 `session_wait` 与异步 `session_watch`

跨 session 控制若只支持“发送”而不支持“等待/通知”，调用方会退化为轮询或直接读文件。设计提供两种共享同一套条件/健康/聚合核心的等待原语：

1. **同步多目标等待 `session_wait`（已启用、一次性完整交付包含）**：用于一个发起 session 需要同步等待多个被动端（多 subagent）完成的编排场景，显式阻塞当前调用，返回聚合结果；不是给简单单聊用的（简单短问答用 `session_ask`，异步/后台等待用 `session_watch`）。输入：
   ```text
   session_wait {
     targets: [sessionId | { sessionId, sinceRevision?, sinceMessageCount? }], // 1..N（默认上限 16）
     mode?: "all" | "any" | "quorum",   // 默认 all
     quorum?: number,                    // mode=quorum 必填
     until: "idle" | "settled" | "compaction_done" | "revision_changed" | "question_pending",
     timeoutMs?: number,                 // 默认 300000，受 maxWaitMs 限制
     onTargetError?: "continue" | "fail_fast", // 多目标默认 continue；单目标默认 fail_fast
   }
   ```
   返回 `{status:"satisfied"|"partialFailure"|"timedOut"|"failed"|"targetError"|"targetAborted"|"targetClosed"|"cancelled", mode, targets:[{sessionId,status,state,revision,lastAssistantTextPreview?,error?,aborted?}], satisfiedCount, failedTargets, revision}`。语义与 `session_watch` 完全一致：目标异常（删除/关闭/error/cancel/用户 abort）算异常；单目标默认 fail_fast，多目标默认 continue（异常目标移除/通知/记入 failedTargets，其余继续 all/any/quorum）；超时/调用方 cancel 返回给调用方且不 abort 目标；不向 inbox 写后台通知。`session_wait` 是显式同步调用，占用调用方当前 tool turn/worker 且受 timeout/waiter 上限约束；它不持久化为后台 watch（收发连接/调用取消即结束等待，目标 session 继续运行）；底层复用 `session_watch` 相同的条件判定/健康轮询/聚合/lease 逻辑，但同步等待结果直接返回调用方。
2. **内部等待 helper**：基于 `SessionEntry` 的 `Notify` + revision/state 判定实现的有界等待循环，供 `session_wait` 与 `session_ask` 共用；不持 hub/agent 锁跨 await。
3. **异步 `session_watch`（非阻塞等待/多 subagent 监控，见 6.6）**：注册一次性 watch（单/多目标）后立即返回，不阻塞发起 session；条件满足/超时/异常后通过持久化 inbox/outbox 通知并唤醒发起 session。
4. `session_wait`、`session_watch`、`session_ask` 三者的关系：
   - 单目标简单短问答 → `session_ask`（按需同步，严格短 timeout）；
   - 单/多目标异步/后台等待或事件监控 → `session_watch`；
   - 多 subagent 编排时明确要**同步等待多个被动端聚合结果** → `session_wait`（阻塞但返回聚合状态；也可由编排方选择异步 watch + request/reply 替代）。

条件定义（供 `session_watch`、`session_wait` 共用）：

- `idle`：`!isStreaming && !isCompacting`（不含队列是否为空）；
- `settled`：idle 且 steering/follow-up 队列为空；
- `compaction_done`：目标 compaction 状态为 `done`/`cancelled`/`error`，或当前无压缩（用 `sinceRevision` 或 compaction status id 区分“从未压缩”与“新压缩完成”）；
- `revision_changed`：revision 超过显式 `sinceRevision`/注册基线，或 messageCount 超过显式 `sinceMessageCount`/注册 messageCount 基线后满足（任一超过即可）；
- `question_pending`：目标有等待用户回答的问题（用于人类/监控，不建议模型代答）。

多目标聚合与异常规则（两者共用）：注册时逐目标捕获 revision/messageCount 基线（也可显式 `sinceRevision`/`sinceMessageCount`）；`mode:all` 需要所有活跃目标满足（异常目标按 continue 排除并计入 failedTargets）；`mode:any` 任意一个满足即满足并停止观察剩余；`mode:quorum` 至少 quorum 个满足；目标异常（删除/关闭/错误/用户 abort）规则按 `onTargetError`：多目标默认 `continue`、单目标默认 `fail_fast`；用户 abort 归入 `targetAborted`，异常判定先于条件判定；历史错误/abort 不计入。等待循环先检查所有目标条件并聚合，再注册 notified（`enable` 后复查）避免丢唤醒；`session_wait`/`session_ask` 的调用方 cancel 取消等待/request，不取消目标已接受的 prompt。

### 6.5 高层同步问答 `session_ask`

`session_ask` 解决最常见的 session 间协作场景：A 向 B 提出一个边界清晰的任务或问题，并现在就需要 B 的最终回答。它是在 request/reply 与内部等待之上的**薄封装**，按需由调用方显式调用（不是默认行为）：

```text
session_ask {
  sessionId, message,
  timeoutMs?: number (默认 30000，受策略 maxWaitMs 限制，建议上限 300000)
}
```

行为与约束：

1. **目标必须是 live 且 idle**：`!isStreaming && !isCompacting`；否则返回 `busy_streaming` / `busy_compacting`，不把请求塞进目标队列。idle 检查与提交在目标 `AgentSession` 内原子完成（类似 compare-exchange 的 `submit_if_idle`），若检查后发送瞬间被其他请求抢占，返回 `busy_streaming` 而不是降级入队。需要等目标空闲后再问时，可先用异步 `session_watch(until:"idle")` 等条件满足后的通知，再发起 `session_ask`（或由人类用户切换后操作）。
2. **内部流程**：基于持久化 request/reply 实现：创建单目标 request（`notify:"none"`，要求目标立即 idle 原子 dispatch，不进入异步排队；若目标忙返回 busy 而不是排队），记录 requestId/发送前 `messageCount`/`revision`，通过内部有界等待 helper 等待该 request 的终态回复（自动捕获最后 assistant 文本或目标显式 `session_reply`），返回 result。若期间有其他 session 并发 steer/queue，返回的是本次 settle 时结果（不承诺独占目标；需要严格结构化结果时可要求目标使用 `session_reply` 或调用方协调）。若 timeout/调用方取消：取消该 request（不 abort 目标 turn；抑制后续 reply 唤醒），返回 `timedOut`/`cancelled`，不会在后台意外再通知 A。
3. **返回结构**：`{sessionId, status:"completed"|"timedOut"|"cancelled"|"targetError"|"targetAborted", timedOut, aborted, errorMessage?, lastAssistantText, truncated, messageCount, revision}`。目标 turn 自身报错/中止通过状态字段返回，不把整个协议请求变成异常（让调用方模型决定是否重试/上报）；`lastAssistantText` 受工具输出上限截断（建议默认 16 KiB 或复用工具输出上限）并标记 `truncated`。
4. **严格超时**：timeoutMs 省略时默认 30s，必须大于 0，且 clamp 到 `sessionControl.maxWaitMs`（建议 300s）；超时只停止等待并返回 `timedOut:true`，不取消目标已接受的 prompt。超时结果可保留目标 `lastAssistantText` 预览（若有）和当前状态。
5. **取消语义**：调用方 cancel（工具 cancel token、用户 abort、断连）只取消等待本身，返回 `cancelled`；目标已接受的 prompt 继续运行（与共享 serve 的 “accepted session work continues” 一致）。若调用方想中止目标，必须显式调用 `session_abort`；不做隐式级联取消。
6. **调用链与深度限制**：
   - `PromptOrigin.chain` 记录祖先 session id 列表，`depth` 记录跨 session 同步调用嵌套层数；`session_ask` 生成发送 origin 时把当前调用方 session id 加入链、`depth + 1`。
   - 若目标 `sessionId` 已存在于调用链（例如 A→B，B 又 ask A）返回 `cycle_detected`；若 `depth + 1 > maxDepth`（建议默认 4，可配置，至少 1）返回 `max_depth_exceeded`。
   - 目标执行收到的 prompt 时，`ToolContext` 携带该 prompt 的 `origin_chain`/`depth`（由服务生成，模型参数不能伪造），因此嵌套调用继续受限；队列中的其他消息不混用链。
   - 普通 `session_send` 同样传播 `origin`/chain，防止通过同步调用形成无限 ping-pong；每个 turn/queued prompt 结束时恢复/清理当前 prompt 链。
7. **不长时间占用调用方**：`session_ask` 是显式同步调用，带严格 timeout；工具调用期间调用方确实在等待，因此只适合短问答；长任务/后台任务/需要结果回传的委托应使用 `session_request`（自动 reply 回 inbox）和异步 `session_watch`（状态观察，不阻塞发起 session）。实现上使用与内部等待相同的无锁跨 await 逻辑；RPC 级 `session_ask` 属于长请求，占用 worker 池并受连接 cancel 控制（断连只取消等待/request，不取消目标）；受 waiter 数量上限约束。

### 6.6 异步 watch：`session_watch`（含健康轮询与多 subagent 目标集）

`session_watch` 是正式的异步等待原语：注册一次性 watch 后立即返回，发起 session 不等待、不占 turn、不占 worker；条件满足/超时/目标异常后由 server 传递通知并可按策略唤醒发起 session。一个 watch 可以观察一个或多个被动端（多目标用于多 subagent fan-in，普通会话通信可只传一个目标）。

```text
session_watch {
  targets: [                                 // 1..N（建议上限 16），去重；元素可为 sessionId 或对象
    { sessionId, sinceRevision?, sinceMessageCount? },
    ...
  ],
  mode?: "all" | "any" | "quorum",           // 多目标聚合；单目标 all/any 等价；默认 all
  quorum?: number,                           // mode=quorum 必填，1..targets.len()
  until: "idle" | "settled" | "compaction_done" | "revision_changed" | "question_pending",
  timeoutMs?: number,                        // 默认 300000；受 maxWatchMs 限制，建议默认上限 3600000
  notify?: "auto" | "follow_up" | "steer" | "none",   // 默认 auto
  onTargetError?: "fail_fast" | "continue",  // 多目标默认 continue；单目标默认 fail_fast
  notifySessionId?,                          // RPC User 可指定被唤醒的 session；Agent 工具固定为调用方自身
}
```

返回：

```text
{
  status: "pending" | "satisfied" | "partialFailure" | "timedOut" |
          "targetAborted" | "targetError" | "targetClosed" | "failed" | "cancelled",
  watchId?,                                  // pending 时返回
  mode, targets: [
    { sessionId, status, state, revision, lastAssistantTextPreview?, error?, aborted? }
  ],
  satisfiedCount, failedTargets: [
    { sessionId, status: "targetAborted"|"targetError"|"targetClosed", error?, aborted? }
  ], revision
}
```

行为细节：

1. **立即求值/一次性**：注册时先验证所有目标 live（任一目标不存在/非 live 返回明确错误，不创建半成品 watch）；再按 `mode` 聚合当前条件：若注册时已满足聚合条件（例如 `any` 某个目标已 idle，或 `all` 全部已 idle），直接返回 `status:"satisfied"` + 各目标摘要，不创建 watch、不产生通知；否则返回 `pending` + `watchId`。watch 是一次性触发后自动移除，不自动重注册。
2. **默认 `notify: "auto"` 的唤醒语义**：
   - 发起 session 当时 `idle`：server 通过原子 `submit` 启动一个新 turn，把 watch 通知注入为**持久化的 user 级消息**；
   - 发起 session 当时 `streaming`：默认按 `follow_up` 入队（不打断当前 turn；调用方可显式选 `steer`）；
   - 发起 session 当时 `compacting`：等待压缩结束后作为待处理 prompt 启动（与 `session_send auto` 的 compacting 语义一致）；
   - `notify:"none"`：不注入任何 prompt、不自动启动 turn，只把结果记录在 watch 状态中供 `session_watch_list` 查询（有界保留，RPC/外部客户端轮询用）；
   - 通知注入如果因发起方 `queue_full` 等暂时无法投递：watch 进入 `pending_delivery` 并保留结果，待发起方队列有空间/状态变化时重试，不静默丢弃；超过保留期限标记 `delivery_failed` 并记录日志。
3. **通知内容与来源**：通知消息形如：
   `[dipi session watch <watchId>: session <name> (<id>) settled]`（多目标时列出 target 数、satisfied/failed 摘要；异常时为 `targetError`/`targetClosed`/`failed` 和 bounded error）；
   并附带**有界**状态摘要与最后 assistant 预览（例如 ≤ 2 KiB，可由策略配置）；通知仍然走 `PromptOrigin` 记录 `watchId`/来源/链信息、`skip_serializing_if` 字段兼容旧 session JSONL；通知属于 user 级内容，模型不能把它当成 system 指令。
4. **超时与异常（用户 abort 也算异常）**：
   - 默认 timeout 到期时生成 `timedOut` 结果（包含各目标状态/摘要），按 `notify` 规则通知发起方；不取消或中止任何目标 session。
   - **异常检测（自带健康轮询）**：WatchManager 同时使用事件唤醒 + **周期性健康检查**（`watchPollIntervalMs`，默认 2000ms，可配置）：每轮检查所有目标的 live 状态、session id 一致性、revision/状态、是否已满足条件、是否发生异常终止。事件唤醒负责低延迟，轮询负责兜底（防止丢事件、目标静默消失、状态丢失）。
   - 目标异常包括：
     - `targetClosed`：目标 session 被删除/关闭/不再 live；
     - `targetError`：目标发生非正常终止/错误（例如 turn 以 `StopReason::Error` 结束、compaction 状态为 error、内部错误）；
     - `targetAborted`：目标 turn 或 compaction 被 abort/cancel（包括用户通过 TUI/`session_abort`/API 主动中止产生的 `StopReason::Aborted`/cancelled）；
     - `failed`：watch 内部健康检查失败/不一致。
     只统计 watch 注册基线之后发生的事件，不把历史错误/历史 abort 算作新异常；异常判定先于条件判定（例如目标被 abort 后变为 idle，应报告 `targetAborted` 而不是普通 `idle` 满足）；注册时目标已处于异常/关闭状态属于创建失败，不会创建 watch。
   - **`onTargetError` 行为**：
     - `fail_fast`（单目标默认）：任一目标异常时整个 watch 立即异常终止并取消，释放所有目标 lease，按 `notify` 规则发送异常通知（`notify:none` 则记录状态供 list 查询）。
     - `continue`（**多目标默认**）：将异常目标标记为 failed（`failedTargets` 记录原因/错误/abort），立即释放该目标的 lease/watch 观察，并按 `notify` 规则发送该目标的异常通知（每次异常目标一条有界通知；`notify:none` 只记录）；**其余目标继续观察和聚合**。聚合规则：
       - `mode:"any"`：其余目标中任意一个满足即成功；若所有目标都异常则终止失败；
       - `mode:"quorum"`：失败目标不计入满足数；若当前已满足数 + 剩余活跃目标数 < quorum，则提前终止失败；达到 quorum 但存在 failedTargets 时终止为 `partialFailure`；
       - `mode:"all"`：失败目标不再阻塞其余目标；当其余活跃目标全部满足时终止为 `partialFailure`（无失败目标时为 `satisfied`）；若全部目标异常则终止为 `failed`；等待期间超时则为 `timedOut`（附失败目标）。
     - 单目标使用 `continue` 等价于立即以该异常状态结束（无其他目标可继续）；默认仍用 `fail_fast`。
     - 异常自动取消只取消 watch/目标观察，不会 abort 其他被动端 session，也不会自动取消发起方 session。
5. **取消与归属**：
   - watch 归发起 session 所有（不是归属某一条连接）；**发起 session 当前 turn 被 abort 不会自动取消已注册 watch**，watch 继续存在，之后仍会唤醒发起 session（避免“abort 后后台状态不可知”）；用户/模型可通过 `session_watch_cancel` 显式取消，或删/关闭发起 session 时由 server 自动取消（不再通知）。
   - 目标 session 删除/关闭前由 active watch 持有 lease 防止被静默 prune；若目标被显式删除/无法继续，按异常终止流程 `targetClosed` 通知并取消 watch。
   - 提供 `session_watch_cancel {watchId}`（幂等），以及 `session_watch_list`（返回调用方/owner 的活跃与最近完成 watch，字段 `watchId/targets/mode/until/status/createdAt/expiresAt/resultSummary`，分页/有上限）。
   - watch 记录持久化到统一 ControlStore（见 6.9）：serve 正常/异常重启后按 6.9 恢复活跃 watch（必要时 ensure_live 目标 session），按基线重新求值；停机期间已满足/超时/异常的 watch 在恢复后补发对应通知（经 inbox/outbox 去重），不会静默丢失，也不会重复唤醒。
6. **配额与生命周期限制**：
   - 单 session/全局活跃 watch 数量上限（建议默认 8 / 64，策略可配）；单 watch 目标数上限（建议默认 16）；超限返回 `watch_limit`/`too_many_targets`；
   - `maxWatchMs` 默认 3,600,000ms（1h），`timeoutMs` 必须 > 0 并 clamp；无无限 watch；
   - watch 结果保留（completed/pending_delivery）有界时间（如 5 分钟），过期 GC；
   - 目标 lease 仅在 watch 活跃期间持有，超时/取消/异常/触发后释放所有目标 lease，保证 TTL prune 仍能回收空闲 session。
7. **循环与调用链**：
   - 创建 watch 时的同步 `PromptOrigin.chain`/`depth` 继续用于 `session_ask`/`session_send` 的同步调用栈防环；
   - 异步通知是新的外部触发，不把已结束的目标加入同步调用栈，但会携带 `watchId` 与 `callback_hops`（由当前 prompt 的 watch 血缘 + 1）；由 watch 通知唤醒的 prompt 的 `ToolContext` 暴露 `callback_hops`；当 `callback_hops >= maxCallbackHops`（建议默认 4）时拒绝在该 turn 中再注册新 watch，返回 `max_callback_hops_exceeded`，防止 watch→唤醒→再 watch 的无限自动循环（直接人类 prompt 的 hops=0，可重新开启链）。
   - 禁止 `Agent` 对自己的 sessionId 作为目标创建 watch（`self_target`）；多目标中如包含自身同样拒绝；RPC User 可由策略决定是否允许。
8. **多目标聚合示例（多 subagent 编排）**：
   - 发起 session 向 N 个 subagent session 发任务后用 `session_watch(targets:[...], mode:"all", until:"settled")`：全部 subagent 完成（settle）时收到一次聚合通知并唤醒发起 session，通知包含每个 subagent 的状态与有界最后回复；
   - `mode:"any"`：第一个完成即触发，并取消对其余目标的观察（其余 session 继续各自运行，不被 abort）；
   - `mode:"quorum", quorum:k`：达到 k 个完成即触发；
   - 多目标默认 `onTargetError:"continue"`：某个 subagent 异常（含用户 abort）时发送该目标的异常通知并取消其观察，其余 subagent 继续等待；全部结束通知中包含 `failedTargets` 和 `partialFailure`（若其余均成功）。如果希望单个异常立刻终止整个编排，可显式设置 `onTargetError:"fail_fast"`。
   - 仅需“等单个 subagent 一次完成”时用单目标 `session_watch`；普通短问答用 `session_ask`；同步阻塞的多 subagent 聚合用 `session_wait`（已启用，语义与 6.4/6.6 一致）。
9. **不阻塞**：`session_watch` 创建路径只是短时注册与条件求值，立即返回；server 后台监听来自 `Notify`/revision 事件 + WatchManager 定时健康检查，不使用 `session_wait` 同步轮询循环，也不占用调用方 agent turn。

### 6.7 交互模型：同步 RPC、异步 request/reply 与异步 watch 的分工

三者不是互相替代，而是分别解决“即时操作回执”“异步请求结果回传”“状态观察/健康/多目标等待”：

| 维度 | 同步请求-响应 RPC | 异步 request/reply（6.8） | 异步 watch / 通知（6.6） |
|---|---|---|---|
| 典型用途 | `list`/`inspect`/`messages`/`send`/`abort`/`queue`/`compact`/watch 注册/取消/`session_ask` 短问答 | A 委托 B/C 做事并要结果：自动 reply 到 A 的持久化 inbox/唤醒；显式 `session_reply` 结构化结果 | 观察状态/健康/完成度/异常；单/多目标 fan-in；B 无需知道被观察 |
| 结果时效 | 立即获得成功/失败/数据或明确错误码 | 先返回 `groupId/requestId` 回执；B 完成后 reply 消息/组结果异步送达 A | 先返回 watchId/已满足状态；条件/超时/异常时状态通知异步送达 A |
| 发起方成本 | 长等待会阻塞当前 tool/连接/worker 与 agent turn | 立即返回，不阻塞 turn/worker；由 RequestManager/InboxDelivery 托管 | 立即返回，不阻塞 turn/worker；由 WatchManager 托管 |
| 多目标编排 | N 个目标需 N 次请求/串行组合，聚合逻辑在调用方 | 原生 `requests` + `all`/`any`/`quorum`，每目标 FIFO/单 active，组结果自动回传 | 原生 `targets` + `all`/`any`/`quorum`，状态/异常聚合 |
| 目标长耗时/异常 | 易超时且超时后结果关联丢失 | timeout/error/abort/closed 都产生有 `requestId` 的失败 reply；目标 turn 默认不自动 abort | timeout/周期健康轮询/`targetError`/`targetAborted`/`targetClosed` 状态通知 |
| 被动方是否感知 | 不涉及或只是被控制 | 是：prompt 带 requestId/来源，可用 `session_reply` 或自动捕获结果 | 否：任何 session 都可被观察 |
| 持久化/恢复 | 无状态（即时命令） | ControlStore 持久化请求队列/active/结果/outbox；重启确定性恢复（active 未完成 -> `server_restarted` 失败 reply） | ControlStore 持久化 watch；重启重算/补发通知 |
| 复杂度 | 语义简单、可预测 | 请求 ID/关联、每目标队列、聚合、幂等、inbox/outbox、恢复 | watch 状态机、lease、配额、通知投递、健康轮询、`callback_hops` |
| 主要劣势 | 长任务/大 fan-in 阻塞且结果关联脆弱 | 异步唤醒有 token 成本；inbox/结果大小与保留需限制；需明确关联 | 通知是状态不是结果；额外唤醒/状态机复杂度；简单即时操作不合适 |

结论与采用方式：

- **所有即时管理/控制操作都用同步 request-response RPC**：需要立刻回执、错误码、确定顺序；TUI/CLI/远程客户端最自然。
- **需要被动方结果/答复时用持久化 request/reply**：`session_request`（单/多 subagent）→ B 的最终 assistant 或显式 `session_reply` → reply 进 A 的 inbox/outbox 并按 notify 唤醒；A **不需要去 read B**；多目标组聚合 all/any/quorum + 默认 continue/用户 abort 算失败。
- **只观察状态/健康/条件时用异步 `session_watch`**：注册仍是同步 RPC（立即返回 watchId/已满足状态），后续完成/异常/超时通知；多目标默认 continue、用户 abort 算 `targetAborted`。
- **`session_ask` 只做按需短同步问答**：基于 request/reply + 严格 timeout/目标 idle/调用链限制，不是长任务/多 subagent 通用等待接口。
- **不建议**把长任务或结果回传写成跨 session 同步 request-response（阻塞/超时丢失关联/循环风险），也**不建议**把所有控制都 watch 化或让 watch 通知冒充 reply；三通道通过 ControlStore + 统一 inbox/outbox 互补协作。

### 6.8 异步 request/reply 与异步 watch：完整互补协议

本方案把 session 间通信严格分成两条正交通道，二者共用持久化控制存储、通知投递和唤醒机制，但协议字段、生命周期和语义完全分开：

1. **异步 request/reply（任务/结果通道）**：A 发起带 `requestId` 的委托请求，B 完成后由服务端把 **reply 消息**（结果正文/结构化结果/错误/aborted/closed）路由回 A 的持久化 inbox 并按策略唤醒 A；A 不需要去 read B 的 transcript。
2. **异步 watch（观察/健康通道）**：A 订阅 B/多目标的状态条件，满足/超时/异常时由 WatchManager 产生状态通知；B 不需要知道观察者，通知只表示观察结果，不伪装成 B 对某次请求的回复。
3. **同步 request-response RPC**：即时控制/查询命令的回执通道（6.7）；`session_ask` 是在 request/reply + 内部等待上的按需短同步封装。

#### 6.8.1 `session_request` 请求与单目标/多 subagent 语义

```text
session_request {
  requests: [                           // 1..N（N 默认上限 16，可配）；单目标可简写 sessionId+message
    { sessionId, message }
  ],
  mode?: "all" | "any" | "quorum",     // 多目标聚合；单目标 all/any 等价；默认 all
  quorum?: number,                      // mode=quorum 必填
  timeoutMs?: number,                   // 默认 300000（5 分钟），受 maxRequestMs 限制（默认 3600000）
  notify?: "auto" | "follow_up" | "steer" | "none", // reply 到达时的唤醒方式；默认 auto
  onTargetError?: "continue" | "fail_fast", // 多目标默认 continue；单目标等价 terminal failure
  idempotencyKey?: string,              // 可选：重试幂等键（同一 requester+key 返回同一 groupId）
  ownerSessionId?: string               // RPC User 可选：reply 投递/唤醒该 session；Agent 固定为调用方自身不可覆盖
}
```

**Owner 规则**：
- `Requester::Agent`：owner 固定为工具调用方 sessionId；reply/group reply 必须写入该 session 的持久化 inbox，并按 `notify` 投递/唤醒；Agent 不能指定其他 owner。
- `Requester::User`：若显式提供 `ownerSessionId`，reply 写入该 live session 的 inbox 并按 `notify` 投递/唤醒；未提供时 reply 不注入任何 session，只保留在 `session_request_status`/请求记录中供该客户端查询（不产生后台模型 turn）。User 的 `notifySessionId`（watch）同理必须显式提供，未提供则只支持轮询。
- `session_reply`：仅允许 `Requester::Agent` 且该 agent 的 sessionId 等于该 request 当前 active 目标；`Requester::User` 调用一律 `forbidden`（用户不能冒充目标模型提交 reply）；目标若未启用 session_reply 工具也没关系，server 在 turn settle 自动捕获最终 assistant 文本。

返回回执：

```text
{
  groupId,                              // 本次请求组/请求 id；单请求也可用 requestId
  mode, status: "accepted",
  requests: [ { sessionId, requestId, status: "queued" } ],
  createdAt, deadline, revision
}
```

生命周期与调度：

1. **持久化前置**：`session_request` 在返回 `accepted` 之前，把请求、目标队列位置、超时/聚合策略、owner/来源链与幂等键原子写入 ControlStore（6.9）。写入失败返回错误，不产生“幽灵请求”。
2. **每目标 FIFO、同一时刻最多一个 active request**：每个目标 session 有一个持久化请求队列。仅当目标 `!isStreaming && !isCompacting` 时，原子 dispatch 下一条 queued request；目标忙/正在压缩时排队等待（等目标 turn/compaction 结束），不把请求 prompt 与其他 request 混在同一 turn。这样多个 subagent 请求或同一目标多个请求天然串行、每个 reply 归属确定，不需要调用方自己加锁。
3. **请求 prompt 信封**：
   - 分发给 B 的 user 级消息带清晰来源头、结构化 metadata 与中性回复提示，例如：
     `[dipi request <requestId> from session <name> (<id>)]`
     以及由 server 生成的一行说明（非发送方任意注入）：这是来自另一个 session 的请求，正常回答即可（server 自动捕获最终 assistant 文本），或调用 `session_reply(requestId, result)` 提交结构化结果；发送方的 message 正文仍是 user 级不可信内容，不提升 system 权限。
   - metadata 携带 `requestId`、`groupId`、`replyTo`、`origin.chain`/`depth`、`callback_hops`、来源 session；写入 B 的 session JSONL 时可选 `source` 字段（`skip_serializing_if`，旧格式兼容）；仍为 user 级内容，不获得 system 指令权限。
   - dispatch 前持久化 `active` 状态和 prompt envelope，确保重启可判定/恢复/失败通知。
4. **B 如何产生 reply**：
   - 默认：目标 turn 结束（`AgentSettled` 且有最终 assistant 结果）时，若 B 没有调用显式 reply 工具，服务端捕获该 turn 最后 assistant 文本作为 reply result；若 B 在 turn 中以 `session_reply` 提交过结果，则以显式 `session_reply` 为准，最终 assistant 文本不覆盖它。
   - `session_reply` 工具（B 在收到 request 时使用；也可由目标策略禁用，禁用时走自动捕获）：
     ```text
     session_reply { requestId, result: string | JSON }
     ```
     服务端校验：调用方 sessionId 必须是该 `requestId` 当前 active 目标；只接受 active 且尚未 finalize 的请求；同一 `requestId` 的重复提交同内容幂等（返回已接受），不同内容/已 finalize 返回明确错误；`result` 有大小上限（例如 1 MiB，完整值存 ControlStore，超过单条 inline 上限时 reply 消息只带截断预览+`inboxId`）。显式 reply 支持结构化结果，避免模型最终自然语言不够精确。
   - 其他来源（用户/其他 session 的 steer、queue、用户输入）可能同时进入目标 turn；自动捕获的是 settle 时的最后 assistant 文本；需要严格结果结构时使用显式 `session_reply`，这是设计上对并发输入的现实约束，不是隐藏假设。
5. **目标异常/中止/超时**：
   - 目标 turn 在 request active 期间以 `StopReason::Error` 结束 -> 该 request 终结为 `error`（带脱敏错误信息）；以 `Aborted`/用户 abort 结束 -> `aborted`；目标被删除/关闭/不再 live -> `closed`；这些都属于 request 的 **失败 reply**，通过同一 reply/inbox 通道送达 A，不需要 A 去查。
   - 超时从 `accepted` 开始计时：queued 超时 -> 取消排队并终结 `timedOut`；active 超时 -> 终结 `timedOut`，**默认不 abort 目标 turn**（目标继续运行，其结果丢弃并记录）；仍产生一个失败 reply 通知 A。需要中止目标时调用方显式 `session_abort`。
   - 目标 active request 失败后，目标回到 idle 时 dispatch 同目标队列的下一条 request；目标关闭则队列全部 `closed`。
6. **取消**：
   - `session_request_cancel { requestId | groupId }` 幂等：queued request 从队列移除并终结 `cancelled`；active request 标记 `cancelled`，目标当前 turn 默认继续运行但结果丢弃且不再触发 group 结果；`cancelled` 默认不唤醒 A（状态可在 status/inbox 查询；若调用方显式要通知可设置 `notify`）。
   - 发起方 session 被删除/关闭：它拥有的未完成 request/group 自动取消并清理，不向已删除 session 投递；目标 session 删除/关闭：目标上 queued/active request 全部终结 `closed`，按原 notify 规则通知发起方。
7. **多目标聚合（多 subagent fan-in）**：
   - 每个目标 request 独立排队、独立回复，`groupId` 聚合所有目标结果；组结果与每个目标结果都持久化。
   - `mode:"all"`：等待所有目标 request 到达终态（completed/error/aborted/closed/timedOut，按 continue 语义 failure 也计入终态）；全部 completed -> `completed`；有失败 -> `partialFailure`（列出 failedTargets 与成功结果引用）；全部失败 -> `failed`。
   - `mode:"any"`：任一目标 completed 即组成功；其余目标中 queued 的取消，active 的标记 `cancelled`（目标 turn 继续运行但不影响组结果）；所有目标均失败/超时 -> 组失败。
   - `mode:"quorum", quorum:k`：成功数达到 k 时组成功（若存在失败目标 -> `partialFailure`）；若 completed+active/queued 可达上限 < k 则提前失败并取消剩余 queued。
   - 多目标默认 `onTargetError:"continue"`（一个子目标失败不会取消其他子目标）；`fail_fast` 可显式设置（首个失败取消其余 queued、active 标记 cancelled、组立即以失败终结）。与用户要求的“多目标 continue + 用户 abort 算异常”一致：用户 abort 单个子目标产生该目标 `aborted` 失败 reply，其他子目标继续。
   - 组结果回复给 A 的消息包含 `groupId`、组状态、每个目标的 `requestId`/状态/有界结果摘要/失败原因；完整各目标结果通过 `inboxId`/`session_inbox_read` 或 `session_request_status` 获取，避免 N 个大结果撑爆单条消息/工具输出。
8. **Owner/调用链与防循环**：
   - 请求同步调用链 `origin.chain`/`depth` 沿用 `session_ask`/`session_send` 的规则：A→B 的 request 给 B 的 `ToolContext` 带 `chain+[A]` 与 `depth+1`；B 在请求 turn 中再 request A 或 C 会按循环/最大深度拒绝（`cycle_detected`/`max_depth_exceeded`）。
   - reply 回到 A 是新的异步回调，不把 B 加入同步调用栈，但回复消息/唤醒 turn 携带 `callback_hops`（= 触发请求/回复原 turn 的 `callback_hops` + 1；直接人类 prompt 为 0）；由回调唤醒的 turn 中再发起 request/watch，若 `callback_hops >= maxCallbackHops`（建议 4）则拒绝，防 A→B→A→B 无限自动对话；同时受 request/watch 配额与审计约束。

#### 6.8.2 Request 状态查询/管理

- `session_request_status { requestId? , groupId? }`：返回单请求/组的完整状态机、每目标 request 状态、result 摘要、失败原因、created/deadline、是否已投递 inbox/ack。
- `session_inbox_list { ownerSessionId?, unreadOnly?, limit?, offset? }` / `session_inbox_read { inboxId }` / `session_inbox_ack { inboxId }`：异步 reply/watch 通知统一进入持久化 inbox（见 6.9）；`read` 返回完整有界内容/截断标记/完整内容引用，`ack` 标记已处理（自动唤醒注入也会记录 delivered/injected 状态，避免重复唤醒）。对尚未投递的消息 ack 会写入 `delivery_status:"acked"` 永久归档并抑制后续自动投递；Agent 只能列出自己的 inbox，已鉴权 User 省略 `ownerSessionId` 列出全部 owner、提供时按该 owner 过滤。
- `session_request_cancel` 见上；`session_watch_cancel/list` 见 6.6。
- `session_ask`（按需短同步）实现为：单目标 request（要求目标 live/idle 并立即原子 dispatch，`notify:"none"`，不进入异步排队；忙则返回 busy，见 6.5）+ 内部有界等待 reply + 超时/取消时 cancel 该 request（不 abort 目标）；它复用 durable request/reply 的校验、捕获、显式 reply 与失败状态，而不是另造一套。

#### 6.8.3 Watch 与 request/reply 的边界

- watch 只做观察：条件、健康轮询、多目标 `all`/`any`/`quorum`、异常 `targetError`/`targetAborted`/`targetClosed`/超时通知；
- request/reply 只做结果回传：明确 requester、requestId、回复 payload、失败/aborted/closed 归属；
- 两者都通过 ControlStore + inbox/outbox + 通知投递器产生 user 级消息（带来源头、大小限制、redaction、唤醒策略），但 `watchId` 与 `requestId`/`groupId` 不混用；watch 通知不伪装成 reply，reply 不携带无关 watch 状态。
- 常见组合：
  - A 委托 B/C/D 并要结果：直接 `session_request(requests:[B,C,D], mode:"all"/"any"/"quorum")`；不需要 watch；group reply 回 A。
  - A 只监控 B 是否空闲/压缩完成/异常：用 `session_watch`。
  - A 需要同时监控并最终拿结果：request 的 group/timeout/error 已覆盖完成/失败通知；如需观察与请求无关的额外健康条件，再单独 watch，两种通知都进 inbox 明确区分。
  - watch 被触发时如果 A 需要 B 的回复：A 应发送 `session_request`（或 `session_ask`），而不是让 watch 通知充当 reply；watch 通知最多包含当前状态的 bounded preview（不作为完整结果契约）。

### 6.9 统一持久化控制存储、Inbox/Outbox 与恢复语义

为了“不妥协”，所有异步跨 session 状态必须可持久化、可恢复、可去重，不再依赖内存态丢失后重来：

#### 6.9.1 ControlStore 布局与写入原则

- 位置：`<agent_dir>/session-control/`（目录 `0700`、文件 `0600`，与 agent_dir 私有权限一致；跨平台使用现有 atomic-write/temp+rename 逻辑）。由 `dipi serve` 单一进程写入（继续沿用 daemon 单实例/单 socket 约束；启动时获取控制锁防止并发 serve 写坏状态）。
- 内容（版本化 schema，追加日志 + 快照 compaction）：
  - `requests` / `request_groups`：request 状态机、目标队列、prompt envelope/metadata、timeout、聚合策略、结果/错误引用、`idempotencyKey`；
  - `watches`：活跃/已完成 watch 记录、targets、条件、基线 revision/messageCount、deadline、notify/onTargetError、callback_hops、owner；
  - `inbox`：每个 owner session 的持久化入站消息（reply/group reply/watch 通知），含唯一 `inboxId`/`messageId`、类型、payload/引用、read/delivered/ack 状态、保留期；
  - `outbox` / delivery ledger：待投递/待唤醒通知、目标 owner、重试次数、去重/已注入标记；
  - `dedup`：`idempotencyKey`、inboxId/messageId、已处理 requestId 的幂等账本（有界保留）。
- 写入顺序：**先持久化状态/结果/inbox 记录（fsync/atomic），再返回 RPC 成功或发送唤醒**；崩溃发生在任意点后可重放，得到 at-least-once 投递 + 按稳定 ID 去重，实现**有效 exactly-once**（同一 request 只产生一次外部可见 reply 注入，同一 inbox 消息只注入一次 turn；若崩溃发生在“标记 delivered”之前，恢复时按 inboxId/session 中已存在的 source 元数据去重，避免模型看到重复通知）。主快照损坏先隔离并回退 `state.backup.json`（备份也坏则隔离后空白启动）；stored result `Value` 受 `maxStoredResultBytes` 限制，超出时存有界字符串并设 `truncated`/`fullRef`；`session_ask` 内部 request 标记 ephemeral，重启恢复直接取消而不是重派发。
- 保留/清理：完成/取消/失败的 request/group/watch 记录、inbox/outbox 与 idempotency dedup 账本有保留窗口和容量上限（terminal 记录 7 天、dedup 默认最多 4096 键）；已被 ack 的 inbox 可更早清理；清理必须保持幂等账本在保留窗口内有效；存储只保存必要内容，超过阈值的完整结果保存为有界字符串并标记 `truncated`/`fullRef`，所有日志/错误走 `redact_sensitive`。
- 写入失败：持久化失败则拒绝新的 `session_request`/`session_watch` 创建（返回 `storage_error`），不假装 accepted；已有内存状态回滚，保证不产生“未持久化但已承诺”的请求。

#### 6.9.2 Inbox/Outbox 投递规则

1. 任何 reply（单请求/组请求）或 watch 通知先创建 inbox 消息（唯一 `inboxId`/`messageId`，含 `kind: reply|group_reply|watch_notice`、来源、状态、有界正文/截断标记、完整结果引用、`requestId/groupId/watchId`）。
2. 根据 `notify` 决定唤醒：
   - `auto`：owner session live 时按空闲/流式/压缩中规则注入（空闲原子 submit 新 turn；streaming 默认 follow-up、可选 steer；compacting 等压缩结束）；注入内容为带来源头的 user 级消息，附 `inboxId`，超长时只内联有界预览并提示 `session_inbox_read`。owner 目前不在 live memory（未打开/已被 prune/离线）时，**不启动后台模型**，把消息留在 durable inbox；当 owner session 下次被 attach/open/recover 时，恢复流程按消息原 notify 策略（默认 auto）补投递/唤醒（可配置 `wakeOnResume:false` 仅标记未读），不会丢消息。注入状态先写 outbox/ledger 再提交给 AgentSession，避免重复唤醒。
   - `follow_up`/`steer`：仅在 owner live 时按对应队列方式投递；离线时保留未读/待投递，下次打开按同策略投递（或降级 inbox 等待手动索取，需在配置中固定默认；默认等 live 后按同策略）。
   - `none`：仅写 inbox，不自动启动 turn，供 `session_inbox_list/read` 查询；ack 后归档。
3. queue_full / 忙碌：outbox 保留 `pending_delivery` 并随 owner 状态变化/下一 tick 重试；超过重试上限/TTL -> `delivery_failed` 保留在 inbox/status，记录 debug 日志（不静默丢失）；owner session 删除 -> 清理其 inbox/outbox 并取消其拥有的 request/watch（不向已删除 session 投递）。
4. 每 owner 的投递按 `inboxId` 顺序串行；同一 turn 可注入多条仍按顺序合并为可见消息或逐条注入（实现应保证顺序和去重）；通知/回复不提升为 system 权限。

#### 6.9.3 重启与恢复（serve shutdown/crash 后）

启动时按以下顺序对 ControlStore 进行确定性恢复：

1. 加载/校验日志与快照（损坏尾部隔离，不阻塞启动；版本升级可迁移）；重建去重/幂等账本。
2. **Watches**：恢复活跃 watch；按存储的目标 id/path 在需要时调用 `SessionHub::ensure_live` 加载目标 session（遵循 create_lock 去重）；对每个 watch 立即用基线重算：若停机期间已满足/异常/超时，生成终态并投递通知（按 onTargetError 语义执行 fail_fast/continue）；若目标已删除/无法加载 -> `targetClosed` 终态通知；否则继续观察并重新安排轮询/截止时间。
3. **Requests**：
   - queued request：保留在每目标队列，目标 session 可用时按 FIFO dispatch（必要时 ensure_live；若目标无法加载 -> `closed` reply）；
   - active request：检查目标 session JSONL/ControlStore 中该 request prompt 是否已持久化以及是否已有对应终态结果/显式 reply；若已有完整结果则直接 finalize 并投递 reply；若 prompt 已写入但 turn 在崩溃时未完成，确定性终结为 `failed(reason:"server_restarted")` 并投递失败 reply（不静默消失、不重复执行同一 request）；若 prompt 尚未写入则可重新 queue/dispatch；
   - group 按已有各目标终态重新聚合，补齐缺失的 deadline/timeout 处理。
4. **Inbox/Outbox**：重放所有未 ack、未 delivered/injected 的消息；按 outbox/ledger 去重后投递或等待 owner attach；恢复期间补齐的回复/通知与正常路径使用同一顺序与幂等机制。
5. 重启不取消任何仍有效的请求/观察（除非已超时/目标关闭/取消）；正常 `shutdown` 时先停止接收新请求、持久化当前状态并安全停止后台任务，不留下半写日志。

#### 6.9.4 统一 Manager 与并发约束

- `RequestManager` 管 request 队列/单 active/结果/聚合/超时/取消；`WatchManager` 管 watch 条件/健康轮询/异常；`InboxDelivery` 管 inbox/outbox/唤醒注入；三者共用 `ControlStore` 与 per-session lease/notify，不持任何锁跨 await。
- 每目标最多一个 active request；每 owner 的 outbox 顺序投递；request/watch 创建/取消/终态写 store 与通知投递都要可幂等重试；所有唤醒 turn 的 prompt 通过 AgentSession 原子 submit/queue API。
- 所有状态转换写 debug 日志（actor、target、requestId/watchId、action、result、duration、失败原因，不记录敏感正文），便于审计/恢复排障。


---

## 7. 对外 RPC 协议与 Agent 工具

### 7.1 新增目标寻址 RPC 命令

保留所有现有 attach 模式命令原语义；新增命令使用显式 `sessionId`，不改变连接的 attachment：

| RPC 命令 | 关键字段 | 返回 |
|---|---|---|
| `session_list` | `liveOnly?`, `filter?`, `limit?`, `offset?` | `{sessions:[SessionSummary], total, hasMore}` |
| `session_inspect` | `sessionId` | `SessionInspect` |
| `session_messages` | `sessionId`, `offset?`, `limit?`, `tail?` | `{messages, total, offset, hasMore, liveState?}`（页大小有上限） |
| `session_send` | `sessionId`, `message`, `mode?`, `images?` | `{sessionId, disposition, queueId?, pending, revision}` |
| `session_abort` | `sessionId`, `scope?` | `{sessionId, accepted:true}` |
| `session_queue` | `sessionId`, `action:clear|cancel`, `kind?`, `queueId?`（`id` 被 RPC envelope 占用；工具接受 `queueId`/`id`）, `text?` | clear: `{sessionId, removed:false, cleared:[{id,kind,text,truncated,origin?}]}`（有界 items）；cancel: `{sessionId, removed, cleared:[]}` |
| `session_compact` | `sessionId`, `customInstructions?` | `{sessionId, started:true}` 或错误 |
| `session_watch` | `targets:[sessionId|TargetSpec]`(1..N), `mode?:"all"|"any"|"quorum"`, `quorum?`, `until`, `timeoutMs?`, `notify?`, `onTargetError?:"fail_fast"|"continue"`, `notifySessionId?`(RPC User) | `{status, watchId?, mode, targets:[{sessionId,status,state,revision,lastAssistantTextPreview?,error?,aborted?}], satisfiedCount, failedTargets, revision}` |
| `session_watch_cancel` | `watchId` | `{watchId, cancelled:true}`（幂等） |
| `session_watch_list` | `ownerSessionId?`, `limit?` | `{watches:[WatchSummary], total}`（活跃+最近完成，有界） |
| `session_request` | `requests:[{sessionId,message}]`(1..N 或单目标简写), `mode?:"all"|"any"|"quorum"`, `quorum?`, `timeoutMs?`, `notify?`, `onTargetError?:"continue"|"fail_fast"`, `idempotencyKey?`, `ownerSessionId?`(RPC User) | `{groupId, mode, status:"accepted", requests:[{sessionId, requestId, status:"queued"}], createdAt, deadline, revision}` |
| `session_reply` | `requestId`, `result`（目标 active request 显式结构化回复） | `{requestId, accepted:true, duplicate?:bool}` |
| `session_request_status` | `requestId?` / `groupId?` | 单请求/组状态机、每目标状态、结果摘要/引用、失败原因、投递/ack 状态 |
| `session_request_cancel` | `requestId` / `groupId` | `{requestId?/groupId, cancelled:true, affected:[...]}`（幂等） |
| `session_inbox_list` | `ownerSessionId?`, `unreadOnly?`, `limit?`, `offset?` | `{messages:[InboxSummary], total, hasMore}` |
| `session_inbox_read` | `inboxId` | `{inboxId, kind, fromSessionId, requestId?/groupId?/watchId?, status, resultText/result, truncated?, fullRef?, ...}` |
| `session_inbox_ack` | `inboxId` | `{inboxId, acked:true}` |
| `session_ask` | `sessionId`, `message`, `timeoutMs?` | `{sessionId, status, timedOut, aborted, errorMessage?, lastAssistantText, truncated, messageCount, revision}` |
| `session_open` | `sessionPath?`/`query?`/`sessionId?` | 打开/确保持久化 session 为 live（复用 `SessionHub`/`build_entry` 去重），返回 state/sessionId，供 TUI resume 和显式 RPC 打开 |
| `session_wait` | `targets:[sessionId|TargetSpec]`(1..N), `mode?:"all"|"any"|"quorum"`, `quorum?`, `until`, `timeoutMs?`, `onTargetError?:"continue"|"fail_fast"` | `{status, mode, targets:[{sessionId,status,state,revision,lastAssistantTextPreview?,error?,aborted?}], satisfiedCount, failedTargets, revision}`（同步阻塞多目标等待，多 subagent 编排用；调用方 cancel 只取消等待） |

v2 约束：

- 所有 v2 命令显式目标；不存在隐式 attach 目标或旧命令别名（详见 7.3）；`session_list`/`session_view_subscribe` 分离列表与视图订阅。
- 新的客户端/CLI 可以增加薄封装命令（如 `dipi session list|inspect|send|abort`），底层仍是同一 v2 JSON RPC；这属于可选便利层，不是模型必需路径。

### 7.2 Agent 内置工具

为了让模型在 session 内直接控制其他 session，在 `ToolRegistry` 中增加内置 `session_*` 工具，并让 `ToolContext` 携带：

```rust
pub struct ToolContext {
    ...
    pub session_id: Option<String>,          // 已有：调用方身份
    pub session_control: Option<Arc<dyn SessionControl>>, // 新增：仅 serve 注入
    pub origin_chain: Vec<String>,           // 新增：服务生成，当前 prompt 的跨 session 调用链
    pub origin_depth: u32,                   // 新增：服务生成，调用链深度
    pub callback_hops: u32,                  // 新增：服务生成，异步回调唤醒深度
    pub active_request_id: Option<String>,   // 新增：服务生成，当前 turn 绑定的 active request
}
```

建议工具集合（按最小权限分组）：

- 只读：
  - `session_list`：列出 live/已保存 session（紧凑摘要，支持 filter/limit）；
  - `session_inspect`：查看指定 session 状态与队列/压缩摘要；
  - `session_read`（或 `session_messages`）：分页读取指定 session 的投影消息（默认小页，有界截断）。
- 控制：
  - `session_send`：向目标发送 `mode: prompt | steer | follow_up | auto` 消息；
  - `session_abort`：中止目标当前运行/压缩（默认 all；可指定 bash/retry）；
  - `session_queue`：清理队列或按 id 取消队列项；
  - `session_compact`：启动目标压缩（可选 instructions）；
  - `session_request`：发起单/多目标持久化异步请求（每目标消息、`mode: all|any|quorum`、timeout、notify、onTargetError、idempotencyKey），立即返回 groupId/requestId；结果通过 reply 消息自动回到调用方 inbox/并唤醒，不需要调用方 read 目标 transcript；
  - `session_reply`：目标 session 在 active request 中提交结构化/最终结果（`requestId`, `result`）；未调用时 server 在 turn settle 自动捕获最终 assistant 文本；
  - `session_request_status` / `session_request_cancel`：查询或取消请求/请求组；
  - `session_inbox`（list/read/ack）：读取/确认持久化入站的 reply / group reply / watch 通知（notify:none 或需要看完整截断结果时）；
  - `session_watch`：异步注册一次性 watch，支持单目标或多目标（`targets` + `all`/`any`/`quorum`）与周期性健康检查；条件/超时/目标异常时注入通知并唤醒调用方 session，立即返回 watchId，不阻塞当前 turn；
  - `session_watch_cancel`：取消调用方拥有的 watch；
  - `session_watch_list`：查看调用方活跃/最近完成的 watch；
  - `session_ask`：按需同步向单个 idle 目标发送 prompt 并等待本次完成，返回有界的最后 assistant 文本（严格 timeout + 调用链/深度限制）。
  - `session_wait`：同步阻塞等待单/多目标条件聚合（`targets` + `mode: all|any|quorum` + timeout + `onTargetError`），定位为多 subagent 同步编排；返回聚合状态，调用方 cancel 只取消等待不取消目标（显式同步调用，不阻塞其他 session 的后台运行）。

工具参数/输出要求：

- 目标参数统一为 `sessionId`（不接受任意文件名/路径，避免路径注入；路径打开属于单独的 `session_open` 且有策略）；
- 输出限长（例如摘要 <= 4 KiB、消息页 <= N 条/总字节上限），超长截断并附提示；不要把完整历史塞进模型上下文；
- 工具描述明确建议流程：`session_list` → `session_inspect` → 需要结果回传的委托/多 subagent 任务用 `session_request`（自动 reply 回 inbox）；只需状态/健康观察用 `session_watch`；需要立即短答复且目标 idle 才用 `session_ask`；收到 request 的目标用 `session_reply` 提交结构化结果（或直接自然语言最终回答由 server 捕获）；禁止通过读 session 文件操控其他 session；
- 工具错误以 `ToolResult { is_error: true }` 返回（如 `session_not_found`、`forbidden`），不中断调用方 agent loop；
- `session_send`、`session_ask`、`session_watch` 的通知唤醒不是 free 的：它们可能消耗目标/发起方模型 token 并执行 shell；工具描述和策略要明确提示成本与副作用；`session_watch` 的自动唤醒需受策略配额限制。

### 7.3 协议 v2：纯目标寻址 `session_*` 与 TUI 同步迁移（不做旧 attach 兼容层）

用户已明确：**不需要为旧 attach RPC 保留不必要的兼容，所有 TUI 会与新版本一起更新**。因此 `dipi serve` 与 `dipi-client`/TUI/remote TUI 在同一版本中切换到统一的 v2 协议：

#### 7.3.1 连接模型

- `ConnHandler` 不再维护“命令隐式作用当前 attached entry”的 `current_entry()` 语义；连接状态只保留：
  - `launch_options`/`launch_cwd`（用于 `session_list`/`session_create`/默认 cwd）；
  - `viewed_session_id: Option<String>`：仅供 TUI 视图订阅，决定该连接接收哪个 session 的 snapshot/patch 事件；
  - 传输/队列/worker 等现有机制不变。
- **所有 session 命令都必须显式带目标**（单目标命令 `sessionId`，多目标 `targets`/`requests`）；缺失/非法目标返回 `invalid_argument`/`session_not_found`，绝不回退到 `viewed_session_id` 或历史 attach 状态，避免隐式误操作。
- `session_view_subscribe { sessionId }`：只改变连接的视图订阅并下发该 session 的 `snapshot_begin/snapshot_items/snapshot_end`（后续 patch 带 `sessionId`/revision）；`session_view_unsubscribe` 取消视图订阅；`session_view_request_snapshot { sessionId }` 请求重同步。订阅不改变 session 自身运行状态，不断开/不 abort；多客户端订阅同一 session 行为不变。
- **不保留的旧兼容**：serve 不再提供旧 `create_session`/`attach_session`/`new_session`/`switch_session` 的“隐式 attach + 后续命令作用于当前 session”语义，也不再提供旧无目标 `get_state`/`prompt`/`steer`/`follow_up`/`abort`/`abort_bash`/`abort_retry`/`clear_queue`/`cancel_queue_item`/`compact`/`answer_question`/`set_*`/`rename_session`/`delete_session`/`list_sessions`/`list_live_sessions`/`resolve_session`/`request_snapshot`/`get_commands`/`get_skills`/`get_mcp`/`reload_resources`/`search_files`/`read_attachment` 等 attach 路由。旧客户端需要升级；同仓库 TUI 与 remote client/backend 同步更新，不存在双协议兼容层。
- 传输层保留但 semantics 与新协议对齐：本地 UDS/Windows named pipe、可选 HTTP/WebSocket、token/cookie 鉴权、`init_client` 握手（仍只保存 launch options/cwd，不创建 session）、`ping`、`shutdown`、32 MiB 帧上限、OutQueue、worker 池、连接取消、快照/patch 帧格式均保留；可直接复用现有 TUI 的 `SessionViewModel` snapshot/patch年 渲染，无需重写 TUI 展示层。

#### 7.3.2 v2 命令面（TUI 需要的全部旧能力都有显式目标版本）

| 领域 | v2 命令（全部显式目标） | 说明/替代的旧 attach 命令 |
|---|---|---|
| 发现/视图 | `session_list`（`liveOnly?`, `filter?`, `limit/offset`）、`session_resolve`（`query`）、`session_view_subscribe`、`session_view_unsubscribe`、`session_view_request_snapshot` | 替代 `list_sessions`/`list_live_sessions`/`resolve_session`/`attach_session`/`switch_session` 的视图部分 |
| 生命周期 | `session_create`（`options?`, `cwd?` -> 新 session state/id）、`session_open`（`sessionId`/`sessionPath`/`query`）、`session_delete`、`session_rename`、`session_set_workspace_name`、`session_set_cwd` | 替代 `create_session`/`new_session`/`switch_session` 的生命周期部分、`delete_session`/`rename_session`/`set_session_name`/`set_workspace_name`/`set_cwd` |
| 状态/历史 | `session_inspect`（返回 TUI 所需的全量 state：model/thinking/cwd/session metadata/streaming/compacting/queues/modes/auto compaction/activeSkills/activeMcp/mcpPrompts/compaction/messageCount/pendingMessageCount 等）、`session_messages`、`session_stats`、`session_entries`、`session_tree`、`session_fork_messages`、`session_last_assistant_text`、`session_export_html` | 替代 `get_state`/`get_messages`/`get_session_stats`/`get_entries`/`get_tree`/`get_fork_messages`/`get_last_assistant_text`/`export_html` |
| 消息/控制 | `session_send`（`sessionId`, `message`, `images?`, `mode: auto|prompt|steer|follow_up`）、`session_abort`（`scope: all|turn|compaction|bash|retry`）、`session_queue`（clear/cancel）、`session_compact`、`session_answer_question` | 替代 `prompt`/`steer`/`follow_up`/`abort`/`abort_bash`/`abort_retry`/`clear_queue`/`cancel_queue_item`/`compact`/`answer_question` |
| 模型/思考/配置 | `session_models`、`session_set_model`、`session_cycle_model`、`session_thinking_levels`、`session_set_thinking`、`session_cycle_thinking`、`session_set_auto_compaction`、`session_set_auto_retry`、`session_set_steering_mode`、`session_set_follow_up_mode`、`session_commands`、`session_skills`、`session_mcp`、`session_reload_resources` | 替代 `get_available_models`/`set_model`/`cycle_model`/`get_available_thinking_levels`/`set_thinking_level`/`cycle_thinking_level`/`set_*`/`get_commands`/`get_skills`/`get_mcp`/`reload_resources` |
| 工具/工作区 | `session_bash`（`sessionId`, `command`, ...; 连接级 worker 取消）、`session_list_files`、`session_search_files`、`session_read_file`、`session_read_attachment`、`session_export_html` | 替代 `bash`/`list_files`/`search_files`/`read_file`/`read_attachment`/`export_html` |
| 跨 session 新能力 | `session_request`/`session_reply`/`session_request_status`/`session_request_cancel`、`session_watch`/`session_watch_cancel`/`session_watch_list`、`session_wait`、`session_inbox_list/read/ack`、`session_ask` | 全新，无旧对应 |

补充约定：

- `session_inspect` 是 `get_state` 的超集并额外提供队列 items/compaction/request/watch 摘要；`session_side` 相关字段返回有界摘要，完整队列/历史走 `session_messages`/`session_inbox`/`session_request_status`。
- `session_create` 没有“connection 当前 session”副作用：返回新 `sessionId`，TUI 随后调用 `session_view_subscribe(newId)`；`session_open` 同理返回既有/新加载 session id。`session_view_subscribe` 与 snapshot 下发顺序由 server 保证（先建立订阅再发送 snapshot，旧视图 unsubscribe）；TUI 现有 `SessionViewModel`/patch 应用逻辑保留。
- `session_send` 取代旧 `prompt`/`steer`/`follow_up`：TUI idle 用 `auto`/`prompt`，streaming Enter 用 `mode:"steer"`，`Ctrl+E` 用 `mode:"follow_up"`，行为与现有 TUI 一致；server 仍支持图片/附件 payload 与 payload 校验。
- `session_answer_question` 用于 TUI 回答当前目标 session 的 `ask_user` 问题（`questionId`, `answer?`/`cancelled`），仍校验目标/questionId 匹配。
- `session_view_subscribe` 的 session 必须可解析为 live（持久化未 live 先用 `session_open`）；没有视图订阅的连接可以正常用 `session_*` 控制/查询，只是不收视图 patch（适合外部 RPC 客户端/远程 hub 客户端）；`session_list` 可用于 unattached 连接。
- `session_delete` 行为沿用现有删除流程：若删除当前/正在运行的 session 由调用方/TUI 先显式 `session_abort`/切换视图；server 校验目标、清理该 session 的 request/watch/inbox 并终止 live entry；不依赖连接 attachment 顺序。
- 旧的 RPC 模式（嵌入式 `dipi --mode rpc`/`-p`/`--mode json` 单 session）不在此 v2 协议改造范围，继续走本地 `modes::dispatch_command` 路径；`dipi serve` 的 v2 dispatch 与嵌入式本地路径分离，避免把旧 attach 语义带回 hub。

#### 7.3.3 TUI/client 同步改造清单

- `dipi-cli/src/tui.rs`：
  - `TuiApp.backend` 调用全部改为显式带 `current_session_id`/目标 session 的 v2 命令；不再依赖 backend/connection 的隐式 current entry；
  - `new_session` -> `session_create` + `session_view_subscribe`；切换/resume -> `session_open` + `session_view_subscribe`；sidebar/列表 -> `session_list`；状态/统计/模型/思考/命令/技能/MCP/文件搜索/附件/答案/compact/abort/队列取消等全部映射上表；
  - 事件仍是 snapshot/patch ViewFrame（连接订阅决定），TUI 继续用现有 `SessionViewModel`/渲染/折叠/选区/复制/侧栏逻辑；新增 reply/watch 通知以 user 级消息显示在 transcript，无需新增模态；
  - 删除/新建/切换流程、draft 保存恢复、reconnect 重连、未读/流式轮询、删除确认 modal 等行为保持，但调用新命令；`/delete` 等显式目标 id/path；
  - 旧测试中依赖 `request("get_state")`/`prompt` 等 mock 断言全部替换为 v2 命令断言，并新增迁移回归测试（新建/切换/恢复/删除/发送/streaming steer/queue/abort/compact/model/thinking/files/attachments/answer/question/reconnect/remote）。
- `dipi-client/src/backend.rs` / `dipi-cli` remote reconnect：所有请求带目标 sessionId，`session_view_subscribe` 取代 attach 视图订阅；重连恢复时 `session_open`/`session_view_subscribe`/snapshot；不再调用旧 attach/switch_session；事件回调继续按 sessionId 过滤。
- `dipi-cli/src/server.rs`（委托 `dipi-hub`）：dispatch 只接收 v2 `session_*` 及 `init_client`/`ping`/`shutdown`；移除 `current_entry` 隐式路由；更新后端集成测试、PTY smoke、remote-host 测试、HTTP/WS/cookie 测试、worker/调度/取消/并发测试；现有 `dipi serve status|stop` 使用新控制命令/兼容内部调用（按实际实现统一，不保留 attach 旧入口）。
- 后端 v2 命令的 `data` 结构仍遵循现有 `{success, data, error}`、`snapshot/patch` 帧和 view model；只是命令名/目标模型变为显式，客户端与服务端同版本发布。

---

## 8. 权限、安全与策略

### 8.1 Actor 区分

`SessionControl` 所有方法接收 `Requester`：

- `User`：经过 serve 鉴权的本地/远程客户端（TUI、CLI、HTTP/WebSocket 客户端）。v2 协议下用户通过显式 `sessionId` 的 `session_*` 命令操作任意 live session（视图订阅与命令目标分离）；仍需保留现有 token/auth 边界。
- `Agent { session_id }`：某个 session 的模型通过内置工具发起的请求。这是新增的攻击面，必须有独立策略。

### 8.2 默认策略建议

- **工具默认不自动开放控制权**：维持项目现有默认工具精确集合（`read/bash/edit/write/cd/ask_user`）；所有 `session_*` 工具（含 `session_request`、`session_reply`、`session_inbox`、`session_watch`、`session_wait`、`session_ask`）通过显式工具选择（如 `defaultTools` 加 `+session_list` / `+session_*`）或专门设置启用。
- **Actor 策略边界**：`sessionControl` 的 `allowedActions`/`allowedTargets` 约束 `Requester::Agent`（模型工具）；经 serve 鉴权的 `Requester::User` 仍保留现有“attach/switch 任意 live session 并操作”的用户权限（不受 Agent 工具默认关闭影响），但所有请求同样受传输鉴权、配额/持久化错误语义约束；危险管理操作仍只对 User 开放。
- 设置中增加 `sessionControl` 策略（示例）：
  ```json
  {
    "sessionControl": {
      "enabled": false,
      "allowedActions": ["list", "inspect", "messages", "send", "request", "reply", "inbox", "abort", "queue", "compact", "watch", "wait", "ask"],
      "allowedTargets": ["<sessionId>", "cwd:<path>"], 
      "maxPending": 5,
      "maxMessageBytes": 65536,
      "maxWaitMs": 300000,
      "maxRequestMs": 3600000,
      "maxInlineResultBytes": 16384,
      "maxStoredResultBytes": 1048576,
      "maxPendingRequestsPerSession": 32,
      "maxRequestGroupTargets": 16,
      "maxWatchMs": 3600000,
      "watchPollIntervalMs": 2000,
      "maxWatchesPerSession": 8,
      "maxWatchesGlobal": 64,
      "maxWatchTargetsPerWatch": 16,
      "maxInboxMessagesPerSession": 1000,
      "inboxRetentionMs": 604800000,
      "maxCallbackHops": 4
    }
  }
  ```
  具体字段实现时定稿；核心是三层最小权限：工具是否注册/暴露 → action 白名单 → 目标白名单（推荐按 `sessionId`，可扩展同 cwd/同 workspace 限制）。
- 默认禁止 `Agent` 操作自己（防自循环）和禁止修改目标 session 的配置/模型/cwd/文件；`ask_user` 不允许代答。
- RPC `User` 操作 persistent/live session 不绕过现有的 token/UDS 权限；远程 HTTP 仍要求 bearer/cookie；不对未认证连接暴露 `session_*`。
- 审计/日志：serve debug log 记录 `session_control` 事件（actor sessionId 或 user、target sessionId、action、result、duration、message 长度/摘要，不记录敏感正文），走现有 `redact_sensitive`；错误不泄露 token/内容。

### 8.3 提示注入与循环风险

- 来自另一个 session 的消息是 user 级别内容，不是 system 指令；带来源标记让模型知道其出处；仍由目标模型按自身策略处理。
- 明确禁止自动级联转发/代答：工具默认需要模型显式发起；不提供“收到消息自动转发给其他 session”的隐藏机制。
- 同步 `session_ask`/`session_send` 的 A→B→A 环由 `PromptOrigin.chain`/`depth` 直接以 `cycle_detected`/`max_depth_exceeded` 拒绝（并非只依赖超时）；timeout 作为第二道保险。
- 异步 `session_watch` 通知唤醒新 turn 时，用 `callback_hops`（见 6.6）限制自动唤醒链深度（默认 4），禁止无界 watch→唤醒→watch 自循环；request/reply 回调唤醒同样递增 `callback_hops`，由回调唤醒的 turn 再发 request/watch 达到上限拒绝；活跃 watch/request 数量/目标数/超时/保留时间均有配额，断连或 session 关闭时清理。
- **Reply 认证与来源**：reply 只能由 active request 的目标 session 通过 `session_reply` 提交，或由 server 在该 request 的目标 turn settle 时捕获；服务端强制校验 `requestId`、目标 sessionId、终态唯一性；跨 session 伪造 requestId/冒充其他 session 的 reply 一律拒绝；`Requester::User` 调用 `session_reply` 一律 `forbidden`。reply/watch 通知写入 inbox 时带 server 签发的 `inboxId` 与来源 metadata，模型不可伪造合法来源。
- **Inbox/请求归属访问控制**：`Requester::Agent` 的 `session_inbox_list/read/ack` 只能访问自己 session 的 inbox，`session_request_status/cancel` 只能查看/取消自己发起的 request（单独记录 `requester_session_id`，与 User 指定的 reply owner 区分）；`Requester::User`（已鉴权）可按 `ownerSessionId` 查询任意 live session inbox、按 requestId 查看/取消任意 live request（与现有用户 attach/switch 权限一致），省略 `ownerSessionId` 时列出全部 owner 的 inbox；跨 session 越权统一 `forbidden`。
- **Inbox/Outbox 安全**：持久化内容继承 agent_dir 私有权限，正文大小/条数/保留期受限，超过内联上限的结果只给有界预览+`inboxId` 引用；错误/日志 redaction；通知与 reply 均为 user 级内容，不提升 system 权限；owner 删除/ack/过期清理避免敏感结果长期滞留。
- WatchManager 自带周期性健康轮询（默认 2s）兜底：目标异常/关闭/删除/用户 abort 时，单目标默认 fail-fast 终止整个 watch；多目标默认 continue（异常目标标记 failed、释放其 lease 并通知，其余继续聚合；`failedTargets` 和 `partialFailure` 进入最终结果）。
- 通知唤醒产生新的模型 turn 与 token 消耗，属于需要明确策略允许的副作用；默认所有 `session_*` 工具关闭（1A）。

---

## 9. 并发、事件与实现细节

### 9.1 SessionHub 需要补充的能力

1. **按 id 解析并 lease 目标**：`SessionHub::resolve_live(session_id)` 返回 `Arc<SessionEntry>`；操作期间增加租约，防止 prune/TTL 在异步调用中回收。
2. **全局列出/过滤**：复用现有 `list_live` 与 `list_sessions` 索引，输出统一 DTO；不要把文件读取和活跃状态混在同一个锁里。
3. **事件唤醒**：`EventBroadcaster::emit`（或 `AgentSession` 事件桥）递增 revision 并 `notify_waiters`；队列变化 `QueueUpdate` 也触发。内部等待 helper 与异步 watch manager 都以最新 `SessionViewModel` meta + liveState 判定条件。
4. **队列元数据**：`QueuedPrompt` 增加 `id`/`origin`（见 6.2）；`QueueUpdate`/`LiveState` 增加向后兼容的 items 列表；服务端强制 pending 上限（不再只由 TUI 限制）。
5. **提交语义封装**：在 `AgentSession` 增加明确的 `send_from(target, mode, message, origin)`（或在服务层封装 `submit`/`push_*` 前做状态分支），确保 `steer`/`follow_up` 的空闲目标行为符合上表，并返回 disposition；保留旧 RPC 命令行为不变。
6. **目标锁**：`AgentSession` 已有 per-session session/model/queue 锁；SessionControl 不引入全局操作锁。涉及队列状态检查与入队要在一个轻量逻辑内保证一致（例如目标 `is_streaming` 检查与 enqueue 之间的竞态要定义清楚：若检查后刚好 settle，应返回 `not_streaming` 或转为 prompt；建议在 AgentSession 内提供原子化的 `try_steer/try_follow_up`）。
7. **Node/cycle/lease 清理**：连接断开不会取消已接受的目标运行（沿用现有 session 语义）；`session_ask` RPC 属于 connection-scoped 等待（断连取消等待）；agent 工具等待受调用方 cancel token 控制；`session_watch` 归发起 session 所有，不随连接断开/turn abort 取消，仅显式 cancel 或 session 删除时取消。
8. **当前 prompt 调用链状态**：`AgentSession` 在追加 prompt（含 queued/steered prompt）时记录该 prompt 的 `PromptOrigin`（含 `chain`/`depth` 与 `callback_id`/`callback_hops`），在构造 `ToolContext` 时提供 `origin_chain`/`origin_depth`/`callback_hops`；`session_ask` 的目标 turn 期间由此派生新链并检查循环/深度；watch 通知唤醒的 turn 递增 `callback_hops`。turn 结束或切到下一个 prompt 时更新，不能使用共享全局状态。
9. **WatchManager**：serve 内持久化 watch 注册表，支持单个/多个目标、聚合模式 `all`/`any`/`quorum`；负责条件订阅（基于 Notify/revision 的低延迟唤醒）**加上周期性健康轮询**（`watchPollIntervalMs` 默认 2s，检查目标 live/身份/revision/条件/异常终止并兜底丢失事件）、一次性触发、目标 lease、超时、异常处理（单目标默认 `fail_fast`，多目标默认 `continue`：异常目标通知/取消其观察并进入 `failedTargets`，其余继续聚合；用户 abort 归入 `targetAborted`）、持久化/恢复（6.9）、通知写 inbox/outbox、取消/清理、配额和 debug 日志。触发投递先构造 `PromptOrigin`/通知文本（有界）再在锁外调用目标/发起方 `AgentSession` 的原子 submit/queue API；不持 watch/hub 锁跨 await。目标异常需要 `AgentSession`/broadcaster 暴露可比较的基线后失败状态（错误/aborted turn、compaction error/aborted 的 revision 或 epoch），避免历史错误/abort 误判。
10. **RequestManager**：持久化请求状态机/每目标 FIFO 请求队列/单 active 约束/超时/取消/请求组聚合（all/any/quorum，多目标默认 continue，用户 abort 视为该目标失败）；dispatch 使用 atomic submit；捕获目标 turn 终态/显式 `session_reply` 生成 reply；将 reply/group reply 写入 owner inbox/outbox；恢复时按 6.9 对 queued/active/group 做确定性 reconcile。
11. **InboxDelivery / ControlStore**：持久化 inbox/outbox/幂等账本/请求/watch 记录；统一投递 reply/watch 通知（在线唤醒或离线保留、队列满重试、按 inboxId 顺序、去重），启动恢复重放；所有持久化写成功后才对外返回 accepted/发送唤醒。

### 9.2 内部等待与 Watch 流程示意

内部等待 helper（供 `session_wait` 与 `session_ask` 共用；`session_wait` 已启用同步多目标等待）：

```text
wait_internal(req, target, cond, timeout, cancel):
  deadline = now + timeout
  loop:
    entry = hub.resolve_live(target)?          // lease target
    snapshot = entry.live_summary().await       // 无跨 await 的大锁
    if cond.matches(snapshot, since):
        return satisfied(snapshot)
    remaining = deadline - now
    if remaining <= 0: return timeout(snapshot)
    notify = entry.notify.notified(); notify.enable()
    // 复查避免丢失通知
    if cond.matches(entry.live_summary().await, since): return satisfied
    select(notify, sleep(remaining), cancel.cancelled())
```

异步 watch：

```text
watch(req, targets[], mode, quorum, cond, timeout, notify_mode):
  for each target: resolve_live target (error if missing at registration)
  snapshots = each target.live_summary().await
  if aggregate_condition(mode, snapshots) satisfied:
      return {status:"satisfied", targets: summary}
  register one-shot Watch {owner, targets:[{sessionId, baseline, lease}], mode, cond, deadline, notify_mode}
  background waiter task:
     loop:
       wake on any target.notify OR poll_timer(watchPollIntervalMs) OR deadline
       for each active target:
          entry = resolve/lease; snapshot = entry.live_summary().await
          if target missing/closed -> abnormal targetClosed
          else if post_baseline aborted -> abnormal targetAborted
          else if post_baseline error -> abnormal targetError
          else if cond.matches(snapshot, baseline) -> mark satisfied
       for each abnormal target:
          release its lease / remove from active
          record failedTargets with reason/error
          if onTargetError == fail_fast:
              cancel whole watch -> terminal targetAborted/targetError/targetClosed
              deliver one abnormal notification; break
          else (continue):
              deliver per-target abnormal notification per notify_mode (bounded)
              if aggregate impossible (e.g. quorum cannot be reached / all failed):
                  cancel watch -> terminal failed/partialFailure; break
       if aggregate_condition(mode, active+failed) terminal:
          cancel watch (release all leases) ->
              terminal satisfied / partialFailure / failed
          deliver final notification per notify_mode; break
       if now >= deadline:
          cancel watch -> terminal timedOut -> deliver notification
          break
       if notify_mode != none and delivery:
          inject notification prompt into owner (atomic submit / follow_up);
          queue full -> retain pending_delivery and retry on owner state changes
       else:
          retain bounded completed record for session_watch_list
  return {status:"pending", watchId, ...}
```

`resolve_live` 得到的临时 `Arc`/lease 用于读取/观察；watch 活跃期间持有目标 lease，触发/超时/取消后释放；任何 `Mutex` 锁都不得跨越 `await`。`session_ask` 的调用方仍是同步等待（显式按需），因此使用内部 helper + worker 上限；`session_watch` 不占用发起方 turn/worker。

### 9.3 工具调用上下文

- `ToolContext` 已包含 `session_id`、`session_file`、provider/model/thinking，可用来标识调用方；新增 `session_control` 以及服务生成的 `origin_chain`/`origin_depth`/`callback_hops`/`active_request_id`（供 `session_send`/`session_request`/`session_ask` 传播同步调用链、供 `session_reply` 校验目标 active request、供 `session_watch` 与 reply 回调限制自动唤醒深度；模型无法通过工具参数伪造）。
- 在 serve 中创建 `AgentSession` 时，先得到 `SessionEntry` / `SessionHub` 的弱控制句柄，再注入 `AgentSession` 的 ToolContext 生成逻辑（`AgentSession::execute_tool_batch` 构造 `ToolContext` 处统一附加）；不需要改动其他工具。
- 嵌入式模式 `session_control = None`：session 工具若被启用，返回明确工具错误（例如 `Session control is only available in dipi serve`），或工具不注册；文档说明多 session 控制仅在共享 serve 下可用。

---

## 10. 一次性完整交付计划（不分阶段）

**交付原则**：一次性完成本规范的全部功能、全部持久化/恢复/策略/工具/测试/文档，不分 Phase、不设 feature flag、不中途只交付部分能力。编码时按依赖顺序推进是为了质量，不是对外分期。`session_wait` 本次一并启用（同步多目标）；`session_ask`、`session_watch`、`session_request/reply`、`session_inbox`、`ControlStore`、恢复、全部 agent 工具和策略都一次到位。

### 10.1 两个新 crate 与职责

| Crate | 类型 | 职责 | 依赖约束 |
|---|---|---|---|
| `crates/dipi-session-api` | 库 | 协议/DTO/枚举/错误码、`SessionControl` trait、`Requester`、策略类型、Wait/Watch/Request/Inbox 请求响应类型、`ToolContext.session_control` 所需接口 | 仅 `serde`/`serde_json`/`tokio`/`async-trait`；不依赖 core/tools/hub/cli（防止依赖环） |
| `crates/dipi-hub` | 库（可被外部 hub 嵌入，不提供 TUI/HTTP/CLI） | `ControlStore`、`RequestManager`、`WatchManager`、`InboxDelivery`、`SessionHub`/session registry/lease、`SessionControl` 实现、默认 `AgentSession` runtime adapter、transport-neutral RPC 命令处理/`HubBuilder`/`Hub`/事件订阅回调 | 依赖 `dipi-core`、`dipi-session-api`、现有 runtime 所需 `dipi-mcp`/`dipi-skills`/`dipi-tools`/`dipi-ai`；可复用 `dipi-client::view_model` 纯模型；**绝不依赖 `dipi-cli`** |

`dipi-tools` 新增依赖 `dipi-session-api`；`dipi-cli` 新增依赖 `dipi-session-api` + `dipi-hub`；`dipi-cli/src/runtime.rs` 抽为 `dipi-hub` 的 session setup 或薄转换；`dipi-cli/src/server.rs` 保留传输/鉴权/连接/TUI 适配，调用 `dipi-hub`。外部开发者可用 `dipi-hub` 库 API + 自己的传输/鉴权/前端开发独立 hub。

### 10.2 实现清单（全部一次完成）

1. **`dipi-session-api`**：完整 DTO/trait/错误码/策略/Request/Watch/Wait/Inbox/Reply 类型；`SessionControl` trait 方法覆盖 `list/inspect/messages/send/abort/queue/compact/request/request_status/request_cancel/reply/inbox_list/inbox_read/inbox_ack/watch/watch_cancel/watch_list/wait/ask`。
2. **`dipi-hub` 持久化层**：`ControlStore`（schema 版本、追加日志+快照、原子写/fsync、单 serve 锁、幂等/dedup 账本、request/group/watch/inbox/outbox、损坏尾部恢复、TTL/容量清理、跨平台权限/rename）及恢复流程（6.9.3）。
3. **`dipi-hub` Managers**：
   - `RequestManager`：单/多目标请求、每目标 FIFO/单 active、信封 prompt、自动捕获/显式 `session_reply`、超时/取消/目标 error/aborted/closed 失败 reply、all/any/quorum 聚合（多目标默认 continue、用户 abort 失败）、group 结果、idempotencyKey；
   - `WatchManager`：单/多目标 watch、条件/健康轮询/lease、单目标 fail_fast/多目标 continue、用户 abort `targetAborted`、超时、inbox/outbox 通知、取消/list/恢复；
   - `InboxDelivery`：inbox/outbox、notify auto/follow_up/steer/none、离线 owner 保留、队列满重试、去重/有效 exactly-once、唤醒注入、顺序；
   - `SessionHub`/Hub：live 注册/去重/lease/prune/事件订阅、`HubBuilder`/`HubConfig`、默认 AgentSession runtime adapter、`ensure_live`、transport-neutral JSON RPC request dispatcher。
4. **`dipi-core` AgentSession**：`QueuedPrompt` 稳定 id/origin/chain/callback_hops/source 元数据；`submit_if_idle`/原子 dispatch；active request 状态/`active_request_id`；显式 reply 捕获与自动最终 assistant 捕获；request prompt 信封注入；`ToolContext` 服务生成字段；队列上限；事件/状态基线（error/aborted/compaction error/aborted revision/epoch）；内部等待 helper 支持多目标聚合；会话删除/关闭清理与恢复协作；保留现有 compact/abort/queue 行为。
5. **`dipi-hub` 目标寻址 v2 RPC/服务**：`session_list/resolve/view_subscribe/view_unsubscribe/view_request_snapshot/create/open/delete/rename/set_*`、`session_inspect/messages/stats/entries/tree/fork_messages/last_assistant_text/export_html`、`session_send/abort/queue/compact/answer_question`、`session_models/set_model/cycle_model/thinking_levels/set_thinking/cycle_thinking/auto_compaction/auto_retry/steering_mode/follow_up_mode/commands/skills/mcp/reload_resources`、`session_bash/list_files/search_files/read_file/read_attachment`、`session_watch*`、`session_wait`、`session_request/reply/status/cancel`、`session_inbox_*`、`session_ask`；**不实现旧 attach 隐式命令兼容层**；`init_client`/`ping`/`shutdown` 保留握手/控制语义。
6. **`dipi-tools` 工具**：接入 `ToolContext.session_control`/active_request_id/origin 字段；实现 `session_list/inspect/read/send/request/request_status/request_cancel/reply/inbox/abort/queue/compact/watch/watch_cancel/watch_list/wait/ask`；默认全部工具关闭（1A），`session_reply` 校验 active request 目标、参数/结果限长；嵌入式无 control 返回明确错误。
7. **`dipi-cli`/TUI/client 协议 v2 同步迁移**：`server.rs` 移除 `current_entry` 隐式路由，传输 UDS/named pipe/HTTP/WS/鉴权/连接/dispatch/worker 适配 `dipi-hub` v2；`tui.rs`、remote client/reconnect、sidebar/命令/状态/统计/模型/思考/文件/附件/answer/compact/abort/queue/delete/resume/new 等全部改用显式 `session_*` 命令；保留现有 snapshot/patch `SessionViewModel` 渲染/折叠/选区/草稿/未读/重连 UI 行为；`src/runtime.rs` 委托 hub setup；更新全部 TUI/server/remote/PTY 测试，不再保留旧 attach RPC 兼容测试或兼容路由；Windows 路径/交叉构建兼容。
8. **策略/安全/审计**：1A 默认关闭全部 session 工具；`allowedActions`/`allowedTargets` 对 Agent 生效；User RPC 保持现有权限；reply 认证/来源头/user 级内容/size 限制/redaction；`callback_hops`/`origin_chain` 防环；配额；debug log 审计；错误码与 5.3 完整一致。
9. **测试/验证**：按 10.4 测试矩阵完整实现并全量通过；同步更新 `README.md`、`AGENTS.md`、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md`、`TODO`/本设计文档状态；musl release 构建部署 `~/.me/bin/dipi` 并重启用户 `dipi-serve.service`；Windows GNU 交叉检查、PTY smoke。

### 10.3 编码顺序（仅内部执行顺序，不是交付阶段）

1. `dipi-session-api` DTO/trait 骨架 + 错误/策略类型（保持可编译）；
2. `ControlStore` + 单元测试（原子写/恢复/去重/TTL/损坏尾部）；
3. `RequestManager` / `WatchManager` / `InboxDelivery` 核心逻辑 + 单元测试（可 mock runtime）；
4. `dipi-core` AgentSession 扩展 + `dipi-hub` SessionHub/runtime/RPC service + 测试；
5. `dipi-tools` session 工具 + 策略 + 测试；
6. `dipi-cli` 传输/运行时迁移 + 全套集成/回归/恢复测试；
7. 文档同步、fmt/clippy/全量 tests/PTY/Windows/musl 部署。

### 10.4 测试矩阵（一次交付必须覆盖）

- **ControlStore**：原子写/快照/日志损坏尾部/版本/单锁/TTL/容量/权限/Windows rename fallback/崩溃恢复（模拟写入中断）。
- **RequestManager**：单目标自动捕获 vs 显式 `session_reply`（重复/不同内容/错误 requestId/非目标 session 拒绝）、每目标 FIFO 单 active、多请求串行、目标 busy/compacting 排队、timeout queued/active、取消 queued/active（目标不 abort）、目标 error/aborted/closed 失败 reply、all/any/quorum + continue/fail_fast + 用户 abort 失败、partialFailure、组结果/inbox 引用、idempotencyKey 重试。
- **WatchManager**：单/多目标 all/any/quorum、立即 satisfied、超时通知、周期健康轮询兜底（模拟丢事件/静默消失）、targetError/targetAborted/targetClosed、单 fail_fast/多 continue、partialFailure/quorum 不可达提前失败、callback_hops/循环/最大深度、lease 阻止 prune/释放、cancel/list、重启恢复/停机期间补通知。
- **`session_wait` / `session_ask`**：多目标同步 wait 聚合/异常 continue/用户 abort/超时/调用方 cancel（不取消目标）、ask 超时取消 request 不后台唤醒、目标 idle 原子 submit、链深度拒绝、目标 busy 返回 busy。
- **Inbox/Outbox/唤醒**：notify auto/follow_up/steer/none、离线 owner 保留/attach 后补投递、queue_full pending_delivery 重试、inbox 顺序/read/ack/截断/fullRef、at-least-once + 稳定 ID 去重（重启/重放不重复注入唤醒）、owner/target 删除清理。
- **Recovery**：serve 重启 queued 继续、active prompt 未写入重 dispatch、已写入未完成 -> `server_restarted` 失败 reply、已有完整结果直接 finalize、group 重新聚合、watch 重新求值、inbox/outbox 重放、dedup 不重复。
- **v2 协议/TUI 迁移**：`session_*` 纯目标寻址命令回归（session_list/resolve/view_subscribe/create/open/delete/rename/set_*/inspect/messages/stats/send/abort/queue/compact/answer_question/models/thinking/commands/skills/mcp/files/attachments/bash/export 等）；TUI 新建/切换/resume/删除/发送/streaming steer/queue/abort/compact/model/thinking/files/attachments/answer/reconnect/remote host 全部改用 v2 命令且 UI 行为不变；旧 attach 隐式路由应不存在/返回明确错误；HTTP/WS/cookie、本地 IPC/Windows named pipe、worker/调度/取消/断线重连、多客户端共享不回归。
- **Agent tools/policy**：默认全部 `session_*` 未启用且不可用；启用后 mock LLM 在 A 调用 request/reply/inbox/watch/wait/ask 控制 B/C 多 subagent；reply 自动推回 A inbox 并唤醒 A、A 无需 read；策略 deny/action/target/配额/大小/embedded unavailable；reply 工具核心校验；prompt injection/来源头/sanitization/redaction。
- **跨平台**：`cargo fmt --check`、clippy 零警告、workspace tests、`scripts/check_legacy_brand.sh`、`cargo check/build --target x86_64-pc-windows-gnu`（含 windres 资源）、PTY smoke、musl release 部署与 service 重启。


---

## 11. 预计修改文件（实现阶段）

| 文件 | 作用 |
|---|---|
| `crates/dipi-session-api/`（新 crate） | `SessionControl` trait / DTO / `Requester` / 错误码 / 策略 / Wait、Watch、Request、Reply、Inbox 类型；避免 core/tools/hub/cli 依赖环；外部 hub/client 可独立依赖 |
| `crates/dipi-hub/`（新库 crate） | `ControlStore`、`RequestManager`、`WatchManager`、`InboxDelivery`、`SessionHub`/registry/lease、transport-neutral RPC 服务/`HubBuilder`/`Hub`/事件订阅、默认 AgentSession runtime adapter、恢复流程、策略执行；不依赖 `dipi-cli`；可独立嵌入外部 hub |
| `crates/dipi-tools/src/session*.rs` | `session_list/inspect/messages/send/request/request_status/request_cancel/reply/inbox/abort/queue/compact/watch/watch_cancel/watch_list/wait/ask` 内置工具的参数校验、调用、限长输出；`session_reply` 校验/提交 active request 结果 |
| `crates/dipi-tools/src/types.rs` | `ToolContext` 注入 `Option<Arc<dyn SessionControl>>` 与服务生成的 `origin_chain`/`origin_depth`/`callback_hops`/`active_request_id` |
| `crates/dipi-core/src/agent.rs` | `QueuedPrompt` id/origin/chain/callback_hops、跨 session 发送/request 信封、原子 submit/dispatch、显式 reply 捕获、`session_ask` 基线等待、内部多目标等待 helper、队列上限、事件唤醒钩子 |
| `crates/dipi-core/src/events.rs` | 结构化队列 items、request/reply active state 与通知来源事件字段（v2/新 TUI 同步） |
| `crates/dipi-core/src/tools_registry.rs` | 注册 session 工具并接入选择/策略/默认关闭 |
| `crates/dipi-cli/src/server.rs` | 薄传输/鉴权/连接/OutQueue/worker/TUI snapshot-patch 适配，委托 `dipi-hub`；移除 `current_entry` 隐式路由与旧 attach 命令；实现 v2 dispatch |
| `crates/dipi-cli/src/runtime.rs` | 改为构造 `HubConfig`/调用 `dipi-hub` 的 setup，不重复 session 控制逻辑 |
| `crates/dipi-cli/src/tui.rs` | 全部命令/状态/列表/新建/切换/删除/发送/abort/compact/model/thinking/files/attachment/answer 等迁移到显式目标 `session_*` v2；保留现有渲染/折叠/选区/草稿/未读/重连行为；更新 TUI 单测 |
| `crates/dipi-client/src/backend.rs` / `crates/dipi-client/src/modes.rs` | remote/TUI 客户端 v2 命令封装、reconnect/open/view_subscribe、命令发现/文档字段；嵌入式单 session CLI/RPC 模式保持独立本地路径 |
| `README.md`、`AGENTS.md`、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md` | 行为、安全策略、架构决策同步 |
| `crates/dipi-cli/tests/integration.rs`、`crates/dipi-core/tests/...`、`crates/dipi-tools/...` | 上述单元/集成/并发/策略测试 |

---

## 12. 兼容性与边界

- **协议 v2 同步升级**：`dipi serve`/`dipi-client`/TUI/remote TUI 同版本一起更新到显式目标寻址的 `session_*` 命令；**不保留旧 attach 隐式命令兼容路由/别名层**；仓库外的旧客户端需要同步升级协议版本。传输/鉴权/framing/snapshot-patch 事件机制本身保持，只把命令目标模型和命令面清理为 v2。
- **旧 session 文件**：若增加 `source`/origin 字段，必须 `skip_serializing_if` 且旧读取器可容忍；不改变现有 `AgentMessage`/JSONL v3 必需字段。
- **嵌入式 / 单进程**：无 `SessionHub` 时工具返回不可用错误；不改变 `new_session`/`switch_session` 的原地替换语义。
- **跨平台**：纯进程内服务 + 现有 JSON 帧，不引入平台特定路径；对 Windows named pipe/本地 IPC 与远程 WebSocket 使用同一 RPC dispatch 和 32MiB 帧/worker 预算约束。
- **内存与持久化**：`session_list` 摘要、`session_messages` 分页、tool 输出限长、request/reply/watch 不重复保存完整 session 历史（大结果有界内联+持久化引用）；活跃 request/watch 数量、目标数、单 watch/group 目标数、inbox/outbox 条数、超时、结果保留均有上限；prune 尊重活跃 request/watch/操作的 lease，终止后释放；ControlStore 持久化 request/group/reply/watch/inbox/outbox 并在重启时按 6.9 确定性恢复，写入失败拒绝创建，不依赖内存态丢数据。
- **TUI/远程客户端**：不新增浏览器 UI；同版本 TUI 更新到 v2 显式目标 `session_*` 命令，但 snapshot/patch 事件/view model 渲染保留；request prompt/reply/watch 通知以带来源头的 user 级消息呈现（现有 user prompt box 渲染），不引入 system 消息；`session_list` 替代旧列表命令；离线 inbox 通知在 session 再次 open/view-subscribe 时补投递；不改变 TUI 的会话切换、事件过滤、断线重连和远程 `--host` 行为。
- **旧 session 文件与迁移**：ControlStore 为新目录新 schema（首版无需从旧控制存储迁移）；session JSONL 只增加可选 `source`/origin 字段并 `skip_serializing_if`，旧读取器可忽略；不要求改写历史 session 文件。

---

## 13. 已确认的设计选择（2026-12-31）

用户已确认以下方案（本文件已按此更新，尚待实现）：

1. **Agent 跨 session 工具默认权限（1A）**：所有 `session_*` 工具默认关闭，必须通过工具选择或 `sessionControl.enabled` 显式启用，不默认赋予模型控制其他 session 的权限。
2. **`session_send` 默认 `auto` 语义（2A）**：目标 idle → 启动新 turn；目标 streaming → steer；目标 compacting → 接受消息并等待压缩结束后启动。
3. **非 live 持久化 session（3A）**：`session_list` 可展示已保存 session（`live:false`）；控制操作只允许 live session；通过显式 `session_open` 打开持久化 session（本次交付包含，供 TUI resume 与显式 RPC，不在 send 时隐式加载）。
4. **高层 `session_ask`（4B）**：**一次性交付，按需显式调用**，基于持久化 request/reply + 内部有界等待；强制目标 live/idle 且原子提交、严格 timeout、调用链/深度限制（`origin_chain`/`depth`，循环或超深直接拒绝）、调用方取消/超时取消该 request 但不 abort 目标且不产生后台意外唤醒；适用范围和边界见 6.5。
5. **跨 session 消息显示（5A）**：保留消息原文并加来源头（`[dipi session message from <name> (<sessionId>)]`），持久化层可选记录结构化 `origin`/`source` 字段（无则跳过序列化）；不改变消息的 user 角色和权限。
6. **异步等待（`session_watch`）**：一次性交付异步一次性 `session_watch`，支持单目标或多目标（`targets` + `mode: all|any|quorum`，面向多 subagent fan-in），注册后立即返回；条件满足/超时/异常后写入持久化 inbox/outbox 并按 notify 注入通知唤醒发起 session；默认 `notify:"auto"`（发起方 idle 启动新 turn、streaming 进 follow-up、compacting 等压缩结束后启动；离线保留 inbox，下次 attach/open 补投递），`notify:"none"` 供轮询；超时也按 notify 规则通知；WatchManager 带周期健康轮询（默认 2s），被动端删除/关闭/错误/**用户 abort** 等异常时：单目标默认 `fail_fast` 立即异常通知并自动取消/释放 lease；**多目标默认 `continue`**（异常目标通知并从观察中移除、进入 `failedTargets`，其余继续 all/any/quorum 聚合，最终 `partialFailure`/失败通知）；`onTargetError` 可显式覆盖。watch 归发起 session 所有，**发起方 turn abort 不取消已注册 watch**（显式 cancel 或 session 删除才取消）；默认配额 8 watch/64 全局、单 watch 最多 16 目标、默认超时 5 分钟/上限 1 小时、callback_hops 默认 4。
7. **`session_wait` 直接启用（多 subagent 同步编排定位）**：同步阻塞 `session_wait` 支持多目标（`targets` + `mode: all|any|quorum` + `quorum` + 多目标 lease/异常/超时/逐目标结果），与 `session_watch` 共享条件/健康/聚合语义；多目标默认 `continue`、用户 abort 算异常 `targetAborted`；调用方 cancel/timeout 只取消等待不取消目标；作为 RPC 与工具正式暴露（工具仍受 1A 默认关闭策略约束）；单目标简单问答用 `session_ask`，异步等待用 `session_watch`。
8. **完整 request/reply（一次性交付）**：`session_request` 支持单/多目标（`requests` + all/any/quorum）、持久化每目标 FIFO 请求队列、单 active request、信封 prompt、自动捕获最终 assistant 或显式 `session_reply`、超时/取消/目标 error/abort/closed 失败 reply、幂等键与 group 结果；多目标默认 `continue`，用户 abort 作为该目标失败/`targetAborted`；reply 通过持久化 inbox/outbox 推回发起方并按 notify 唤醒，A 无需 read；`session_request_status/cancel` 可查询/取消。
9. **统一持久化 ControlStore + Inbox/Outbox（一次性交付）**：request/group/reply/watch/inbox/outbox/dedup 全部原子持久化（先持久化再 accepted/唤醒），at-least-once 投递 + 稳定 ID 去重实现有效 exactly-once；离线 owner inbox 保留待 attach/open 后投递；serve 正常/异常重启按确定性规则恢复 queued/active request（未完成 active 终结为 server_restarted 失败 reply，不静默丢失/不重复执行）、watch 重算、inbox/outbox 重放；持久化失败拒绝创建。
10. **完美方案收束**：以 request/reply（结果回传）+ watch（异步观察）+ wait（同步多目标聚合）+ sync RPC（即时控制）为正交通道，共用持久化 inbox/outbox/通知投递/唤醒/配额/审计；watch 通知不伪装成 reply，reply 不依赖发起方 read；同步 `session_ask` 只是 request/reply 的按需短封装。
11. **工程实现约束（本次）**：一次性完整交付，不分阶段/不设 feature flag；新增两个 crate **`dipi-session-api`**（协议/DTO/trait，轻量无环）与 **`dipi-hub`**（持久化引擎/managers/SessionHub/transport-neutral RPC，可被外部 hub 嵌入，不依赖 `dipi-cli`）；`dipi-cli` 保持薄传输/TUI 适配；所有代码、测试、文档、Windows 交叉检查、musl 部署一次完成。
12. **不保留不必要的旧 attach 兼容**：serve v2 使用纯显式 `session_*` 命令；TUI/client/remote TUI 同版本同步迁移（7.3）；不再维护旧无目标 attach RPC 的兼容路由/别名；`session_open` 纳入本次；嵌入式单 session CLI/RPC 模式与本协议分离并保持可用。

---

## 14. 开发交接清单（给实现者 / 防遗漏审计）

本节是给实现 AI 的最终口径；实现前先通读 1–13 节，遇到与本节冲突时以本节+13 节确认记录为准（两者一致）。

### 14.1 本次范围一句话

在 dipi 的多 session `dipi serve` 中，新增完整的跨 session 控制/通信能力：**同步控制 RPC + 持久化异步 request/reply + 持久化异步 watch + 同步多目标 wait + 按需 session_ask + 持久化 inbox/outbox/ControlStore/重启恢复 + 全部 agent 工具与策略**；一次完整交付，不分阶段，不设 feature flag（`session_wait` 已启用）。新增两个库 crate：`dipi-session-api` + `dipi-hub`，可复用 `dipi-hub` 构建独立 hub。

### 14.2 不允许妥协/遗漏的硬性不变量

1. **持久化前置**：`session_request`/`session_watch`/reply/inbox 写入都先持久化（fsync/atomic）再返回 accepted 或发送唤醒；`storage_error` 时不得假装成功。serve 重启必须能按 6.9.3 恢复队列、未完成 active request 的 `server_restarted` 失败 reply、watch 重算/补通知、inbox/outbox 重放且稳定 ID 去重。
2. **每目标请求单 active + FIFO**：同一个目标 session 同时最多一个 active request；queued 按 FIFO dispatch；目标忙/压缩中排队；dispatch 与 idle 检查原子化；不会把多个 request 混入同一 turn。
3. **Reply 归属与认证**：reply 只能来自目标 active request 的自动捕获或目标 agent 的 `session_reply(requestId,result)`；校验 active 目标/sessionId/终态唯一性；Agent 只能访问自己的 inbox/request/watch；User RPC 不能冒充 `session_reply`；来源头/结构化 source 字段保留，user 级内容不提升 system 权限。
4. **无静默丢失**：watch/reply 通知先写 inbox/outbox；queue_full 保留 pending_delivery 重试/超时 `delivery_failed` 记录；离线 owner 保留 inbox（不启动后台模型）；session 删除/清理明确终结关联 request/watch/inbox；超时/取消/目标 abort/error/closed 都有确定性终态；watch 内存态/重启丢失必须消除（持久化恢复）。
5. **异常语义一致**：单目标默认 `fail_fast`，多目标默认 `continue`；用户 abort 算异常 `targetAborted`；异常判定先于条件判定且只计基线之后事件；多目标 partialFailure/quorum 不可达提前失败；`onTargetError` 可覆盖；watch 状态通知与 request reply 不混用字段/生命周期。
6. **阻塞边界清楚**：`session_watch` 立即返回、后台监听来自 Notify/revision + 健康轮询（默认 2s），不占调用方 turn/worker；`session_wait` 是显式同步多目标等待（阻塞调用方但取消不取消目标，不写后台 inbox 通知）；`session_ask` 是按需短同步 request/reply 封装（目标 idle 原子 dispatch、timeout/取消取消 request 不后台唤醒）。
7. **`session_wait` 已启用**：RPC 与工具正式暴露（工具默认仍全部关闭，见 1A），支持 `targets`+`all`/`any`/`quorum`+`until`+`timeoutMs`+`onTargetError`；不再写“保留但不启用”。
8. **工具默认全关（1A）**：默认工具保持 `read/bash/edit/write/cd/ask_user`；所有 `session_*`（含 request/reply/inbox/watch/wait/ask）默认关闭，需 `defaultTools`/策略显式启用；`allowedActions`/`allowedTargets` 对 Agent 生效；User RPC 保留现有鉴权权限；嵌入式无 `SessionControl` 返回明确工具错误。
9. **防环/调用链**：同步 `origin.chain`/`depth`（request/ask/send 共用）；异步回调 `callback_hops`（watch/reply 共用，默认上限 4）；watch/request 的 `PromptOrigin` 元数据、ToolContext 字段由服务生成不可伪造；`self_target`/cycle/depth/hops 拒绝。
10. **协议 v2 与 TUI 同步**：serve 采用纯显式目标 `session_*` v2 命令，不保留旧 attach 隐式命令兼容路由/别名；TUI/client/remote TUI/server/PTY/remote-host 测试在同一次交付中全部迁移更新；保留 snapshot/patch 事件、断线重连、remote host、HTTP/WS/cookie 鉴权、Windows named pipe、32MiB framing/worker 池行为和现有 TUI 交互体验；`dipi-cli` 不再自行维护 request/watch/inbox/store 逻辑。

### 14.3 明确不在本次范围（不要顺手实现/不要遗漏声明）

- `session_open` 已纳入本次实现（供 TUI `/resume`/sidebar 与 RPC 打开持久化 session）；不再作为 out-of-scope。
- 跨 `dipi serve` 实例/跨机器的 session 通信/分布式一致性：不做（仅同一 serve 内）。
- 嵌入式/单 session CLI 模式没有多 session hub：会话工具返回明确不可用，不改变嵌入式 `new_session`/`switch_session` 原地替换语义；嵌入式本地 RPC 命令路径与 serve v2 协议分离。
- 浏览器 Web UI：已移除，不再引入；不新增 TUI 专用模态/布局（异步消息以带来源头的 user 级消息进入现有渲染/ transcript；TUI 命令调用同步升级 v2 但展示行为保留）。
- 模型代答 `ask_user`、Agent 执行 delete/rename/改模型/改 cwd 等危险管理操作：不开放给 Agent。
- 流式事件订阅/SSE 增量回放（`sinceRevision` 增量事件）可作为后续优化，但不是本次交付；本次需要的是 durable inbox/outbox+轮询/快照已有能力。
- 不引入新的重型第三方依赖/新数据库；ControlStore 使用标准库+现有 serde/uuid/chrono/tokio，跨平台原子写/权限兼容。

### 14.4 容易遗漏的实现点（开发时逐项打勾）

- [ ] `session_wait` 的 RPC/工具/命令发现/策略 action/测试全部接入，不能沿用旧“disabled”分支。
- [ ] 持久化 request record 包含 prompt envelope、`requestId`/`groupId`/owner、baseline revision/messageCount、deadline、队列位置、幂等键；active 状态在 dispatch 前落盘。
- [ ] `AgentSession` 的 request prompt 自动捕获：turn settle 后取最后 assistant 文本；显式 `session_reply` 优先；turn error/aborted/目标 closed 都生成失败 reply；只在基线后事件生效。
- [ ] 每目标 session 的 request 队列在目标 idle+非压缩时原子 dispatch；目标 busy 排队；发生 timeout/取消/目标关闭时队列清理一致；组 any/quorum 成功时剩余 queued 取消、active 标 cancelled 而不 abort 目标。
- [ ] `session_reply` 工具对 `active_request_id`/sessionId/requestId 校验；User 调用 forbidden；重复同内容幂等/不同内容/已 finalize 拒绝；目标未启用 session_reply 时自动捕获仍可用。
- [ ] Watch 条件/健康轮询/lease/异常基线/continue/partialFailure/quorum impossible；用户 abort -> `targetAborted`；历史 error/abort 不算；`notify:none` 可查询；`session_watch_list/cancel` 访问控制。
- [ ] Reply/watch 统一 inbox/outbox：notify auto 的 idle/streaming/compacting/离线行为；queue_full pending_delivery 重试；inboxId/messageId 稳定去重；`session_inbox_list/read/ack` 的 owner/User 权限、截断/fullRef、保留期 GC。
- [ ] `session_ask` 使用 durable request：目标必须 live/idle 立即 dispatch（忙返回 busy 不排队），timeout/取消取消 request 并抑制后台通知，返回 `timedOut/cancelled`，不 abort 目标。
- [ ] `session_request` 的 `Requester::User` ownerSessionId 规则（Agent 固定调用方；User 未指定 owner 时 reply 仅 request status 可查不注入 session）；`session_watch` 的 `notifySessionId` 同理；`session_reply` 限制；inbox 越权 forbidden。
- [ ] TUI/client/server v2 协议全量迁移：所有命令显式 sessionId、`session_view_subscribe` 视图订阅、session_list/create/open/delete/rename/inspect/messages/send/abort/queue/compact/answer_question/models/thinking/commands/skills/mcp/files/attachments/bash/export 等映射到位；旧 attach 隐式路由/别名移除且相关测试替换；snapshot/patch 事件与 TUI 展示/交互行为保持；旧 session JSONL 可选 `source` 字段 `skip_serializing_if`。
- [ ] `dipi-hub` 不依赖 `dipi-cli`，`dipi-cli/src/server.rs` 委托 hub；`Hub`/`HubBuilder`/事件订阅/transport-neutral RPC 可供外部 hub 独立使用；`dipi-session-api` 无环依赖。
- [ ] 单 serve 写锁/ControlStore 权限 `0700`/`0600`/Windows fallback；损坏日志/快照恢复；fsync/atomic write；TTL/容量清理不破坏去重账本。
- [ ] 文档同步：`README.md`（协议/工具/配置/架构）、`AGENTS.md`（协议/安全/持久化/工具默认/不变量）、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md`、本设计文档状态改为已实现；`PARITY`/`TODO` 视需要更新。
- [ ] 交付验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 零警告、`cargo test --workspace`、`scripts/check_legacy_brand.sh`、PTY smoke、`cargo check/build --target x86_64-pc-windows-gnu`、musl release 部署 `~/.me/bin/dipi` 并重启 `dipi-serve.service` 验证。

### 14.5 交付完成定义（DoD）

- 所有上述 RPC/工具/持久化/恢复/策略/文档一次完成，无 TODO/占位/`unimplemented!()`；
- `dipi-serve` 与 TUI/远程客户端/Windows 构建不回归；
- 使用临时目录/HOME/mock LLM 测试，不调用真实模型 API、不改真实 `~/.dipi`；
- 代码提交并推送，工作树干净，部署新 musl 二进制并确认服务 active。

