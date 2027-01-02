# dipi 本轮改进汇总

本轮从 `65743f3 Initial commit: dipi Rust workspace` 开始，共完成 7 项功能/修复，每项独立验证并单独提交。最终发布构建已部署到 `~/.me/bin/dipi`（`0.1.0`）。

## 提交列表

| Commit | 内容 |
|---|---|
| `199cd3c` | Add draggable persisted TUI dividers |
| `e064d1a` | Fix misleading zero modified-files summary |
| `43d2e17` | Add pinned scroll and jump-to-bottom control |
| `da7c13a` | Add threshold-based smart auto compaction |
| `65222a5` | Add ask_user model question popups |
| `60583fa` | Fold all command and MCP calls by default |
| `c5299ab` | Fix compaction responsiveness and context header refresh |

## 1. 鼠标拖动左右竖线并持久化布局

- 左右两条竖线（左侧 Sessions 侧栏分隔线、主内容右侧边框）均可用鼠标左键拖动改变宽度。
- 拖动优先级高于文本选择；松手时原子写入 `<agent_dir>/tui-state.json`（`--agent-dir` / `DIPI_AGENT_DIR` / `~/.dipi`），下次启动加载恢复。
- 约束：侧栏 8–60 列；右侧预留 1–32 列（含右边框）；主内容始终保留可用空间。窄终端会按实际宽度钳制。
- 转录换行、编辑器宽度、autocomplete 覆盖层、滚轮区域判断、鼠标选区边界全部使用调整后的布局；选区仍被限制在侧栏或主内容之一且不跨越 `│`。
- 验证：单元测试覆盖默认布局、两条分隔线命中、宽度钳制、选区边界、prefs 存取 roundtrip。

## 2. files modified 统计始终显示 0

- 根因：只包含 assistant 文本（没有 thinking/tool/command/MCP 过程）的 phase 仅因带 token usage 也会输出折叠摘要，显示误导性的 `✎ 0 files modified`，看起来像统计永远为 0。
- 现在只有存在真实过程（modified 文件、命令、MCP、其它工具、thinking）时才生成 phase 折叠摘要；最终纯文本回复不再附带 `0 files modified` 块。
- `write`/`edit` 修改文件计数仍只统计成功执行（`status=done` / 非错误结果）的调用，按规范化路径（处理 `./`、`..`、重复 `/`、`\`）去重。
- 验证：单元测试 + PTY/mock LLM 实际运行 `write`/`edit` 及历史恢复，摘要显示 `✎ 1 file modified` 且无多余 0 统计块；Web UI 同步修正。

## 3. 跳转最下方与滚动时冻结内容

- 用户向上滚动（PgUp / 鼠标滚轮）后，视口锚定到当前绝对行，新的流式内容只在下方增长，不再主动推动当前可见内容。
- 回到最底部或主动跳转后恢复跟随最新输出。
- 新增跳转入口：`Ctrl+G`、`Ctrl+End` 快捷键，以及向上滚动时底部出现可点击的 `↓ Bottom (Ctrl+G)` 按钮；发送新 prompt、新建/切换会话、`/clear` 也会回到最下方。
- 验证：单元测试覆盖锚定行偏移在 transcript 增长后保持不变、跳转底部；PTY smoke 验证 PgUp 后出现按钮且旧内容固定，Ctrl+G 返回底部并隐藏按钮。

## 4. 智能自动会话压缩（阈值百分比）

- 新增 `compaction.thresholdPercent` 配置（默认 `90`，支持 `compaction.modelOverrides` 按模型覆盖）：下一次模型请求前，当估算上下文达到窗口的配置百分比，或触及既有 `reserveTokens` 安全余量（先到者）时自动压缩。
- 自动压缩保留 `keepRecentTokens` 最近上下文，并继续把 read/modified 文件清单写入压缩 checkpoint；修复小窗口下总 token 小于 `keepRecentTokens` 时切点选最旧导致 “Nothing to compact” 失败的问题（改为选择最新的切点，仍可总结此前轮次）。
- 手动 `/compact` 保持原有逻辑（`force_if_empty=true`，不受自动阈值影响）。
- 额外修复：`set_auto_compaction(true)` 之前会被启动时 settings 的 enabled=false 阻塞，现在由运行时开关完全控制。
- 验证：阈值/余量数学单元测试、切点 fallback 单元测试、mock LLM RPC 集成测试（两轮后触发自动压缩，校验 summary 请求、checkpoint 注入上下文以及手动 `/compact` 仍各自发起总结请求）。

## 5. 模型提问 / 选择答案弹窗（ask_user）

- 新增内置工具 `ask_user`（默认工具集包含）：参数为 `question` 和可选 `options`（最多 8 项），系统提示中带使用指引，用于模型在需要确认或补充信息时向用户提问。
- 核心交互：`AgentSession` 特殊处理 `ask_user`，发出 `QuestionAsked` 事件并等待 `oneshot` 回答；RPC 新增 `answer_question`，支持正常回答与取消；`LiveState.question` 保存待回答问题，重新连接/刷新可恢复弹窗；生成取消/会话 abort 会正确终止等待。
- TUI：主内容区居中弹窗，显示问题与选项；支持 `Up/Down`、`Enter`、`Esc` 取消、直接键入/粘贴自定义答案、鼠标点击选项/自定义行；**最后一项永远是** `✎ Other (type your own answer)`，选中后进入输入模式。
- Web UI：对应 modal，包含选项按钮、永远存在的自定义输入框 + Send、Cancel、Esc 取消。
- 验证：TUI 弹窗行渲染/CJK 宽度/自定义输入单元测试；RPC 集成测试覆盖 `ask_user` → `question_asked` → live snapshot → `answer_question` → 模型收到 `User answered: ...` 及重复回答报错；PTY smoke 分别验证选择已有选项与输入自定义答案两种流程。

## 6. 默认折叠所有命令/MCP 调用及输出

- TUI：`bash`/`powershell`/MCP 调用与结果在 phase 展开后仍逐调用默认折叠，不按命令或输出长度阈值判断；短命令（如 `echo hi`）也显示 `▸ ✓ bash(...) · 1 line output`，输出默认隐藏，点击/Ctrl+O 展开。
- Web UI：新增 `<details class="tool-fold">` 逐调用折叠（包括历史 paired tool result），默认关闭并记忆展开状态；摘要包含状态图标、紧凑参数、耗时、输出行数/错误标记，展开显示完整调用与自动换行输出。
- 验证：TUI 短命令单元测试与 PTY smoke（Ctrl+O 展开 phase 后短命令仍折叠、输出不可见）；serve 集成测试断言 Web UI 包含 `tool-fold`。

## 7. 压缩时 TUI 不卡住 + header context 自动更新 + 压缩失败修复

- **TUI 卡住根因 1**：`run_compaction_internal` 在总结 HTTP 请求期间一直持有 session mutex，导致 `get_session_stats` / `get_state` 等阻塞。现在仅在准备阶段和最终写回阶段短暂持锁，网络 summarization 在锁外执行，写回前校验 session id 未变化。
- **TUI 卡住根因 2**：TUI `/compact` 在事件循环中 `await request("compact")`；现在改为后台任务发送 RPC，通过 `CompactionStart`/`CompactionEnd` 事件展示进度；同时 serve 的 `ConnHandler` 把 `compact` 放到独立任务中，使同一连接在压缩期间仍可处理状态/统计/输入等请求。
- **header context 不更新根因**：`estimate_context_tokens` 会信任最后一条 assistant 的 usage，但压缩后保留的近期 assistant 是压缩前生成的，其 usage 是旧的巨大值（即使它出现在 compaction summary 之后）。现在只信任时间戳晚于最新 `CompactionSummary` 的 assistant usage，否则按压缩摘要 + 保留消息重新估算。压缩完成后 `CompactionEnd` 触发 header 刷新。
- **压缩失败相关修复**：压缩并发保护（重复压缩返回 `Compaction already in progress`）；自动压缩切点 fallback 避免小窗口 “Nothing to compact”；修复 `AgentSettled` 与 `is_streaming=false` 的竞态（先清 streaming 状态再发送 settle），避免紧接着提交下一条 prompt 时偶发 `Agent is streaming`；压缩期间提交的新 prompt 等待压缩结束后再启动。
- 验证：
  - 单元测试：压缩后 stale assistant usage 忽略（含保留在 summary 之后的旧 assistant）、切点 fallback、阈值计算。
  - RPC 集成测试：1.2s 慢 summary 期间 `get_session_stats` 在 900ms 内返回。
  - PTY smoke：1.5s 延迟 summary 的 `/compact` 立即显示 `Compaction started`、期间可继续向 editor 输入，完成后显示 `Compaction complete: 50005 tokens before, ~21 after`，header 从 `ctx 39% 50k/128k` 更新为 `ctx 0% 21/128k`。

## 修改文件清单（仓库相对路径）

- `AGENTS.md`
- `README.md`
- `PROGRESS.md`
- `SUMMARY.md`（本汇总）
- `.gitignore`
- `crates/dipi-core/src/agent.rs`
- `crates/dipi-core/src/compaction.rs`
- `crates/dipi-core/src/config.rs`
- `crates/dipi-core/src/events.rs`
- `crates/dipi-tools/src/ask.rs`（新增）
- `crates/dipi-tools/src/lib.rs`
- `crates/dipi-cli/src/tui.rs`
- `crates/dipi-cli/src/server.rs`
- `crates/dipi-cli/src/modes.rs`
- `crates/dipi-cli/src/web_ui.html`
- `crates/dipi-cli/tests/integration.rs`

## 依赖与部署

- 未新增第三方 crate；继续使用现有 `serde`/`serde_json`、`tokio`、`futures-util`、`unicode-width`、`base64` 等 workspace 依赖。新增 `ask_user` 工具实现在 `dipi-tools`，Agent 交互在 `dipi-core`。
- 已通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`（多次重复运行稳定）、`cargo build --release`。
- 发布二进制已安装：`~/.me/bin/dipi`，`dipi --version` → `0.1.0`。

---

## 追加改进（鼠标交互 / 输入框 / 提示词）

- **鼠标悬停拖动样式**：启用 SGR 任意移动跟踪（`1003`），鼠标移到可拖动竖线时该行线格显示高亮 `↔` 并在 header 显示 `↔ Drag to resize width`；移到输入框上方横线时显示 `↕` 和 `↕ Drag to resize input`（终端不支持统一修改系统鼠标指针形状，因此在悬停位置直接显示 1 列宽的拖动箭头符号，不改变线条视觉宽度）。
- **扩大线条命中范围**：竖线命中范围为边框左右 ±2 列（共 5 列），横线为上下 ±1 行，视觉线宽仍保持 1 列。
- **放开右侧侧边栏宽度限制**：默认值保持 32 列，不再硬性限制 32，拖动可拉大到任意宽度（布局会保留主内容最小 64 列；窄屏自动收紧），并继续保存到 `<agent_dir>/tui-state.json`。
- **输入框上方横线可上下拖动**：拖动调整输入框可见行数，结果保存为 `inputRows` 并在下次启动恢复。
- **输入框自动换行**：按终端显示宽度（含 CJK 宽字符）自动换行；输入框随换行行数自动增高（默认最多 8 行，手动拖动高度优先）；光标在折行后的视觉行列位置正确，超出时随光标滚动。
- **会话最大 turn 限制默认关闭**：`maxTurns` 改为可选且默认无限制，不再在 100 turn 强制结束；显式配置 `maxTurns` 时仍生效。
- **用户提示词样式**：转录中的用户提示词改为 `>>> ` 前缀，并使用全宽浅橙色背景框（256 色 `48;5;215` 背景 + 深色粗体文字），框上下各增加一行同底色留白，使每段用户提示词清晰分隔各轮聊天。
- **验证**：新增/更新单元测试（换行/CJK 光标映射、扩展命中区、无限右宽钳制、输入高度持久化、提示词框样式/前缀、鼠标 motion 解析、maxTurns 默认无限）；PTY smoke 实测提示词背景转义、长输入跨行、竖线/横线悬停提示与符号、横线/侧栏/右栏拖动持久化（右栏拉大到 61 列）以及 ±2 命中区拖动。
- **提交**：`6176a49` Remove default max turns cap；其余 TUI 改动单独提交。

---

## 追加改进（serve 内存检查与优化）

- **排查结论**：当前 serve 内同时缓存了 3 个 live session，其中 `dipi dev` 为 12.6MB / 1983 条消息的活跃会话；另外发现几处真实内存增长来源：空闲/断开连接的 live session 永不回收；每次 header 刷新/自动压缩检查都会完整克隆并反序列化整段会话；JSONL 加载先读整文件再克隆每行 `Value`；断线订阅者未及时移除；glibc 释放的高水位内存未归还 OS。
- **优化**：
  - 空闲且无订阅者、非 streaming/compacting 的 session 自动回收（默认 120s，`DIPI_IDLE_SESSION_TTL_SECS`/`DIPI_PRUNE_INTERVAL_MS` 可调）；连接关闭时显式取消订阅；prune / AgentSettled / CompactionEnd 后调用 `malloc_trim(0)`。
  - 统计/自动压缩检查改用 `estimate_context_tokens_fast`（直接遍历 entry JSON，不再克隆整段会话为 `AgentMessage`）；`compute_stats` 直接按消息 Value role 统计。
  - 路径/投影改为引用遍历，避免克隆全部 `SessionEntry`；条件跳过消息规范化二次克隆；JSONL 流式加载 + `from_value_owned` 避免重复 Value 树；append 不再每次克隆全部 entry id。
- **验证**：快速估算与完整投影 token 估算在压缩前后完全一致；serve 集成测试验证空闲 session 会被回收且当前附着 session 保留；临时 serve 实测加载 0.93MB large-session fixture 后连续 20 次 stats 内存稳定，切换新会话触发回收后 RSS 从 24MB 降到 13MB（无会话基线 7MB）。生产 serve 未重启，新二进制已部署。

---

## 追加改进（TUI 缩进统一）

- 顶层内容标记统一从第 0 列开始，正文对齐到第 4 列（与 `>>> ` 提示词正文一致）：助手 `●`、思考 `◌`、折叠箭头 `▸/▾`、状态/错误/信息标记（按显示宽度处理宽 emoji），以及命令/MCP 折叠摘要（`▸ ✓ 命令`：箭头 0、状态图标 2、命令名 4）。
- 工具/命令详情：`  ⌘ 命令(...)` 与 `  ↳ 命令 result:` 标记在第 2 列、名称在第 4 列；命令输出缩进略深于命令，竖线在第 6 列、正文第 8 列（`      │ output`），更多行提示用 `      └ `。
- 验证：更新 TUI 单元测试断言并通过 workspace 全量测试，PTY 布局 smoke 确认提示词、助手、摘要、命令及输出的列对齐。

---

## 追加改进（嵌套命令/MCP 折叠块缩进）

- 命令/MCP 折叠块整体再缩进一级：`    ▸   ✓ name(...)`，折叠箭头与整体 phase 的 `✎` 图标同列（第 4 列），箭头到图标的间距与整体折叠块一致；状态图标第 8 列、命令名第 10 列。
- 展开的调用/结果行对齐同级图标：`        ⌘ name(...)` / `        ↳ name result:`（图标第 8 列、名称第 10 列）。
- 命令/MCP 输出相对命令再深一级：竖线第 12 列、正文第 14 列（`            │ output`），仍保留“比命令略深”的层次。
- 单元测试与 PTY 布局实测通过，release 已重新部署。

---

## 追加改进（折叠标记缩进与点击命中区）

- 外层折叠箭头 `▸/▾` 与思考圆圈 `◌` 从第 0 列移到第 2 列、后面只留一个空格，后面的文本仍保持第 4 列不变，视觉上标记更贴近正文。
- 竖线拖动命中区改为只向非主内容侧扩展：左侧分隔线命中「边框 + 左侧侧栏 2 列」，右侧分隔线命中「边框 + 右侧面板 2 列」；主内容区靠边的列（包括折叠箭头/文本）不会再误触发拖动竖线。
- 单元测试与 PTY 点击折叠箭头实测通过（展开详情且不会写布局配置），release 已重新部署。

---

## 追加改进（思考块逐块折叠）

- 展开整体过程折叠块后，每个 thinking block 默认各自折叠为一行：
  - 流式中：`    ▸   ◌ Thinking…`
  - 已完成：`    ▸   ◌ Thinking`
- 点击摘要行单独展开/折叠，使用稳定的 block key，流式从 `Thinking…` 变为 `Thinking` 时已展开状态保持不变。
- 展开后的思考内容使用与命令/MCP 输出一致的嵌套缩进：`            │ ...`（竖线第 12 列、正文第 14 列）。
- 当 live thinking 摘要行已显示时，不再重复显示阶段底部的 `◌ Thinking…` 活动状态；整体折叠时仍保留活动状态。
- Web UI 按要求未修改。
- TUI 单元测试与延迟流式 PTY 实测通过（live 折叠、完成后标签切换、点击展开思考内容）；release 已部署。

---

## 追加改进（思考/命令布局与干净复制）

- 过程详情统一列：折叠箭头第 2 列、图标第 4 列、名称/标签第 6 列；思考摘要 `  ▸ ◌ Thinking` 与命令/MCP 折叠摘要竖向对齐。
- 展开后不再显示垂直竖线：思考正文、命令/MCP 输出统一为 8 空格缩进的纯文本；展开 command/MCP 时隐藏摘要行，直接显示 `⌘` 调用、`↳` 结果标题和输出，点击调用/结果标题可折叠回去。
- 折叠状态下 command/MCP 仍显示截断的命令前缀与输出行数摘要。
- 鼠标复制 thinking/命令输出时通过行级 `copy_prefix_width` 去掉 UI 缩进/竖线/前缀，同时保留内容自身缩进；PTY 实测复制结果为纯文本 `THINK_LINE_1\nTHINK_LINE_2` / `OUT_LINE_1\nOUT_LINE_2`。
- 单元测试、workspace 测试、clippy 通过；release 已部署。

---

## 追加修正（子折叠块缩进与文档同步）

- 子折叠块（思考 / 命令 / MCP）相对整体折叠块缩进一级：整体箭头 2 / 图标 4 / 文本 6；子折叠箭头 4 / 图标 6 / 名称 8；展开调用/结果图标 6 / 名称 8；正文纯 10 空格缩进、无竖线。
- 同步清理并更新 `README.md`、`AGENTS.md` 中的旧缩进与竖线描述（此前 README 残留重复旧条目）。
- 单元测试、workspace 全量测试、clippy 通过；release 已重新部署。

---

## 规则文件与文档同步约定

- `../AGENTS.md` 作为 `dipi-work` 工作目录的统一规则文件（自动加载）；`dipi/AGENTS.md` 保存 dipi 仓库专用约束，两者规则变更时同步维护。
- 每次修改必须同步更新对应文档并纳入同一提交：`README.md`、`PROGRESS.md`、`SUMMARY.md`、`DECISIONS.md`、`AGENTS.md`；检查文档示例中的列位置/前缀/标签与代码一致，禁止残留过期或重复段落。

---

## 追加改进（generating 状态与展开保留命令头）

- 流式生成中的 bash/MCP 调用默认折叠为 `    ▸ ⌘ bash({args}) [generating]`，不再自动展开；与后续 running/done 块共享稳定 fold key，展开状态可跨状态保持。
- 展开命令折叠块后保留紧凑头部：`    ▾ ✓ bash [done (82ms)]` / `    ▾ ⌘ bash [running]` / `    ▾ ⌘ bash [generating]`，下面再显示 `⌘` 调用、`↳` 结果标题和输出；点击头部可折叠。
- 单元测试与 PTY 布局/复制 smoke 通过；release 已部署。

---

## 追加优化（会话列表、Ctrl+O 与折叠标题）

- 展开整体折叠块时，即使子思考块显示 `Thinking…`，底部活动状态 `◌ Thinking…` 也保留显示。
- 左侧 session 列表增加间距（每项占两行，项目之间及 `+ New session` 后留空行）；显示 streaming 会话 `[streaming]` 与未读标记 `•`，初始加载不标未读，非当前会话有新消息或 streaming 结束时标未读，切换查看后清除；`/sessions` 同步显示 `[streaming]`/`[unread]`。
- `Ctrl+O` 只展开/折叠当前屏幕中可见的折叠块（整体块及可见的子思考/命令/MCP 块），不再影响屏幕外折叠块。
- 展开块标题只在折叠内容仍与屏幕相交时置顶锁定；内容底部向上移出屏幕后（后续文本/下一个折叠块到来）取消锁定。
- 单元测试、serve 集成测试、workspace 全量测试与 PTY smoke 验证通过；release 已部署。

