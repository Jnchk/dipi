# dipi TUI/GUI 输入输出解耦架构设计

- Status: Target Architecture（非临时修复方案）
- 日期: 2026-12-29
- 性质: 架构设计文档（本 session 不改代码）

## 1. 目标

TUI/GUI 的职责严格限定为：

1. 接收用户输入（编辑、按键/鼠标、快捷键）；
2. 维护一个本地可渲染的会话视图模型；
3. 按帧渲染当前可见区域；
4. 向 serve 发送命令并接收/合并 serve 发布的状态更新。

agent 执行、工具执行、LLM 流式接收、会话持久化、compaction、队列管理等**只存在于 serve**。客户端不运行 agent 逻辑，不依赖 serve 的内部事件循环节奏，也不因为 serve 产生大量中间流式事件而失去输入/渲染能力。

“完美”的可定义目标不是“任何情况下永不卡顿”，而是满足下面的硬不变量：

- UI 线程**从不阻塞**在网络 I/O、磁盘 I/O、大 JSON 解析、全量 transcript 排版或同步等待 RPC 响应上；
- 单帧 UI 工作量只与**可见区域和本帧发生变化的可见项**相关，与历史总消息数、单条历史消息大小**无关**；
- 协议传输量与模型生成内容长度成**线性**关系，与 token/chunk 数量无关（不得按 delta 重传完整消息）；
- 客户端落后时，**volatile 流式更新可合并、可丢弃中间快照，控制事件不丢**；永远不会反向阻塞 serve 的 agent 执行；
- 用户输入立即可见（本地乐观回显），不等待服务端事件回环。

## 2. 可选路线与选择

实现输入输出解耦有两种根本路线：

### 路线 A：serve 输出预渲染展示流（dumb terminal 路线）

serve 直接生成 ANSI/文本行（或 GUI 专用的预渲染树），客户端只负责打印/绘制。

- 优点：客户端极薄。
- 缺点：
  - TUI 和 GUI 需要两套渲染输出；
  - 无法按客户端实际宽度/字体/主题/折叠状态适配；
  - 断线重连、多客户端、不同窗口尺寸、本地选区/搜索/复制都需要服务端理解客户端 UI 状态；
  - 客户端失去本地交互能力，所有 UI 状态都要回传 serve。

### 路线 B：语义状态模型 + 客户端投影渲染（推荐的目标架构）

serve 发布**语义会话视图模型**（消息、工具调用、thinking、状态、队列等），以快照 + 增量补丁的形式同步；每个客户端在自己的本地模型中维护同一份语义状态，TUI 渲染成 ANSI 行，GUI 渲染成控件。渲染完全属于客户端，serve 不关心终端宽度/主题/窗口。

- 优点：
  - TUI/GUI 共用同一语义协议与状态模型；
  - 客户端可独立做布局、虚拟滚动、折叠、选区、复制、搜索、主题；
  - 协议与展示解耦；
  - 同一份模型支持快照恢复、断线重连、多客户端同步。
- 代价：客户端需要实现一个状态投影/渲染层（这正是当前 TUI 已承担的角色，但需要重构成受约束的模型）。

**结论**：路线 B 是正确的长期架构选择，不是只为修当前卡顿的权宜之计；它定义了 serve 与客户端的稳定边界。路线 A 只在“只需要单一终端形态、不需要 GUI/本地交互”时才成立。

## 3. 目标架构

```
┌────────────────────────── serve ──────────────────────────┐
│ Agent runtime（会话、LLM 流、工具、持久化、队列）          │
│        │ 产生领域变更                                      │
│        ▼                                                   │
│ SessionStore（权威语义状态：items[]、元数据、revision）   │
│        │ 投影/补丁                                        │
│        ▼                                                   │
│ PerClientPublisher                                         │
│  - 控制事件：瞬时、保序、不丢                             │
│  - 流式更新：按项合并、按帧率/字节预算节流                │
│  - 慢客户端：合并/降级为最新快照，绝不阻塞 agent          │
└──────────────────────────┬────────────────────────────────┘
                           │ 快照 + 补丁（revision/seq）
┌──────────────────────────▼────────────────────────────────┐
│              dipi-client（TUI 与 GUI 共用）               │
│                                                           │
│  InputController ──► CommandSender ──► serve              │
│       ▲                  │                                 │
│       │                  │ 本地乐观条目（client op id）   │
│       ▼                  ▼                                 │
│  SessionViewModel（本地投影，带 item id/version）          │
│       │                                                   │
│       ▼                                                   │
│  RenderPlanner（按帧率取样、仅可见区域、增量缓存）         │
│       │                                                   │
│       ├──► TUI Renderer（ANSI 行/光标）                   │
│       └──► GUI Renderer（控件/虚拟列表）                  │
│                                                           │
│  网络任务：独立读写循环；解析后写入有界/可合并事件队列     │
└───────────────────────────────────────────────────────────┘
```

