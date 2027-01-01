# dipi 仓库结构治理与理想拆分方案

> 状态：已完成（2027-01-01；不保留旧 Rust 路径兼容层）
> 适用范围：workspace crate 边界、超大生产文件拆分、巨型方法重构、测试文件结构
> 原则：按职责和依赖方向切分；不好拆就重构，不为兼容旧模块路径保留 wrapper/re-export；用户可观察行为、协议语义和测试断言不因结构重构而改变。

---

## 1. 判定标准

### 1.1 合理

一个文件或 crate 满足以下条件即视为合理：

- 一个文件对应一个清晰领域（一个 provider、一个工具、一个 transports、一个纯展示模块等）。
- 对外 API 与内部实现有明确边界，不依赖上层 crate。
- 单一职责；函数长度可读；修改一个功能不需要同时理解多个无关子系统。
- 约 800～1,100 行以内且职责集中的文件，不因为行数强拆。

### 1.2 不合理

出现以下任一情况即视为不合理，需要拆分或重构：

- 一个文件混合多个子系统（例如“存储 + 上下文投影 + 导出 + 路径安全”）。
- 一个类型承担过多职责（god object / facade 直接变成所有逻辑的容器）。
- 一个函数/方法达到数百上千行，包含巨型 `match` 或“一次画完整屏”。
- 持久化格式、协议分派、业务运行逻辑和展示层混在同一文件。
- 测试文件变成全仓库测试大杂烩，无法按领域定位和扩展测试。

> 本方案不要求兼容旧的内部 Rust 模块路径。允许删除旧 re-export、thin wrapper 和兼容模块，直接更新全部调用点与测试。

---

## 2. 当前结构判定

### 2.1 不合理的大文件（必须拆分或重构）

| 文件 | 当前行数 | 问题 | 目标结构 |
|---|---:|---|---|
| `crates/dipi-core/src/agent.rs` | 3,724 | `AgentSession` 是 god object：状态、队列、运行循环、重试、工具执行、压缩、模型/thinking、状态查询、导出、entry/tree 全部在一个 impl | 拆 `agent/` 模块，并把 `AgentSession` 重构成薄 facade + 子系统（见 4.2） |
| `crates/dipi-core/src/session.rs` | 2,718 | JSONL 格式/迁移、路径安全、持久化/prune、上下文投影、token 估算、目录扫描、HTML 导出混在一起 | 新建 `dipi-session` crate，拆 `types/store/catalog/context/export`（见 4.1） |
| `crates/dipi-hub/src/control.rs` | 2,506 | `SessionControl for Hub` 单个 impl 横跨 send/queue/request/reply/watch/wait/ask/inbox | 拆 `control/` 领域模块，按控制面重构处理逻辑（见 4.3） |
| `crates/dipi-cli/src/server.rs` | 2,300 | serve 参数、OutQueue、连接、HTTP 鉴权、WebSocket、idle prune、shutdown 混合 | 新建 `dipi-serve` crate，拆 `serve/` 模块（见 4.4） |
| `crates/dipi-hub/src/engine.rs` | 1,792 | recovery、请求调度、watch 评估、inbox 投递、聚合、清理混合 | 拆 `engine/{recovery,requests,watches,inbox,aggregation,cleanup}.rs` |
| `crates/dipi-tui/src/app/rpc.rs` | 1,700 | 后台任务、RPC 结果大分派、slash 命令大分派、附件、prompt、payload 校验混合 | 拆 `app/rpc/{background,results,slash,attachments,prompt}.rs`，消除 700 行级 giant match |
| `crates/dipi-tui/src/app/input.rs` | 1,601 | 键盘、鼠标、modal、自动补全、选择、搜索、剪贴板混合；`handle_key` 约 595 行 | 拆 `app/input/{key,click,modal,autocomplete,selection,search,clipboard}.rs`，按输入模式分派 |
| `crates/dipi-client/src/view_model.rs` | 1,580 | 类型、snapshot/patch 协议、reducer、事件转换、fingerprint 混合 | 拆 `view_model/{types,snapshot,patch,reducer,events}.rs`，`record_event` 按事件族重构 |
| `crates/dipi-client/src/modes.rs` | 1,558 | print/json/rpc 模式、workspace 文件访问、附件读取、RPC 命令分派混合；`dispatch_command` 约 650 行 | 拆 `modes/{print,json,rpc}.rs` + 独立 `workspace.rs` + `rpc_dispatch/` 处理模块 |
| `crates/dipi-mcp/src/client.rs` | 1,484 | JSON-RPC 类型、stdio 传输、Streamable HTTP、会话管理、请求分发混合 | 拆 `mcp/client/{types,jsonrpc,stdio,http,session}.rs` |
| `crates/dipi-hub/src/rpc.rs` | 1,419 | `dispatch_rpc` 单函数约 1,000 行，巨型 match | 拆 `rpc/{mod,session,control,workspace}.rs`，每个命令组独立处理器 |
| `crates/dipi-tui/src/app/events.rs` | 1,352 | session event、view snapshot/patch、history、compaction、optimistic reconciliation 混合 | 拆 `app/events/{history,view,patch,compaction}.rs` |
| `crates/dipi-tui/src/transcript/render.rs` | 1,152 | phase/tool/thinking/output/synthetic tool/user prompt/entry 渲染混合 | 拆 `transcript/render/{phase,tool,thinking,prompt,entry}.rs` |
| `crates/dipi-tui/src/render/mod.rs` | 788 | 文件不算巨大，但 `render()` 单方法约 748 行，属于“一个方法渲染整屏” | 重构为 `render/{mod,frame,header,transcript,editor,overlays}.rs`，`render()` 只做同步状态、构建帧、输出 diff |
| `crates/dipi-skills/src/lib.rs` | 975 | 单文件 crate：frontmatter、目录发现、prompt templates、格式化混合 | 拆 `lib.rs` + `frontmatter.rs`、`discovery.rs`、`templates.rs`、`format.rs` |
| `crates/dipi-cli/tests/integration.rs` | 11,008 | 68 个集成测试和全部 helper 堆在一个文件 | 拆 `tests/integration/main.rs` + `common.rs` + 按领域测试模块（见 5.2） |
| `crates/dipi-tui/src/tests.rs` | 9,384 | 136 个 TUI 测试堆在一个文件 | 保持 `tests.rs` 入口，拆 `tests/{editor,selection,markdown,transcript,notifications,render,state,sessions,perf,golden}.rs` |

