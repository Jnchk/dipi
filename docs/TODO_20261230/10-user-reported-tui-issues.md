# 用户本轮附加的 6 条 TUI 问题（2026-12-30）

基线：`master` @ `c696052`。以下为需求原文、当前实现事实与初步方案；**未实施，待确认细节后再动手**。
最终确认项与整体执行顺序见根目录 `TODO_20261230.md`。

---

## 1. Windows Terminal 下没有颜色，需要手动设置 256 色环境变量

**用户描述**：dipi 在 Windows Terminal 中运行时，模型、思考强度等都没有色彩；需要
`$env:...` 设置 256 色才能正确显示，需要解决。

**现状（代码事实）**：
- `crates/dipi-client/src/terminal_caps.rs` `TerminalCapabilities::detect_with()` 只看
  `DIPI_COLOR_DEPTH`、`NO_COLOR`、`TERM`、`COLORTERM`。
- 判定顺序：`NO_COLOR` → `DIPI_COLOR_DEPTH` → `TERM=dumb` → `COLORTERM` 含
  `truecolor`/`24bit` → `TERM` 含 `256color` → 否则 `Ansi16`。
- Windows Terminal / PowerShell 默认通常没有 `TERM`/`COLORTERM`，于是退化为 `Ansi16`。
- 渲染末尾 `tui.rs` 对非 `Ansi256`/`TrueColor` 的帧调用 `degrade_ansi_colors()`，
  所有 `38;5;183`（模型）、`38;5;215`（thinking）、256 色 UI 高亮都被压到最近 16 色，
  失去区分度和原有色彩观感；设置 `TERM=xterm-256color`（或 `COLORTERM`/`DIPI_COLOR_DEPTH`）
  后才保留 256 色。
- Windows TUI 终端层本身已启用 Virtual Terminal Processing（要求 Windows Terminal / Win10+），
  支持 24-bit/256 色 SGR。

**目标**：
- Windows 上现代终端（Windows Terminal、ConHost with VT）默认识别为 `TrueColor`
  （或至少 `Ansi256`），无需用户设置环境变量即可显示模型/思考等色彩。
- 继续尊重 `NO_COLOR`、`TERM=dumb`、`DIPI_COLOR_DEPTH` 显式覆盖（例如强制降级）。
- 不改变 Linux/macOS 现有检测语义；编辑器/非 Windows 路径不加回归。

**建议方案**：
- 在 `detect_with` 中增加平台能力判定（可用可测试的 helper，例如 `platform_default_depth` +
  env 检测）：`cfg(windows)` 下，在排除 `NO_COLOR`/`dumb`/显式 `DIPI_COLOR_DEPTH` 后，
  优先检测 Windows Terminal（`WT_SESSION` / `WT_PROFILE_ID`）与支持 VT 的现代控制台，
  默认返回 `TrueColor`（最低 `Ansi256`；也可直接 `TrueColor` 因 Windows Terminal 原生支持）。
- `feature = windows` 的单元测试或注入平台参数的纯函数测试覆盖：
  - Windows 无 `TERM`/`COLORTERM` → 256/truecolor；
  - Windows `NO_COLOR=1` → Mono；
  - Windows `DIPI_COLOR_DEPTH=16` → Ansi16；
  - Linux 无 env 仍 Ansi16（保持当前测试）。
- 同步 `README.md` 支持矩阵/能力检测说明与 `AGENTS.md` 能力检测规则。

**待确认**：Windows 默认取 `TrueColor` 还是 `Ansi256`？（二者都不会触发降级；
TrueColor 更符合 Windows Terminal，但旧 ConHost 仅 256；可检测 `WT_SESSION` 用 TrueColor，
其他 Windows 用 Ansi256。）

---

## 2. 跳转到最底部的按钮改为聊天窗口内部右下角的独立方形按钮

**用户描述**：现在的跳转到最底部按钮放在了竖线上，希望它是一个单独存在的方形按钮，
在聊天窗口内部的右下角。

**现状（代码事实）**：
- `bottom_button_position(sidebar_w, main_w, transcript_h)` 返回
  `(transcript_h + 1, main_x + main_w + 1)`，即最后一行 transcript 的**右边框**列。