---

## 修复（不同 session 共享提示词输入框）

- 每个 session 独立保存未发送的编辑框内容/光标与待发送附件；切换 session（侧边栏、`/resume`、`Ctrl+N`、`/new`）时保存当前草稿并恢复目标 session 的草稿，新 session 输入框为空。
- 切回之前的 session 会恢复该 session 自己的草稿；编辑器历史导航状态在恢复时重置，不影响全局提示词历史。
- 单元测试与 PTY smoke（A/B session 草稿互相隔离）通过；release 已部署。

---

## 追加优化（子折叠标题锁定、状态图标颜色、省略号间距）

- 展开后的子折叠块（thinking / bash / MCP）header 也会在其内容仍与屏幕相交时置顶锁定，并可叠在整体折叠块标题下方显示与点击切换；内容底部滚出屏幕后自动取消锁定。
- 统一历史与实时命令/MCP 折叠状态图标：成功绿色 `✓`、失败浅红色 `✗`（展开命令文本也浅红）、取消浅橙色 `⊘`；取消的思考显示橙色 `Thinking [cancelled]` 与橙色正文；历史结果不再用 `↳` 作为状态图标（`↳` 只用于结果标题行）。
- 所有 UI 生成的 `…` 在前有字符串时保留一个空格（如 `Thinking …`、`Calling command …`、截断预览 `text …`）；开头省略号 `… N more` 保持不变。
- 单元测试、PTY smoke、workspace 测试通过；release 已部署。

---

## 移除 Web UI 页面（保留 HTTP/WebSocket 服务端接口）

- 按用户要求删除浏览器 Web UI 本身：移除 `crates/dipi-cli/src/web_ui.html` 及 `/`/`/index.html` 页面响应（现在返回 404）；交互界面只保留 TUI。
- 保留 `dipi serve` 的 HTTP/WebSocket 服务端接口：`--http`/`--listen`、`--token`/`DIPI_SERVE_TOKEN`/socket token 文件、`/health`、RFC6455 `/ws`、token 认证与相关集成测试，供后期 TUI 远程连接/远程协议客户端使用；启动时打印 HTTP/WebSocket health URL。
- 更新 `README.md`、`AGENTS.md`、`../AGENTS.md`、`PARITY.md`、`TODO.md`、`DECISIONS.md`、`PROGRESS.md`，明确删除 Web UI 页面但保留 HTTP/WebSocket 服务端接口。
- 单元测试、serve 集成测试（UDS + HTTP health/404 + WS/token + shared sessions）、PTY smoke、workspace 测试通过；release 已部署。

---

## 优化（session 列表间距与点击热区）

- `+ New session` 上方增加一行空白，与 session 之间的空白保持一致。
- 每个 session 的整个两行槽位（标题行 + 下方空白分隔行）都可点击，扩大选择区域、减少误触/难点。
- 文档与单元测试、PTY smoke 同步更新；release 已部署。

---

## 调整（思考正文首行同色小点点）

- 展开的思考正文改为只在第一行显示同色小点点 `·`：`      · thought`；`·` 与 `Thinking` 前的 `◌` 同列，正文与 `Thinking`/`bash` 标签同列（对齐 `⌘ bash` 的图标与文字关系）。
- 后续行和自动换行行使用 8 空格缩进（`        ...`），不再出现额外点点或竖线；取消的思考保持浅橙色点点与正文。
- 命令/MCP 输出仍保持纯 10 空格缩进、无竖线；复制 thinking 时每行都剥离 8 列 UI 前缀并保留内容自身缩进。
- 单元测试（首行唯一点点 + 换行对齐）与 PTY copy smoke 验证通过；release 已部署。

---

## 修复（session 列表 streaming 图标、未读时机与切换后双状态）

- session 列表中的 `[streaming]` 文本替换为与 header 相同的循环转动图标（`⠋/⠙/⠹/⠸`），只要有 session 在 streaming 就会持续转动。
- 未读标记 `•` 只在非当前 session 的对话/流式结束（turn 完成）后出现，或在已空闲时收到新消息；thinking→调用工具→waiting model 等中间状态及 streaming 中的消息数增长不再提前显示未读。
- 修复切换 session 后同时出现 `Calling command …` 和 `Waiting for model …`：恢复历史时仅当仍有未完成工具调用才把 ToolUse assistant 标记为 streaming；最新 assistant 已在 streaming 时不再附加 waiting 占位。
- 单元测试、workspace 测试与 PTY smoke 验证通过；release 已部署。

---

## 优化（session 列表悬停反馈）

- 鼠标移动到可点击的 session 槽位（标题行或其下方空白分隔行）时，对应 session 行会显示灰色背景高亮反馈；当前 session 保持反显、未读保持加粗并叠加悬停背景。
- 悬停区域与实际可切换点击范围一致（不含右侧 divider 拖拽区域）；鼠标移开后恢复正常样式。
- 单元测试与 PTY raw-frame 验证通过；release 已部署。

---

## 优化（footer 活动状态改为 opencode 风格扫描块）

- 活动状态行去掉末尾 `…`，改为 8 个字符格的 Knight Rider 扫描器：活跃 `■`、非活跃 `⬝`，字符间不加空格；例如 `Waiting for model ■⬝⬝⬝⬝⬝⬝⬝`。
- 按 opencode 节奏 40ms 推进：向右 8 步 → 右端停留 9 帧 → 向左 7 步 → 左端停留 30 帧，共 54 帧循环；6 级暖黄拖尾 + 暗灰小点渐隐。
- 动画通过 `RenderedLine` 元数据在渲染时动态生成，不重建 transcript 缓存；header/sidebar 旋转图标仍按 80ms 节奏。
- 单元测试与 PTY smoke 验证 8 格字符、方向往返与颜色流转；release 已部署。

---

## 调整（footer 状态图标缩进）

- 活动状态/footer 行图标从紧贴左侧边栏竖线移到第 2 列，状态文字移到第 6 列；图标与文字保留清晰间隔（1 列图标后 3 空格，2 列图标后 2 空格）。
- 等待、思考、调用/执行工具等状态行与扫描块整体一起右移，不再紧贴边栏或文字。
- 单元测试、PTY smoke 与文档同步更新；release 已部署。

---

## 调整（侧边栏 streaming / 未读图标右对齐）

- 左侧会话列表中的 streaming 旋转图标和未读 `•` 标记改为固定在侧边栏最右侧，不再紧跟 session 名字。
- 状态图标组右侧保留 2 列留白（极窄侧边栏自动降为 1 或 0 列），标题与图标之间至少保留 1 列间隔；长标题继续用 ` …` 截断，图标位置保持稳定。
- 同时存在 streaming 与未读时按 `⠋ •` 排列；hover/current/unread 行底色与强调样式保持不变。
- 单元测试、PTY smoke 与文档同步更新；release 已部署。

---

## 调整（footer 状态图标与文字间距）

- footer/活动状态行仍保留图标距左侧边栏 2 列缩进，但图标与文字之间改为只保留 1 个标准空格。
- 例如：`  ◌ Thinking`、`  ⏳ Waiting for model`（不再将文字统一对齐到第 6 列）。
- 扫描块仍紧跟状态文字后的一个空格；测试、PTY smoke 与文档同步更新。

---

## 新增（TUI 本地未读状态文件）

- 新增本地状态文件 `<agent_dir>/tui-state.json`（默认 `~/.dipi/tui-state.json`），作为 TUI 通用本地状态对象（后续可继续添加 TUI 本地字段），只由 TUI 维护，不改服务端或 session JSONL。
- 格式：`version: 1`，`sessions` 按 session key（`id:...` 或 `path:...`）保存 `seenMessages` 与 `unread`。
- 行为：
  - 关闭 TUI 再打开时恢复未读 `•` 标记；
  - 关闭期间会话新增消息（`messageCount > seenMessages`）时，重新打开会显示未读；
  - 查看/切换到会话后清除未读并推进 `seenMessages`；
  - 首次见到且无记录的会话按已读建立 baseline；
  - 正在 streaming 的会话重连后只显示旋转图标，结束后若未查看才标记未读；
  - 临时文件 + rename 原子写入。
- 新增 3 组持久化/恢复单元测试；PTY smoke 验证重启恢复未读与查看后清除；文档同步更新。

---

## 功能（/delete 删除当前 session）

- 在任意 session 直接输入 `/delete` 会弹出确认框，默认选中 `Cancel`，不会直接删除。
- 确认框操作：
  - `←→` / `↑↓` / `Tab` / 鼠标点击选择 `Cancel` 或 `Delete session`
  - `Enter` 激活所选项，`Esc`/`Ctrl+C`/`n` 取消，`y` 直接确认
- 确认删除后：
  - 若当前正在生成，先中止；
  - 自动切换到最近活动的其他 session（按最新活动排序的第一个非当前会话）；
  - 若没有其他 session，则自动创建一个新的空 session；
  - 删除当前 session 文件、清理旧草稿和本地未读状态。
- `/delete <n|id|path>` 仍保留直接删除指定其他 session 的行为。
- 单元测试、PTY smoke 与文档同步更新；release 已部署。

---

## 调整（header 去掉 streaming 状态，侧边栏转圈改暖黄色）

- header 不再显示 `⠋ streaming` / `● idle` 状态段，只保留版本、cwd、context、模型、thinking、session 名等；streaming 状态只依赖左侧 session 列表（以及 transcript 底部活动状态）。
- session 列表中的 streaming 旋转图标仍使用 `⠋/⠙/⠹/⠸` 和原有 80ms 旋转顺序，但颜色改为 footer 扫描器同款的 active 暖黄色（`38;5;226`）。
- 仅改变颜色：字符形状、旋转方式、右侧对齐与留白、未读 `•` 均保持不变；单元测试、PTY smoke 与文档同步更新。

---

## 功能（支持 steer 与 queue）

- 术语统一：TUI 中不再显示 `follow-up`，队列模式统一称为 **queue**；底层 RPC/dipi 兼容字段仍使用 `streamingBehavior: "followUp"` / `follow_up`。
- streaming 中：
  - `Enter`：发送 **steer** 消息，在当前 assistant turn/tool calls 完成后、下一次模型请求前插入，用于调整当前任务方向。
  - `Alt+Enter`：发送 **queue** 消息，等当前任务完成后再执行。
  - idle 时两者都按普通消息提交。
- Footer 在 streaming 时提示 `Enter steer · Alt+Enter queue`；Pending 状态显示 `Pending: N steer · M queue`，清空后自动清除。
- 单元测试、PTY 端到端验证（steer 先于 queue 被模型收到）与文档同步更新；release 已部署。
---

## 修复（当前 session 的 spinner 黄底黑点）

- 原因：当前 session 行使用 SGR reverse video，直接叠加 `38;5;226` 会被反转成黄底黑点。
- 修复：非 reverse 行继续用 `38;5;226` 暖黄色点；当前/hover 当前行改用 reverse-aware 的 `48;5;172`，反转后仍显示为琥珀色点落在行背景上，而不是亮黄色色块。
- 字符形状、旋转方式、右侧对齐与留白不变；单元测试与文档同步更新。

---

## 改进（复制思考内容保持自然段落）

- 思考内容因终端宽度产生的软换行，复制时不再插入换行符，而是还原为完整的自然段落。
- 源内容中的真实换行和空行段落分隔保持不变；例如长段落 + 空行 + 第二段，复制后就是“整段第一段 + 空行 + 整段第二段”。
- 通过精确记录 thinking 内容宽度，复制时排除界面 padding，同时不误删软换行边界上的真实空格。
- 单元测试、PTY OSC 52 复制 smoke 与文档同步更新；release 已部署。

---

## 修复（阶段摘要仍显示 `✎ 0 files modified`）

- 原因：修改文件后的后续 assistant 阶段（例如仅包含 thinking 的最终回复）之前仍会输出 `✎ 0 files modified · …`，看起来像修改文件统计永远为 0。
- 修复：阶段摘要只显示计数大于 0 的类别（保持 files modified → commands → MCP → other tools → thinking blocks 的固定顺序），`∑ tokens` 始终最后；只有尚未完成的文件工具调用且没有其它活动时才保留 `0 files modified` 占位。
- 单元测试与文档同步更新；release 已部署。

---

## 构建（静态 musl + rustls/ring，无 OpenSSL 依赖）

- 参考 `~/workspace/mcp-gateway` 的做法，将 `reqwest` 从 `native-tls` 切换为 `rustls-no-provider`，并直接依赖 `rustls 0.23`（只启用 `ring`、`std`、`tls12`、`logging`）。
- `dipi-ai` 提供 `install_crypto_provider()`，通过 `Once` 安装进程级 `ring` crypto provider；在模型流式请求、MCP HTTP transport 创建客户端前以及 `dipi` 主函数启动时调用。
- release profile 增加 `lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`。
- `cargo build --release --target x86_64-unknown-linux-musl` 产出 `target/x86_64-unknown-linux-musl/release/dipi`：约 9.9 MB、`static-pie linked`、stripped，`ldd` 显示 `statically linked`，运行 `--version` 正常。
- 已部署到 `~/.me/bin/dipi`，并通过 `systemctl --user enable --now dipi-serve.service` 在默认 UDS `/run/user/1000/dipi/serve.sock` 启动。

---

## 配置（默认目录 ~/.dipi、模型配置、密钥加密存储）

- `dipi` 默认 agent 目录从 `~/.dipi/agent` 改为 `~/.dipi`（`--agent-dir` / `DIPI_AGENT_DIR` 仍可覆盖）；本机配置已迁移到 `~/.dipi`，旧的 `~/.dipi` 明文配置已删除。
- 本机配置只定义 `opencode-go/deepseek-v4.1-flash` 这一个模型，并将默认 provider/model 设为它，thinking level 为 `high`；补齐模型 baseUrl、compat、thinkingLevelMap。
- 不在 `models.json` / `auth.json` 保存明文 API key：通过 `apiKey` 的 `!command` 调用 `systemd-creds decrypt --user "$HOME/.dipi/opencode-go.cred" -` 读取，密文保存在 `~/.dipi/opencode-go.cred`（0600）。文档同步，release 重新部署并重启 `dipi-serve.service`。

---

## 会话跨目录恢复、空会话持久化与默认名称

- 会话列表/恢复/按 id 解析统一递归扫描 `<agent_dir>/sessions` 下所有工作目录子目录，`/sessions` 与 TUI 侧栏在任何启动 cwd 下都显示同一份 newest-first 会话列表，`-c/--continue`、`-r/--resume`、`/resume` 都能跨目录找到并加载会话。
- 新建会话（包括选择新建和 `/new` 的空会话）立即写入 session JSONL header。
- 交互式 TUI 改为未附着启动（方案 2，无独立首页）：不带会话参数打开 `dipi` 时不创建/不自动恢复会话，布局与现有 TUI 一致，仅在对话区正中间显示标题与快捷键（`Ctrl+N` 在启动目录新建、`Ctrl+R` 恢复最近会话、点击侧栏会话打开）；未选会话时编辑器不可输入，只支持选择会话/`Ctrl+N`（以及退出、调整布局/滚动/鼠标选择）。选中已有会话保留其持久化 cwd，新建会话默认使用启动目录。serve 增加 `init_client` 及未附着阶段的 `list_sessions`/`new_session`/`switch_session`。
- 无名空会话的显示名改为创建时间 `Session MM-DD HH:MM:SS`（`sessionCreated` / `created`），不再显示 UUIDv7 id 前 8 位（同一约 65 秒窗口内多个新会话会显示相同 hash 前缀）。会话有首条用户消息时仍显示该消息。单元测试、文档更新，release 已重新部署。

---

## 侧栏顶部留白

- 左上角 `Sessions` 标题上方增加一行空白，`+ New session` 和会话列表整体下移一行，点击命中区域同步调整。

---

## 改进（聊天窗口可拖动滚动条）

- 主内容区最右侧预留 1 列作为聊天记录滚动条（位于右侧 `│` 边框内），聊天正文按 `main_w - 1` 换行；编辑器、输入分隔线、自动补全仍使用原边框内宽度。
- 当渲染后的聊天行数超过 transcript 视口时显示滚动条：暗灰 `│` 轨道 + 按比例计算的亮灰 `█` 滑块（至少 1 行，跟随底部时贴底）；悬停/拖动时滑块高亮为粗体青色；内容未超出一屏时隐藏。
- 支持鼠标按住滑块拖动（保留抓取偏移），也支持点击/拖动轨道；拖动到最底部恢复自动跟随新输出。悬停/拖动时 header 显示 `↕ Drag to scroll` 提示，footer 保持不变。
- 主内容区文本选择范围排除滚动条列；自动补全浮层覆盖的行不响应滚动条点击。单元测试覆盖几何计算、拖动映射、轨道单元格与选择边界；PTY smoke 验证了轨道/滑块显示、悬停高亮及从底部拖到顶部后内容切换。文档同步更新。

---

## 改进（输入框 footer 与状态栏重排）

- 在提示词输入框下方（最底部快捷键提示 footer 上方）新增属于输入框的固定 footer；最底部快捷键提示 footer 保留且不再在右下角显示活动状态。
- 新 footer 左侧为 `工作目录 | 状态`，右侧为 `模型 | 思考强度 | context`；宽屏单行左右对齐、中间留白；窄屏自动折成两行（第二行右对齐）并按下述顺序压缩：截断模型名（尾部 `…`）→ `ctx 13%` → 思考强度缩写为 `high` → 工作目录保留尾部并前置 `…` → 状态保留图标+文字、极端窄时才丢扫描器/截断文字。
- 顶部 header 删除工作目录、模型、思考强度、context，仅保留版本、session 名、附件与临时/悬停提示。
- 模型优先显示配置的 name（如 `DeepSeek V4.1 Flash`），没有独立名字时才显示 `provider/id`。
- 状态使用真实 emoji 图标 + 英文文字：`💤 Idle`、`⏳ Waiting for model`、`🤔 Thinking`、`💬 Generating response`、`💻 Calling command`、`🔌 Calling MCP request`、`📝 Calling file edit`、`⚙ Calling tool`；取消单独的 executing 状态和大箭头，工具实际执行时仍显示 Calling；活跃状态带 8 格扫描器，Idle 不带扫描器；上滚聊天记录后状态仍固定可见。
- 同步更新 transcript 视口高度、滚动条/选择/分隔线命中与输入框拖动高度计算；单元测试与 PTY smoke（宽屏 idle、窄屏流式两行 footer、上滚保持状态、header 已移除字段）通过，文档同步更新。 视觉调整（同一提交）：输入框 footer 下方增加 1 行永久留白与快捷键 footer 拉开距离；左右边框内侧各留 1 格对称边距（按 `main_w - 2` 计算排版与压缩）；整行加深色底带 `48;5;236`，并按字段配色：工作目录青色、活跃状态暖黄、Idle 蓝灰、模型淡紫、思考强度浅橙、分隔符暗蓝、context 按占用率 <70% 青绿 / 70–89% 暖黄 / ≥90% 红色（未知为蓝灰）。同步调整视口高度/滚动/输入框拖动计算，单元测试与 PTY smoke 验证留白、对称边距和颜色无误。 Header 进一步精简为仅显示 ` dipi <版本>`（会话名仅由左侧栏体现）；所有临时反馈（布局变更/保存、悬停拖拽提示、复制提示、状态/错误/待处理消息）迁移到右上角浮动 Notification Center 覆盖层，不影响布局与命中区域。通知按最新在上堆叠，超时后下方通知自动上移；每条为右对齐灰色胶囊底（`48;5;236`），宽度按文本长度自适应，左右各有一个彩色小矩形 `▌`/`▐`，间距 1 行空白；级别配色/超时：复制成功绿色 3s、悬停提示青色（仅悬停期间）、信息淡紫 4s、警告暖黄 4s、错误浅红 6s；复制提示改为英文 `Copied selected content`，并移除附件数量提示。单元测试与 PTY smoke 验证了堆叠、超时上移、悬停消失、纯品牌 header 与无附件信息，文档同步。

---

## 可靠性与一致性（流式 attach 快照、事件序号、断线提示、abort/queue）