### 2.2 合理、应保留的文件

以下文件行数偏大但职责集中，不需要为了拆而拆，更不应拆成独立 crate：

- `crates/dipi-ai/src/types.rs`（937）：统一协议/消息类型。
- `crates/dipi-ai/src/api/*.rs`（650～790）：一个 provider 一个文件，边界正确。
- `crates/dipi-core/src/model_registry.rs`（1,064）：模型配置/凭证解析/过滤，单一领域。
- `crates/dipi-core/src/{compaction,context,config,events,tools_registry,commands,messages}.rs`：均低于约 1,100 行且职责集中。
- `crates/dipi-client/src/backend.rs`（1,044，生产约 780）：本地/远程会话后端与协议适配。
- `crates/dipi-client/src/{ws,terminal_caps,cli,tui_config,debug_log,local_ipc,framing}.rs`。
- `crates/dipi-client/src/presentation/*`：已按 attachments/command_list/markdown/session_text/tool_summary 拆好。
- `crates/dipi-tools/src/{bash,search,edit,read,session}.rs`：按工具分开；`session.rs` 988 行属于 session_* 工具族，可接受。
- `crates/dipi-hub/src/{hub,store,broadcaster}.rs`：Hub 生命周期、ControlStore、事件广播，单职责。
- `crates/dipi-mcp/src/{manager,config}.rs`。
- `crates/dipi-tui/src/{editor,markdown,transcript/mod,app/mod,runtime}.rs`：拆分后已在可维护范围。
- `crates/dipi-cli/src/{main,doctor,web_auth}.rs`：`web_auth.rs` 随 `dipi-serve` 迁移。

---

## 3. 目标 Crate 架构

### 3.1 理想 workspace 布局

```text
crates/
  dipi-ai/              # 模型/消息/usage/provider 客户端（保持现有边界）
  dipi-session/         # 新增：session JSONL 格式/存储/目录/上下文投影/导出
  dipi-core/            # AgentSession 运行时、配置、compaction、context、model registry、tools registry
  dipi-session-api/     # 跨 session 控制协议 DTO/trait（保持现有边界）
  dipi-hub/             # Hub 引擎、控制面、ControlStore、broadcaster、transport-neutral RPC
  dipi-serve/           # 新增：daemon 传输/鉴权/HTTP/WS/IPC/连接/背压/生命周期
  dipi-client/          # 客户端传输/backend、CLI 模式、view model、presentation、debug_log
  dipi-tui/             # 终端 UI
  dipi-cli/             # 仅二进制入口：main、doctor、模块装配
  dipi-mcp/             # MCP 客户端/配置/manager
  dipi-skills/          # skills 发现/解析/template
  dipi-tools/           # 内置工具
```

