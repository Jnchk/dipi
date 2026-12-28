# TUI → GUI（同功能前端）工作量评估

Status: 评估草案（2026-12-28）。基线：`~/jinchk/pi-work/dipi-cell-diff`（`14442e5` + cell-diff 未提交改动）。

> 更新（2026-12-28）：用户已确定采用**纯 Rust** 方案（排除 Tauri/Electron/C#），具体框架选型、架构与修订后的估算见 `tui-gui-rust-design.md`（推荐 eframe/egui，完整 parity 单人约 10–14 周）。

## 0. 问题定义与前提

问题：做一个**与现在 TUI 特性、功能一模一样**的 GUI，需要多大工作量？

本文按以下前提估算（后续可改）：

- GUI 只**替换前端**，内核完全不动：agent 循环、工具、provider、MCP、skills、session JSONL、compaction、`dipi serve` 共享会话继续复用。
- GUI 和 TUI 一样连 `dipi serve`（本机或 nb 的 `--http host:port` / `--token`），通过同一条 JSON-over-WebSocket / local IPC 协议收发 `prompt`、事件流、会话 CRUD。
- "一模一样" 定义为**功能/行为/命令/快捷键/状态语义一致**，而不是把终端 ANSI 像素布局照搬成窗口（cell-diff、终端 cell 几何是终端限制的产物，GUI 用原生控件/网页布局等价表达）。
- 平台先做 Windows（当前使用场景是 Windows GUI 连 nb 的 Linux serve），可后续扩 Linux/macOS。

若改为"GUI 内嵌 agent 内核、不经 serve"或"顺带支持 agent 工具读 Windows 本地文件"，见 §6。

## 1. 现有代码规模盘点（`wc -l`，含测试）

| 部分 | 行数 | GUI 能否复用 |
|---|---:|---|
| 全仓库 Rust 源码（6 crate） | 44,152 | 内核 ~34k 行原样保留 |
| `crates/dipi-cli/src/tui.rs` | 15,144 | 生产代码 ~9,794（测试从 `:9795` 起，~5,350 行 / 87 个测试） |
| `crates/dipi-cli/src/cell_diff.rs` | 575 | 不需要（终端 cell diff） |
| 客户端传输：`backend.rs` 443 + `ws.rs` 579 + `local_ipc.rs` 194 + `tui_config.rs` 237 | ~1,453 | **可直接复用**（建议抽成 `dipi-client` 库） |
| `server.rs` 1,536 + `agent.rs` 2,241 + `session.rs` 2,331 + 其余 core/ai/tools/mcp/skills | ~32k | 完全不动 |

`tui.rs` 生产代码约 9,800 行里：

- 约 4–5k 行是终端专属：raw mode/Windows Console 输入读取（`:346-813`）、ANSI 渲染、布局几何、scrollbar/divider 命中、cell 级重绘、OSC 52 剪贴板、选择高亮改写 ANSI 等，**GUI 不能直接复用**；
- 约 4–5k 行是 UI 状态机与业务逻辑：`TuiApp`（`:1753-5338`，约 90 个字段、67 个方法）的命令分发、事件处理、流式转写、折叠、草稿、未读、待发送队列、附件、通知、模态框、自动补全、会话侧栏状态。**逻辑要移植，但输出层要换成结构化 view model**。

另外从代码可抽出"功能面"清单：

- **21 个斜杠命令**（`builtin_commands()`，`tui.rs:1437`）：`/help /clear /new /cd /cwd /sessions /resume /delete /model /models /thinking /compact /context /name /attach /detach /session /skills /mcp /reload /quit`；
- **约 25+ 后端 RPC**：`prompt`、`abort`、`answer_question`、`cancel_queue_item`、`compact`、`get_state`、`get_messages`、`get_session_stats`、`get_available_models`、`set_thinking_level`、`cycle_model`、`cycle_thinking_level`、`get_commands`、`get_skills`、`get_mcp`、`reload_resources`、`search_files`、`set_cwd`、`set_session_name`、`list_sessions`、`list_live_sessions`、`new_session`、`switch_session`、`resolve_session`、`delete_session`、`rename_session` 等；
- **终端转写内容**：markdown（inline 粗斜体/删除线/链接/行内代码/代码块/表格，`parse_inline_markdown`、`render_markdown_lines`、`render_markdown_table`）、thinking 块、tool call/result 状态与耗时、子折叠、`Ctrl+O` 展开详情、diff/文件编辑摘要、取消/失败着色、流式 spinner/activity scanner；
- **输入区**：多行编辑、选择删除、撤销?（无独立 undo 栈，文本控件自带更适合 GUI）、历史、按会话草稿、`/` 命令与 `@` 文件模糊补全（`fuzzy_score`、`filter_file_items`）、流式期间 pending prompt 队列/steer（上限 5）+ 单条取消；
- **会话侧栏**：列表/当前会话/未读/流式 spinner/新建/重命名/删除确认/续接，多客户端共享 serve 时的 live session 同步；
- **附件**：`/attach <path>` 图片 ≤10 MB（base64）或文本 ≤512 KB（`<file>` 块）、`/detach`、`PendingImage`/`PendingTextFile`；
- **交互**：鼠标滚轮/拖动选择/分栏拖动/滚动条拖动/折叠点击/侧栏点击/通知 pill/问题模态框（question modal）/删除确认模态框/快捷键（Enter、Ctrl+Enter（兼容 Alt+Enter）、Ctrl+J、Ctrl+N、Ctrl+O、Ctrl+P、Ctrl+R、Ctrl+Q、Ctrl+C、Ctrl+G、Shift+Tab、Esc、PgUp/PgDn 等）。