### 3.1 serve 侧：权威状态与智能发布

serve 的 `SessionStore` 保存权威语义状态，每个可展示项有稳定 `item_id` 和单调递增 `version`；会话有全局 `revision`（或单调 `seq`）。

协议消息类型（概念，不一定最终字段名）：

1. `attach_snapshot { session_id, revision, items[], meta }`
   - 用于首次 attach、切换/恢复、重连、客户端落后太多时重新对齐。
   - `items[]` 只包含语义项（user/assistant/tool/status/compaction/...），不是预渲染文本。

2. `patch { session_id, base_revision, revision, ops[] }`
   - `upsert_item { item_id, version, item }`：新建或整体替换一个项（用于不频繁的变化）；
   - `append_text { item_id, offset, text }` / `append_thinking` / `append_tool_output`：流式内容增量；
   - `item_status { item_id, status, ... }`：运行状态、duration、错误等；
   - `remove_item` / `meta` 等。
   - 所有 patch 幂等且基于 `revision`；客户端收到不连续 revision 时请求快照，不猜测。

3. 流式发布规则：
   - LLM 流式 delta 在 serve 内部汇总，**不会为每个 token 向每个客户端发送完整 `AssistantMessage`**。
   - 每个客户端连接有发布器，按“帧/时间预算”（例如 30~60Hz）把同一 `item_id` 的待发增量合并成一个 patch（文本拼接/thinking 拼接/工具输出拼接）。
   - 控制事件（MessageStart/End、ToolExecutionStart/End、AgentStart/End、错误、问题请求、队列更新）优先、保序、不合并丢弃。
   - 单个客户端发送队列有界；如果客户端消费过慢，流式增量可以合并成“最新内容快照 + revision”，再次落后则标记需要 snapshot；**丢弃中间流式快照，不影响权威会话状态，也不阻塞 agent**。
   - 服务端绝不因等待客户端而暂停 agent 执行。

这样协议数据量的上界是 O(文本长度 + 状态变化数)，而不是 O(文本长度 × delta 数)。

### 3.2 客户端侧：输入/状态/渲染三层分离

#### 输入层（InputController）

- 输入线程只负责把终端/窗口输入解码成语义输入事件，放入输入队列。
- 主循环每轮优先处理输入，不等待网络。
- 提交消息时立即在本地 `SessionViewModel` 插入一个带 `client_op_id` 的 pending user item（乐观回显，显示发送中/排队状态），无需等待服务端回传 `MessageStart(User)`。
- 服务端确认后按 `client_op_id`/server item id 对账：替换 pending item 或确认其 id，避免重复显示。
- 会话切换、新建、删除等命令通过异步命令任务发送；UI 立即显示 loading/pending 状态，不阻塞渲染与输入。

#### 模型层（SessionViewModel）

- 只由事件归约器修改：`apply_snapshot` / `apply_patch`。
- 每个 item 有 `id`、`version`、类型化内容（文本/thinking/工具调用/工具结果/状态等）。
- 流式更新只修改对应 item 的字段并推进 version；**O(patch 大小)**，不是 O(整个会话历史)。
- 维护 dirty 集合（item id 级别），不设“全 transcript 都 dirty”的全局标志。
- 维护本地 UI 状态（编辑器、选区、滚动、折叠、侧栏、通知、草稿）；这些状态完全本地，不回传 serve。

#### 渲染层（RenderPlanner + Renderer）