### 3.2 依赖方向

```text
dipi-cli
  ├── dipi-serve ────> dipi-hub ────> dipi-core ────> dipi-session ────> dipi-ai
  ├── dipi-tui ──────> dipi-client / dipi-core
  ├── dipi-client ───> dipi-core / dipi-ai
  └── dipi-hub / dipi-mcp / dipi-ai

dipi-core ──> dipi-tools / dipi-skills / dipi-mcp / dipi-session-api / dipi-session / dipi-ai
dipi-hub  ──> dipi-session-api / dipi-client / dipi-core / dipi-mcp / dipi-ai
dipi-serve -> dipi-hub / dipi-client / dipi-ai
```

约束：

- 下层 crate 不得依赖上层 crate：`dipi-session` 不依赖 `dipi-core`；`dipi-core` 不依赖 `dipi-hub`/`dipi-serve`/`dipi-tui`/`dipi-cli`。
- `dipi-cli` 不承载任何 daemon 传输或 TUI 实现，只做入口、doctor 和装配。
- 不保留旧路径兼容层：`dipi-cli::tui`、`dipi_cli::server` 等旧 re-export 在重构时直接移除，调用方改到新 crate。

### 3.3 不拆成独立 crate 的边界

| 候选 | 处理 | 原因 |
|---|---|---|
| `dipi-presentation` | 保留为 `dipi-client::presentation` 模块 | 已在 client 内按功能拆好；拆 crate 会为 `commands`、`home_dir`、`default_session_title` 再制造小 crate 链，结构更碎 |
| `dipi-control-store` | 保留为 `dipi-hub::store` 模块 | 只服务 hub 控制面，没有自然的外部复用边界；内部拆模块即可 |
| `dipi-view-model` | 保留为 `dipi-client::view_model` 模块 | 与 client 协议/backend 紧密配套；内部拆模块即可 |
| 每个 provider / 每个 tool 单独 crate | 不做 | 一个 provider/tool 一个文件已经足够清晰，拆 crate 只增加 Cargo 噪声 |

---

## 4. 重点重构设计

### 4.1 新建 `dipi-session` crate

来源：`crates/dipi-core/src/session.rs`。

目标文件树：

```text
crates/dipi-session/src/
  lib.rs
  types.rs      # SessionHeader, SessionEntry, SessionInfo, SessionContext, CURRENT_SESSION_VERSION
  store.rs      # SessionStore：JSONL 读取、原子写入、rewrite、append、prune、权限
  catalog.rs    # 目录编码、list/parse/resolve、path 校验、session 标题/查找
  context.rs    # build_session_context、消息投影、token 估算
  export.rs     # HTML 导出
  paths.rs      # normalize_path 等最小路径工具（session 所需）
  tests/        # 按 store/catalog/context/export 拆测试
```

重构要求：

- `SessionManager` 保留为 facade，内部委托 `SessionStore` / `SessionContextBuilder` / catalog 辅助函数，不再自身实现所有细节。
- 上下文投影、token 估算和存档格式分离；导出 HTML 不混入存储实现。
- `dipi-core`、`dipi-client`、`dipi-hub`、`dipi-cli` 直接依赖 `dipi-session`。
- 删除 `dipi-core::session` 旧模块路径，不保留兼容层。

### 4.2 重构 `dipi-core` Agent runtime

来源：`crates/dipi-core/src/agent.rs`。

目标文件树：

```text
crates/dipi-core/src/agent/
  mod.rs          # 公开类型 re-export；AgentSession 薄 facade
  types.rs        # EventBus, PromptOrigin, QueuedPrompt, LiveState, PromptRunResult, ...
  state.rs        # 内部会话状态、模型/thinking/配置、cwd、live state
  queue.rs        # steering/follow-up 入队、取消、pending 限制、queue update
  run.rs          # submit/prompt/run_loop/stream/retry/abort/continuation
  tools.rs        # tool definitions、execute_tool_batch、ask_user/cd/mcp prompt
  compaction.rs   # 自动/手动压缩、状态持久化、overflow 重试衔接
  view.rs         # messages/state/stats/entries/tree/export/commands/last assistant
  tests/          # persistence/switch/abort/compaction/queue 回归测试
```