- 渲染时 `border_glyph()` 在该行把右边框 `│` 替换成 `↓`（`BOLD_CYAN`）；
  `hit_bottom_button` 命中该单元格；滚动条在它左侧一列（`jump_x - 1`），
  测试 `bottom_jump_arrow_is_in_transcript_corner_and_clickable` 明确断言从边框列渲染。
- 显示条件：有当前会话、`!follow_bottom`、无 question/delete modal、无 autocomplete。
- `Ctrl+G`/`Ctrl+End`、滚动到底部、拖滚动条到底恢复 `follow_bottom`。

**目标**：
- 按钮成为 chat/transcript 区域内部右下角的独立按钮，不再占用/替换右侧竖直边框。
- 保留点击跳底 + 恢复 follow-bottom 语义、`Ctrl+G`/`Ctrl+End` 快捷键。
- 滚动条、选择复制、fold 点击、modal/autocomplete 抑制关系不被破坏；窄终端不溢出。

**建议方案（待视觉确认）**：
- 在 transcript 视口右下角（内容区最后一行/底部右侧，避开或覆盖滚动条 gutter 的最后一列？
  需定义）绘制一个小方形按钮，例如 `[↓]` 或 ` ▾ ` 等 3 列宽 1 行的带背景块；用独立样式
  （如 `BOLD_CYAN` 背景/边框）使其明显区别于文本。
- 需要更新布局：若采用覆盖（floating）则可能遮挡 transcript 最后一行右侧字符；
  若采用预留列（在 transcript 内容宽度中保留按钮区域）则不遮挡但会影响换行宽度。
  请确认可接受覆盖最后一个可见行右侧 3 列，还是希望预留空间。
- 命中区只覆盖按钮矩形（列级命中），不触发滚动条/选择/fold；按钮按当前视口位置计算，
  `bottom_button_hit` 记录矩形而非单点。
- 同步 `AGENTS.md`/`README.md` 与现有渲染/点击/PTY 测试。

---

## 3. `/` 补全的 skill 不要以 `skill:` 开头，改为自身名字 + 空格 + `[skill]`

**用户描述**：现在的 `/` 呼唤出的 skill 是以 `skill:` 开头的，希望它们以自己的名字开头后面接空格
`[skill]`。

**现状（代码事实）**：
- `dipi-core/src/context.rs` `commands_json()` 为每个 skill 产生
  `{"name": format!("skill:{}", skill.name), "description": ..., "source":"skill", ...}`。
- TUI `apply_commands_data()` 把 `name` 直接作为 `AutocompleteItem.value`/`label`；
  补全浮层显示 `item.label` + 两空格 + `item.description`。
- `filter_command_items()` 会 `strip_prefix("skill:")` 后做 fuzzy 匹配。
- 执行路径：`App::handle_slash_command` 把非内置 slash 文本交给 `spawn_prompt`，core
  `expand_input` 调用 `expand_skill_command(&skills, text)`，识别 `/skill:<name> ...`；
  README 文档也写 `/skill:<name> [args]`；系统提示 skill 列表使用 `<available_skills>`。
- 内置命令、prompt templates、MCP prompts 与 skill 共用同一补全列表；模板名本身就是
  裸名称（无前缀）。

**目标理解（两种可能，需确认）**：
- **A（仅显示）/推荐最小改动**：补全列表显示为 `<name> [skill]`（或 `label = name`，
  末尾附加 `[skill]` 标识），但仍以 `/skill:<name>` 执行/插入？—— 若插入值仍含 `skill:`，
  则用户看到/插入的文本仍以 `skill:` 开头，可能不满足“以自己的名字开头”。
- **B（完整新语法）**：补全显示 `label = "<name> [skill]"`，选中后插入 `/name `（即
  `value = name`，不带前缀），执行时 `/name [args]` 直接展开对应 skill；同时保留
  `/skill:<name>` 作为兼容别名。需要处理与内置命令、prompt template、MCP prompt 的
  名称冲突（优先级规则）以及 skill 名含空格/特殊字符的校验/展示。

**建议方案（待确认）**：
- 采用 B 的语义 + A 的视觉：补全项显示 `name [skill]`（`[skill]` 用次要/灰色标注或在
  label 中以 ` [skill]` 结尾），选中插入 `name `（斜杠后直接是 skill 名，execution 由
  `expand_skill_command` 同时识别 `/skill:<name>` 与 `/name`）。
