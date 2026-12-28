# 用户反馈 TODO（2026-12-28）

Status: **待处理**（仅记录需求，未修改代码）。

> **2026-12-28 范围调整**：本文件中的 GUI/`cell-diff` 不在当前范围；按本文优先级和 `GENERAL-TODO.md`/`GUI-TODO.md` 的非 GUI 项逐步实现。

来源：2026-12-28 用户集中提出的 16 项 TUI/交互改进。与 `GENERAL-TODO.md` 重叠的项在条目中注明；基线以当前工作区代码为准（远程 TUI 的 `--host`/`ws.rs`/`tui_config.rs` 已存在；`cell-diff` 补丁尚未应用，见 `dipi-cell-diff-design.md`）。

标记：`[ ]` 待办；优先级 `P0` 优先/阻塞、`P1` 首版/常用、`P2` 可延后。

---

## 1. `read` 工具调用补上按调用自动折叠

- [ ] `P1` 让 `read` 与 `write`/`edit` 使用同一套 **per-call 子折叠**语义。
  - 现状：`is_file_edit_tool()` 只包含 `write`/`edit`；`read` 作为普通工具 inline 显示，在 `Entry::Tool` 与历史 `Entry::ToolResult` 两条渲染路径都没有折叠。
  - 期望：`read` 调用/结果默认折叠为一行子折叠；摘要包含目标路径，例如 `Read file <path> [done (Nms)]`（流式/运行态对应 `reading` 等状态）；跨 `generating → running → done` 使用稳定 key；点击折叠行或 `Ctrl+O` 可展开，展开后保留现有调用参数/结果内容/错误颜色与 200 行输出截断策略。
  - 需要覆盖：live `Entry::Tool`、历史 `Entry::ToolResult`、配对 `tool_call_id`、`tool_overrides`、可见折叠的 `Ctrl+O`、phase 统计与测试。
  - 参考：`tui.rs` 的 `is_file_edit_tool` / `file_edit_summary` / `render_entry` / `Entry::ToolResult` 分支；现有 `write`/`edit` 折叠测试。

## 2. 将 `+ New session` 行改为 `Sessions` 标题右侧的加号按钮

- [ ] `P1` 侧栏标题改为 `Sessions` 右侧放一个可点击的 `+` 按钮，移除独立的 `+ New session` 行。
  - 现状：`sidebar_lines[SIDEBAR_NEW_SESSION_LINE]` 单独渲染一行 ` + New session`，`new_session_hit_row` 单独记录点击行；`SIDEBAR_SESSIONS_TOP` 因此靠后。
  - 期望：标题行本身同时显示 `Sessions` 和右对齐 `+` 按钮；点击 `+` 的精确命中区触发当前的新建会话行为；`Ctrl+N` 保持不变；会话列表上移，释放原先那一行空间；窄侧栏/空列表/滚动时布局稳定；hover 视觉与点击命中一致。
  - 更新常量/命中测试/测试与 TUI 文案。

## 3. 流式队列快捷键由 `Alt+Enter` 改为 `Ctrl+Enter`

- [x] `P0` 把 streaming 时的 follow-up queue 快捷键从 `Alt+Enter` 改为 `Ctrl+Enter`（Windows Terminal 占用 `Alt+Enter`，无法触发）。
  - 需要新增 `Key` 变体并调整输入解析、`handle_key`、`FOOTER_HINTS`、`/help` 以及相关测试。
  - 兼容性验证：确认 Windows Terminal/常见终端实际发送的 Ctrl+Enter 序列（例如 CSI-u `\x1b[13;5u`、xterm modifyOtherKeys 等），补充解析；若终端无法区分需明确记录并提供可验证的替代候选。`Alt+Enter` 是否继续作为兼容别名需在实现时确定。
  - 文档同步：`README.md`、`AGENTS.md`、`GENERAL-TODO.md` 中旧快捷键描述。

## 4. 设计并加入 dipi 图标（`pd` 字母组合图案）

