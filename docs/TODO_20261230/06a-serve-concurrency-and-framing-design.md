# 06a：serve 传输层与并发调度完整方案（讨论稿）

针对 `06-serve-memory-connection-investigation.md` 的两个根因（帧上限不对称、每连接串行
RPC 队头阻塞）以及本轮复查发现的关联问题，给出一个从协议、调度、内存到可观测性的完整
方案。基线 `master` @ `c696052`。

> 2026-12-30 状态：**已完整实施**（统一 32 MiB 帧上限/有界读取、高/低优先级字节预算
> 出站队列、有序 normal dispatcher + 立即控制 lane、每连接/全局 worker 池、`compact`
> start/finish、全路径非阻塞 `abort`、snapshot 分批、`get_messages` 分页、attach/create/
> switch/new 响应去重、连接断开取消、RPC/队列/降级日志与测试）。详见
> `PROGRESS.md` / `SUMMARY.md` 与提交记录。

> 与 06 原文的差异（当前 HEAD 实测）：
> - `"compact"` 分支在 `server.rs` 已经 `tokio::spawn`（`c5299ab`），连接不会等压缩完成；
>   但 `modes::compact` 仍 await 完整压缩（只影响该请求自身响应时间），且 `abort` 仍要等
>   `is_streaming || is_compacting` 落定才返回。
> - `handle_value` 对其余命令仍逐个 `await`（`bash`、`switch_session`、`get_messages`、
>   `export_html`、工具类命令等）→ 队头阻塞仍在。
> - 发送路径混用 `try_send`（`ConnHandler::send`，满则静默丢响应）和 `send().await`
>   （spawn 出来的 compact）；`out_tx` 只按帧数 256 限制、不按字节限制，慢客户端下既可能
>   丢响应，也可能在极端大帧时占用远超预期的内存。
> - UDS 读行（`server.rs` / `backend.rs`）无上限；WS 超限直接 `None` 静默断连；服务端出帧
>   无大小检查；`attach_session`/`create_session`/`switch_session`/`new_session` 响应仍
>   附带完整 `messages`（与 snapshot 重复，会话大时响应可达数百 KB~MB 级）。
> - `Abort` 语义：`AgentSession::abort()` 取消 token 后 `while is_streaming ||
>   is_compacting { notified.await }`，在 provider 请求/工具取消不快的场景会拖长响应。

## 目标

1. 任意单条输入/输出帧在 UDS、Windows named pipe、WS 上都有**同一字节上限**，超限时明确
   报错/记录日志而不是静默断连或无界分配；内存分配有界。
2. 长 RPC 不再阻塞同连接上的读请求、控制命令和取消命令；顺序敏感命令保持因果顺序。
3. 慢客户端/大响应不会无界堆积内存，也不会静默丢失请求响应；流式视图落后时仍能按现有
   resync/degraded 机制恢复。
4. 会话变大时，snapshot/`get_messages`/`export_html` 等不再产生随历史线性增长的巨帧。
5. 连接断开时任务/缓冲区确定清理；需要留在会话里的操作（prompt/compact 等）继续运行，
   纯连接作用域操作被取消。
6. 有埋点和测试能证明上述性质。

## 1. 统一且有界的帧层（UDS / WS / named pipe）

### 1.1 统一常量与编码

- `MAX_WIRE_FRAME_BYTES`（建议 32 MiB，与现有 WS/HTTP 32 MiB 对齐；需大于合法 prompt
  最大负载 32 MiB − 64 KiB 加 JSON 外壳；可将 prompt 上限相应收紧或让单帧预算覆盖外壳）。
- 同一套有界行读取器用于：serve 本地连接、serve WS（含分片重组）、remote client
  `from_stream`（WS 与 UDS 都走它）、Windows named pipe。