- 事件帧新增每会话递增 `seq`；客户端按 `(sessionId, seq)` 过滤重复/乱序事件，继续隔离旧会话事件；重连/attach 通过完整 snapshot（messages + liveState，含部分 assistant、活动工具、待回答问题、压缩状态与 `steering`/`follow_up` 队列）恢复，无法增量重放时以全量重载为降级。
- `RemoteSession` 检测连接 EOF/写失败后只触发一次 close 回调、以 `dipi serve connection closed` 失败所有 pending 请求；TUI 显示 `Connection lost` 错误通知并停止周期轮询，不再静默循环。
- abort 停止当前 assistant/tool 轮次后继续处理已排队的 steer（优先）与 follow-up 队列（dipi 对齐），续跑使用新的 cancel token；最终 settled 仍保留 `aborted` 标记；新增 backend 去重/关闭回调测试与 integration snapshot/abort 队列测试。

---

## 最终验证（2026-12-29）

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 零警告通过；`cargo test --workspace` 全绿（含 PTY 冒烟、golden、性能基准、自建兼容 fixture 与 legacy_brand 测试）。
- Windows GNU 目标 `cargo check --workspace --all-targets` 与 release 构建通过，`dipi.exe` 含 `.rsrc` 图标资源；Linux `x86_64-unknown-linux-musl` release 构建通过并原子替换部署到 `~/.me/bin/dipi`（`--version` 输出 `0.1.0`，static-pie）。
- 需在真实 Windows 环境人工确认：exe 图标显示与原生 TUI/serve 冒烟（`Ctrl+E`/`Ctrl+J` 为普通字节无需绑定）。

---

## 质量（Clippy 清理与测试隔离）

- 清理全工作区 clippy 警告（脱敏扫描器、后端回调类型别名、右侧栏命中表/循环/事件装箱、测试辅助）；集成测试 `TestEnv` 清除继承的真实 provider API key 环境变量，确保 mock 模型断言不受宿主环境影响；同步更新 CSI 解析测试以覆盖新增 Shift+方向键。全量 fmt/clippy/test 通过。

---

## 体验（外部剪贴板命令回退与 P2 范围评估）

- OSC 52 不可用/禁用时若设置 `DIPI_CLIPBOARD_COMMAND`（如 `wl-copy`、`xclip -selection clipboard`、`xsel --clipboard --input`、`clip.exe`），复制文本通过 `sh -c`/`cmd /C` 的 stdin 传入该命令；失败或均不可用显示脱敏 `Copy failed: ...` 提示。
- P2 评估结论：不增加会话标签/固定/归档与可配置键位（避免状态/配置膨胀）；不引入图片压缩/拖入图片（避免重型依赖，超限校验与压缩/移除提示已覆盖；文本附件截断已在共享 `load_attachment` 统一）。清理 `TODO.md`/`PARITY.md` 过期条目并勾选完成定义。

---

## 运维与诊断（doctor、serve status/stop、结构化调试日志）

- 新增 `dipi doctor [--agent-dir] [--socket]`：检查 agent 目录存在/可写、settings/models 解析、默认模型与 provider 凭据解析、MCP 配置、本地 serve/token 文件、终端能力、调试日志状态，输出 `[ok]/[warn]/[fail]/[info]`，存在 `[fail]` 时退出码 1。
- 新增 `dipi serve status [--socket]`（显示运行端点、live session 数及 id/流式标签/消息数/路径）与 `dipi serve stop [--socket]`（发送 `shutdown` 并报告停止），未运行时退出码 1。
- 新增结构化 JSONL 调试日志，默认关闭；`--verbose` 或 `DIPI_DEBUG_LOG` 可启用（`1`→`<agent_dir>/logs/debug.jsonl`、`stderr`、或显式路径），每行含 `ts/level/component/event` 与字段并统一经 `redact_sensitive` 脱敏；serve 启停/关闭与 TUI 断线/重连已埋点。新增 doctor、serve 控制与日志脱敏/文件测试。

---

## 终端适配（OSC 8 可点击链接与纯文本回退）

- `TerminalCapabilities` 新增 `osc8`（默认开启，`TERM=dumb` 关闭，可用 `DIPI_OSC8` 覆盖）；禁用时渲染帧剥离 OSC 8 转义并保留可见纯文本 `text (url)`。新增 shared 检测/剥离测试与 TUI 帧测试。

---

## 体验与安全（代码块语言标签与 OSC 8 控制图形防护）

- 围栏代码块同时支持 ``` 与 ~~~，开栏 info 首个词作为轻量语言标签显示（如 `╰─ rust ─`，缺省 `╰─ code ─`），`/copy code` 继续复制无围栏内容；同步更新 markdown golden。
- 修复控制序列净化后链接注入边界：`sanitize_osc8_url` 拒绝控制图形字符（`␛`/`␇`/C0 图形）与 C1 替换字符 `�`，避免转义后的控制序列被当作 OSC 8 URI 输出。

---

## 测试（长会话性能基准）

- 新增性能基准单测：1k/5k entries 首帧构建+渲染、暖缓存 30 次滚动、1k entries 10 次流式追加重建渲染、100 组 thinking/bash 折叠展开/收起、Linux `/proc/self/statm` RSS 增量；带宽松回归阈值并打印 `PERF` 指标（本机 debug：首帧 1k≈43ms、5k≈206ms/17.5k 行、滚动≈0.32ms、流式≈39ms、折叠展开≈2.9ms、RSS +10.9MiB）。

---

## 测试（渲染 golden 快照）

- 在 `crates/dipi-cli/tests/golden/` 新增固定宽度纯文本 golden 快照：markdown/表格/链接/代码块与中文宽度（36 列）、折叠摘要与展开的 thinking/bash/MCP 中文内容（40 列）、宽/窄输入底栏状态行（80/34 列，含中文 cwd 与扫描器）；测试同时断言不超宽，支持 `UPDATE_GOLDEN=1` 有意更新。

---

## 测试（PTY 冒烟套件）

- 新增 `scripts/pty_smoke.py` 与 Unix 集成测试：在伪终端中驱动真实 `dipi serve` + `dipi` TUI，覆盖启动/未 attach 提示、Ctrl+N 新会话、流式回复与工具调用、Ctrl+O 折叠展开、PgUp/PgDn/Ctrl+G 滚动、`/find` 搜索与清除、`/copy message` OSC 52 输出、resize 重绘、杀掉 serve 后 `Connection lost` 常驻提示与重启后 `/reconnect` 恢复、Ctrl+Q 干净退出；本地运行通过。

---

## 文档（终端支持矩阵）

- README 明确支持矩阵：Linux 常见 VT 终端、macOS iTerm2/WezTerm/kitty 与 Terminal.app、Windows Terminal、SSH/远程、tmux（颜色/鼠标/OSC52/extended-keys 配置）以及 dumb/`NO_COLOR` 降级与 `DI旧环境变量通配前缀` 覆盖项；与能力探测/键位解析文档保持一致。

---

## 终端适配（能力探测与降级）

- 新增共享 `dipi_client::terminal_caps`：根据 `TERM`/`COLORTERM`/`NO_COLOR` 探测颜色深度（truecolor/256/16/mono），并支持 `DIPI_COLOR_DEPTH`、`DIPI_SYNC_OUTPUT`、`DIPI_BRACKETED_PASTE`、`DIPI_MOUSE`、`DIPI_OSC52` 覆盖；`TERM=dumb` 自动关闭颜色/同步输出/括号粘贴/鼠标/OSC 52。
- TUI 启动/退出序列按能力发送 bracketed paste 与鼠标跟踪；渲染在禁用同步输出时省略 `?2026h/l`，ANSI16/单色输出对 SGR 颜色做最近 16 色映射或去色并保留粗体/暗淡/反色等属性；OSC 52 不可用时复制给出 `Copy unavailable` 提示而不发送剪贴板转义。新增探测/降级与 TUI 能力测试。

---

## 体验（附件发送前大小与 base64 帧校验）

- 共享附件常量新增 `MAX_PROMPT_FRAME_BYTES`（32 MiB 减去 64 KiB 元数据余量）与 `base64_encoded_len`；提交前重新校验单图原始/JSON base64 大小（≤10 MiB raw / ≤13.3 MiB base64）及估算序列化 prompt 帧总大小，超限时以“compress or remove”错误拒绝并保留编辑器文本与待发送附件。新增超限图片、多图 base64 溢出与合法载荷测试。

---

## 体验（附件预览/移除/替换）

- 待发送附件在输入分隔线上方渲染紧凑深色预览条（最多 3 行换行，计入预留布局行），按 `/detach` 编号显示 `[image]`/`[file]` 名称、MIME/大小/截断状态。
- 同名重新 `/attach` 会替换原附件（含类型变化）并通知 `Replaced attachment …`；`/attach` 输出编号详情和用法；`/detach <n>` 显示移除名称与剩余数量，清空显示 `Cleared attachments`；附件操作反馈走 Action 通知。新增预览/宽度/渲染/列表/移除/替换测试。

---

## 一致性（草稿、历史与队列恢复）

- 修复断线重连：切换 backend 前保存当前会话草稿（文本/光标/附件），完整快照重载后再恢复，避免重连丢失未发送输入；`LiveState` 添加 `#[serde(default)]` 兼容旧/部分快照字段。
- 新增测试：多会话草稿/附件互不串扰、恢复时提示历史保留且导航状态重置、`get_messages.liveState` 恢复 pending steer/queue 并能在后续重载清空。

---

## 测试（多行粘贴/中文/宽字符/emoji 回归）

- 新增回归测试覆盖 CRLF 多行粘贴规范化、控制字符丢弃、中文/宽字符/emoji/肤色修饰/组合字符在窄宽度（3/5/7 列）软换行后内容完整且不超宽、选区换行与撤销/重做、跨行退格字符游标，以及 app 层 bracketed paste + 扩展换行 + ZWJ emoji 渲染。

---

## 兼容性（终端键位矩阵）

- 输入解析新增 SS3 应用模式 (`ESC O A/B/C/D/H/F`)、rxvt/Linux 控制台 Home/End (`7~/8~`) 与 rxvt 修饰方向键 (`2A/B/C/D`、`5C/D`)，支持 xterm CSI 及 Ctrl+Enter/Alt+Enter 扩展序列兼容别名；补充覆盖各终端序列的矩阵测试。
- README 增加终端兼容矩阵：SSH/Linux 常见终端、tmux `extended-keys` 配置、Windows Terminal `sendInput` 绑定，以及方向键/PgUp/PgDn/Home/End 行为说明。

---

## 体验（编辑器操作补齐）

- 编辑器新增撤销/重做（`Ctrl+Z`/`Ctrl+Y`，快照栈，提交/程序恢复时清空）、按词移动（`Ctrl+Left`/`Ctrl+Right`，支持空格与中文边界）、行首/行尾维持（Home/End），以及 `Shift+方向键/Home/End` 逻辑选区：共享选区高亮渲染、输入/换行/退格/删除替换或删除选区、`/copy selection` 可复制干净逻辑文本、鼠标点击清除逻辑选区；解析 `CSI 1;2/1;5` 修饰方向键。新增编辑器与渲染/复制/解析测试。

---

## 体验（键盘选区扩展）

- 新增 `Ctrl+T` 转写区键盘选区模式：从当前可见转写区首行/主栏内容列开始，方向键、PageUp/PageDown、Home/End 移动焦点并扩展与鼠标一致的选区高亮；Enter 完成并按统一提取/OSC 52/`Copied selected content` 路径复制；Esc/Ctrl+C/Ctrl+T 取消。渲染时记录转写区可见行边界。新增中文选区/取消单测。

---

## 测试（跨折叠块选择复制回归）

- 新增回归测试覆盖展开的 thinking、bash 命令、MCP 工具块与中文宽字符：跨块选择复制时软换行 thinking 正确拼接无多余换行，各块保留换行，thinking/命令/MCP 输出 UI 前缀被剥离，中文内容完整保留。

---

## 体验（键盘复制入口）

- 新增共享 `markdown::fenced_code_blocks` 提取围栏代码块（```/~~~、保留内容、忽略围栏行）。
- 新增 `/copy [selection|message|prompt|code|tool] [n]`：无选区时默认复制最近 assistant 消息；`selection` 复用现有干净复制元数据并提示 `Copied selected content`；支持从最近往前第 n 条 assistant 消息、用户提示词、代码块（不带围栏）或工具输出，通过 OSC 52 写入并显示 Copied 通知。新增共享层与 TUI 复制测试。

---

## 体验（会话内搜索）

- 新增 `Ctrl+F`（预填 `/find `）与 `/find [--case] <query>`、`/find-next`、`/find-prev`、`/find`（清除）：在渲染后的转写行上按显示宽度（CJK 正确）匹配，当前匹配高亮为粗体黄底、其余匹配为青底，保留链接与复制元数据；命中后自动滚动到匹配行并通知 `Match x/N for query`（大小写敏感时标注）；切换/加载会话或 `/clear` 自动清除搜索。新增 CJK 列测试与高亮/导航/大小写测试。

---

## 体验（侧栏操作键盘路径）

- 侧栏焦点下 `Ctrl+N` 新建会话（清除焦点/过滤），`Ctrl+R` 为所选会话打开 `/name ` 重命名输入（通过 `rename_session` + `sessionPath` 支持非当前会话），`Delete` 对所选会话打开键盘可操作的删除确认弹窗；确认删除非当前会话只移除该文件不切换当前会话，非当前流式会话会被拒绝。新增键盘路径单测。

---

## 体验（跳到下一未读/流式会话快捷键）

- 新增 `Ctrl+U`：从当前会话之后按列表顺序循环查找下一个 `unread` 或 `streaming` 的会话并切换（跳过当前会话）；不存在时显示 info 通知。新增 app 层测试覆盖未读、流式、无目标三种情况。

---

## 体验（会话过滤搜索与快速切换）

- 侧栏键盘焦点下直接输入即可实时过滤会话（大小写不敏感、多关键词全部匹配名称/workspace 标签/cwd/路径/id），顶行显示 `/query N/M`，无匹配显示 `(no matches)`；Backspace 编辑，Esc 先清空过滤再退出焦点，Enter 快速打开所选会话。
- `/sessions [query]` 按同一匹配器过滤列表并更新 `/resume` 编号；`/resume <query>` 也支持按名称/workspace/cwd/路径/id 在最新会话列表（必要时按需拉取）中快速切换，未命中再回退服务端 id 解析。新增匹配与过滤导航测试。

---

## 体验（侧栏键盘导航）

- 新增 `Ctrl+B` 切换侧栏键盘焦点（帮助/底栏提示同步）：`Up/Down` 移动选择并自动滚入可视区、高亮选中行，`Enter` 打开所选会话并返回编辑区，`Esc`/`Ctrl+B` 退出侧栏焦点且不中止生成/不清空输入；未 attach 的启动界面同样可用。新增 app 层测试。

---

## 可靠性（远程 token 文件与断线常驻提示）

- 远程认证 token 解析支持 `@path` 读取 token 文件（`~` 展开、空文件/空白/读取失败给出脱敏诊断），并保持 CLI `--token` > `DIPI_SERVE_TOKEN` > `tui.json` 优先级。
- 断线时 Notification Center 显示常驻 `Connection lost: … — use /reconnect` 错误提示，成功 `/reconnect` 后自动清除。

---

## 可靠性（`/reconnect` 断线恢复）

- 新增 `/reconnect` 斜杠命令（含帮助与补全列表）：重新执行本地 IPC 或远程 `--host` 连接（复用 token/配置），重新 attach 当前会话，清空过期 transcript/liveState，并通过完整 `get_messages` + `liveState` 快照恢复消息与队列状态；成功/失败分别给出通知。新增 app 层测试。

---

## 安全修复（日志与错误脱敏）

- 新增共享 `dipi_ai::redact::redact_sensitive`：对 `Authorization`/`X-API-Key` 头、`Bearer` token、`token=`/`api_key=` 查询参数、敏感 JSON 字段（`apiKey`/`token`/`access_token`/`password`/`client_secret`/`data` 等）、data URI `;base64,` 载荷及长度 ≥32 的不透明 token/base64 串统一替换为 `<redacted>`，保留普通文本可读。
- MCP 日志行写入前脱敏；setup 诊断、远程错误帧、CLI/`dipi serve` stderr 错误、TUI Info/通知/状态文本均脱敏；`dipi serve` 不再向 stdout 打印原始 HTTP token（改为提示 token 文件或 `--token`）。
- 补充 redaction 单测、MCP 日志脱敏测试与远程错误帧脱敏测试。

---

## 安全修复（转写内容终端控制序列统一净化）

- 共享层新增 `sanitize_control_chars`/`decode_control_chars`：C0 控制字符显示为 Unicode 控制图形（ESC→`␛`、BEL→`␇` 等）、DEL→`␡`、C1→`�`，制表符展开 4 空格；markdown/工具输出/thinking/Info/通知文本在换行、截断与最终 ANSI 边界统一净化，模型/历史/用户内容无法注入 ESC/OSC/CSI（清屏、改标题、OSC 52、光标移动等）；编辑器插入/粘贴丢弃控制字符。
- 选区复制时把 C0 控制图形还原为原始字节，显示安全同时复制内容保持原始；补充共享层与 TUI 注入/复制测试。

---

## 功能（#4 `pd` 像素风 dipi 图标及 Windows 资源嵌入）

- 自绘 MIT 许可的 16×16 像素风 `pd` 字母组合图案（深紫底、青/粉边框、黄色 `p`、青色 `d`、彩色点缀），提供 `assets/dipi-icon.svg`、16/32/256 PNG、`dipi.ico`（16/32 BMP + 256 PNG）及纯标准库生成脚本 `generate_icon.py`，`assets/README.md` 记录文件与许可。
- 新增 `crates/dipi-cli/build.rs`：仅 Windows target 自动查找 `$WINDRES`/`<target>-windres`/`x86_64-w64-mingw32-windres`/`windres`/`llvm-windres` 编译 `assets/dipi.rc` 为 COFF 资源并链接进 `dipi.exe`；找不到时给 cargo warning 继续构建，Linux/macOS 不执行资源编译、不引入新依赖。
- 验证 `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` 与 Windows release 构建成功，且 `dipi.exe` 包含 `.rsrc` 段。

---

## 功能（#15 右侧栏显示当前会话已加载并注入的 skill/MCP）

- `get_state` 新增 `activeSkills`（已加载且实际注入 system prompt 的 skill：未禁用模型调用且当前工具选择包含 `read`/`bash`）与 `activeMcp`（已连接且当前会话工具选择中有激活工具的 MCP server 及激活工具数）；不返回全部启用/失败配置。
- 右侧栏顶部渲染可折叠分组 `▾/▸ Skills (N)` 与 `▾/▸ MCP (N)`，条目 `• name` / `• server (N tools)`，空组显示 `(none)`；窄栏名称带 `…` 截断，分组标题可点击折叠/展开且悬停高亮（命中列避开右侧分隔线拖动热区），鼠标滚轮在右侧栏内滚动条目列表；加载/切换会话/reload 时通过 `refresh_cached_state` 刷新。
- 新增分组/渲染/截断/滚动/命中单测与 RPC 集成测试（验证启用 skill 纳入、禁用 skill 排除、MCP 激活 server 纳入、`--no-tools` 时均为空）。

---

## 改进（#9 聊天窗口右下角向下跳转箭头）

- 移除底部 footer 左侧的 `↓ Bottom (Ctrl+G)` 文本按钮，改为在聊天转写区右下角右边框单元格显示可点击 `↓`（仅在非 follow-bottom 且无模态框/自动补全覆盖时显示）。
- 点击命中该单元格，与 `Ctrl+G`/`Ctrl+End` 走同一跳转逻辑；位于转写正文、滚动条 gutter 与折叠命中行之外，且点击优先于该格的右分隔线拖动，不破坏文本选择/折叠/滚动条行为。
- 新增位置几何与 TuiApp 渲染/点击/滚动条独立性测试。

---

## 改进（#13 动作类 `Info` 改为 Notification Center 通知）

- 审计所有 `self.info` 调用：动作/事件反馈（delete、reload、rename、cwd、attach 错误、workspace-name、model/thinking、compact、retry、加载/回答/会话切换错误等）统一改为 Notification Center 通知（`Action`/`Compaction`/`Retry` key；成功 3s、信息/警告 4s、错误 6s），不再向聊天窗口追加 `Entry::Info`。
- `/help`、`/sessions`、`/models`、`/skills`、`/mcp`、`/context`、`/session`、附件列表及历史内容消息保留在聊天窗口；历史 `Entry::Info` 渲染保持兼容。
- 新增通知级别/TTL 映射测试与 TuiApp 级测试确认动作反馈仅进入 notifications、不污染 transcript。

---

## 功能（#11 输入框 `@path` 文件引用高亮）

- 输入框编辑器行渲染时识别 `@path` token（行首或空白后的 `@`，到下一空白为止；支持中文、`/` 路径分段、未完成 token、多个 token、跨软换行续行；`user@host` 不高亮），使用浅橙色 `38;5;215` 显示。
- 仅影响显示层 ANSI span：底层 editor 文本、光标/鼠标点击几何、换行、选区/复制、历史与提交内容保持原始字符，不混入颜色转义。新增 token 范围、跨换行高亮与复制清洁性测试。

---

## 功能（#12 TUI 聊天窗口支持 OSC 8 超链接）

- Markdown 链接在支持 OSC 8 的终端中输出 `OSC 8;;URI ST 文本 OSC 8;; ST` 可点击超链接，保留 `text (url)` 纯文本回退；链接元数据以 `RenderedLine.links` 显示列区间保存，不进入可见文本/复制内容。
- 仅允许 `http://`、`https://`、`mailto:` 且不含控制/空白的 URL 生成 OSC 8；`javascript:`/`data:`/`file:` 及含 ESC/BEL 的控制序列注入保持纯文本，链接标签/URL 过滤控制字符；支持 `DIPI_OSC8=0/false/off/no` 关闭（终端不支持时忽略序列仍显示纯文本）。
- 选择高亮透传 OSC 序列且不计入列宽，复制/选区用 `strip_ansi_sequences` 去除 OSC 8；新增链接渲染/复制/跨行换行/不安全 scheme/控制注入/开关策略测试（终端手工验证项记录在最终报告）。