重构要求：

- 先抽纯数据与事件类型，再抽状态与队列，最后把运行循环和工具/压缩逻辑移到子系统；`AgentSession` 仅保留公开 API 与组合。
- 子系统持有明确内部状态，不与展示层或协议 DTO 混合。
- 保持现有并发语义：锁顺序、abort 作用域、持久化失败处理、队列 settle/enqueue 原子性、compaction 与 streaming 互斥语义不变。

### 4.3 重构 `dipi-hub`

目标文件树：

```text
crates/dipi-hub/src/
  control/
    mod.rs
    send.rs
    request.rs
    reply.rs
    watch.rs
    wait_ask.rs
    inbox.rs
    records.rs
  engine/
    mod.rs
    recovery.rs
    requests.rs
    watches.rs
    inbox.rs
    aggregation.rs
    cleanup.rs
  rpc/
    mod.rs
    session.rs
    control.rs
    workspace.rs
    params.rs
  store.rs        # 保持 hub 内部，按需拆 store/ 目录
  hub.rs
  broadcaster.rs
  runtime.rs
```

重构要求：

- `SessionControl for Hub` 不再作为单文件巨型 impl；按领域拆成处理器模块，共享参数校验/store 事务 helper。
- `dispatch_rpc` 不再是大 match；按命令族拆处理器并统一 response/error 构造。
- `engine` 按“恢复 / 请求 / watch / inbox / 聚合 / 清理”拆开，处理函数与执行顺序保持明确。
- `ControlStore::mutate` 仍是唯一控制状态变更入口，拆分不得引入绕过事务的写路径。

### 4.4 新建 `dipi-serve` crate，收缩 `dipi-cli`

来源：`crates/dipi-cli/src/server.rs` + `crates/dipi-cli/src/web_auth.rs`。

目标文件树：

```text
crates/dipi-serve/src/
  lib.rs
  options.rs      # ServeOptions、帮助文本、参数解析
  outbox.rs       # OutFrame/OutQueue、背压、序列化边界
  connection.rs   # ConnState/ConnHandler、路由、本地 IPC 连接
  http.rs         # HTTP 请求解析、/health、/auth/*、令牌/鉴权
  ws.rs           # WebSocket 连接、帧处理
  lifecycle.rs    # run_serve、status、stop、idle prune、shutdown
  web_auth.rs     # AuthState/票据/cookie
  tests/          # outbox/http/ws/auth/status-stop 测试
```

`dipi-cli` 最终只保留：

```text
crates/dipi-cli/src/
  main.rs         # 解析入口、调度 doctor/serve/TUI/CLI 模式
  doctor.rs       # 配置/终端/MCP/serve/debug_log 检查
```

删除 `crates/dipi-cli/src/runtime.rs` 这类薄 wrapper，调用方直接使用 `dipi-hub::runtime::setup`；删除旧 re-export 兼容模块并更新集成测试依赖。

### 4.5 重构 `dipi-client`

目标模块结构：

```text
crates/dipi-client/src/
  lib.rs
  backend/            # backend.rs 若继续增长可再拆 local/remote
  ws.rs
  local_ipc.rs
  framing.rs
  cli.rs
  tui_config.rs
  debug_log.rs
  terminal_caps.rs
  presentation/
    attachments.rs
    command_list.rs
    markdown.rs
    session_text.rs
    tool_summary.rs
  view_model/
    mod.rs
    types.rs
    snapshot.rs
    patch.rs
    reducer.rs
    events.rs
  modes/
    mod.rs
    print.rs
    json.rs
    rpc.rs
    workspace.rs      # list/search/read/attachment payload/worktree 限制
    rpc_dispatch/
      mod.rs
      prompt.rs
      session.rs
      state.rs
      tools.rs
      messages.rs
    response.rs       # response_success/error 等
```

重构要求：

- `dispatch_command` 的 650 行 match 改为按命令族分派，命令参数解析和响应构造独立。
- `view_model::record_event` 按事件类型拆分 reducer 处理器，纯状态机边界不变。
- workspace 文件系统操作从 `modes.rs` 抽离，不再和 CLI 输出模式混在一起。
- `presentation/` 保持模块内聚，不新建 crate。