## 2. 功能映射与实现难度

| 功能域 | GUI 做法 | 难度 | 备注 |
|---|---|---|---|
| 连接/认证/协议 | 复用 `backend.rs`/`ws.rs`/`local_ipc.rs`，抽成共享 crate | 低 | 需把二进制 crate 里这部分拆成 lib；token 读取沿用 `tui_config.rs` |
| 侧栏会话/未读/多客户端同步 | 原生列表控件 + 同一套 RPC/事件 | 中 | 未读、当前会话切换、live session 语义要照抄 |
| 流式转写（markdown/tool/thinking/折叠/表格/diff） | 结构化 view model → 原生/Web 富文本组件 | 中高 | 不能复用 ANSI 渲染；TUI 的 `render_*` 逻辑是行为参考。GUI 里 markdown/代码高亮/表格比 TUI 更容易做好 |
| 会话管理（new/cd/resume/rename/delete/compact/session/skills/mcp/reload） | 命令面板 + 菜单/对话框 | 中 | 21 个命令都要有等价入口且错误文案一致 |
| 输入区与待发送队列 | 原生多行文本控件 + 富文本附件 chip | 中 | 选择/复制/IME 反而比 TUI 简单；`/`、`@` 补全需要自己接 `search_files` |
| 流式期间 queue/steer/abort/取消单条 queue | 状态机移植 | 中 | TUI 的 `PromptDelivery`、`pending_prompts` 逻辑直接翻译 |
| 附件（图片/文本） | 文件选择器 + 拖拽 + 剪贴板读图 | 中 | 客户端侧读文件再上传，与 TUI 相同；Windows 剪贴板图片需另做（见 `windows-image-paste-design.md`） |
| 问题模态框/删除确认/通知 toast | 原生模态/toast | 低 | 逻辑简单，注意阻塞流式事件期间的状态机 |
| 选择/复制 | 原生文本选择 | 低 | TUI 的 OSC 52/ANSI 选择高亮全部不需要 |
| 快捷键 | 映射表 + 可配置 | 低中 | `Ctrl+C`/`Ctrl+N`/`Ctrl+P` 等与 GUI 文本约定冲突，需决定保留还是另设 |
| 布局/缩放/窗口状态 | 原生布局 | 低 | `tui-state.json` 的侧栏宽度等终端布局偏好不套用 |
| 动画/流式刷新性能 | 虚拟列表 + 合批 | 中 | 长会话（数千 entry）和高频流事件要避免整页重绘 |
| 窗口打包/安装/更新 | 安装包 + WebView2/运行时 | 中 | 见 §5 |

## 3. 框架方案对比