---

## 改进（#10 Markdown 表格单元格自动换行，不再截断为 `…`）

- 表格列宽按终端宽度收缩后，单元格内容使用 display-width-aware 自动换行（空格分词优先、超长单词与 CJK 按字符宽度断行、组合字符不拆开），多行单元格组成对齐的多行表格行，边框/分隔线及左/中/右对齐保持清晰；列内含宽字符时最小宽度为 2，极窄终端保留逐行 `a | b` 纯文本回退。
- 移除 `fit_table_cell` 的 `truncate_chars` 截断路径，新增共享 `wrap_table_cell` / `table_column_widths_with_min` 单元测试及 TUI 长英文/CJK/对齐/窄终端回退测试。

---

## 功能（#16 过长用户提示词默认折叠为最多 6 行，可点击展开）

- 聊天窗口用户提示词超过 6 行（按终端显示宽度换行，含图片附件状态行）默认折叠：显示前 5 行 + 一行 `    ▸ … N more lines` 折叠提示（窄宽度自动缩短并保留 `[N image(s)]` 隐藏图片数量；CJK 宽度不溢出），保留 `>>> ` 首行前缀与橙色背景框。
- 点击提示词框任意行切换该 entry 的展开/收起（`prompt_overrides` 按 entry index 维护，切换会话加载历史与 `/clear` 时清空）；展开后按原规则完整显示并支持现有选区复制；短提示词行为不变。
- 新增长提示词折叠/展开、短提示词不折叠、CJK 宽度、图片附件数量单测。

---

## 修复（#7 文件工具 `[done (0ms)]` 耗时核实与显示）

- 复现/实测：直接测量真实工具路径，`write` 约 17–78µs、`read` 约 13–34µs；`agent.rs` 用 `Instant::now()` 包裹工具执行并 `as_millis()` 截断，`ToolExecutionEnd` 事件与持久化 `ToolResultMessage.duration_ms` 传递一致且均为整数毫秒，`0` 确为真实 `<1ms` 而非计时/事件丢失。
- 修复显示：共享层新增 `format_duration_ms`，0ms 显示为 `<1ms`（文件工具 `[done (<1ms)]` 及命令/工具耗时统一使用），保留历史 `duration_ms` 字段兼容；补充共享单元与 TUI 渲染测试。

---

## 功能（#6 session `workspace-name` 属性）

- 新增 `/workspace-name <name>` 斜杠命令：设置当前 session 的持久 `workspaceName`（存储于 JSONL header），无参数显示当前值，`-` 清空；加入帮助与 `/` 补全。
- session JSONL 旧文件无该字段时默认为空；`get_state`、`get_messages`、`list_sessions`、`list_live_sessions`、`set_workspace_name` RPC 与 `/session` 均返回/展示该字段；serve 列表合并 live session 值。
- 侧栏会话标题在设置后显示为 `<session name> [<workspace name>]`（未设置不显示后缀，截断/宽度规则保持）；切换/重启/重新打开后保持正确。
- 新增 session 持久化/重开/清空单测、serve RPC+列表+切换+清空集成测试与侧栏显示单测。

---

## 改进（#2 侧栏 `+ New session` 行改为 `Sessions` 标题右侧 `+` 按钮）

- 移除独立的 `+ New session` 行；`Sessions` 标题行左侧显示标题、右侧显示可点击 `+` 按钮（窄侧栏自适应为紧凑 `+`），会话列表上移（标题下保留一个空白行），空列表/滚动/窄栏布局稳定。
- 点击命中区限定在按钮实际显示列（与 hover 背景高亮完全一致，且避开左右分隔线两列拖动热区）；`Ctrl+N` 与 `/new` 行为不变。
- 更新侧栏常量/单元测试（标题渲染宽度、命中列、hover 样式、窄栏不溢出）。

---

## 改进（#1 `read` 工具调用/结果按调用自动折叠）

- `read` 与 `write`/`edit` 共用 per-call 子折叠：流式/运行显示 `    ▸ ✎ Read file <path> [reading]`，完成显示 `[done (duration)]` / 历史 `[done]` / `[error]` / `[cancelled]` 及对应状态图标与颜色；稳定 fold key 跨 generating → running → done 保持展开状态。
- 点击折叠行或 `Ctrl+O` 展开显示完整 `read(...)` 调用与结果，保留错误着色和 200 行截断；`read` 在 phase 统计中仍计为 other tool、不计入 modified files。新增 live/generating/running/done/error/history 单测。

---

## 改进（换行键位：`Ctrl+J`）

- 不启用增强键盘协议，换行统一使用 `Ctrl+J`，UI/README 不再宣传 `Shift+Enter`；已解析的扩展换行序列仅作兼容输入而不依赖。

---

## 改进（#3 流式队列快捷键 `Alt+Enter` → `Ctrl+Enter`）

- 当前决定：流式 queue 主键为 `Ctrl+E`（0x05，不发 `--offline`/不使用 `Ctrl+S`），footer 提示 `Enter steer · Ctrl+E queue`；`Ctrl+Enter`/`Alt+Enter` 序列仅保留为兼容别名。
- 新增 CSI 解析：CSI-u / kitty `13;5u`（含 Shift/Alt 组合位与 keypad `57414;5u`）、xterm modifyOtherKeys `27;5;13~`、变体 `13;5~`。
- 不依赖终端扩展协议；`Ctrl+E`/`Ctrl+J` 为单字节绑定，无需额外 keybinding。

---

## 修复（#14 `/compact` 切换会话/重启后的完成状态恢复）

- 服务端事件帧新增 `sessionId` 归属字段；`RemoteSession` 事件回调携带可选 session id，TUI 仅接收当前会话事件（无 sessionId 的本地/嵌入事件保持兼容），切换会话时保留属于新会话的排队事件、丢弃旧会话事件。
- `LiveState` 新增 `compaction: CompactionStatus`（唯一 id、reason、`running`/`done`/`cancelled`/`error`、tokensBefore/After、errorMessage），随 `get_state`（`compaction`）与 `get_messages.liveState` 返回；每次压缩完成/失败/取消后追加 `compaction_result` JSONL 条目（不参与上下文投影），并在恢复会话时载入最后状态（若为运行中则标记为中断错误）。
- TUI 收到压缩事件后通过 `get_state` 刷新状态并去重显示完成/取消/失败消息；切换会话或重启 serve 后由 `load_history` 的 liveState 恢复并显示一次通知，上下文统计随 `CompactionEnd` 刷新。
- 集成测试覆盖：慢压缩期间并发 `compact` 被拒绝、切到新会话、后台完成后切回验证状态与摘要、关闭并重启 serve 后重新打开仍恢复状态/摘要/上下文；新增 session 事件 id 过滤单测。

---

## 修复（`/attach` 单路径解析与可读错误提示）

- `/attach <path>`（别名 `/file`）现在只解析单个目标路径：首尾成对单/双引号剥离，引号内路径可含空格；未加引号时只取第一个空白分隔 token，忽略后面的消息文本；支持 Windows 盘符/反斜杠路径原样传递；多附件通过多次 `/attach` 追加，不解析 `-- <message>` 或多路径。
- 附件失败提示改为简短可操作且保留真实路径：`file not found: <path>`、`is a directory: <path>`、`permission denied: <path>`、`image too large (max 10 MB): <path>`、`binary file not supported: <path>` 等，不再拼接原始 OS 错误串；TUI 显示为 `Attach failed: ...`。
- 共享层单元测试覆盖引号/空格/Windows 路径/尾随文本、缺失文件、目录、二进制、超限图片、不可读文件；同步 README/AGENTS/DECISIONS/TODO/PROGRESS。

---

## 重构（抽取 `dipi-client` 与 `presentation` 共享层）

- 新增 workspace crate `dipi-client`，迁入原 `dipi-cli` 的共享客户端模块：`backend.rs`（`RemoteSession`/`SessionBackend`/本地与远程连接初始化）、`ws.rs`（WebSocket 客户端/服务端辅助）、`local_ipc.rs`（Unix socket / Windows named pipe）、`modes.rs`（RPC/JSON/print 协议分发）、`cli.rs`（参数解析）与 `tui_config.rs`（`tui.json`）。
- 新增纯展示模块 `dipi_client::presentation`：`command_list`（内置 21 个斜杠命令与 `/`、`@` 过滤）、`markdown`（表格切分/对齐/列宽压缩，供后续单元格换行与 OSC 8 扩展）、`tool_summary`（工具路径/标签/状态/折叠 key/参数摘要）、`session_text`（会话标题、cwd 缩写、token/文件大小格式化、显示宽度/截断/换行）、`attachments`（图片 MIME、10 MB/512 KB 限制与加载）。不依赖终端或 GUI 类型。
- `dipi-cli` 改为依赖 `dipi-client` 并重导出原模块路径，TUI 行为不变（89 个 TUI 单测全绿）；新增共享层单测覆盖响应匹配、错误传播、连接关闭时 pending 请求失败、事件回调转发、host/token 配置和展示模块。同步 README/AGENTS/DECISIONS/TODO/PROGRESS/GENERAL-TODO/GUI-TODO。

---

## 修复（API key / 配置路径解析使用 server 上下文）

- `ModelRegistry::load` 改为只接收 server agent dir 与 CLI API key，不再传入/使用 session workspace cwd；`models.json`/`auth.json` 中的 `apiKey`/`baseUrl`/headers 在加载时用统一的 server 配置上下文解析一次。
- `$HOME`/`${HOME}`/前导 `~` 使用 server 进程环境与 server home（含 `USERPROFILE`/`HOMEDRIVE`+`HOMEPATH` 回退）；`!command` 以 agent dir 为工作目录并注入 server `HOME`，不再受 session cwd 或远程客户端路径影响。
- `!command` 失败不再静默返回空字符串：保留退出状态与脱敏（控制字符/疑似长密钥替换为 `<redacted>`）的 stderr 诊断，`resolve_for_stream` 返回明确的 “Failed to resolve API key ...” 错误而不是误导性的 `No API key found`；命令失败错误不可重试。
- 新增单元测试覆盖 agent dir 内命令解析、load 不含 session cwd、`~`/`$HOME` server home 展开、命令失败诊断与脱敏、server `HOME` 环境；同步 README/AGENTS/DECISIONS/TODO/PROGRESS。远程 TUI workspace cwd 本地路径问题仍按约定暂缓（独立问题 B）。

---

## 功能（全局队列模式配置）

- `settings.json` 新增全局配置 `steeringMode` / `followUpMode`，可选值 `"one-at-a-time"`（默认，每轮 drain 一条）或 `"all"`（一次 drain 当前队列全部条目并按顺序一起注入）；非法值会给出启动诊断并回退默认。
- `AgentSession` 创建时从全局设置初始化两种队列模式，对 CLI/RPC/TUI/serve 创建的所有会话生效；原有 RPC `set_steering_mode` / `set_follow_up_mode` 继续作为当前会话的运行时覆盖，`get_state` 仍返回生效模式。
- 单元测试与集成测试覆盖默认值、全局配置加载、非法值回退和 RPC `get_state` 生效结果，文档同步更新。

---

## 功能（pending steer/queue 紧凑提示词与取消）

- 流式期间 pending 的 steer/queue 消息显示在聊天记录区底部（输入框分隔线上方），采用与用户提示词一致的橙色背景紧凑条，只包住换行后的文字；新消息追加在底部，整体将聊天记录视口向上推，最多显示/提交 5 条；第 6 条流式排队提交会被拒绝并显示错误通知，输入框内容保留。
- 每条提示词带 `steer ` / `queue ` 前缀，右侧第一行有可点击的 `[✕]` 按钮；点击通过新增 RPC `cancel_queue_item`（按 kind + 文本匹配）取消单个排队项，服务端移除后重新发 `QueueUpdate` 刷新；不再显示旧的 `Pending: N steer · M queue` 通知，切换会话时清空 pending 显示。
- 同步调整 transcript 视口、滚动条、输入分隔线命中与输入框拖动高度计算；单元测试、RPC 集成测试和 PTY smoke 验证堆叠、取消、最大 5 条与橙色样式，文档同步更新。

---

## UI 细节修复批次（含 thinking 显示简化）

- 输入框横向分隔线命中区缩至仅分隔线本身所在行，取消 ±1 行扩展：修复输入框第一行文字无法复制、最底部 pending steer/queue 提示词取消按钮无法点击的问题。
- 侧栏 streaming Braille 图标旋转放慢到每 160ms 一帧（4 × 40ms），输入框 footer 扫描器保持 40ms。
- 移除输入框 footer 与底部快捷键 footer 之间的空白行，footer 稍向下贴近快捷键提示行。
- 折叠块点击与 Ctrl+O 展开/折叠不再弹出状态/通知消息，保留折叠状态切换与事件处理。
- 输入框 footer 右侧思考强度只显示值（如 `high`），去掉 `thinking:` 前缀；模型/context 不变。同步更新测试、PTY 验证与文档。

---

## 输入框体验修复（Esc / 选区复制 / 批量删除）

- 去掉空闲状态下 `Esc` 清空输入框的行为：空闲按 `Esc` 不再清空草稿（避免多按一次误触发 abort）；streaming 时 `Esc`/`Ctrl+C` 仍可中止生成，弹窗/自动补全中的 `Esc` 仍正常关闭；空闲底部提示不再显示 `Esc abort`。
- 输入框支持鼠标拖拽选区后的批量删除：`Backspace`/`Delete` 一次删除整个选中范围；跨逻辑行时同时删除对应换行。
- 输入框选区复制复用 thinking 块的干净复制逻辑：去掉 `> ` / 两空格前缀与右侧填充空格，保留真实行尾空格，软换行续行拼接时不插入多余换行或空格，逻辑换行保持原样；编辑器行选区使用完整主内容宽度（不受 transcript 滚动条 gutter 限制）。
- 新增单元测试与 PTY smoke 验证（换行选区复制逐字符一致、批量删除、空闲 Esc 不清空输入），并同步更新文档。

- 输入框支持鼠标点击定位光标：点击已渲染的输入文本行会把光标移动到对应字符边界（软换行续行映射到同一逻辑行偏移，CJK 宽字符左/右 cell 映射到字符前/后；点击前缀定位到当前视觉行开头，点击尾部空白定位到行尾，主内容区外点击忽略）。

- 输入框 footer 上移一点：恢复为与底部 key-hints footer 之间保留 1 行固定空白行（该空白行计入输入区块高度并相应压缩 transcript 视口），不做配置项。

- 合并 TUI 状态文件：布局偏好（`sidebarWidth` / `rightWidth` / `inputRows`）并入 `<agent_dir>/tui-state.json` 的 `layout` 字段，与 session 未读/已读状态共用同一个原子写入的状态文件；旧的 `<agent_dir>/tui-state.json` 启动时自动迁移合并并删除（若统一状态已有布局则以统一状态为准），不再单独维护布局文件。

- 请求容错与重试增强：修复网络发送失败（如 `Request failed: error sending request for url (...)`）、流读取/JSON 异常被当成不可重试错误直接终止流程的问题。现在会保留 ProviderError 的可重试标记与 Retry-After，经 AssistantMessage 传入 agent 重试循环，按指数退避重试（默认最多 3 次，可配置）；覆盖 DNS/连接/TLS/超时/流中断/HTTP 408/409/425/429/5xx/限流等临时错误，并支持取消/abort_retry。压缩摘要请求同样加入重试与事件，MCP HTTP 的 body/SSE 异常也会重试；配置类永久错误仍直接失败。新增单元与断连恢复集成测试。

- 规划文档：新增 `docs/design_workspace_checkpoints.md`，记录二期工作区检查点（Workspace Checkpoints）需求与设计：工作区级基线快照、包含 bash 副作用的变更扫描、unified diff、逐文件/全部 Keep 与 Revert、按 session 持久化的内容寻址存储、RPC 协议、TUI `/changes` 与 diff/确认弹层、冲突检测、忽略目录/大小限制、测试计划与验收标准。该功能尚未实现，本次仅文档规划。

- TUI 文件编辑折叠块：`write`/`edit` 工具调用和结果现在在展开的 phase 详情中拥有独立的 per-call 折叠块（默认折叠）。流式生成/运行中显示 `Write file <路径> [writing]` 或 `Edit file <路径> [editing]`；完成后显示 `[done (耗时)]`（历史结果 `[done]`）、`[error]`、`[cancelled]`，沿用标准状态图标与颜色。展开时保持相同文件路径标题，并原样复用现有流式调用/输出/结果内容；稳定 fold key 跨 generating → running → done 保留展开状态。新增各状态单元测试并更新原 phase 详情测试。

- 移除可拖动分隔线/滚动条的 Hover 提示通知：不再在 Notification Center 显示 `↕ Drag to resize input`、`↔ Drag to resize width`、`↕ Drag to scroll` 等拖动提示；移除不再使用的 Hover 通知 key 与 Hint 通知等级/颜色并更新测试。鼠标 hover/drag 事件、分隔线/滚动条命中区与拖动行为、分隔线悬停箭头及滚动条高亮均保留不变。文档同步更新。

- 侧栏 streaming 图标改为完整转一圈：Braille 动画由 4 帧扩展为 10 帧完整循环（`⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`），每帧保持 160ms，避免只转部分圈后跳回；新增帧顺序/回绕单元测试并同步文档。

- 文档约束补全审计：通读历史提交差异，把已实现但文档漏写或表述不完整的约束补入 `AGENTS.md`/`README.md`/`DECISIONS.md`：Provider 超时优先级/请求头/思考等级裁剪与预算；Compaction 默认值（reserve 16384、keepRecent 20000、threshold 90）、模型覆盖优先级、触发条件、摘要请求限制、文件操作清单与并发/过期 usage 规则；`ask_user` 最多 8 个选项、单挂起问题、回答校验与默认工具集；修改路径 `.`/`..` 解析及纯文本 phase 不生成折叠摘要；工具截断/临时文件/Shell 超时与附件大小/二进制/MIME 规则；MCP 命名哈希/输出截断/日志/stdio 上限；Serve 环境变量最小值和 HTTP/WebSocket 大小上限；TUI 滚动冻结与跳转、布局断点/命中行/状态迁移、标题 40 字截断/未读重基准、快捷键/补全/斜杠别名与粘贴上限；完整 RPC 命令列表及本地知识库 fixture 测试跳过规则。同步修正 README 中过期的悬停提示与旧 `Pending:` 状态文案；本次仅文档变更。