### 4.6 重构 `dipi-tui`

目标模块：

```text
crates/dipi-tui/src/
  app/
    mod.rs
    events/
      mod.rs
      history.rs
      view.rs
      patch.rs
      compaction.rs
    sessions.rs
    rpc/
      mod.rs
      background.rs
      results.rs
      slash.rs
      attachments.rs
      prompt.rs
    input/
      mod.rs
      key.rs
      click.rs
      modal.rs
      autocomplete.rs
      selection.rs
      search.rs
      clipboard.rs
    notifications.rs
  render/
    mod.rs            # orchestrator: sync state, build frame, diff/output
    frame.rs          # frame emit/diff helpers
    header.rs         # header bar
    overlays.rs       # notification/terminal-cap overlays
    layout.rs
    footer.rs
    sidebar.rs        # sidebar + right panel rendering helpers
    modal.rs
    ansi.rs
  transcript/
    mod.rs
    render/
      mod.rs
      phase.rs
      tool.rs
      thinking.rs
      prompt.rs
      entry.rs
    activity.rs
  tests.rs            # 仅声明测试模块
  tests/
    editor.rs
    selection.rs
    markdown.rs
    transcript.rs
    notifications.rs
    render.rs
    state.rs
    sessions.rs
    perf.rs
    golden.rs
```

重构要求：

- `handle_rpc_result`、`handle_slash_command`、`handle_key`、`handle_event` 改为“解析分派 + 领域处理器”，不再保留单个 600～700 行 match 方法。
- `render()` 不再逐段堆在单方法里：拆出 frame 构建、header、transcript、editor、overlay 的构建函数，`render()` 只负责同步状态、计算布局、对比上一帧并写出 diff。
- 所有重构保持 ASCII/ANSI 输出、布局、键位、鼠标命中、折叠和复制行为不变；用现有 136 个单测 + golden + PTY smoke 锁定行为。

### 4.7 `dipi-mcp` 与 `dipi-skills`

```text
crates/dipi-mcp/src/client/
  mod.rs
  types.rs
  jsonrpc.rs
  stdio.rs
  http.rs
  session.rs

crates/dipi-skills/src/
  lib.rs
  frontmatter.rs
  discovery.rs
  templates.rs
  format.rs
```

- 只拆内部模块，不新建 crate。

### 4.8 测试文件结构

`crates/dipi-cli/tests/integration/`：

```text
main.rs
common.rs           # TestEnv, MockLlm, mock SSE/HTTP helper, fixtures
cli_modes.rs        # help/print/json stdin/attachments
providers.rs        # OpenAI/Anthropic/Google/Responses/mock tool loop
sessions.rs         # persistence/resume/fork/clone/export/compact/cwd
tools.rs            # builtin tools/MCP/skills/approval
serve.rs            # UDS/HTTP/WS/shared session/remote host/status-stop
serve_control.rs    # v2 protocol/control store/recovery/watch/inbox/policy
tui_pty.rs          # PTY smoke 与真实二进制 TUI/remote 流程
```

`crates/dipi-tui/src/tests/`：

```text
mod.rs（tests.rs 声明入口）
editor.rs           # 编辑器/CJK/光标/选择
selection.rs        # 复制/剪贴板
markdown.rs         # Markdown/表格/链接
transcript.rs       # phases/folds/thinking/tools/compaction
notifications.rs    # 通知与状态分类
render.rs           # 布局/侧边栏/输入底栏/滚动
state.rs            # TUI state/draft/unread
sessions.rs         # session 操作与 RPC 行为
perf.rs             # 性能基准
golden.rs           # golden snapshots
```

---

## 5. 实施顺序

每个阶段完成后必须编译、单元测试通过，再进入下一阶段；结构拆分与行为变更分开提交。

1. **建立基线**
   - 记录当前测试列表、golden fixtures、性能基线。
   - 确认本次只做结构重构，不改变用户可见行为。
2. **`dipi-session`**
   - 新建 crate；迁入 session 类型/存储/目录/上下文/导出。
   - 将 `dipi-core`、`dipi-client`、`dipi-hub`、`dipi-cli` 改为直接依赖 `dipi-session`。