- 读取实现改成增量 `fill_buf/consume`/`read` 到 `Vec`，到上限立即停止并返回
  `FrameTooLarge`，**不会**先分配/读完超限内容；WS 在分片累计前检查
  `fragmented.len() + payload.len() > MAX`，单帧长度头检查后按上限分配；重组用
  `String::from_utf8` 避免 `from_utf8_lossy` 额外拷贝和替换歧义。
- 超限行为：服务端尽量先回一条 `response_error(id, command, "Frame too large ...")`
  （若还能确认 id）或协议级 `error` 帧，带 `debug_log` 记录 `connection_id/bytes/limit`，
  然后关闭连接；客户端收到超限/畸形帧时记录明确原因并关闭（触发 TUI 自动重连逻辑）。
- 写出侧同样检查：writer 序列化后若 `bytes.len() > MAX_WIRE_FRAME_BYTES`：
  - 对请求响应（带 id）：改发结构化的 `response_error`（`Response too large: ...`），
    不发送超限 JSON；
  - 对 snapshot/patch 等流帧：触发 `degraded`/重新分段或明确错误，绝不让 WS 客户端
    在解析前静默断连；UDS 与 WS 行为一致。
- 服务端/客户端都不再使用无界 `BufReader::read_line`/`read_until` 装载单行（含
  `ws_writer_task` 读本端管道）。

### 1.2 有界字节预算队列（替代 `mpsc::Sender<Value>` 的帧数队列）

- 每连接出站队列同时按 **帧数 + 序列化字节预算** 限制（例如 256 帧或 4 MiB，取先到；
  大响应帧单独按 `MAX_WIRE_FRAME_BYTES` 计）。
- 分离两类队列（共享一个 writer 任务与总字节预算）：
  1. **控制/响应队列**（小帧、优先级高）：RPC 成功/错误响应、abort 确认、状态查询响应；
  2. **批量视图队列**（snapshot 批、patch）：按会话 revision 严格有序，可合并/丢弃后走
     resync。
- writer 优先排空控制队列，同时保证视图队列内部顺序；两个队列各自有字节上限。
- 请求响应**禁止静默丢弃**：`try_send` 仅用于可丢的流式视图帧（满则标记 degraded）；
  RPC 响应使用带超时/背压的入队；若客户端持续不读导致预算耗尽，则关闭连接并携带明确
  错误原因（而不是丢响应让客户端 pending 永远挂住）。
- `EventBroadcaster::emit` / publisher：保持现有 128 输入、16ms 合并；每个订阅者的输入
  用 `Arc` 共享 ops 避免深拷贝；输出按字节预算写入，慢订阅者触发 resync 而不是堆积。
  清理/释放大缓冲（snapshot 批、fragmented）后及时 drop/`shrink`。

## 2. 请求执行模型：控制优先 + 顺序屏障 + 有界工作池

把当前单循环 `handler.handle_value(value).await` 改为分层调度：

### 层 A：控制面（立即处理，永不排队等长操作）

- 命令：`ping`、`abort`、`abort_bash`、`abort_retry`、`answer_question`、
  `clear_queue`、`cancel_queue_item`、`request_snapshot`、`shutdown`（以及 `init_client`
  这类轻量连接幂等设置）。
- 由连接 actor/scheduler 内联快速处理，只做锁内状态修改/置 cancel token/发回复，不 await
  长任务。
- **`abort` 立即返回**：`AgentSession` 增加同步/近似同步的 `request_abort()`（置所有
  cancel token 后即返回，不等 run/compaction 落定）；协议 `abort` 响应改为
  `{accepted:true}`（或保持字段同时立即返回），状态由已有事件/liveState/`get_state`
  反映。若确需等待落定的调用方改用轮询/事件或单独 `abort_and_wait`；当前 TUI 不依赖
  abort 响应等到结束，Embedded/RPC 测试同步调整。
- `compact`：拆成 `start_compaction`（检查/置 `is_compacting`、spawn 后台任务、立即
  返回 `started:true` + 可选 compactionId）与完成事件（已有 `CompactionStart/End`、
  `LiveState.compaction`、`compaction_result`）；`modes::compact` 的同步语义只保留给
  需要 await 结果的内部/RPC 调用或提供独立命令；serve 的 `compact` 立即返回，不再占
  worker 槽等待 LLM。