- 跨平台支持（Linux / macOS / Windows）与 `tui.json` 配置：
  - `dipi` TUI、`dipi serve`、本地 IPC 与远程 `--host` 客户端现在三平台共用同一协议与界面实现：Unix 使用 Unix domain socket，Windows 使用与 `--socket`/`DIPI_SOCKET` 路径确定性映射的 Windows named pipe（也支持字面 `\\.\pipe\...`）。服务端连接与 TUI 后端改为基于 `AsyncRead + AsyncWrite` 的通用字节流，平台差异隔离在 `local_ipc`。
  - 新增 `<agent_dir>/tui.json`（用户可编辑 TUI 配置，缺失时自动生成默认值）：`autoStartServe` 默认 `true`，本地无 serve 时自动以分离进程拉起 `dipi serve` 并等待就绪；`autoStartServeWithHost` 默认 `false`，配置远程 `host`（或 CLI `--host`）时默认不再拉起本地 serve，可显式开启；支持 `host` 与 `token`（`$VAR` / `!command`，优先级 CLI `--token` > `DIPI_SERVE_TOKEN` > 配置）。`settings.json` 仍为 serve/agent 配置，`tui-state.json` 仍为自动写入的布局/未读状态，且使用解析后的 `--agent-dir`。
  - 新增远程 TUI 连接：`dipi --host <host[:port]> --token <token>`（支持 `ws://`、`wss://`、`http://`、`https://`，裸地址默认 `ws://` 端口 8765、路径 `/ws`），通过 `dipi serve --http` 的 `/ws` WebSocket（Bearer 鉴权、文本帧 JSONL、掩码客户端帧、分片/ping/close）复用同一协议；`wss/https` 使用 `rustls` + 平台证书校验（ring provider）。
  - Windows TUI 终端层使用 Windows Console VT 原始模式（保存/恢复控制台模式，开启 VT 输入/输出，输出 CP 65001，`ReadConsoleW` UTF-16/代理对读取、`WaitForSingleObject` 超时，`GetConsoleScreenBufferInfo` 尺寸），保持原有 ANSI 渲染、布局、快捷键、鼠标/粘贴、折叠与通知细节不变；建议 Windows Terminal / Windows 10+。
  - 跨平台工具与路径：Windows `BashTool` 依次选择 Git Bash / pwsh 或 PowerShell / cmd.exe，`powershell` 工具在 Windows 上实现；Windows 子进程使用 `CREATE_NO_WINDOW`，超时/中止使用 `taskkill /T /F`；配置 `!command` 在 Windows 使用 `cmd /C`；`HOME`/`USERPROFILE`/`HOMEDRIVE`+`HOMEPATH` 与 `~/`、`~\` 展开覆盖 core/tools/skills/MCP/TUI；TUI 状态写入兼容 Windows 重命名覆盖。
  - 测试新增 `tui.json` 配置、WebSocket 客户端 URL/帧、远程主机连接（错误 token 拒绝与成功会话）、自动拉起 serve 集成测试；集成测试改为平台本地 IPC 辅助函数与通用流；Linux 完成 fmt/clippy/测试与 Windows 目标编译检查，文档已同步。


## 2026-12-29 全量更新摘要

- 旧品牌硬切完成（工作树零残留，静态检查脚本 + 测试）；项目配置 `.dipi/`，环境变量/Bash 注入全部 `DI旧环境变量通配前缀`，系统提示/CLI/HTML/错误/provider 头统一 dipi；自建兼容 session fixture。
- 键位：`Ctrl+J` 换行，`Ctrl+E` 队列（禁用 `Ctrl+S`），不宣传/依赖 `Shift+Enter` 或增强键盘协议；`Ctrl+Enter`/`Alt+Enter` 仅兼容别名。
- MCP：404 会话失效最多一次重连重试；`instructions` 有界脱敏注入系统提示；完整 MCP Prompts（目录/缓存/分页、`/mcp`、`/mcp:server:prompt [args]`、自动补全、`get_state.mcpPrompts`、系统提示目录、`mcp_get_prompt` 工具、截断/清洗/图片附件/错误）；删除 resources 链与 MCP 日志/错误状态死配线。
- Ponytail 清理 + `--no-approve` 修复：删除死 API/字段/标志与未用依赖，合并路径/shell/merge/close_open/响应辅助/图片 MIME/OSC8 判定；`include_project=false` 现在同时禁用项目 skills/prompts/SYSTEM/APPEND/context；保留 `extensions.rs`。
- TUI I/O 架构重写：serve 权威 `SessionViewModel` + revision；原子 snapshot + 线性 delta/control patch；有界 per-client publisher 60Hz 合并与慢客户端 snapshot 降级；客户端纯 `view_model`、无 inline await 主循环、稳定 item id/version/dirty 投影、切会话无重复 get_messages、revision gap 重新同步、旧会话 patch 丢弃、乐观用户回显与对账/失败通知、与 pending strips 去重。
- 验证：fmt/clippy 零警告、全量测试（含 PTY/golden/性能/legacy_brand）、Windows GNU cross-check/release、Linux musl 静态 release 部署到 `~/.me/bin/dipi`；真实 provider 身份头需在真实服务上人工确认（测试仅 mock）。

## 2026-12-30 压缩状态改为聊天窗口显示

- 压缩不再使用 Notification Center：删除 `Compaction` 通知 key 和 `/compact` 状态通知。
- 压缩中聊天窗口底部显示 `⠋   Compacting ...`（前置动态 Braille 转圈，与完成行图标列对齐，缓存行动态渲染不重建 transcript）；输入框可继续输入、换行、编辑，但 `Enter`/`Ctrl+E` 不会发送并保留草稿，slash 命令仍可执行。
- 压缩成功视图模型发出 `CompactionSummary` item，聊天窗口显示 `✓   Compaction complete: <before> → ~<after> tokens`（历史恢复仅显示 `<before> tokens before`），紧接着按 Markdown 显示完整压缩摘要；摘要仍通过会话 `compaction` 条目自动注入后续模型上下文，无需手动重新注入。
- 压缩失败/取消在发生时追加一条按时间顺序排列的 `✗   Compaction failed: ...` / `⊘   Compaction cancelled` 记录，后续内容排在其下方，不再一直钉在最底部；重新加载 snapshot 时不因持久化的 error 状态再次显示失败行。
- 单测覆盖视图模型 meta/summary item、压缩中转圈动画/输入拦截/完成后摘要顺序、失败一次性记录及 snapshot 不重显；fmt/clippy/全量测试通过，Linux musl release 已重新部署。

## 2026-12-30 修复 TUI 快照状态同步遗漏

- 修复附着/切换会话后输入框模型显示 `-`：snapshot/patch 的 `ViewMeta.model` 与 `thinking_level` 现在会直接更新 footer；`/model`、`/model <pattern>`、`/thinking` RPC 返回也直接更新模型和思考等级。
- 修复同类状态不同步：会话切换时清空旧的 context 用量、右侧栏 active skills/MCP、会话标签；snapshot 后后台刷新 `get_state` 获取会话级聚合；`/cd`、`/reload`、`/name`、`/workspace-name` 成功后也会刷新状态；并校验 `state` 响应的 `sessionId`，忽略旧会话的过期响应。
- 新增快照/patch 模型与 thinking、右侧栏刷新和过期状态过滤测试；fmt/clippy/全量测试通过并重新部署。

## 2026-12-30 内存与泄漏审计修复

- 修复 `truncate_tail` 每处理一行被截断输出就 `Box::leak` 泄漏内存的问题，改为拥有所有权的行缓冲；补 partial-line 截断测试。
- 修复 `SessionViewModel.last_tool_preview` 每个历史工具调用永久保留一份预览字符串的问题：工具结束和 Agent settle 时清理。
- 修复 `RemoteSession::request` 发送失败/取消后 pending oneshot 残留的问题，加入 Drop guard 与响应清理。
- MCP stdio 读取在读取过程中强制 16 MiB 行上限，避免超长行先无界分配再检查；serve WS 分片消息累计强制 32 MiB 上限并及时释放分片缓冲。
- 移除 bash tool guideline 中残留的 旧环境变量通配前缀 文案，并强化 legacy brand 脚本/测试对通配环境变量前缀的检查。
- fmt/clippy/全量测试/legacy brand 检查通过，musl release 重新部署。

## 2026-12-30 彻底内存/背压修复

- WebSocket 客户端与 RemoteSession 改为有界背压：WsStream 双向 256 KiB duplex 管道，替代无界 channel；RemoteSession 出站请求队列有界 256，慢客户端/写阻塞不再无限堆内存。
- Bash 流式预览只读取有界尾部切片（不在每个 chunk 复制整个 16 MiB 缓冲），移除无用的 latest_result 克隆；Bash/MCP 截断输出临时文件自动保留最新 64 个并清理旧文件（带单测）。
- 压缩后释放历史内存：SessionManager 将压缩保留窗口之前的 entry 从内存裁剪（完整 JSONL 仍在磁盘，tree/fork/entries 按需从磁盘重载；统计/消息数/模型/thinking/会话名保留聚合值）；CompactionResult 进程内携带投影后的上下文消息，view model/TUI 用压缩后的摘要+保留消息替换旧 transcript，活跃内存随压缩工作集收缩。
- 补充 MCP stdio 行读取期 16 MiB 上限、serve WS 分片总量 32 MiB 上限，修复旧环境变量前缀残留并强化检查脚本。
- fmt/clippy/全量测试/legacy brand 检查通过，musl release 重新部署。


## 2026-12-30 内置命令目录与 /help 单一来源

- 新增 `dipi-core::commands`：内置命令目录（23 项补全命令 + dispatch-only 的 /copy、/find、/find-next、/find-prev，以及 /rename、/file、/exit 别名）与 `/help` 文案单一定义；`dipi-client::presentation::command_list` 改为引用它，TUI `/help` 输出来自同一函数（逐字保持原文案，单测锁定）。
- `get_commands` 响应：内置命令（`source: "builtin"`、`aliases`、`completable`）排在前面，并新增 `helpText`；旧客户端忽略新字段，TUI 本地兜底与按名去重保证新旧组合都完整。
- 验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline`、`cargo test --workspace --offline` 通过。


## 2026-12-30 服务端提示词/附件大小校验

- 新增共享校验 `presentation::attachments::{validate_prompt_images, estimate_prompt_frame_bytes, validate_prompt_payload}`；`modes::dispatch_command` 的 `prompt`/`steer`/`follow_up` 在 `parse_images`/入队前校验（覆盖 WS/UDS serve、embedded backend、RPC 模式）：单图 base64 超 10 MiB 原图上限或整帧估值超 32 MiB-64 KiB 直接返回错误响应（文案 `Image attachment is too large (...)` / `Prompt too large after base64 encoding ...`），会话不被污染。
- 文本附件 512 KiB 截断仍由客户端处理（服务端无法从 message 区分截断附件与长 prompt，不新增 message 限制）。
- 补单测（边界、命名/未命名图片、帧上限、modes 校验辅助与错误响应形状）；fmt/clippy/全量测试通过。


## 2026-12-30 浏览器会话鉴权（2A：token → HttpOnly cookie）

- `crates/dipi-cli/src/web_auth.rs`（新增）：内存票据表（最多 1024 张，12h 不活动过期，滑动续期）、常量时间 token 比较、cookie 解析、JSON/form 登录体解析、`Set-Cookie` 构造；`MAX_LOGIN_BODY_BYTES = 8 KiB`。
- `crates/dipi-cli/src/server.rs`：HTTP 路由改为按 `(method, route)` 分派；新增 `POST /auth/login`（200 + `Set-Cookie: dipi_session=...; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=43200`，错 token 401 无 cookie）、`GET /auth/session`（有效则续期并重发 cookie，否则 401）、`POST /auth/logout`（吊销 + 清 cookie）；`/ws` 鉴权顺序 Bearer → `?token=` → cookie；请求解析保留头部之后的 body 字节。
- 其他行为不变：`/health` 免鉴权、未匹配 404、方法不符 405、UDS 不受影响、Bearer/`?token=` 继续可用、serve 不托管静态页面。
- 测试：`web_auth` 7 个单测（常量时间比较、票据签发/校验/吊销、过期与滑动续期、容量淘汰、混合 cookie 解析、Set-Cookie 文案、JSON/form 登录体）+ `server.rs` 两个 HTTP 集成测试（登录/会话/登出/cookie/404/405 与 `/ws` cookie/Bearer/query/吊销后 401）。


## 2026-12-30 `read_attachment` RPC（dipi-web `/attach <路径>`）

- `crates/dipi-client/src/modes.rs` 新增 `read_attachment_payload(cwd, path)` 与 `read_attachment` 命令：按会话 cwd 解析（支持 `~`）后复用 `presentation::attachments::load_attachment`；图片返回 `{kind:"image", name, mimeType, data, size}`，文本返回 `{kind:"text", name, content, size, truncated}`；错误文案与客户端一致（`file not found:`、`is a directory:`、`binary file not supported:`、`image too large (max 10 MB):`）。
- 单测 `read_attachment_payload_loads_text_and_images_with_shared_limits` 覆盖文本/图片/缺失/目录/二进制/空路径。

## 2026-12-30 TUI/传输后续修复

- 合并 01–04 补丁：内置命令目录/`helpText`、服务端 prompt 大小校验、浏览器 HttpOnly cookie 鉴权路由、`read_attachment` RPC。
- Windows 颜色：Windows Terminal 默认 TrueColor、其它 Windows 控制台默认 Ansi256（保留 NO_COLOR/dumb/DIPI_COLOR_DEPTH 覆盖），无需手动设置 TERM/COLORTERM。
- 跳底按钮：改为聊天窗口内部右下角独立 3 列 `[↓]` 浮层按钮（右侧/底部留白），不再占用右边框；命中区分列，不与滚动条/边框/折叠冲突。
- Skill 命令：补全显示 `name [skill]`，执行语法改为 `/name [args]`（移除 `/skill:<name>`），内置命令/模板重名优先。
- `/delete` 弹窗：左右并排 `[ Cancel ]` / 红色 `[ Delete session ]`，默认 Cancel，方向键/Tab/Enter、y/n/Esc，鼠标按列点击直接执行，样式优化。
- TUI 自动重连：断线后无限指数退避（1s/2s/4s/8s/10s 上限）重试，本地 serve 缺失且 autoStartServe 开启时自动拉起，保留草稿/附件，合并 Connection 通知，手动 `/reconnect` 可立即重试；PTY smoke 验证自动重连。
- Bash 后台管道挂死根治：stdout/stderr 改为私有临时文件增量轮询捕获，不再等管道 EOF；后台子进程持有输出句柄时顶层 shell 退出即返回，超时/abort 仍杀进程组，临时文件清理（Windows best-effort）。
- 复制：拖选复制跳过代码块装饰行、剥离 `│ ` 前缀（含外层缩进）并拼回软换行；新增 `/copy selection raw`，按渲染行→源行映射复制原始 Markdown/用户原文，未映射行回退屏幕文本。
- Serve/传输：统一 32 MiB 帧上限与读取期有界检查（UDS/WS/管道），超限明确报错而非静默断连；出帧超限转结构化错误；snapshot 分块 `snapshot_begin/items/end` 客户端原子重组；`get_messages` 支持 limit/offset 分页；长/只读 RPC 并发执行不阻塞控制命令；`abort` 立即返回 accepted；响应发送改异步带超时背压不再静默丢包；TUI meta-only patch 避免无谓重建 transcript，缓解等待首个 token 时卡顿。
- 验证：fmt、clippy（零警告）、全量测试（含新单测与 PTY 自动重连）、legacy brand、Windows cross-check、musl release 构建部署。

## 2026-12-30 skill/template 同名优先级修正

- 同名时 skill 优先于 prompt template（内置命令仍最高优先）：`commands_json` 先输出 skill，`expand_input` 先展开 skill；`ponytail*` 等同时安装 skills 与 prompts 的项现在会显示 `name [skill]` 标签并加载 SKILL.md 内容。补充对应单测。

## 2026-12-30 06a 服务端完整方案收尾

- 出站队列：每连接高优先级（RPC/控制）与 bulk（snapshot/patch）分离，均为按序列化字节预算的有界队列；bulk 满降解重同步，高优先级响应等待最多 5s 后明确断开并记录 `slow_client_disconnect`，不再静默丢响应；写任务按连接取消 token 退出并释放字节预算。
- 调度：控制命令（ping/abort/answer/queue cancel/request_snapshot/shutdown）在读循环立即处理；normal 顺序 dispatcher 保证 attach/变更操作按到达顺序（`new_session`→`prompt` 因果保序）；长/只读 RPC 走每连接 16/全局 64 有界 worker 池，满则 busy；连接断开取消连接级 worker（bash 取消并杀进程组），已接受的 prompt/compact 继续运行；订阅/调度器/写任务清理。
- 协议：`compact`（serve 与 modes RPC）立即返回 `{"started":true}`，完成通过事件/liveState/`get_state`；`abort`（serve 与 modes）立即返回 `{"accepted":true}`；`create_session`/`attach_session`/`new_session`/`switch_session` 响应只带 state/diagnostics，不再重复完整 messages。
- 观测：serve debug log 记录慢/失败 RPC（耗时/字节）、帧超限、worker/队列拒绝、慢客户端断开、snapshot 订阅批次数、订阅者 degraded/resync 与重同步批次数。
- 测试：新增 OutQueue 字节预算/排空/关闭单测、serve 并发 bash+ping/get_state 与断线取消集成测试、`new_session`→`prompt` 顺序 + 立即 abort/compact 集成测试，更新旧 RPC/serve 测试；fmt/clippy/全量测试/legacy brand/Windows check/musl 部署全部通过。

## 2026-12-31 `pd` 图标中心对称调整

- 调整 16×16 像素图标：`p` 保持左上，`d` 为 `p` 的 180° 旋转并下移形成右下组合；绿色点在 `p` 竖线正下方，橙色点在 `d` 竖线正上方；整体连同边框关于中心点对称（颜色维持原样），并重新生成 SVG/16/32/256 PNG 与 `dipi.ico`。

## 2026-12-31 多 session 并发 compact 隔离

- 修复 TUI 的 `compaction` 状态 RPC 竞态：延迟返回的其他 `sessionId` 的 `get_state` 结果不再覆盖当前 session 的 compact 状态、误停 `Compacting ...` 行或追加过期的失败记录；新 session 中 compact 不会影响之前 session 正在进行的 compact。
- 新增 serve 集成测试（同一连接上先后两个 session 并发 compact 均成功并各自生成 summary）与 TUI 单测（忽略旧 session 的 compact 状态响应）。

## 2026-12-31 Session 间通信与控制 / serve v2 完整交付

- 新增 `dipi-session-api` + `dipi-hub` 两个可复用库 crate；`dipi-cli` 仅保留传输/鉴权/TUI 适配，`runtime.rs` 委托 hub setup。
- Serve 协议纯显式目标寻址 `session_*` v2（删除旧 attach 隐式路由），TUI/远程客户端同版本迁移；嵌入式单 session `-p`/`--mode json/rpc` 保持独立本地命令集。
- 实现持久化 ControlStore、request/reply（单/多目标 FIFO、自动捕获/显式 reply、all/any/quorum）、watch（条件/健康轮询/异常分类/继续或 fail-fast/leases）、sync `session_wait`、`session_ask`、inbox/outbox（notify 模式/离线保留/queue_full 重试/稳定 ID 去重）、重启恢复（`server_restarted`/队列继续/watch 重算/inbox 重放）与所有 `session_*` 工具（默认关闭）、`sessionControl` 策略/配额/防环/来源头。
- 验证：fmt、clippy 零警告、全量 workspace 单测/集成/PTY smoke、legacy-brand、Windows GNU 交叉检查、musl release 部署并重启 `dipi-serve.service`。


## 2027-01-01 Session control 审计整改完成

- 完成全部审计项（高/中/低）并逐项提交：Agent request ACL 分离 requester/owner、`session_create` partial options 合并、早失败 run summary/error seq、settle/enqueue 竞态与原子队列上限、viewed delete 前缀保护、Windows 过期 ControlStore 锁回收、精确 abort scope、acked pending inbox 抑制投递、stored result 有界化/fullRef、ControlStore 有界 GC/紧凑快照/损坏回退备份、Hub control loop 弱引用、TUI 全量显式 v2 命令、`sinceMessageCount`、非 live 删除清理、TUI reconnect 单次 open、queue clear 有界 items、`sourceToolCallId`、live session list preview、create 订阅失败清理、User inbox filter 澄清、ephemeral ask 崩溃取消。
- 发现并修复 `session_queue cancel` 的 `id` 与 RPC envelope 冲突，线上改用 `queueId`（工具兼容 `queueId`/`id`）。
- 补充对应集成/单元回归测试与文档同步；fmt、clippy 零警告、全量 workspace 测试、legacy brand、Windows GNU check/release、musl release 均通过，已部署 `~/.me/bin/dipi` 0.1.0 并重启 `dipi-serve.service`。