- 冲突处理：内置命令 > prompt template/MCP prompt > skill 的既有顺序保持一致；若 skill
  名与内置命令冲突，则只在列表中显示但执行仍可走 `/skill:<name>` 或名称改为不能冲突？
  需明确。
- 描述列保留 skill 的 description。
- 更新 `commands_json` 或前端展示层（是否保留 `source: "skill"` 供客户端标注 `[skill]`）、
  `README.md`、测试（fuzzy 过滤、反斜杠/skill 名、旧 `/skill:` 兼容）。

**待确认**：
1. 仅补全显示改成 `name [skill]`，实际输入仍用 `/skill:name`，还是也支持 `/name` 直接调用？
2. 选中后插入的文本是否带尾随空格？
3. 若 skill 名与内置命令/模板重名，优先哪个？是否允许 skill 直接 `/name` 调用？

---

## 4. delete 删除确认项改为左右排列，支持方向键+回车、Y/N，视觉更好

**用户描述**：delete 删除确认项变成左右排列，同时支持方向键+回车键选择，也支持 Y 键确认、
N 键取消，视觉效果好看一些。

**现状（代码事实）**：
- `DeleteConfirmModal { path, label, selected }`；默认 `selected = 0`（Cancel）。
- 渲染 `build_delete_confirm_modal_rows`：居中框，标题 `Delete current session?`，
  显示 label/path，**上下两行**按钮 `▸ Cancel` / `▸ Delete session`，底部提示
  `←→/↑↓ select · Enter confirm · y confirm · Esc cancel`；选中行 REVERSE。
- 键位 `handle_delete_confirm_key`：Left/Right/Up/Down/Tab/ShiftTab 在 0/1 间切换；
  Enter 激活当前项；Esc/Ctrl+C/n/N 取消；y/Y 确认；鼠标按行命中 `delete_confirm_hit_rows`
  （目前命中整个按钮行，任意列都触发）。
- 状态通知仍用 `status_message`/Notification Center（`Confirm session deletion` 等）。

**目标**：
- 两个选项横向排在一行（例如 `[ Cancel ]   [ Delete session ]` 或 ` Cancel  Delete `
  胶囊/高亮块），选中项有清晰视觉（背景色/反显/边框高亮；确认项可用危险红色强调）。
- 键位：左/右（及保留 Up/Down 切换也可）选择、Enter 激活选中项、`y/Y` 立即确认、
  `n/N` 取消、Esc/Ctrl+C 取消；默认仍选中 Cancel（防误删）。
- 视觉优化：边框、标题、间距、按钮样式、底部提示文案（如
  `←→ select · Enter confirm · y confirm · n/Esc cancel`）；保持英文 UI 文案。
- 鼠标：按按钮实际列范围响应（左/右按钮各自命中），标题/空白不误触；窄宽度自适应
  （按钮可换行或缩短，不能溢出）。

**待确认**：默认选中 Cancel 是否保持？Delete 按钮是否用红色（如 `38;5;203`）？鼠标点击
是仅选中还是直接触发？建议点击按钮直接选中并执行（现有行为点击行即触发该行动作），保持安全。

---

## 5. TUI 自动重连

**用户描述**：TUI 自动重连（现在断线后停在 Connection lost 通知，需要手动 `/reconnect`）。

**现状（代码事实）**：
- 连接断开由 backend `close_callback` → `TuiMsg::ConnectionClosed(message)` →
  `handle_connection_closed`：置 `connection_lost = true`、`streaming = false`，推送持久通知
  `Connection lost: {message} — use /reconnect`，停止 sidebar/live/state 轮询。
- 手动 `/reconnect` 置 `pending_reconnect = true`；主循环 `tokio::spawn` 调
  `reconnect_backend(config, session_id, session_file, tx)`，内部按 local socket 或 remote host
  重连（unattached），再 `attach_session`（失败回退 `switch_session`），设置 view/event/close
  回调；成功后 `TuiMsg::Reconnected(Ok(new_backend))` 替换 backend、清除连接通知、
  清 question、重置 streaming、刷新 state/stats/sidebar；失败仅通知 `Reconnect failed: ...`。