3. **`dipi-core::agent` 重构**
   - 抽 types/state/queue/tools/compaction/view/run 子系统。
   - 将 `AgentSession` 收敛为 facade。
4. **`dipi-hub` 控制面与引擎拆分**
   - 拆 `control/`、`engine/`、`rpc/`。
5. **`dipi-serve` 与 `dipi-cli` 收缩**
   - 创建 `dipi-serve`；迁移 server/web_auth；删除旧 re-export/薄 wrapper。
   - `dipi-cli` 只保留入口与 doctor。
6. **`dipi-client` 模块整理**
   - 拆 `modes/`、`workspace.rs`、`rpc_dispatch/`、`view_model/`。
7. **`dipi-tui` 深度整理**
   - 拆 app/rpc、input、events、render、transcript/render 与测试。
8. **`dipi-mcp` / `dipi-skills` 内部拆分**
9. **测试文件拆分与文档同步**
   - 拆 `tests/integration.rs`、`src/tests.rs`。
   - 更新 README/AGENTS/DECISIONS/PROGRESS/SUMMARY/TODO 及本设计文档状态。

---

## 6. 验收标准

结构：

- [x] 不存在单个文件混合多个无关子系统的“大杂烩”。
- [x] `agent.rs`、`session.rs`、`control.rs`、`rpc.rs`、`server.rs`、`modes.rs`、`view_model.rs` 不再以当前单文件/单 impl 形态存在。
- [x] 巨型方法（`render`、`dispatch_rpc`、`dispatch_command`、`handle_rpc_result`、`handle_slash_command`、`handle_key`、`record_event`）按领域分派并可独立阅读。
- [x] `dipi-session`、`dipi-serve` 为独立 crate；`dipi-cli` 只做入口/doctor/装配。
- [x] `dipi-cli` 不包含 TUI/server 实现，不保留旧兼容 re-export/wrapper。
- [x] 没有 `include!` 拼接、没有复制实现、没有用 `#[allow(dead_code)]`/`#[allow(unused_imports)]` 掩盖迁移问题。
- [x] 所有 crate 依赖方向符合第 3.2 节，无循环依赖；`libc`/`windows-sys` 等平台依赖仍按 target gate。
- [x] 测试文件按领域拆分；测试 helper 共享，无重复 monolith helper。

行为与验证：

- [x] 现有用户可见行为、TUI 文案/布局/键位/鼠标语义、协议命令名与 JSON 格式不变。
- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets` 零 warning
- [x] `cargo test --workspace` 全部通过
- [x] TUI golden fixtures 内容不变且测试通过
- [x] PTY smoke 通过
- [x] 性能基准 `performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory` 通过
- [x] `scripts/check_legacy_brand.sh` 通过
- [x] Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` 与 release build 通过
- [x] Linux musl release build 通过
- [x] 临时目录真实二进制冒烟（CLI print/json、serve status/stop、临时 HOME/agent-dir/socket）通过
- [x] 文档同步完成

---

## 7. 反模式（禁止）

1. **按行数机械切文件**，切完后仍然是一个巨型 `impl` 或一个 700 行方法。
2. **只拆文件不拆职责**：例如把 `agent.rs` 切成多个 `impl AgentSession` 文件但状态边界仍完全纠缠。
3. **为了少改调用点保留旧 re-export/wrapper**：本次明确不考虑旧路径兼容，直接改为新 crate/新模块路径。
4. **为了拆 crate 再拆一堆微小 crate**：`dipi-presentation`、`dipi-control-store`、每个 provider/tool 单独 crate 都不做。
5. **用 `include!` 或复制函数掩盖拆分**。
6. **在结构重构中顺手改行为、文案、布局、键位、协议或测试断言**。
7. **把测试重构放在最后不管**：测试架构也是仓库结构的一部分，`tests.rs` 和 `integration.rs` 必须拆。

---

## 8. 最终结构一句话总结

理想结构是：`dipi-cli` 只做入口，`dipi-serve` 负责 daemon 传输，`dipi-tui` 负责终端界面，`dipi-hub` 负责多 session 控制，`dipi-core` 负责 Agent 运行时，`dipi-session` 负责 session 持久化与上下文投影，`dipi-client` 负责客户端传输/view model/presentation，`dipi-ai`/`dipi-mcp`/`dipi-skills`/`dipi-tools` 各自保持清晰边界；每个 crate 内部按领域拆文件，巨型方法和测试大杂烩全部消除。