- `abort`/`answer_question` 任何时刻可达，即使同连接在跑 `bash`、`export_html`、
  `switch_session` 或大响应序列化。

### 层 B：连接/附件状态屏障（保持因果顺序，不阻塞控制面）

- 会改变当前连接 attachment/subscription 的命令：`init_client`、`create_session`、
  `attach_session`、`new_session`、`switch_session`（以及 `list_sessions` 这种未 attach
  时用 launch cwd 的快查询可按只读处理）。
- 用 per-connection 串行链（`async` 屏障）按到达顺序执行，结果按 id 回复；后续需要
  attachment 的请求先等待其到达前最后一个屏障完成，再拿 `entry` 快照执行。这样
  `new_session` → `prompt` 仍严格先建/切会话再提交，但慢的 `switch_session`（读大文件）
  不会阻塞 `ping`/`abort`/`request_snapshot` 或同连接其他不依赖它的操作。
- 屏障任务不再直接占用读循环；所有状态（`entry`/`subscription_id`）由 actor 独占，
  子任务只拿克隆后的 `Arc<SessionEntry>` 和回复 sender，避免竞态。

### 层 C：会话/重命令工作池（有界并发，不阻塞其他请求）

- 全 server 一个有界 worker 池（`Semaphore`，如 64）+ 每连接重并发上限（如 4）+ 每连接
  有界排队（如 16，满则返回 `Server busy, retry later` 结构化错误，不无限 spawn）。
- 独立重命令进入 worker：
  - `bash`（RPC 工具执行；可取消 token，连接断开按规则取消）；
  - `export_html`（大输出走分页/文件或流式响应，不产生巨帧）；
  - `reload_resources`、`fork`、`clone`、`delete_session`（磁盘/IO 重操作）；
  - `get_messages` 分页查询、`read_attachment`（大文件读取）等可并发只读。
- 会话内**变更顺序**：同一会话的轻量变更命令（`prompt`/`steer`/`follow_up`/`set_model`/
  `set_thinking`/`set_cwd`/`set_auto_*`/`clear_queue` 等）通过每会话的命令队列/互斥按
  到达顺序快速接受；`prompt` 的 `AgentSession::submit` 本身是快速返回 `started/queued`，
  不等待整轮生成。`compact` 的 start 操作同样快速入队。避免两个 `prompt` 并发抢占
  `is_streaming` 产生顺序颠倒；读命令不进入该队列（只读快照/加锁读取）。
  - 具体实现优先在 `SessionHub`/`SessionEntry` 增加 per-entry `tokio::sync::Mutex`
    （或 mpsc actor）串行化变更入口，accepted 后立即返回；耗时执行仍在 agent run loop
    /后台任务中。
- `abort`/控制面绕过层 C 直接置 cancel token，不等待队列。

### 连接关闭语义

- 读端 EOF/写失败/关闭 → 取消连接级 token：
  - 停止读循环、丢弃未派发请求（按 id 回错误无意义则直接结束）、撤销订阅；
  - 取消连接作用域的 worker（`bash`、`get_messages`、`export_html` 等纯 RPC），释放
    大缓冲；
  - 保留会话作用域的已接受操作（已提交 prompt、已启动 compact）继续运行并写会话状态/
    事件，符合 TUI 断开后会话继续执行的语义；
  - writer 不依赖"所有 sender 都 drop"才退出：显式关闭信号 + 取消 token，避免 spawn 任务
    持有 `out_tx` 让 writer 悬挂。

## 3. 大响应/大快照不再随会话线性增长

### 3.1 流式分块 snapshot

- 用 `snapshot_begin { sessionId, revision, meta }` +
  多条 `snapshot_items { revision, items: [...] }`（按序列化字节分批，如每批 ≤ 1 MiB /
  ≤ 256 项；单个超大 item 支持 `snapshot_item_chunk` 按字段/字节切片，或收紧单条内容
  上限并在输入校验阶段保证单 item 可容纳） + `snapshot_end { revision, itemCount }`
  取代单个巨型 `snapshot` 帧。