- 启动时 `session` 自动启动逻辑在 `run_tui`/`ensure_serve`；`tui.json` 有 `autoStartServe`。

**目标**：
- 断线后自动后台重连（无需用户输入），成功后恢复当前会话（`attach_session`/`switch_session`
  重载 snapshot + live state + sidebar/state/stats），保留用户输入草稿/附件（不重连丢草稿）。
- 重连期间保持明确状态通知（例如 `Connection lost: ... — reconnecting (attempt N) …`，
  不要一直提示 `use /reconnect`）；成功后 `Reconnected` 通知并清除 Connection 通知。
- 指数退避 + 上限（如 0.5s/1s/2s/5s，持续重试直到退出或成功）；避免并发多次重连；
  手动 `/reconnect` 可立即触发一次；用户退出/切会话取消旧重连任务。
- 本地 serve 场景：若配置允许 `autoStartServe` 且 serve 已退出，是否尝试拉起本地 serve
  （需确认，或仅重试连接已有 serve；可复用启动逻辑）；远端 host 则重试连接同一 host/token。
- 重连失败是瞬时错误，不应弹出大量错误通知刷屏；可合并到 Connection 通知。
- `ConnectionClosed` 仅触发一次；重连成功重置连接丢失状态；如果用户正在 streaming，
  重连后以 snapshot/liveState 为准恢复状态（不重复 UI 条目）。

**待确认**：断线自动重连是否无限重试（建议是，直到用户退出/手动停止）？本地 serve 自动重启
（`autoStartServe`）是否纳入自动重连？重连成功是否要响铃/仅通知？

---

## 6. `Waiting for model` 时会卡一下

**用户描述**：waiting for model 的时候会卡一下。

**现状（代码事实/待排查）**：
- 输入提交时 `spawn_prompt` 先置 `self.streaming = true; dirty = true; transcript_dirty = true`
  并立即插入本地 optimistic user entry / pending strip，footer 显示
  `⏳ Waiting for model` + 8 格 scanner（`ActivityKind::WaitingForModel`）。
- 渲染主循环 8ms 帧节流、scanner 40ms 动画帧；`animate_spinner = streaming ||
  any_sidebar_streaming() || is_compacting()` 时按 `next_animation` 唤醒并 `dirty = true`。
- 状态推断来自 phase：`waiting_for_token = streaming && !has_visible_block`；
  流开始后根据最新 assistant block 切到 Thinking/Generating/Calling。
- 可能来源（需复现确认，不能先假设）：
  1. 提交瞬间 UI 线程同步工作：`submit_editor` 校验 payload、构建 JSON/images、
     optimistic 插入、`spawn_bg`；大附件/长 prompt 时序列化可能阻塞一次；
  2. 首帧重绘全量重建 transcript（大历史下每帧全量 build，历史条目多时成本上升）；
  3. 远程 roundtrip：服务端 `prompt` 命令同步提交/发送事件延迟，或 WS 写大 payload
     造成短时停顿；对应调查 06 §5.2/§5.4 建议打点；
  4. scanner 动画或状态切换（Waiting → Thinking/Generating）导致一次卡顿/闪烁；
  5. Windows 终端写阻塞 / `out_tx` 满触发 degraded snapshot 重发（见 06 §5.3）。
- 需要用户补充：卡顿发生在提交后立即、还是等待首个 token 期间（无输出时）？持续多久？
  所有模型/每次提交都出现，还是大会话/大附件/Windows/远程（wss）才出现？是画面冻结、
  输入无响应，还是状态不刷新？

**建议下一步**：
- 按 06 §5.4 加轻量关键路径耗时埋点（TUI 主循环迭代/渲染耗时、serve RPC 命令+耗时），
  在 mock/大历史场景复现测量；
- 检查 Waiting 阶段动画唤醒与渲染是否被 `next_render`/`next_animation` 误节流或阻塞；
- 优化方向可能包括：避免提交时同步大 payload 拷贝、Waiting 首帧只做增量/缓存重建、
  确保 prompt RPC 不阻塞主循环/连接；
- 修复前先用 PTY + mock backend 写一个计时测试锁住帧间隔/响应延迟。