## 2027-01-01 全仓审计整改

- OpenAI 兼容 SSE 流中的 `error` 事件现在会作为 provider 错误返回（不再把部分文本当成功回复），并补充单测。
- 自动压缩 checkpoint 现在保留当前 system prompt，避免同一轮压缩后的请求丢失系统指令；补充单测。
- 修复空/未闭合 frontmatter 触发的切片 panic，frontmatter 解析改为按行安全处理并补充单测。
- 会话持久化错误不再被静默吞掉：prompt/assistant/tool/bash 写入失败会中止或报错并暴露给客户端，补充单测。
- `edit` 模糊匹配改为只替换命中区间并保留文件其余内容，补充单测。
- 会话目录/JSONL、bash/MCP 临时输出文件在 Unix 下使用 0700/0600 owner-only 权限，补充单测。
- 修复 `--tools` 的 MCP 工具选择/排除逻辑并补充单测。
- HTTP 监听增加请求读取超时和并发连接上限，补充慢连接单测。
- Provider 非 SSE/错误响应体和 MCP HTTP 响应体读取现在受配置超时与取消控制，补充单测。
- `read`/`grep` 改为有界流式读取，`@file` 复用附件大小/二进制限制，补充单测。
- 会话列表解析改为流式读取并移除无用消息收集，会话 ID 查找先扫描文件头过滤，补充单测。
- `dipi serve shutdown` 改为正常退出流程：先排空/取消活跃会话并等待落定，再释放 store lock 和 socket，补充单测。
- TUI 忽略来自旧 session 的 `stats`/`files`/`commands` 异步响应，补充单测。
- 嵌入式 `switch_session` 会同步新会话 cwd 并重载项目资源，补充单测。
- 并发 bash 调用使用独立取消 token，`abort_bash` 可同时取消全部运行中命令，补充单测。
- Google provider SSE 事件改为流式即时处理，补充流式事件单测。
- 工作区文件自动补全不跟随 symlink 目录，越界 symlink 文件被过滤，补充单测。
- 未知长参数会报错，`--models` 真正过滤可用模型范围，补充单测。
- MCP project override 的 exposure/toolExposure 现在会校验有效值，非法值仅告警并忽略，补充单测。
- Provider 复用共享 HTTP client 连接池；移除未实际使用的 `anyhow` 依赖。
- 验证：fmt、clippy 零警告、全量 workspace 测试、legacy brand、Windows GNU check/release、musl release 均通过；已部署 `~/.me/bin/dipi` 0.1.0、重启 `dipi-serve.service` 并完成临时 serve 启停自测。

## 2027-01-01 Second whole-repository audit fixes

- Fixed `/compact` while streaming deadlock; session switch/new/fork/clone clear pending queues before abort.
- Hardened session file operations: canonical validated session paths for delete/rename, reject arbitrary/empty paths, atomic private session JSONL rewrites, propagate delete errors.
- Confined `read_attachment` to the workspace (canonical path, symlink escapes rejected); `session_ask` shares prompt/image payload limits.
- Tool correctness: non-UTF-8 edit rejection; trailing-newline `read` line/offset accounting; complete bash full output with bounded rolling tail beyond 16 MiB.
- Provider accounting: OpenAI-compatible/Responses cached tokens no longer double-charged; Google honors `thinkingBudgets` overrides/defaults.
- Concurrency/UI: atomic control request/watch quotas and idempotency; TUI ignores stale session-scoped RPC responses; `--mode json` exits nonzero on prompt failure/abort.
- Reliability/security: owner-private HTTP token creation; closed `RemoteSession` fail-fast/task cleanup; bounded WebSocket connect/handshake timeout; abort-cancelled MCP calls; MCP client/process-group close on reload; dead helpers and 6 unused direct dependencies removed.
- Verification: added unit/integration/e2e tests for all items; full validation, release deploy, docs sync, and push recorded in PROGRESS.md.

## 2027-01-01 TUI crate extraction (`dipi-tui`) and module split

- 新增 `crates/dipi-tui` workspace crate，把原 23k 行 `crates/dipi-cli/src/tui.rs` 一步拆成 `theme`/`terminal`/`input`/`events`/`state`/`model`/`sessions`/`notifications`/`editor`/`selection`/`clipboard`/`markdown`/`transcript`/`app`/`render`/`runtime` 等职责模块；136 个 TUI 单测、golden fixtures（`R100` 迁移）与性能测试一并迁入，依然全绿。
- `debug_log` 上移到 `dipi-client` 作为共享模块（含 2 个单测），`dipi-cli` 重导出保持 `dipi_cli::debug_log::*`；`dipi-cli::tui::{run_tui, TuiReconnect}` 通过 `pub mod tui { pub use dipi_tui::*; }` 保持旧路径兼容并有兼容测试，`dipi-tui` 仅对外暴露这两个 API，依赖方向严格保持 `dipi-cli -> dipi-tui -> dipi-client/core/ai`。
- 仅做机械迁移/可见性与导入调整，无行为、布局、文案、键位、协议、序列化或测试断言变化；同步更新 README/AGENTS/DECISIONS/PROGRESS/TODO 与设计文档。验证覆盖 fmt、clippy 零警告、全量 workspace 测试（含 PTY/e2e 68 项集成）、legacy brand、Windows GNU check/release、musl release、临时目录真实 CLI/serve 冒烟，并已原子部署 `~/.me/bin/dipi`。


## 2027-01-01 Repository structure refactor

- 新增 `dipi-session`（session JSONL 持久化/目录/上下文投影/导出）与 `dipi-serve`
  （daemon 传输/鉴权/连接/背压/生命周期），`dipi-cli` 收敛为二进制入口 `main` +
  `doctor`，删除旧兼容 re-export 与 `runtime.rs` wrapper。
- `dipi-core/src/agent` 按 `types/state/queue/run/tools/compaction/view` 拆分；
  `dipi-hub` 的 `control`/`engine`/`rpc` 按领域拆分并改为分派处理器；
  `dipi-client` 的 `modes`/`view_model`、`dipi-mcp` client、`dipi-skills` 以及
  `dipi-tui` 的 app/render/transcript 模块进一步拆分。
- 测试拆分为 `dipi-cli/tests/integration/*`（68 项 e2e/模拟 provider/PTY 测试）与
  `dipi-tui/src/tests/*`（136 项单测），保留全部断言与测试名称；新增 serve 参数解析
  单测。验证：fmt、clippy 零警告、全量 workspace 测试、legacy brand、Windows GNU
  check/release、musl release 部署、临时真实二进制冒烟均通过。

## 2027-01-01 Third whole-repository audit hardening

- Fixed concurrency/data-loss risks: lost wakeups in wait/abort, ambiguous destructive session operations and live-root validation gaps, parallel mutating tool races, silently ignored model/thinking/compaction persistence errors, ControlStore stale-lock race/leak, non-atomic `write`/`edit`, and session replacement committing before persistence.
- Hardened bounded I/O and lifecycle: SSE line/event caps, MCP 8 MiB body cap + early SSE stop, bash bounded pipe capture with 64 MiB live cap/marker and distinct live-file prefix, workspace/find/ls bounded top-K scans, grep streaming traversal, session catalog symlink/depth/32 MiB line caps, remote request 300s timeout, local IPC 128-connection cap.
- Fixed TUI/protocol behavior: interactive TUI sends additional positional prompts sequentially after settlement; remote view callback installation preserves queued frame order; `session_bash` connection cancellation is per-connection; `/ws` validates RFC 6455 handshake headers/version and masking/protocol bits; HTTP token persistence errors fail startup.
- Removed unused direct deps (`dipi-cli` `uuid`/`futures-util`, `dipi-core` `chrono`); added focused regression tests and synced README/AGENTS/DECISIONS/PROGRESS/SUMMARY/TODO.
- Verification: fmt, clippy zero warnings, full workspace tests (68 integration/e2e, 138 TUI, 18 serve, 15 hub, 14 session, plus tools/core/client/ai/mcp/skills/session-api suites), legacy-brand check, Windows GNU check/release, musl release build, isolated real-binary smoke, and atomic deployment to `~/.me/bin/dipi` (0.1.0) all passed.

## 2027-01-01 Audit follow-up: empty-file read

- `ReadTool` now reads empty files as empty content instead of returning an out-of-range offset error; offset past EOF still errors.

## 2027-01-01 Audit follow-up: cd in a tool batch

- Sequential tool batches refresh cwd per call, so `cd` followed by `read`/`write`/`edit`/`bash` in one assistant message uses the new directory.

## 2027-01-01 Audit follow-up: system prompt refresh

- Stored system prompts now refresh on cwd changes (including compaction checkpoints), resource/MCP reloads, and session open/fork setup instead of staying frozen with the first prompt.

## 2027-01-01 Audit follow-up: structured bash results

- Bash status (exit code, cancel, timeout, output) now comes from structured tool fields, so command output containing status-like marker text is not misclassified or truncated.

## 2027-01-01 Audit follow-up: Google thought signatures

- Google request conversion now echoes `thoughtSignature` on thinking, text, and function-call parts captured from previous responses.

## 2027-01-01 Audit follow-up: provider diagnostic redaction

- Failed `!command` credential diagnostics use the shared secret redactor, covering alphabetic Bearer/header tokens as well as API-key shapes.

## 2027-01-01 Audit follow-up: excluded bash context accounting

- Excluded bash execution output no longer inflates context percentage/token estimates or participates in compaction selection.

## 2027-01-01 Audit follow-up: compaction order with queued prompts

- `/compact` during streaming now compacts before running queued prompts; the queue is preserved and resumed after compaction instead of running an extra un-compacted turn first.

## 2027-01-01 Audit follow-up: abort_retry event duplication

- `abort_retry` now completes the reported error without emitting duplicate assistant message events or transcript entries.

## 2027-01-01 Audit follow-up: failed TUI prompt state

- A failed normal prompt RPC no longer leaves the TUI stuck in streaming state; it clears the busy flag, asks for a snapshot, and restores the draft text.

## 2027-01-01 Audit follow-up: header-only provider auth

- Providers configured with `x-goog-api-key` or model-level auth headers (without an `apiKey` field) are now recognized as authenticated and can start requests.

## 2027-01-01 Audit follow-up: RemoteSession close callback race

- RemoteSession now delivers `ConnectionClosed` exactly once even when the socket closes while the TUI installs its close callback.

## 2027-01-01 Audit follow-up: dead agent state cleanup

- Removed unused agent prompt-state flag and dead tool-batch parameters/branches.

## 2027-01-01 Audit follow-up: OpenAI Responses toolcall_end duplication

- OpenAI Responses function calls emit a single `toolcall_end` event instead of finalizing twice.

## 2027-01-01 Audit follow-up verification

- All 14 audit findings were fixed with focused unit and/or CLI/serve integration regressions, formatted, clippy-clean, full workspace tests green, legacy brand clean, Windows GNU check passed, static musl release built/deployed, and docs synced.

## 2027-01-02 Audit fix: Anthropic duplicate toolcall_end

- Anthropic tool calls now emit one `toolcall_end` event per stream.

## 2027-01-02 Audit fix: provider refusal/safety errors

- Blocked, refused, or safety-filtered model responses now surface an explicit error message instead of silent empty success.

## 2027-01-02 Audit fix: overlapping duplicate edit matches

- `edit` rejects overlapping ambiguous matches instead of editing the first occurrence.

## 2027-01-02 Audit fix: clamp grep context and limit

- `grep` bounds `context` and `limit` arguments.

## 2027-01-02 Audit fix: linear tail truncation

- Tail truncation no longer shifts the whole output vector per line.

## 2027-01-02 Audit fix: deduplicate wait targets

- `session_wait` counts each target session at most once so quorum cannot be satisfied by duplicates.

## 2027-01-02 Audit fix: RemoteSession timeout covers enqueue

- Remote requests time out even when the outgoing queue is full.

## 2027-01-02 Audit fix: atomic control store lock

- Control store lock acquisition is atomic with the PID already present.

## 2027-01-02 Audit fix: branched session files created immediately

- Fork/clone paths always exist immediately, even for empty or system-only prefixes.

## 2027-01-02 Audit fix: shared context-edit projection

- Context edits are projected through one shared session helper for both requests and compaction.

## 2027-01-02 Audit fix: shared capped line readers

- Session, tool, and MCP line readers now share one bounded implementation.

## 2027-01-02 Audit fix: build MCP tool definitions once

- MCP tool definitions are collected once per model request.

## 2027-01-02 Audit fix: async bash output file writes

- Bash output no longer performs blocking disk writes inside pipe-reader async tasks.

## 2027-01-02 Audit fix: cached last assistant text after compaction

- Live session listings no longer reread the whole session file after compaction to show the last assistant preview.

## 2027-01-02 Audit fix: skip no-op control store writes

- Unchanged control store mutations no longer touch disk.

## 2027-01-02 Audit fix: cheap idle control loop summaries

- Idle control-loop ticks avoid full store clones and full conversation projections; watch polling follows the configured interval unless woken by events.

## 2027-01-02 Audit fix: request group cancellation aggregation

- Request groups correctly finalize when a member is cancelled and never report cancelled work as completed.

## 2027-01-02 Audit fix: resume queued prompts after provider errors

- Queued prompts are no longer stranded after a provider error; the run continues with them.

## 2027-01-02 Audit fix: keyed request run summaries

- Cross-session requests and `session_ask` receive the answer from their own run, not a later prompt's run.

## 2027-01-02 Audit fix: independent turn/compaction abort tokens

- Abort and turn abort now stop a turn that is waiting in automatic compaction.

## 2027-01-02 Audit fixes verification

- All 20 audit findings were fixed in focused commits with unit and functional regressions; README and AGENTS/DECISIONS/PROGRESS/SUMMARY were kept in sync, full workspace tests and clippy passed, Windows GNU check and static musl release succeeded, and the binary was deployed.

## 2027-01-02 Fifth whole-repository audit plan

- Full-repository audit scheduled 2027-01-02; 20 findings planned across provider retry/budget/stop-reason correctness, HTTP abort handling, edit/grep/limits correctness, path/session safety, session replacement isolation, queue/control policy and cancellation semantics, watch inbox durability, active request slots, and MCP stdio shutdown. Each finding will be fixed in its own commit with unit/functional tests and documentation sync before final verification and deployment.

## 2027-01-02 Audit fix: structured provider retry flag

- The agent loop now retries only when the structured provider error flag is set, so permanent HTTP 400/validation errors with transient-looking text fail immediately without duplicate requests. Added a core mock-provider regression; docs synced.

## 2027-01-02 Audit fix: compaction retry metadata

- Compaction summarization now carries `retryable` and `Retry-After` metadata from the provider response; permanent failures are not retried from message text and retry delays honor `Retry-After` under the configured cap. Added a compactor retry-delay unit test and a mock-provider functional regression; docs synced.

## 2027-01-02 Audit fix: OpenAI Responses stop reason mapping

- OpenAI Responses streaming final responses and non-streaming JSON fallback now map failed/incomplete content-filter/refusal/safety outcomes to `StopReason::Error` with a non-empty error message while preserving `max_output_tokens` as `Length`. Added unit and mock HTTP functional regressions; docs synced.

## 2027-01-02 Audit fix: Anthropic non-streaming thinking blocks

- Anthropic non-streaming JSON fallback now feeds `thinking` text and `signature` into the state deltas, preserving thinking blocks instead of emitting empty ones. Added a mock HTTP functional regression; docs synced.

## 2027-01-02 Audit fix: thinking budget propagation and clamping

- Compaction summarization now receives `settings.thinkingBudgets()` instead of empty defaults, and Anthropic default budgets match the documented values while clamping thinking budget below the model-clamped max_tokens without exceeding the model cap. Added Anthropic budget unit tests and a mock HTTP compaction budget forwarding regression; docs synced.

## 2027-01-02 Audit fix: Responses session affinity compat

- OpenAI Responses header assembly now applies `compat.sendSessionAffinityHeaders` and `compat.sessionAffinityFormat` (defaulting to OpenRouter-only affinity) instead of always sending session headers. Added header unit regressions; docs synced.

## 2027-01-02 Audit fix: abort during HTTP error body read

- Non-success provider response body reads now propagate cancellation as `ProviderError::aborted()` instead of falling back to an HTTP status error that could be retried. Added a stalled-500-body cancellation regression; docs synced.

## 2027-01-02 Audit fix: overlapping fuzzy edit matches

- Fuzzy `edit` matching now uses overlapping occurrence counting like exact matching, rejecting ambiguous smart-quote/whitespace-normalized matches. Added a fuzzy overlap regression; docs synced.

## 2027-01-02 Audit fix: grep phantom trailing line

- Grep now stops at EOF without synthesizing an extra empty line, so `^$`/empty patterns no longer report a phantom final line for empty or newline-terminated files while unterminated final lines still match. Added a file/EOF regression; docs synced.

## 2027-01-02 Audit fix: clamp find/ls limits

- `find` and `ls` now clamp model-supplied `limit` arguments to 10,000 before building their top-K heaps, preventing unbounded directory materialization. Added a >10,000-entry functional regression; docs synced.

## 2027-01-02 Audit fix: absolute-root path normalization

- Path normalization no longer pops above `/` (so `/../../etc/passwd` stays `/etc/passwd` instead of becoming relative `etc/passwd`) and preserves relative leading `..` segments. Added normalization unit regressions; docs synced.

## 2027-01-02 Audit fix: session loader line cap

- `load_raw_entries` now streams JSONL through `read_capped_line` with the 32 MiB line cap, skipping oversized lines after the header and rejecting oversized headers instead of buffering unbounded lines. Added a capped-loader regression; docs synced.

## 2027-01-02 Audit fix: symlink-safe session-id scan

- Runtime session-id lookup now reuses the session catalog's symlink-skipping, depth-limited JSONL file walker instead of following symlink directories recursively. Added a symlink-loop lookup regression; docs synced.

## 2027-01-02 Audit fix: session replacement derived/live state isolation

- `switch_session` now restores the session's saved model/thinking before resource reload refreshes the stored system prompt, and session replacement (`new_session`, `switch_session`, `fork`, `clone_session`) clears stale live assistant/tools/question/compaction state (restoring only the opened session's persisted compaction status). Added a core session-switch/new-session regression; docs synced.

## 2027-01-02 Audit fix: pending prompt limit enforcement

- Core `submit` streaming steer/follow-up, concurrent `prompt`, and embedded RPC `steer`/`follow_up` now enforce the shared max-pending limit via `try_push_*` instead of pushing unbounded queues, returning a queue-full error that preserves the draft. Added core and CLI RPC integration regressions; docs synced.

## 2027-01-02 Audit fix: notify=none watch inbox durability

- Watch fail-fast and continue-mode abnormal notice paths now always record durable inbox entries even with `notify:none` (stored with `deliveryStatus: none`, no model wake) and fail-fast stores the watch inbox id. Added hub watch regressions for both modes; docs synced.

## 2027-01-02 Audit fix: cancelled request group aggregation

- Request cancellation now always re-aggregates the group instead of bypassing `result`/inbox generation, and all-cancelled groups finalize as `cancelled` in any/all/quorum modes. Added aggregation and hub control regressions; docs synced.

## 2027-01-02 Audit fix: session_reply policy check

- `session_reply` now checks `policy_action_allowed("reply")` before processing so disabled session control and action allowlists deny agent replies. Added hub policy regressions; docs synced.

## 2027-01-02 Audit fix: active request slot retention

- Timeout finalization no longer passes `clear_slot=true` for active requests (they hold the target slot until settle), and deleted-target cleanup now explicitly clears the slot. Added hub engine regressions for timeout retention/settle clearing and cleanup clearing; docs synced.

## 2027-01-02 Audit fix: MCP stdio close drains pending requests

- Closing a stdio MCP client now fails every in-flight pending request immediately with `RpcFailure::Closed` before shutting down stdin/process group, so reload/shutdown callers do not hang until timeout. Added a mock-stdio close-while-slow integration regression; docs synced.