- [ ] `P2` 用 `p`、`d` 两个字母设计一个轻量、可辨识的 dipi 图标，并作为应用图标资产加入仓库。
  - 已确认风格：**像素风格（pixel art）、色彩艳丽**；`pd` 字母组成图案，小尺寸（16/32/256 px）下可辨认。
  - 产出：矢量/像素源文件（SVG/PNG）及所需 Windows ICO（例如 `assets/` 下）；如交付目标是 Windows 可执行文件，将 ICO 作为 Windows 资源嵌入 `dipi.exe`（使用现有 `windows-sys`/资源构建方式，不引入重依赖），Linux/macOS 构建不受影响；同步 README 展示（如需要）。
  - 需记录图标许可（自绘，不引入第三方受限素材）。

## 5. 优化 `/attach` 失败报错与路径解析（含 Windows 路径）

- [x] `P0` 改进 `/attach` 报错可读性，并修复路径解析问题；与 `GENERAL-TODO` P0 `/attach`、`windows-image-paste-design.md` §1.1 重叠。
  - 现状：`handle_slash_command` 用 `splitn(2, char::is_whitespace)` 把命令后整行剩余文本都作为路径；`attach_file` 不剥引号；`load_attachment` 以 `Cannot open {path}: {e}` 拼接错误，Windows/shell 错误信息与带空格/引号路径混在一起很丑。
  - 已确认语义：`/attach <path>` 只接收一个路径（剥掉首尾成对引号、支持带空格路径）；不再把整行剩余消息当路径；多附件通过**多次 `/attach`** 依次追加实现；`/attach <path> -- <message>` 暂不需要。文件不存在时输出简短、可操作的提示（如 `Attach failed: file not found: <path>`），区分目录/不可读/类型不支持/超限/二进制等错误；不要在终端里出现转义错乱或难懂的原始 OS 错误串；保留真实路径显示。
  - 补单元测试、Windows 路径用例与 PTY 冒烟。

## 6. 支持为工作目录命名，并在会话后显示名称

- [ ] `P1` **为 session 增加 `workspace-name` 属性**，用于区分多个 session 的用途；侧栏 session 列表显示为 `<session name> [<workspace name>]`。
  - 已确认交互：新增 `/workspace-name <name>` 斜杠命令设置/修改当前 session 的 workspace 名称；这是 **session 自身的持久属性**（不是客户端本地 cwd 映射），提供给侧栏显示；未设置时侧栏仍只显示 session name。
  - 需要设计：session JSONL/header 字段兼容（旧会话缺省为空）、serve RPC（如 `set_workspace_name`/`get_state`/`list_sessions` 返回该字段）、`/session` 信息展示、侧栏截断/窄栏规则、清空语义（无参数显示当前或 `-` 清空以实现前确定）、`/workspace-name` 在帮助/补全中登记。
  - 约束：保持轻量，不引入重型 workspace 数据库；不改变现有 session 语义与文件兼容性；后续更完整实现放在 weaver。

## 7. 调查并修正文件工具 `[done (0ms)]` 的时间显示

- [ ] `P1` 核实耗时统计是否准确，并避免把极快/异常的操作显示成误导性的 `0ms`。
  - 触发：`▸ ✓ Write file /home/.../tui-gui-parity-assessment.md [done (0ms)]`。
  - 待核实：不能预先断言 `<1ms`；`agent.rs` 用 `Instant::now()` 包住工具执行并 `as_millis() as u64` 截断，理论上可能 <1ms 得到 0，但也可能是耗时统计/事件传递问题；模型生成长时间不等于落盘工具执行耗时（工具只写文件），仍须实际复现/加计时确认。
  - 期望：先定位真实耗时来源；若确为 <1ms 则显示 `<1ms`（或合适精度），若为统计错误则修正 `duration_ms` 传递/计时范围；补充测试/说明；历史 `duration_ms` 字段保持兼容。

## 8. 支持 `Shift+Enter` 换行（与 `Ctrl+J` 等效）

- [ ] `P1` 输入框中 `Shift+Enter` 插入换行，效果与 `Ctrl+J` 一致；不发送消息。
  - 需要确认 Windows Terminal/常见终端发送的 Shift+Enter 序列并加入 `parse_escape`/`parse_csi_sequence`；与 `Enter` 发送、流式 `Enter` steer、`Ctrl+Enter` queue 区分；保持 Asc/Alt 超时逻辑不影响普通输入。
  - 更新 footer/help 提示和键位测试（含中文/多行换行）。