- 独立渲染节拍（如 30~60fps/终端帧预算 8~16ms），只从 `SessionViewModel` 读取并生成当前可见区域。
- 布局缓存以 `(item_id, version, width, fold_state, style_context)` 为 key；未变化项复用已布局行，**只对 dirty 且可见的项重新布局**。
- 与历史长度无关：100 条和 10 万条消息，单帧成本都由“视口高度 + 可见项变化量”决定。
- 用户输入、滚动、鼠标点击优先于后台更新批处理；每帧事件处理有最大时间预算，超出预算的流式更新留到下一帧，并且同类流式更新先合并。
- TUI 与 GUI 共用 `SessionViewModel`；差异只在 Renderer（ANSI 行 vs 控件虚拟列表）。

### 3.3 网络与线程模型

- 网络读写独立于 UI 渲染线程/主循环任务；读到的协议帧立即做轻量解析并进入有界/可合并 inbox，不直接调用渲染。
- 不可丢弃的控制事件走可靠队列；可合并的流式更新进入 per-item latest/delta 聚合槽。
- UI 主循环的循环顺序为：
  1. 处理输入（有预算）；
  2. 应用已到达的模型 patch（有预算；流式项先合并）；
  3. 处理本地 UI 状态（通知、动画、滚动）；
  4. 如到渲染节拍且有 dirty 可见项，渲染当前视口；
  5. 短暂 sleep/等待下一事件（不等待任何网络 RPC 完成）。
- 不存在“UI 主循环 inline await RPC”的代码路径；命令结果通过完成事件回写模型或通知。

### 3.4 会话切换与加载

会话切换不再是一个阻塞式动作，而是一次状态替换：

1. 输入触发 switch → 发送异步请求，UI 保留当前画面并显示 loading/禁用编辑（或缓存目标会话时直接切换展示）；
2. serve 返回目标会话的 `attach_snapshot`（或客户端本地缓存快照）；
3. 客户端在后台解析/构建新 `SessionViewModel`，完成后原子替换当前模型并刷新视口；
4. 旧会话的迟到 patch 按 `session_id` 丢弃；客户端只接受当前会话或缓存会话的 revision 合法 patch；
5. 整个过程不阻塞输入线程和渲染节拍；即使快照较大，解析可放到工作线程/异步任务，UI 显示 loading 而不是冻结。

### 3.5 重连/落后恢复

- 客户端只需保存最后应用的 `(session_id, revision)`；断线重连后请求 `attach_snapshot`，原子替换本地模型。
- 客户端发送队列中的命令带 `request_id`，连接断开时明确失败并反馈 UI，不留下永久 pending。
- serve 对慢客户端不保存无限事件（合并/截断）；任何客户端落后都可通过 snapshot 收敛。

## 4. 不变量（设计的核心）

任何实现只要满足以下不变量，就不会再出现“流式事件风暴拖死 UI”或“切换会话冻结”：

1. **职责隔离**：agent 运行时、会话状态只属于 serve；客户端只做状态投影、输入和渲染。
2. **线性协议**：流式内容按增量或合并快照发送，任何字符/状态变化最多传输常数次；禁止按 delta 重发完整消息或重复字段。
3. **服务端非阻塞**：慢客户端只能丢/合并自己的流式更新或等待 snapshot，不能反压 agent。
4. **客户端非阻塞**：UI 输入/渲染循环永不 inline await 网络、磁盘或大解析；网络/加载均在独立任务，有完成事件。
5. **有界单帧成本**：渲染成本 O(可见区域 + 本帧变化)，与历史大小和事件速率无关；单帧有时间预算和合并机制。
6. **模型与视图分离**：`SessionViewModel` 是纯状态（可复用、可测试、可共享 TUI/GUI），Renderer 是纯投影；模型更新不直接触发全量布局。
7. **乐观输入 + 对账**：用户提交立即显示；权威确认后按 id 对账去重。
8. **可恢复同步**：snapshot + revision/seq，任何落后/重连可收敛，不依赖事件流历史完整重放。

## 4.1 重连、慢客户端与上下文完整性保证

结论：**客户端不会因为慢或被合并丢弃流式 UI 更新而缺少一块上下文**。原因如下。

### 权威状态与 UI 投影分离