## 2027-01-02 Fifth whole-repository audit verification

- All 20 audit findings were fixed in focused commits with unit and functional regressions; docs were synced per fix and final verification passed (fmt, clippy zero warnings, full workspace tests 457 passed, legacy brand check, Windows GNU check, static musl release), the binary was atomically deployed to `~/.me/bin/dipi` (`--version` 0.1.0), and all commits were pushed to origin/master.

## 2027-01-02 Sixth whole-repository audit plan

- Full-repository audit scheduled 2027-01-02; 17 findings planned covering TUI remote startup selection and async session isolation, live session deletion queue ordering, provider header-only auth and request-parameter correctness, model/auth/MCP config resolution, TUI prompt reconciliation and `/compact` feedback, inbox resume/busy/truncation policy, workspace-name validation, derived model prompt/view updates, remote token resolution, and oversized client frame handling. Each finding will be fixed in its own commit with tests and documentation sync.


## 2027-01-02 Audit fix: remote TUI startup session selection

- `session_create` keeps explicit request selection options (`--session`, `-c/-r`, `--fork`, `--session-id`, `--no-session`, `--name`) and drops inherited launch selection on fresh sessions, so remote TUI startup and subsequent new-session actions behave like embedded CLI startup.


## 2027-01-02 Audit fix: live session deletion discards queued prompts before abort

- Deleting a live session clears queued prompts before aborting so discarded session work never starts.


## 2027-01-02 Audit fix: provider header-only auth

- Provider streaming now proceeds when merged request headers already carry authentication, matching registry availability checks without adding a bearer header over configured auth.


## 2027-01-02 Audit fix: auth.json access token resolution

- `auth.json` access tokens now support `$VAR`/`!command` references and report resolution failures in diagnostics.


## 2027-01-02 Audit fix: models.json reference resolution and diagnostics

- `models.json` model entries and `modelOverrides` now resolve and validate `baseUrl`/`headers` references with diagnostics; unresolved env references fail checked resolution instead of silently becoming empty/literal values.


## 2027-01-02 Audit fix: provider sampling parameter precedence and safety

- Sampling params apply consistently (model defaults → thinking-level override → request override) across all providers without clobbering protocol fields.


## 2027-01-02 Audit fix: TUI async result session scoping

- Late attachment loads return to the originating session draft, and stale prompt/question RPC results cannot mutate another session's UI.


## 2027-01-02 Audit fix: TUI optimistic prompt reconciliation

- TUI optimistic prompt reconciliation now targets the originating optimistic entry and clears stale state on snapshots/clear, preventing duplicate-text prompts from deleting confirmed messages.


## 2027-01-02 Audit fix: TUI `/compact` error feedback

- `/compact` failures are surfaced in the notification center instead of being silently discarded.


## 2027-01-02 Audit fix: wakeOnResume policy enforcement

- `wakeOnResume:false` now keeps offline inbox notifications held as unread instead of waking the resumed owner session.


## 2027-01-02 Audit fix: retryable inbox delivery contention

- Busy/queue-full inbox delivery failures retry as `pending_delivery` instead of failing permanently.


## 2027-01-02 Audit fix: bounded inbox injection preview

- Large inbox notifications inject only the bounded preview plus a `session_inbox_read` hint instead of the full stored result.


## 2027-01-02 Audit fix: workspace-name RPC validation

- Workspace-name RPC calls without a string/`null` `name` are rejected instead of silently clearing the label.


## 2027-01-02 Audit fix: model change system prompt and shared view meta

- Model changes refresh the stored system prompt and broadcast updated model metadata so shared TUI clients and new sessions use the new model.


## 2027-01-02 Audit fix: remote token reference resolution

- `--token`, `DIPI_SERVE_TOKEN`, and `tui.json` token values all resolve `@path`/`$VAR`/`!command` consistently with source diagnostics and fallback.


## 2027-01-02 Audit fix: oversized client request frame handling

- Oversized client requests fail locally with a clear error and never send malformed frames.


## 2027-01-02 Audit fix: MCP cwd resolution and timeout validation

- MCP configs with unresolvable `cwd` references are skipped with a diagnostic, and invalid/non-finite timeouts are rejected.


## 2027-01-02 Sixth whole-repository audit verification

- All 17 audit findings were fixed in focused commits with unit and functional regressions; docs were synced per fix and final verification passed (fmt, clippy zero warnings, full offline workspace tests, legacy brand check, Windows GNU check, static musl release), the binary was atomically deployed to `~/.me/bin/dipi` (`--version` 0.1.0), and all commits were pushed to origin/master.


## 2027-01-02 Seventh whole-repository audit plan

- Planned 20 findings covering secret redaction and provider HTTP/SSE safety, Anthropic header auth, provider/compaction error redaction, bash environment handling, symlink-safe file writes, session header ID validation, pruned-session rewrite safety, session ID resolution, duplicate live-session open safety, server-owned config roots, canonical validation for live metadata mutations, compaction start races, stranded pending prompts, `--no-mcp` propagation, empty compaction summaries, TUI footer terminal-safety, and MCP stdio write cancellation. Each finding will be fixed in a focused commit with unit/functional regressions and synced docs, then full verification, deployment, and push.


## 2027-01-02 Audit fix: redaction preserves JSON escapes and covers opaque secrets

- Secret redaction preserves escaped JSON text and redacts digit-free opaque runs plus Google/client-secret keys without corrupting JSONL.


## 2027-01-02 Audit fix: provider HTTP client refuses redirects

- Shared provider HTTP requests no longer follow redirects, preventing custom auth headers and request bodies from leaking to cross-host targets.


## 2027-01-02 Audit fix: bounded provider non-SSE response bodies and error snippets

- Provider non-SSE/error response reads are size-capped incrementally and JSON error messages are truncated so a hostile or broken endpoint cannot exhaust memory or inflate persisted errors.


## 2027-01-02 Audit fix follow-up: uniform runs stay readable

- Secret redaction keeps uniform single-character runs so prompt/instruction truncation continues to work.


## 2027-01-02 Audit fix: provider SSE errors stop streams with explicit retryability

- Provider SSE error events stop consumption immediately and preserve structured permanent/retryable classification; terminal stream events end reading without waiting for connection close.


## 2027-01-02 Audit fix: Anthropic header-only bearer auth

- Anthropic header-only `Authorization: Bearer` credentials now synthesize a clean `x-api-key` without the bearer prefix.


## 2027-01-02 Audit fix: provider and compaction errors are redacted before persistence/emission

- Provider and compaction error text is passed through secret redaction before assistant messages, events, retry metadata, and session/compaction JSONL persistence.


## 2027-01-02 Audit fix: bash environment handles non-UTF-8 variables

- Bash tool child environments use OS strings throughout, preventing panics and preserving non-UTF-8 process variables while still injecting session metadata.


## 2027-01-02 Audit fix: write/edit preserve symlink targets

- `write` and `edit` resolve symlink chains before atomic replacement so editing a symlink updates its target and preserves the link.


## 2027-01-02 Audit fix: session header IDs validated and export path confined

- Session headers with invalid IDs are rejected on open/catalog scan and default HTML export re-validates the ID, closing arbitrary path writes through crafted `--export` input.


## 2027-01-02 Audit fix: pruned-session rewrites fail closed and migration retries

- Pruned sessions refuse metadata rewrites if full history reload fails, and session migration stays pending until its rewrite succeeds.


## 2027-01-02 Audit fix: exact session IDs and session resolution fallthrough

- Session lookup prefers exact IDs over newer prefix matches, ignores non-session workspace files for direct-path probing, and explicit `--session-id` requires an exact ID match.


## 2027-01-02 Audit fix: duplicate live session opens reuse entries without rewriting JSONL

- Reopening an already-live session returns the live entry instead of rewriting its file, and unchanged system-prompt refreshes no longer persist snapshots.


## 2027-01-02 Audit fix: server-owned config and session roots

- Serve/hub sessions ignore client-provided `agentDir`/`sessionDir` overrides and always use server-owned agent configuration and session storage roots.


## 2027-01-02 Audit fix: live metadata mutations validate canonical session files

- Live session metadata/cwd mutations by `sessionId` require the session file to be inside server session storage, preventing writes to arbitrary outside-root JSONL files.


## 2027-01-02 Audit fix: compaction start coordination and early abort token

- Compaction publishes its abort token before waiting on streaming and repeatedly aborts the active turn; prompt submission waits/queues without holding `is_streaming`, eliminating the compaction-start deadlock and missed-abort race.


## 2027-01-02 Audit fix: settlement drains pending prompts and serializes submit

- Prompt submission serializes on `dispatch_lock`, and run settlement drains queued prompts even after error/maxTurns exits instead of leaving them stranded.


## 2027-01-02 Audit fix: `--no-mcp` persists across reloads and session switches

- `--no-mcp` is carried on the session and suppresses MCP reconnection on resource reloads and session switches/fork/clone.


## 2027-01-02 Audit fix: empty compaction summaries rejected

- Empty or whitespace-only summarization responses fail non-retryably instead of pruning conversation history with an empty summary.


## 2027-01-02 Audit fix: TUI footer sanitizes cwd and model text

- The input footer sanitizes control characters in cwd/model/thinking/context fields before fitting and rendering, blocking terminal escape injection.


## 2027-01-02 Audit fix: MCP stdio writes honor timeout/cancel and close kills first

- MCP stdio write/flush and stdin-lock waits are timeout/cancel bounded, and `close()` terminates the child before taking the possibly-blocked stdin lock.


## 2027-01-02 Seventh whole-repository audit verification

- All 20 audit findings were fixed in focused commits with unit and functional regressions; docs synced per fix and final verification passed (fmt, clippy zero warnings, full offline workspace tests, legacy brand check, Windows GNU check, static musl release), the binary was atomically deployed to `~/.me/bin/dipi` (`--version` 0.1.0, static-pie musl), and all commits were pushed to origin/master.


## 2027-01-02 Eighth whole-repository audit planned

- Planned 19 findings across core run/session state, provider error classification/redaction, model registry config resolution, skills parsing/prompt expansion, search gitignore traversal, MCP HTTP timeout/redirect safety, hub session selection, control-store GC retention, and TUI paste/view/compaction state: system-prompt timestamp no-op comparison, startup-failure queue draining, overflow/retry duplicate event emission, session-switch model reset, exact/unique live session lookup, skipped failed provider baseUrl, bounded MCP SSE timeout, MCP redirect refusal, JSON-safe secret redaction, escaped skill XML attributes, `$0` template arg handling, correct YAML escape decoding, nested gitignore matching/pruning, empty-paste no-op, oversized-paste draining, finished-at group retention, cleared TUI session metadata, cleared optimistic state on compaction rebuild, and permanent-status error precedence; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.


## 2027-01-02 Audit fix: system prompt refresh ignores timestamps

- System-prompt refresh treats content-identical snapshots as a no-op regardless of the regenerated timestamp, avoiding spurious session rewrites and flaky timing behavior.


## 2027-01-02 Audit fix: startup failure settlement drains pending queues

- Startup failures now use the shared settlement path, draining pending steering/follow-up prompts instead of stranding them for a later run.


## 2027-01-02 Audit fix: retry/overflow recovery emit single failed events

- Failed overflow compaction and retry aborts now emit one assistant error message and one AutoRetryEnd instead of duplicating events/transcript entries.


## 2027-01-02 Eighth audit plan addendum

- Additional planned findings: prune race overwriting concurrent sessions; concurrent serve socket ownership race; relative viewed-session delete guard bypass; view subscribe/unsubscribe ordering race; oversized bulk view frame desync; `constant_time_eq` u8 length truncation; stale-lock reclaim/drop ownership races; embedded session-file root widening; missing live `firstMessage`; frame-limit newline off-by-one; unredacted MCP errors; partial MCP stdio writes corrupting the stream; stdio id collision with server requests; embedded RPC blocking abort/control during bash and unbounded stdin frames; MCP protocol version negotiation; FIFO workspace `read_file`; print/JSON stdout write error handling; and Windows drive-prefix path normalization.


## 2027-01-02 Audit fix: session switch restores model/thinking defaults

- Switching to a session without model/thinking changes now resets to the configured default model and thinking instead of leaking the previous session's selection.


## 2027-01-02 Audit fix: exact-first live session lookup on open

- Opening a live session now prefers exact IDs/paths and rejects ambiguous prefixes instead of silently selecting a prefix match.


## 2027-01-02 Audit fix: failed provider baseUrl resolution no longer clears URLs

- Unresolved provider-level `baseUrl` references produce a diagnostic and leave model base URLs intact instead of poisoning them with empty strings.


## 2027-01-02 Eighth audit plan addendum 2

- Additional planned fixes: read limit overflow/zero-limit offset, mixed line-ending edit preservation, CRLF grep matching, relative session cwd normalization, session tool message content preservation, session loader/catalog malformed-line consistency, bash partial-line diagnostic length, prompt-template embedded quotes/escapes, context-edit-aware fast token estimate, truncated SSE stream rejection, fresh abort token for post-loop continuations, case-insensitive header merge precedence, persisted/emitted clamped thinking on model change, structured compaction cancellation classification, reserved reasoning sampling keys, CJK-safe overlay, empty-editor prefix copy exclusion, and downward unread cursor rebaseline.


## 2027-01-02 Audit fix: bound MCP HTTP SSE requests with an overall timeout

- MCP SSE requests now honor a total timeout so periodic keepalive comments can no longer hang calls indefinitely.


## 2027-01-02 Audit fix: MCP HTTP client refuses redirects

- MCP HTTP requests no longer follow redirects, preventing custom auth headers and request bodies from being sent to another host.


## 2027-01-02 Audit fix: redaction keeps JSON valid for non-string sensitive values

- Redacting non-string sensitive JSON fields now emits a quoted placeholder so logs remain valid JSON.


## 2027-01-02 Audit fix: skill command expansion escapes XML attributes

- Slash skill expansion XML-escapes skill name/location attributes.


## 2027-01-02 Audit fix: prompt-template `$0` no longer aliases first argument

- Zero-index template placeholders resolve empty/default rather than the first argument.


## 2027-01-02 Audit fix: YAML double-quoted escape decoding order

- YAML scalar escape decoding is now single-pass and order-correct.


## 2027-01-02 Audit fix: nested gitignore matching and pruning

- Grep/find now honor nested `.gitignore` files, anchored patterns, and directory ignores at any depth while pruning ignored directories.


## 2027-01-02 Audit fix: empty bracketed paste no longer clears editor

- Empty paste events are ignored instead of wiping the draft.


## 2027-01-02 Audit fix: permanent provider error metadata overrides retryable labels

- Structured provider errors treat permanent status/code/type metadata as authoritative over retryable type labels.


## 2027-01-02 Audit fix: viewed-session delete guard resolves relative targets

- Relative session paths and empty sessionId fallbacks can no longer bypass the viewed-session delete guard.


## 2027-01-02 Audit fix: modified-path normalization preserves Windows roots

- Windows drive and UNC path roots are preserved during path normalization.


## 2027-01-02 Audit fix: edit preserves mixed line endings

- Mixed-ending files keep each line's original terminator across edits.


## 2027-01-02 Audit fix: truncated SSE streams fail instead of succeeding partially

- Provider streams that end before their terminal marker fail as retryable transport errors instead of persisting partial responses.


## 2027-01-02 Audit fix: model changes persist and emit clamped thinking levels

- Model switches that clamp thinking now persist and emit the clamped level.


## 2027-01-02 Audit fix: compaction cancellation uses structured errors

- Provider errors that mention "cancelled" no longer mark compaction as user-aborted.


## 2027-01-02 Audit fix: sampling params cannot override reasoning controls

- Sampling parameter overrides can no longer replace thinking-derived `reasoning_effort`/`enable_thinking` request fields.


## 2027-01-02 Audit fix: column overlays keep width across wide CJK characters

- Overlaying `[↓]` and similar buttons over wide characters no longer corrupts row width.


## 2027-01-02 Audit fix: copying an empty editor row yields empty text

- Empty prompt editor rows no longer copy the `> ` decoration prefix.


## 2027-01-02 Audit fix: in-memory unread cursor rebaselines after compaction

- Compacted sessions can become unread again on subsequent new messages within the TUI session.


## 2027-01-02 Audit fix documentation sync

- Bracketed paste overflow beyond 10 MiB is drained until the paste terminator without leaking bytes into keyboard input.


## 2027-01-02 Audit fix documentation sync

- ControlStore retains long-running finished request groups using their finish time.


## 2027-01-02 Audit fix documentation sync

- TUI view-meta/snapshot updates clear stale session file/name fields, and compaction rebuilds clear optimistic prompt state.


## 2027-01-02 Audit fix documentation sync

- Concurrent session pruning preserves sessions created after the prune snapshot.


## 2027-01-02 Audit fix documentation sync

- dipi serve acquires its store lock before touching the local socket.


## 2027-01-02 Audit fix documentation sync

- View unsubscribes run in order with subscribes; oversized bulk frames trigger degradation/resync.


## 2027-01-02 Audit fix documentation sync

- Token comparison uses full-width length checks, and Unix control-store locks use ownership-safe flock.


## 2027-01-02 Audit fix documentation sync

- Embedded session validation uses server roots only, and live session_list entries include firstMessage.


## 2027-01-02 Audit fix documentation sync

- Bounded frame reads exclude the trailing newline delimiter; MCP errors are redacted.


## 2027-01-02 Audit fix documentation sync

- MCP stdio write failures poison the stream and server-initiated requests are ignored; negotiated protocol versions are reused; embedded RPC bounds stdin and runs long calls asynchronously.


## 2027-01-02 Audit fix documentation sync

- Workspace read_file rejects non-regular files; print/JSON modes propagate stdout failures.


## 2027-01-02 Audit fix documentation sync

- Read/grep tools clamp overflowed limits and normalize CRLF lines.


## 2027-01-02 Audit fix documentation sync

- Relative session cwd normalizes once, session tool messages preserve whitespace, session loader matches catalog rules, bash partial-line diagnostics report the cut line length, template args support embedded quotes, fast token estimates accept context edits, post-loop continuations reset abort tokens, and header overrides merge case-insensitively.


## 2027-01-02 Audit cleanup: remove orphaned modes test file

- Deleted an unreferenced stale test module from dipi-client modes.


## 2027-01-02 Eighth whole-repository audit verification

- Fixed and documented all 56 eighth-audit findings, removed the orphaned modes test file, passed fmt/clippy/full workspace tests/brand check/Windows GNU check+release/musl release, and deployed the static binary to `~/.me/bin/dipi` (`0.1.0`).


## 2027-01-02 Ninth whole-repository audit planned

- Planned 20 findings across retry state, startup persistence, env dir handling, UNC path normalization, XML prompt attributes, file tool safety/cancellation, session tool trimming, YAML frontmatter parsing, MCP prompt metadata/HTTP id/reinit/resource_link/config-env, secret redaction JSON fidelity, debug log privacy/home expansion, and TUI attachment recovery/state saves/markdown fences; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.


## 2027-01-02 Audit fix: retry abort token published before retry events

- Immediate `abort_retry` reactions to retry start events cancel the backoff instead of racing a not-yet-installed token.


## 2027-01-02 Audit fix: single terminal AutoRetryEnd

- Exhausted retries and aborted retried attempts emit one `AutoRetryEnd` with the right success flag.


## 2027-01-02 Audit fix: startup session name errors surface

- `--name` setup no longer silently ignores session-write failures in embedded CLI or new hub sessions.


## 2027-01-02 Audit fix: empty env dirs are ignored

- Empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` no longer resolve to the current working directory.


## 2027-01-02 Ninth audit plan addendum

- Additional planned fixes: immediate post-submit abort token installation, standalone bash session identity check, compaction credential error sequence, OpenAI non-streaming thinking order, null provider `error` handling, Retry-After overflow clamp, TUI optimistic attachment reconciliation/modal hit offsets/zero index rejection/stale autocomplete/autocomplete token splice and undo granularity/pane-safe hit testing, control policy checks for request status/cancel, watch notify-owner target policy, session catalog pre-header validation, live delete relative-path and canonical matching safety, idempotent request replay after target removal, non-persisted branched session file handling, and remote attached `init_client` launch context.


## 2027-01-02 Audit fix: UNC normalization keeps share roots

- Paths above a UNC share clamp at `//server/share` instead of popping the share name.


## 2027-01-02 Audit fix: prompt XML attributes are escaped