## 9. 滚动离开底部时在聊天窗口右下角显示可点击的向下箭头

- [ ] `P1` 在聊天/转写窗口右下角显示一个向下的跳转图标（例如 `↓`），点击行为与 `Ctrl+G` 相同（跳到最新输出并恢复 follow-bottom）。
  - 现状：仅底部 footer 左侧显示 ` ↓ Bottom (Ctrl+G)` 文本按钮，命中区 `bottom_button_hit` 在 footer；用户希望图标直接出现在 AI 输出窗口右下角。
  - 期望：仅在非 follow-bottom（有未跟随的新内容/用户上滚）时显示；图标不遮挡转写正文、不破坏文本选择/折叠点击/滚动条命中；鼠标点击命中后与 `Ctrl+G` 走同一逻辑；`Ctrl+G`/`Ctrl+End` 仍可用；评估是否移除或保留 footer 文本按钮。
  - 同步更新鼠标命中测试与 UI 文档。

## 10. Markdown 表格单元格自动换行，不再截断为 `...`

- [ ] `P1` 表格内容不再因列宽不够被 `truncate_chars` 截成 `…`，需要完整可见。
  - 现状：`render_markdown_table` 计算自然列宽后按终端宽度压缩列宽，`fit_table_cell()` 用 `truncate_chars` 截断超长单元格；只有极窄终端才回退为逐行 wrap 纯文本。
  - 期望：按列宽对单元格内容做 display-width-aware 自动换行（CJK/组合字符正确），多行单元格组成对齐的多行表格行，边框/分隔线/对齐（左/中/右）保持清晰；表格无法过窄时保留合理 fallback；不截断丢内容。
  - 补充表格宽字符/长英文/多行单元格/窄终端测试与示例文档。

## 11. 输入框中的 `@` 引用文件使用不同颜色高亮

- [ ] `P2` 在提示词输入框中将 `@路径` token 以独立颜色显示（例如橙色/粉色，建议与现有主题协调如 `38;5;215`/`38;5;218`）。
  - 只影响编辑器显示/换行/光标定位计算；底层 editor 文本保持原始字符，复制/提交时不能混入颜色转义；`@` 补全路径中的分段/中文/空格/未完成 token 的处理需明确；扩展编辑器行渲染（目前消息/markdown 有颜色，编辑器渲染需单独支持 span style）。
  - 保持光标列、宽字符 wrapp、选中区域、粘贴与历史导航正确。

## 12. TUI 聊天窗口支持 OSC 8 超链接

- [ ] `P1` Markdown 链接（及需要时裸 URL）在支持 OSC 8 的终端中渲染为可点击超链接，以 `OSC 8 ; params ; URI ST 文本 OSC 8 ; ; ST` 形式输出，保留纯文本回退。
  - 安全：模型/用户内容不得注入任意 OSC/CSI；只对解析出的安全 URL 生成 OSC 8，URI 和控制字符必须过滤/转义；复制/选区文本必须只含可见文本，不含 OSC 8 序列。
  - 与渲染架构耦合：`cell_diff` 当前解析行时会跳过 OSC 序列；需确保启用 OSC 8 后差分/重绘/宽字符/选择逻辑正确（扩展 cell_diff 或在输出层安全处理）；终端能力探测或配置开关/降级需明确。
  - 测试覆盖链接 render、copy 摘要、注入用例以及终端手工验证。

## 13. 将所有动作类 `Info` 信息改为 Notification Center 通知，不再写入聊天窗口

- [ ] `P1` 类似 `/delete`、`/reload` 等动作产生的 informational entries 改为 Notification Center 通知，不进入 transcript。
  - 现状：`self.info(...)` 向 `entries` push `Entry::Info { level, ... }`；大量命令与事件（删除/重载/命名/模型/thinking/compaction/retry/session 列表等）都写进聊天记录。
  - 已确认范围：审计所有 `self.info` / `Entry::Info` 来源，将**动作反馈**（成功/提示/警告/错误，如 delete/reload/rename/model switch/compact/retry 等）统一走 `NotificationKey`/`push_notification`（保留成功/信息/警告/错误级别和对应 TTL）；聊天窗口不因这些动作新增 Info 行；长列表/帮助类输出（`/help`、`/sessions`、`/models`、`/skills`、`/mcp`、`/context` 等）保留在聊天窗口或专用展示，不塞进通知 pill。
  - 保留已有 `Entry::Info` 兼容读取历史会话；事件（compaction/retry 等）和错误重试提示也要归类；补充测试。