- 权威状态在 serve 的 `SessionStore` / 持久化会话 JSONL 中；客户端模型只是它的副本/投影。
- 流式 patch 只是带宽优化，不是上下文唯一的载体；任何时候任何客户端都能从 `snapshot` 重建完整视图。
- 慢客户端发布器的合并规则必须保证完整性：
  - 对同一 item 的连续 append 增量，若客户端暂时跟不上，合并为一个覆盖全部未发送文本的追加块（`append{offset, text}` 拼接所有未发 delta），不能丢弃任意一个 delta 内容；
  - 或者直接发送该 item 的最新完整内容自包含快照（`item.replace{content, version}`）；
  - 若某客户端队列溢出、无法可靠构造增量，则丢弃其后所有普通 patch，发送 `resync_required`，客户端丢弃本地模型并拉取完整 `snapshot`；
  - 控制事件不丢、保序。

所以“合并/丢弃”只作用于可再生的 UI 中间态，不会造成最终显示文本缺块。

### 无竞态 attach/reconnect 协议

每个 session 由一个串行 actor（或同一把短锁）持有模型与 `revision`。客户端 attach 时在同一临界区中原子完成：

1. 捕获 `snapshot(model, revision=R)`；
2. 注册该客户端订阅，从 `R+1` 之后的变更开始发送。

客户端流程：

1. 丢弃本地旧模型（如果是切换）或保留旧画面等待；
2. 收到完整 `snapshot@R` 校验后原子替换本地模型；
3. 收到 `patch{base_revision=R, revision=R+k}` 才应用；若发现 `base_revision` 不等于本地当前 revision（有缺口/服务端重连/丢帧），不猜测补丁，直接请求新 snapshot；
4. snapshot 传输中途断线则丢弃半截 snapshot 并重试，不在半截状态上应用补丁。

因为“抓快照 + 注册订阅”在会话 actor 内原子排序，不存在快照之后、订阅之前的更新缺口；TCP/UDS/ WebSocket 是有序可靠传输，之后的 patch 按 revision 顺序到达；任何间隙由 resync snapshot 收敛。

### TUI 退出后重开 / 断线重连

- TUI 退出不影响 serve 中的会话与 agent 执行；新 TUI 重连时按 session id/文件请求 `snapshot`，恢复到当前完整语义状态（消息、工具结果、流式中的 assistant 当前内容、队列、状态、compaction 边界等）。
- 若会话已不活跃被 prune，serve 从持久化 JSONL 重新加载会话并生成同一份 snapshot；不会被客户端本地状态影响。
- 本地只保留纯 UI 状态（草稿、布局、折叠等），即使丢失也不影响会话上下文。

### 区分：serve 进程自身崩溃/重启

- 客户端慢不会丢上下文，因为权威状态已完整保存在 serve/持久化文件。
- 若 **serve 自身崩溃** 在 assistant 流式生成中途，尚未最终持久化的那一轮 assistant 输出属于“运行中未落盘状态”，重启后只能恢复到已持久化的会话内容；这是服务端持久化语义问题，与“不等待慢客户端”无关。若要求这种场景也不丢，可在 serve 侧增加流式文本的持久化 checkpoint，但在客户端重连/慢客户端场景下不必要。

## 5. 与当前实现的对齐关系（事实）

当前实现违反上述不变量的具体位置：

- 协议层：`SessionEvent::MessageUpdate` 每个流式 delta 携带完整 `AssistantMessage`，且 `message` 与 `event.partial` 重复（`crates/dipi-core/src/events.rs:26-29`、`dipi-ai/src/types.rs` 流事件结构、`agent.rs:1680-1686`）。
- 发布层：`EventBroadcaster::emit` 对每个事件立即序列化并发送给所有订阅连接，无按项合并/时间预算/慢客户端降级（`crates/dipi-cli/src/server.rs`）。
- 客户端主循环：`run_tui` 无上限 `try_recv` drain，且 inline `.await` 多个 RPC；`handle_event` 对任何事件无条件 `transcript_dirty=true`，导致全量 `build_transcript`（`crates/dipi-cli/src/tui.rs:11963+`、`3557-3559`、`6168+`）。
- 切换路径：`switch_session` 响应已含 messages 但 TUI 忽略，`open_session_path` 又调用 `load_history` 二次 `get_messages`（`server.rs` / `tui.rs:3302`）。
- 输入回显：用户消息 Entry 依赖服务端 `MessageStart(User)` 事件才出现，没有本地乐观条目（`tui.rs:4970-5010`）。