- File/context paths and names containing XML special characters no longer corrupt generated prompt markup.


## 2027-01-02 Audit fix: file tools reject FIFOs and devices

- `read`/`edit`/`grep` no longer hang on non-regular file paths.


## 2027-01-02 Audit fix: read and ls scans are cancellable

- Long `read`/`ls` scans stop promptly on abort instead of running to completion.


## 2027-01-02 Audit fix: session tool array IDs are trimmed

- Watch/wait/request arrays accept padded session IDs consistently with scalar `sessionId`.


## 2027-01-02 Audit fix: YAML frontmatter comments parse correctly

- `disable-model-invocation: true # note` and quoted values with trailing comments parse as intended.


## 2027-01-02 Audit fix: MCP prompt metadata is sanitized

- Malicious MCP prompt names/argument names/roles are redacted, bounded, and cannot inject newlines/control text into system prompts or transcripts.


## 2027-01-02 Audit fix: MCP HTTP 404 reinit is serialized

- Parallel MCP HTTP requests hitting an expired session share one reinitialize instead of racing sessions.


## 2027-01-02 Audit fix: MCP HTTP single responses validate IDs

- Mismatched or missing JSON-RPC ids in MCP HTTP responses are rejected.


## 2027-01-02 Audit fix: resource_link description is preserved

- MCP resource links no longer drop their description field.


## 2027-01-02 Audit fix: MCP !command helpers see config env

- Command-based MCP config values can read resolved env-map variables.


## 2027-01-02 Audit fix: nested JSON secrets redact completely

- Sensitive object/array values are replaced whole with `"<redacted>"` and remain valid JSON.


## 2027-01-02 Audit fix: debug logs are private and expand home paths

- Debug log files are owner-private, and `~` paths expand correctly on Windows without HOME.


## 2027-01-02 Audit fix: attachment prompts reconcile optimistically

- TUI no longer shows duplicate user prompts after sending pending text-file attachments.


## 2027-01-02 Audit fix: failed TUI prompts keep attachments

- Prompt RPC failures restore attached files/images and the editor draft instead of dropping them.


## 2027-01-02 Audit fix: TUI state saves are atomic and private

- Concurrent TUI instances can no longer race a fixed temp file or create world-readable state; no leftover temp files remain.


## 2027-01-02 Audit fix: TUI markdown fences close correctly

- Shorter or info-bearing fence lines inside a code block no longer prematurely end it.


## 2027-01-02 Audit fix: immediate post-submit aborts cancel runs

- Esc/abort issued immediately after prompt acceptance is no longer lost in the spawn window.


## 2027-01-02 Audit fix: standalone bash does not leak across sessions

- Bash results started before a session switch are no longer appended to the new session.


## 2027-01-02 Audit fix: compaction credential errors count as errors

- Wait/watch baselines now detect compaction failures caused by missing/unresolvable credentials.


## 2027-01-02 Audit fix: non-streaming reasoning precedes answer

- OpenAI JSON fallback responses preserve thinking-before-text block order.


## 2027-01-02 Audit fix: null provider error fields are ignored

- Successful streams containing `"error": null` are no longer aborted as errors.


## 2027-01-02 Audit fix: large Retry-After values cannot overflow

- Huge provider `Retry-After` headers clamp safely instead of panicking or wrapping the delay.


## 2027-01-02 Audit fix: delete modal clicks hit the right buttons

- With a sidebar visible, clicking Cancel no longer misses or triggers Delete.


## 2027-01-02 Audit fix: zero session index is invalid

- `/resume 0` and `/delete 0` no longer act on the first session.


## 2027-01-02 Audit fix: autocomplete handles mid-token cursor

- Accepting file or slash completion with the cursor inside a token no longer leaves duplicated suffix text.


## 2027-01-02 Audit fix: undo restores state before completion/Tab

- Ctrl+Z now undoes a completion or Tab insertion in one step instead of popping older snapshots.


## 2027-01-02 Audit fix: autocomplete overlay clicks respect panes

- Clicking a sidebar row aligned with the autocomplete popup no longer inserts a completion.


## 2027-01-02 Audit fix: sidebar/modal clicks cannot toggle transcript or answer questions

- Clicks outside main-pane controls no longer hit fold rows or question options.


## 2027-01-02 Audit fix: autocomplete resets on session switch

- Old session file completion popups no longer leak into a newly opened session.


## 2027-01-02 Audit fix: request status/cancel respect policy

- Agent callers can no longer inspect or cancel durable requests when session control is disabled or the action is not in `allowedActions`.


## 2027-01-02 Audit fix: allowedTargets watches work for agent callers

- Agent watches targeting allowed sessions are no longer rejected because their own session is not in `allowedTargets`.


## 2027-01-02 Audit fix: catalog ignores malformed pre-header files

- Files with garbage before a session header no longer appear as valid sessions in listings.


## 2027-01-02 Audit fix: remove_live_by_file no longer matches missing files

- Unrelated live sessions with missing files are not evicted when deleting another missing path.


## 2027-01-02 Audit fix: relative-path live delete cleans up live session

- Deleting a live session by relative path no longer bypasses abort/queue clearing or leaves the live entry running.


## 2027-01-02 Audit fix: idempotent requests replay after target removal

- Retrying a durable request with the same idempotency key now returns the original receipt even if the target is no longer live.


## 2027-01-02 Audit fix: in-memory sessions do not claim fork files

- Fork/clone of `--no-session` sessions returns an explicit error instead of a non-existent path.


## 2027-01-02 Audit fix: attached remote sessions send init_client

- Remote clients now set their launch cwd/options on the server before creating/opening a session, fixing later relative-path/session listing resolution.


## 2027-01-02 Ninth whole-repository audit verification

- All 42 ninth-audit findings were fixed in focused commits with unit/functional regressions and synced docs; README updated for user-facing behavior. Verification passed (fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check and release build, static musl release); the binary was atomically deployed to `~/.me/bin/dipi` (`0.1.0`, static-pie musl) and all commits were pushed to origin/master.

## 2027-01-02 Tenth whole-repository audit plan

- Documented 20 planned findings plus 4 addendum findings covering local user prompt identity/optimistic reconciliation, TUI clear/model/delete flows, serve directory permissions and HTTP cleanup, hub lease/target/idempotency/rename correctness, redaction JSON safety, thinking clamp, abort status, MCP metadata/transport/stdio lifecycle, embedded steer/queue semantics, print/JSON exit codes, grep boundary notice, `/ws` auth parsing, session tree traversal, workspace-name rollback, and `WsStream` cancellation; fixes will land as focused commits with regressions and docs sync.

## 2027-01-02 Audit fix: user send prompts stay verbatim

- Local user prompts no longer include a cross-session source header; only Agent-to-session sends carry the header.

## 2027-01-02 Audit fix: clientOpId reconciles expanded optimistic prompts

- TUI optimistic user prompts now reconcile by `clientOpId` when server-side skill/template expansion changes the stored text, avoiding duplicate prompt rows.

## 2027-01-02 Audit fix: /clear hides old view items until snapshot

- Clearing during streaming no longer lets later patches resurrect cleared transcript entries.

## 2027-01-02 Audit fix: serve never chmods existing parent directories

- Starting `dipi serve` or generating an HTTP token no longer changes permissions of existing parent directories.

## 2027-01-02 Audit fix: /model prefers exact identifier matches

- `/model gpt-5.1` selects the exact model id instead of the first substring match.

## 2027-01-02 Audit fix: delete-current fallback inherits session settings

- Deleting the only current session now starts the fallback session with the current model, thinking level, and working directory.

## 2027-01-02 Audit fix: sync_leases replaces stale entry guards

- Reopening a live session under the same id no longer leaves the lease pinned to the old entry while the new entry can be pruned.

## 2027-01-02 Audit fix: ensure_live_target verifies opened session id

- Pending requests/watches can no longer target a different session when a stored session file belongs to another id.

## 2027-01-02 Audit fix: idempotent request replay preserves group mode

- Replaying a stored idempotency key returns the original request group mode even when the retried request spec specifies another mode.

## 2027-01-02 Audit fix: relative sessionPath rename targets live session

- Renaming a live session by relative `sessionPath` now updates the live session rather than only rewriting the file on disk.

## 2027-01-02 Audit fix: redaction keeps JSON valid

- Redacting secrets that appear inside JSON string values no longer corrupts escaped quotes or consumes closing delimiters.

## 2027-01-02 Audit fix: per-model thinking levels are clamped

- Configured `modelThinkingLevels` entries are clamped to each model's supported reasoning levels.

## 2027-01-02 Audit fix: retry-loop early cancel marks run aborted

- Cancelling just before the retry loop begins now reports the turn as aborted instead of settling with `aborted: false`.

## 2027-01-02 Audit fix: MCP command metadata uses sanitized prompt catalog

- MCP slash-command listings no longer expose raw/secret/control-laden MCP prompt server, name, title, description, or argument fields.

## 2027-01-02 Audit fix: reject conflicting MCP command+url servers

- MCP servers combining `command` and `url` are rejected rather than resolving to stdio unexpectedly.

## 2027-01-02 Audit fix: embedded RPC steer/follow_up reject idle targets

- Queuing `steer`/`follow_up` over embedded RPC now fails when no turn is streaming instead of leaving prompts stranded.

## 2027-01-02 Audit fix: print/JSON exit nonzero on any failed multi-prompt

- Multi-message print/JSON runs exit nonzero when any earlier prompt fails or aborts, not only when the last prompt does.

## 2027-01-02 Audit fix: grep reports omission at exact byte boundary

- Grep search output now reports the 50KB truncation notice when omitted matches land exactly on the byte limit.

## 2027-01-02 Audit fix: /ws accepts case-insensitive Bearer scheme

- WebSocket upgrades now accept `bearer`/`BEARER` Authorization headers with surrounding whitespace.

## 2027-01-02 Audit fix: iterative session tree building

- Very deep session parent chains no longer overflow the stack when producing the session tree JSON.

## 2027-01-02 Audit fix: WsStream drop cancels bridge tasks

- Dropping a WebSocket stream now stops its background bridge tasks and releases the socket promptly.

## 2027-01-02 Audit fix: workspace-name header rolls back on persist failure

- A failed workspace-name save no longer leaves the new label stuck in memory.

## 2027-01-02 Audit fix: failed HTTP startup cleans bound local socket

- A serve process that fails to resolve its HTTP token or bind its HTTP listener no longer leaves a stale socket or held store lock.

## 2027-01-02 Audit fix: MCP stdio EOF marks closed before draining pending

- MCP stdio requests issued around server EOF now fail immediately with Closed instead of hanging until timeout.

## 2027-01-02 Audit fix: session_ask enforces pending request quota

- Agent `session_ask` calls now count against the per-session pending request limit and fail with `request_limit` when exhausted.

## 2027-01-02 Audit cleanup: clippy warning-free audit changes

- Cleaned collapsible-if and split-whitespace lint warnings from the tenth-audit edits.

## 2027-01-02 Audit fix: deterministic question-option hit test

- Fixed a flaky TUI click test that depended on `HashMap` iteration order for question hit rows.

## 2027-01-02 Audit cleanup: Windows startup cleanup warning

- Removed an unused-variable warning in the serve startup cleanup helper on Windows targets.

## 2027-01-02 Tenth whole-repository audit verification

- All 26 distinct tenth-audit findings (20 planned + 4 addendum + ask pending quota + deterministic hit test) were fixed in focused commits with regression tests and synced docs. Verification passed (fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check and release build, static musl release); the binary was atomically deployed to `~/.me/bin/dipi` (`0.1.0`, static-pie) and commits were pushed to origin/master.

## 2027-01-02 README split into topic docs

- README now stays short (overview, build, quick start, minimal configuration) while detailed documentation lives in clearly named topic files under `docs/`.

## 2027-01-02 Eleventh whole-repository audit planned

- Audit pass selected 20 planned findings plus 9 addendum findings across AI providers, tools, sessions, hub control engine, serve transport/lifecycle, client protocol/view model, core agent consistency, and TUI input/render; each will be fixed in a focused commit with regression tests and synchronized documentation.

## 2027-01-02 Eleventh audit fix: reject non-streaming JSON error payloads

- Non-streaming JSON error responses are now surfaced as redacted, retry-aware provider errors across OpenAI-compatible, Anthropic, and Responses providers.

## 2027-01-02 Eleventh audit fix: provider refusal/safety/reasoning preservation

- Refusal/safety finish reasons and refusal/reasoning content now surface across OpenAI-compatible, Google, Responses, and Anthropic (including redacted thinking).

## 2027-01-02 Eleventh audit fix: redaction gap coverage

- Secret redaction now covers camelCase/separator field names, JSON-string newline boundaries, tab separators, token Bearer values, and escaped quoted secrets.

## 2027-01-02 Eleventh audit fix: provider auth/routing construction

- Auth header generation no longer conflicts with configured auth, Azure Responses uses `api-key` with query-safe URLs, and Anthropic OpenRouter affinity matches the OpenRouter default.

## 2027-01-02 Eleventh audit fix: path helper safety

- Existing directory permissions are preserved, and double-separator tilde paths stay under the home directory.

## 2027-01-02 Eleventh audit fix: edit mixed line endings

- Insertions and deletions in mixed-ending files now preserve all untouched original line terminators.

## 2027-01-02 Eleventh audit fix: edit resource bounds

- Oversized edits fail cleanly, cancellation is honored, and diff/patch details stay bounded with explicit markers.

## 2027-01-02 Eleventh audit fix: gitignore root boundary

- Grep/find no longer inherit unrelated `.gitignore` files above the repository or search root.

## 2027-01-02 Eleventh audit fix: grep context memory

- Context queues now retain bounded previews, avoiding ~100 MB per-file buffering on long lines.

## 2027-01-02 Eleventh audit fix: session projection fidelity

- Session projections retain stored checkpoint/custom timestamps and correct model identity across legacy messages and compaction pruning.

## 2027-01-02 Eleventh audit fix: HTML export safety/completeness

- Session HTML export can no longer overwrite session data and includes full pre-compaction transcript history.

## 2027-01-02 Eleventh audit fix: session branch/persistence integrity

- Fork/clone history loading fails closed, branch metadata stays consistent after cwd changes, and migrated sessions do not re-rewrite unnecessarily.

## 2027-01-02 Eleventh audit fix: watch cleanup semantics

- Deleting a session now preserves completed watch history and handles multi-target watches via normal target-closed semantics.

## 2027-01-02 Eleventh audit fix: blank idempotency keys

- Empty/whitespace idempotency keys no longer cause unrelated requests to reuse the first receipt.

## 2027-01-02 Eleventh audit fix: degraded subscriber resync

- Slow/degraded subscribers now resync under constant streaming traffic instead of waiting for a quiet gap.

## 2027-01-02 Eleventh audit fix: inbox ack/delivery race

- Acknowledging an inbox item during delivery no longer gets overwritten by the delivery task.

## 2027-01-02 Eleventh audit fix: serve shutdown coverage

- Serve stops accepting HTTP connections, cancels active connections, and handles Ctrl+C/SIGINT through the same graceful shutdown path.

## 2027-01-02 Eleventh audit fix: WebSocket handshake leftover bytes

- First frames sent or received alongside handshake headers are no longer lost.

## 2027-01-02 Eleventh audit fix: incoming request validation

- Serve HTTP headers are strictly bounded and duplicate-safe, and invalid UTF-8 frames are rejected rather than silently corrupted.

## 2027-01-02 Eleventh audit fix: serve directory resolution

- `DIPI_AGENT_DIR` consistently drives serve logging/policy/storage, empty `--agent-dir` is rejected, and relative remote init cwd no longer duplicates segments.

## 2027-01-02 Eleventh audit fix: persistence failure consistency

- Persistence errors no longer leave live state falsely streaming, do not continue queued work after fatal write failures, and re-queue unappended prompts instead of dropping them.

## 2027-01-02 Eleventh audit fix: cwd rollback

- Failed working-directory changes no longer leave memory and system prompt diverged from the persisted session.

## 2027-01-02 Eleventh audit fix: queue push/settlement race

- Prompts can no longer be queued into a just-settled run and left stranded.

## 2027-01-02 Eleventh audit fix: timed-out request suppression

- Queued client requests that already timed out are no longer sent to the server later.

## 2027-01-02 Eleventh audit fix: view-model patch bounds

- Malformed remote patches cannot trigger unbounded allocation or integer overflow panics.

## 2027-01-02 Eleventh audit fix: attachment validation

- Empty images fail at attach time, image reads stay bounded, and trailing NUL binary files are rejected instead of silently truncated.

## 2027-01-02 Eleventh audit fix: TUI delete/rename targeting

- Ambiguous delete prefixes no longer delete an arbitrary session, and stale rename targets cannot survive session switches.

## 2027-01-02 Eleventh audit fix: TUI rendered metadata/style

- OSC 8 links stay aligned after prefixes, search rows keep copy semantics, and the sidebar filter no longer shows a literal color code.

## 2027-01-02 Eleventh audit fix: CSI-u Enter parsing

- Plain kitty/CSI-u Enter now steers/submits instead of being misread as Ctrl+Enter queue.

## 2027-01-02 Eleventh audit follow-up: shutdown response delivery

- Shutdown RPC responses are flushed before hub shutdown cancels the connection.

## 2027-01-02 Eleventh audit correction: CSI-u plain Enter

- Plain `13u`/`57414u` map to Enter; modifier-bearing non-Ctrl sequences remain unrecognized as before.

## 2027-01-02 Eleventh whole-repository audit verification

- All 29 eleventh-audit findings (20 planned + 9 addendum) plus follow-up shutdown-drain, CSI-u correction, and Windows warning cleanup are fixed with regression coverage and synced docs. Verification passed (fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check and release build, static musl release); the binary was atomically deployed to `~/.me/bin/dipi` (`0.1.0`, static-pie) and commits were pushed to origin/master.

- 2027-01-02 twelfth whole-repository audit planned (16 findings): provider streaming/non-streaming edge cases, skill tilde path safety, MCP error/retry/prune behavior, hub cancellation/delete atomicity, serve HTTP/WS validation limits, doctor MCP diagnostics, empty runtime API key handling, TUI modal mouse isolation, and client WebSocket handshake/fragment validation; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.
- 2027-01-02 twelfth audit fix completed: Anthropic non-streaming redacted thinking creates one block.
- 2027-01-02 twelfth audit fix completed: Responses streaming refusal deltas stay in one block.
- 2027-01-02 twelfth audit fix completed: skill path tilde expansion keeps paths under home.
- 2027-01-02 twelfth audit fix completed: MCP ignores null error fields across stdio/HTTP JSON/SSE.
- 2027-01-02 twelfth audit fix completed: MCP HTTP notifications retry transient failures.
- 2027-01-02 twelfth audit fix completed: MCP temp output pruning keeps newest 64 files.
- 2027-01-02 twelfth audit fix completed: wait/ask RPC cancellation propagates and cleans up ephemeral asks.
- 2027-01-02 twelfth audit fix completed: serve rejects malformed Content-Length headers.
- 2027-01-02 twelfth audit fix completed: HTTP header cap includes CRLFCRLF terminator.
- 2027-01-02 twelfth audit fix completed: doctor reports MCP resolve_servers diagnostics.
- 2027-01-02 twelfth audit fix completed: blank runtime API key falls back to configured auth.
- 2027-01-02 twelfth audit fix completed: TUI modals consume mouse input without underlying selection/drag.
- 2027-01-02 twelfth audit fix completed: client WS handshake rejects oversized header blocks.
- 2027-01-02 twelfth audit fix completed: client WsStream rejects invalid fragmentation with 1002 close.
- 2027-01-02 twelfth audit fix completed: serve WS validates binary/fragmentation/UTF-8 and fragmented JSON parse errors.
- 2027-01-02 twelfth audit fix completed: live delete failure leaves session state untouched.

- 2027-01-02 twelfth whole-repository audit remediation completed (16 findings): Anthropic redacted-thinking block, Responses refusal block, skill tilde path safety, MCP null errors/notification retries/temp prune order, wait/ask RPC cancellation, serve HTTP Content-Length and header cap, doctor MCP resolution diagnostics, blank runtime API key fallback, TUI modal mouse isolation, client WebSocket handshake cap and fragmentation state, serve WebSocket validation, and live delete failure atomicity; verified with fmt/clippy/full workspace tests/legacy brand/Windows GNU all-targets/musl release/deploy and pushed.