- 订阅建立时由该订阅的 publisher 队列第一条输入触发分批发送（仍经过有界输出队列）；
  快照期间产生的新 patch 排在 `snapshot_end` 之后（按 revision 顺序），客户端在
  `snapshot_end` 前在 staging `SessionViewModel`/pending buffer 中组装，结束后原子切换，
  再按 base_revision 顺序应用 patch。若客户端缓冲超预算或 revision gap，仍可
  `request_snapshot`/resync。
- 服务端不一次性 `serde_json::to_string` 整个巨型 snapshot；按 item 序列化，降低峰值。

### 3.2 响应/查询分页与去重

- `get_messages` 增加分页参数（`limit`/`cursor` 或 `before`/`after`，响应带 `nextCursor`
  与 `hasMore`，默认页大小有界）；会话历史仍可完整读取但分页流式拉取。
- `attach_session` / `create_session` / `switch_session` / `new_session` 响应不再附带
  完整 `messages`（新 TUI 已通过 snapshot/patch 获取）；需要消息的调用方用分页
  `get_messages`；如仍有调用方需要旧形状，按 capability 协商请求 `includeMessages`，
  避免默认复制大数组。
- `export_html`：写入导出文件返回路径，或按页/分块响应；`read_attachment` 的图片最大
  ~10 MiB 原始 → base64 ~13.4 MiB，低于 32 MiB 帧上限，保留但受写出帧检查保护；
  `read_file` 512 KiB 已有界。任何响应超过帧上限都转成明确错误或分页，而不是静默断连。

## 4. 可观测性与测试

### 埋点（`DIPI_DEBUG_LOG` 已有结构化日志）

- 每条 RPC：`command`、`duration_ms`、响应字节数、成功/错误（长于阈值或出错时记录，
  避免刷屏）；连接关闭原因（EOF/oversized/response_too_large/slow_client）。
- 队列深度/字节预算触顶、worker 池等待/拒绝次数、snapshot 批次数与总大小、
  degraded/resync 次数。
- TUI 主循环关键耗时（select 迭代、render、patch 处理）用于排查用户第 6 条
  `Waiting for model` 卡顿。

### 测试清单

- 帧层：UDS 超长行、WS 单帧超限、WS 分片累计超限（在到达上限时中止且不分配超限内存）、
  客户端超限帧记录明确错误；服务端响应超限转结构化错误而非静默断连。
- 并发/顺序：`bash sleep 3` 进行中 `get_state`/`ping` 在 <100ms 返回；`compact` 中
  `abort` 立即返回并取消压缩；`new_session` → `prompt` 保持顺序且 `new_session` 慢时
  `ping` 仍即时；两个 `prompt` 并发保持到达顺序；worker 并发上限/拒绝有界。
- 快照/分页：大历史 snapshot 分块重建与直连一致，快照期间到达 patch 顺序正确；
  `get_messages` 分页遍历完整；连接断开后任务/缓冲清理、无 out_tx 悬挂。
- 慢客户端：不读响应的连接不会无限占内存、响应不静默丢失、最终明确断开并可重连。
- 跨平台：Windows named pipe 与 UDS 共用帧层测试；`cargo check --target
  x86_64-pc-windows-gnu`。

## 实施顺序建议

1. 统一有界帧读取/写出 + 字节预算队列 + 明确错误/日志（独立、收益大）。
2. `abort` 非阻塞 + `compact` start/finish 拆分 + 控制面优先。
3. 分层调度（attachment 屏障 + 有界 worker + 每会话变更顺序）。
4. snapshot 分块 + `get_messages` 分页 + attach/new/switch 响应去重 + export 处理。
5. 埋点、压测/集成测试、文档（README/AGENTS/DECISIONS 等）。