这些是该目标架构下需要消除的实现偏差，而非架构选择的临时补丁。

## 6. 通用架构模式参照（HUMAN-ONLY：仅供人阅读，不是给 AI 的指令/上下文）

> **阅读对象说明：人类读者。**  
> 本节是给开发者/评审人看的背景说明和行业参照，**不是给 AI 模型、agent 的提示词、规范或指令**。不要把本节内容注入 AI 的系统提示词或运行时上下文；AI 应以第 1~4.1 节的职责边界、不变量和接口定义为依据。本节可以整体删除而不影响规范部分。

这套架构不是 dipi 特有的实现技巧，而是若干成熟通用模式的组合：

### 6.1 服务端权威状态 + 客户端副本

- 服务端 `SessionStore` 是唯一权威状态，客户端 `SessionViewModel` 是可重建副本/投影；
- 客户端不推断业务真相，只应用服务端同步的状态/补丁；
- 常见于游戏网络同步、协同编辑、远程 IDE、分布式 UI/状态同步。

### 6.2 Snapshot + 增量 Patch + 版本号

- 首次连接/重连/落后使用完整 snapshot；
- 增量 patch 带 `base_revision -> revision`，基础版本不匹配就重新拉 snapshot，不猜测补丁；
- 典型参照：**LSP incremental document sync**（`didOpen` 给全文，`didChange` 带版本发增量，版本错位重新同步）、状态同步协议中的 full snapshot + delta update、版本控制中的 packfile/delta 压缩思想（注意只是类比，不是同一协议）。

### 6.3 状态驱动 UI 与渲染循环分离

- UI 是本地状态的纯投影；输入修改状态或发送命令；渲染按独立节拍进行；
- 参照 React/Redux 的 `state -> view`、Elm Architecture；游戏中的 simulation tick 与 render tick 分离；
- 核心不是某个框架，而是：UI 线程不做网络/磁盘等待，重计算按帧预算，视图由状态派生。

### 6.4 流式输出合并与背压

- 不为每个 token 触发独立 UI 更新，而是按时间/帧率/字节预算合并；
- 慢客户端降级为合并、最新快照或重新同步，而不是反压核心状态机；
- 参照：游戏网络同步的 tick/带宽预算与快照插值、协同编辑器的远端更新批处理、监控/指标系统的聚合上报。

### 6.5 乐观 UI 更新与对账

- 用户输入立即在本地显示 pending 项；服务端确认后按 id/op_id 对账，失败则标记失败/重试；
- 参照 Web 前端的 optimistic update（React Query/SWR、聊天应用、表单提交）与游戏客户端的客户端预测（client-side prediction）。

### 6.6 重连 = 重新快照，不依赖完整增量重放

- 断线后重新 attach 时服务端给当前完整状态快照，再继续推增量；不需要客户端重放所有历史字节；
- 参照 tmux/screen 的 reattach（重绘当前屏幕状态而非重放历史输出）、远程 IDE 重连时的状态快照；
- dipi 的区别在于 snapshot 是语义会话模型（消息、工具项、状态），不是预渲染屏幕文本，因此 TUI 与 GUI 可以各自渲染。

### 6.7 边界与差异（避免误解）

- 这是通用模式组合，不是某个 RFC/标准协议；具体 item 粒度、revision 层级（会话级还是 item 级）、patch 批处理频率（30/60Hz 还是按字节）、队列容量等属于 dipi 自身设计，需要按实际负载确定。
- 这不是 CRDT/协同编辑架构：dipi 是单用户会话、命令由服务端串行化，不需要冲突合并；只需权威状态 + 版本化 patch。
- 这不是“事件溯源必须重放全部历史事件才能恢复 UI”：事件/JSONL 可用于持久化和审计，但客户端恢复上下文始终可以走 snapshot，不能要求客户端重放全部历史事件。
- 因此这些参照只能用于向人解释“为什么这样设计是合理的”，不能替代 dipi 自己的协议字段和不变量定义。