| 方案 | 语言/栈 | 新增代码估算（生产，不含测试） | 单人周期 | 优点 | 风险/缺点 |
|---|---|---|---:|---|
| **Tauri 2（推荐，Windows 优先）** | Rust 壳 + WebView2 + TS/HTML/CSS | Rust 复用/桥接 ~1k + TS 状态/UI ~6–9k | 5–8 周 | 富文本聊天界面最省工；markdown/表格/虚拟滚动/拖拽/文件选择/剪贴板图都是成熟 Web 能力；Rust 侧可直接复用协议层，保持单一协议实现；安装包 ~10–20 MB | 需拆 `dipi-client` crate；WebView2 runtime（Win11 内置，Win10 通常已有）；CSP/WS 权限配置 |
| egui/eframe | 纯 Rust immediate mode | ~9–13k | 7–11 周 | 单 exe、无 JS/WebView 依赖、Rust 类型直接复用 | 富文本/markdown 表格/跨块选择复制/中文 IME/无障碍都弱，要自己写很多控件；转录长文本布局工作量大 |
| iced | 纯 Rust retained | ~9–13k | 7–11 周 | 结构化 UI、单 exe | 富文本/编辑器/表格组件生态弱，仍需自研 |
| WinUI 3 / WPF (C#) | C# + XAML | ~8–12k C# | 6–9 周 | Windows 原生体验、IME/文本/剪贴板/无障碍最好；打包成熟 | 协议层要在 C# 重写（WS/JSON 状态机 ~2–3k 行），与 Rust 协议双实现，长期漂移风险；仅 Windows |
| Avalonia (C#) | C# + XAML | ~8–12k C# | 7–10 周 | 跨平台（Win/Linux/macOS）、原生控件模型 | 同上协议双实现风险 |
| Electron | JS/TS | ~8–11k TS | 5–7 周 | UI 生态最成熟、开发最快 | 包 ~150 MB、内存高；需自带协议实现或 Rust sidecar |

注：TUI 现有协议没有正式 schema/类型共享机制（JSON 文本）；如果 GUI 侧用非 Rust 语言实现客户端，协议对齐只能靠手写类型 + 契约测试。**建议无论选哪个框架，都先把 `backend.rs`/`ws.rs`/`local_ipc.rs`/`tui_config.rs` 抽成 `dipi-client` crate**，GUI 若为 Rust/Tauri 可直接复用，TUI 也改为依赖它，避免双实现。

## 4. 工作量结论

按"Tauri + 复用 Rust 客户端层 + 只做 Windows + 功能对齐（非像素级复制）"：

| 阶段 | 内容 | 人日 |
|---|---|---:|
| 0 | 拆 `dipi-client`（传输/配置/命令清单/附件解析等可共享部分）、Tauri 脚手架、连远端 serve 跑通 `get_state`/事件流 | 4–6 |
| 1 | 只读转写：会话加载、entry → 结构化 view model、markdown/代码/diff/工具折叠/thinking/流式刷新 | 8–12 |
| 2 | 输入区：多行编辑、发送/中止、`/` 与 `@` 自动补全、历史/草稿、queue/steer/取消、模型/thinking/上下文 footer | 8–12 |
| 3 | 会话管理：侧栏列表、new/cd/resume/rename/delete 确认、compact、session/skills/mcp/reload、未读/live 同步 | 5–8 |
| 4 | 附件（文件选择/拖拽/剪贴板图片、detach）、通知、问题模态框、复制/快捷键、设置持久化 | 6–9 |
| 5 | parity 回归测试、长会话性能、Windows 打包/图标/DPI/诊断日志、验收 | 5–8 |
| **合计** | | **36–55 人日 ≈ 7–11 周单人** |

- **1 人：约 2–2.5 个月**（含测试/打磨可到 3 个月）；**2 人并行：约 4–6 周**。
- 新增代码约 **0.9–1.4 万行生产代码**（含测试约 1.2–1.8 万行），相当于现有 `tui.rs` 生产代码的 1–1.4 倍；因为内核 44k 行全复用，代码量约为"C++ 全量重写"评估的 1/4–1/3，工期约为其 40–60%（UI 打磨/交互细节占比高，不是线性缩放）。
- 如果"只要 80% 日常可用"（聊天、流式转写、会话切换、模型切换，不含 21 命令全量、附件、侧栏未读、模态框、parity 测试）：**3–5 周单人**，但不应称为"一模一样"。
- 如果要求**跨平台 + 逐项 parity 审计 + 安装/自动更新/签名**：再加 20–40%，约 **10–14 周单人**。
- 如果要"GUI 内嵌内核，不经 serve"或"工具/模型能直接读本机 Windows 文件"：见 §6，另加 1–2 周（Rust GUI）或显著更多（非 Rust GUI）。

## 5. 容易被低估的工作项 / 风险

1. **ANSI 渲染不可复用**：`tui.rs` 一半工作量在终端渲染（markdown→ANSI、折行、cell 布局、选择高亮、滚动条/分栏命中、`cell_diff`）。GUI 虽然做富文本更容易，但这一半代码无法直接搬，只能按行为重建；转录内的每类 entry 都要有 GUI 组件。
2. **行为 parity 细节多**：21 个命令的提示文案、错误路径、模型/thinking 循环顺序、queue 上限 5 与 steer 语义、未读/当前会话、`/attach` 参数解析、多客户端同时连 serve 的 live 更新等，逐项测试比写界面更花时间。TUI 的 87 个测试大部分是渲染/事件逻辑，需抽取纯逻辑做共享测试或为 GUI 重写等价测试。
3. **中文输入法/快捷键**：Windows GUI 下 IME 体验是刚需；egui 类自绘框架在 IME、选择、复制上风险高。TUI 的 `Ctrl+C`（有选择复制/无选择中止/退出）、`Ctrl+N` 等与 GUI 习惯冲突，需设计快捷键表。
4. **长会话与流式性能**：TUI 有 `cached_rendered`/fold 缓存/cell 级增量；GUI 需要虚拟列表、增量 markdown 解析、折叠状态缓存，否则 1000+ entry 的 session 或高频 token 流会卡。
5. **远程/本机文件的语义不变**：GUI 连远端 serve 时，agent 工具仍在 Linux 上跑，看不到 Windows 本地文件；`/attach`/拖拽/剪贴板图片是客户端读本地再上传，功能可以比 TUI 更好，但不能解决"模型 `read` 工具直接读 Windows 文件"——那是新 RPC/架构设计。
6. **协议双实现风险**：如果 GUI 不用 Rust（C#/Electron），`prompt`/事件/会话树 JSON 协议被重写一遍，serve 端一改就漂移。强烈建议先把客户端传输层抽成共享库（§3 注），Tauri 的 Rust 侧或 Rust GUI 复用。
7. **Windows 打包分发**：安装包、WebView2 Runtime、DPI 缩放/多显示器、字体回退、图标、配置目录（复用 `~/.dipi/tui.json` 的 host/token/autoStartServe）、升级与崩溃日志，约 3–5 人日，且常被忽略。
8. **与 TUI 共存的状态**：同一 serve 上 TUI 与 GUI 同时连接同一 session 时，`get_state`/事件广播/未读/切换要一致；session JSONL 仍由 serve 单写者，不需要动。

## 6. 架构变体（如果前提不同）

- **A. GUI 作为 serve 客户端（本文主估算）**：推荐。与 TUI 可同时使用、共享会话和单写者；改动只在新增前端 + 可选抽出共享客户端 crate。
- **B. GUI 本地内嵌内核**：用 Rust GUI/Tauri 链接 `dipi-core`/`dipi-ai`/`dipi-tools`，本地直接起 agent，不经 serve。好处：工具能直接操作 Windows 本地文件，没有 daemon 和远程文件上传限制；代价：需把 `runtime`/`dipi-cli` 的会话初始化从二进制拆出、处理本地 session 与 serve 的并发写冲突、重做配置/日志/自动更新。估算**另加 1–2 周**（总 8–12 周单人）。若 GUI 为非 Rust 语言，则只能 sidecar 启动本地 `dipi serve`（等于 A 的本机版），无法内嵌内核。
- **C. 浏览器 Web 前端（serve 直接托管或独立静态站）**：不需安装、跨平台、开发最快（约 4–7 周）。但 AGENTS.md 记录仓库已移除 Web UI、仅保留 serve 的 HTTP/WS 接口；做 Web 前端需重新确认范围（且需要解决与 serve 的同源托管/认证）。
- **D. 非 Rust 原生 GUI（C#/WinUI）**：可以做到原生体验，但协议双实现和长期维护成本高；除非以后以 GUI 为主、TUI 退居次要，否则不推荐。

## 7. 建议路线

1. **先决定两个问题**：① 只在 Windows 用还是跨平台；② 是否接受 GUI 仍通过 `dipi serve`（推荐 A）——这决定要不要先把客户端层抽成 `dipi-client`。
2. 若确定做：先做 **0.5–1 周** 的共享层重构（抽 `backend.rs`/`ws.rs`/`local_ipc.rs`/`tui_config.rs`，可选再抽 `builtin_commands`、附件解析、纯转写数据结构），不改变 TUI 行为，用现有 87 个测试护航。
3. 再按 §4 阶段 1→5 推进，以 TUI 行为为基线做 parity 清单（命令 21/21、快捷键、entry 类型渲染、队列语义、会话 CRUD、远端/本地双模式、多客户端）。
4. 建议第一期先交付"聊天 + 流式转写 + 会话切换 + 模型切换"的最小 GUI 给用户试用，确认交互方向后再补齐 21 命令、附件与通知/模态框，避免一开始为 parity 细节返工。

## 8. 结论

- 做"和今天 TUI 功能一模一样的 GUI"**可行，工作量中等偏大但不失控**：只换前端、复用 serve 内核时，**单人 7–11 周、约 1.7–2.5 人月，新增 0.9–1.4 万行生产代码**；2 人并行 4–6 周。
- 相对"C++ 全量重写"：代码量约为其 1/3–1/4（只有前端需重写），工期约为其 40–60%（UI/parity 打磨占大头）。
- 推荐技术路线：**Tauri 2（Windows 优先）+ 先抽共享 `dipi-client` crate**；如更看重纯 Rust 单 exe 再考虑 egui/iced，但中文 IME/富文本成本更高。
- 最大风险是**行为 parity 细节和长期双前端漂移**，不是架构或技术选型；先用"80% 最小 GUI"验证方向，再决定是否投入完整 parity。