## 14. 修复 `/compact` 运行中切换 session 后原 session 收不到完成消息

- [x] `P0` 压缩在一个 session 后台执行时切换到另一个 session，原 session 的 `CompactionEnd`/完成状态不能丢失；切回或重启后应正确显示压缩成功/失败与更新后的 context。
  - 现状代码：`/compact` 用 `tokio::spawn` 调 `backend.request("compact", ...)` 后不等待；`CompactionEnd` 事件按连接事件流处理；切换 session 时 `load_history`/会话切换会丢弃旧 session 的 stale events/状态；服务端 compaction 结束状态需要正确持久化并可按 session 重新读取。
  - 期望：明确事件归属 session id；原 session 的 compaction 结果持久化/广播到订阅该 session 的连接；客户端切回原 session 时通过 `get_messages`/`get_state`/live state 恢复结果或通知；正在压缩状态/完成通知在切换会话和重启后都正确；避免丢失完成通知或误显示在新 session。
  - 补多 session 切换、并发 `compact`、重连/重启场景测试。

## 15. 右侧栏显示启用的 skill 与 MCP，顶部显示当前会话已激活项且可折叠

- [ ] `P1` 利用当前空的 right sidebar 显示当前会话能力信息，便于日常确认上下文。
  - 已确认口径：只显示 **B：已加载并注入当前会话 system prompt/tool 列表的 skill 和 MCP**；**不显示全部已启用项**（不展示与当前会话无关的全局配置列表）。
  - 需要核对当前 `get_skills`/`get_mcp`、session system prompt/tool 列表及会话事件中可用于判定“已加载并注入”的数据来源；顶部显示该列表，分组可折叠/展开，避免把未加载项误标为已激活。
  - 交互/布局：右侧栏宽度/窄栏截断/悬停/折叠点击命中/滚动；不挤占主转写区并保持现有 32 列默认布局；数据刷新（reload/session 切换）；测试与文档（含右侧栏行为）。
  - 参考：`GENERAL-TODO` 与 GUI parity 设计提到 right sidebar/skills/MCP；`dipi serve` 已有 `get_skills`/`get_mcp` RPC；当前 TUI right sidebar 仅保留空白区域。

## 16. 聊天窗口中过长的用户提示词默认折叠为最多 6 行，可展开

- [ ] `P1` 用户消息（prompt）在聊天窗口超过 6 行时默认折叠显示，最多 6 行，可点击展开显示全部；展开后按原渲染/换行/CJK 规则完整显示。
  - 期望：默认折叠头像/内容（保留首行/前缀 `>>> ` 和必要状态），折叠状态按 entry 维护（类似 `fold_overrides`/`tool_overrides`），流式/加载历史/切换会话时保持正确；展开/折叠不破坏文本选择复制（复制时仍能获取完整文本或按现有选区语义）、鼠标命中/滚动和聊天定位；折叠提示需清晰（如 `▸ … N more lines` / expand 箭头）并遵循英语 UI 文案和现有省略号空格规则。
  - 补充宽字符、多行代码块/图片附件数量、超长 prompt 的渲染测试与 PTY 验证。

---

## 实施注意

- 所有 TUI 界面文案继续使用英语；按仓库规则同步 `README.md`、`AGENTS.md`、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md`、`PARITY.md`、`TODO.md`。
- 涉及终端键位/鼠标命中/渲染的改动补单元测试与 PTY/Windows Terminal 冒烟；涉及协议/服务端的改动（#14、#15）先确认是否需更新设计文档与集成测试。
- 优先级排序建议：#14（数据一致性）与 #5/#3（日常可用性）先做；#1/#2/#8/#9/#10/#13/#16 为界面常用改进；#4/#6/#7/#11/#12/#15 可分批交付。
