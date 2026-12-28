# 纯 Rust GUI 前端整体设计与选型（方案 A / 方案 H1）

Status: 设计草案（2026-12-28）。基线：`~/jinchk/pi-work/dipi-cell-diff`（`14442e5` + cell-diff 未提交改动）。用户已确定：纯 Rust 路线（无 WebView/JS/C#/Electron/Tauri）；**首版只做 Windows**；先抽 `dipi-client`+`presentation`；**保留 TUI 键位**并另加 GUI 菜单/按钮/右键菜单（具体项待讨论）；首版**必须支持跨块选择复制**；无障碍范围待讨论。A vs H1 仍待 Phase 0 双 spike 后定。本文聚焦两个最终备选方案 A / H1 的完整设计与选型，附录见 §11–§18；其他路线统一列在文末 §19 备查。

- **方案 A**：自研 wgpu UI 层 + `winit` + `cosmic-text`/`glyphon`，单一文本栈。
- **方案 H1**：`eframe/egui`（wgpu 后端）壳 + 局部 `egui_wgpu` callback 做视觉点缀，egui 自己的文本栈。

总体工作量评估背景见 `tui-gui-parity-assessment.md`；C++ 全量重写评估见 `cpp-rewrite-assessment.md`。

## 1. 目标、范围与前提

- 做一个**与现有 TUI 特性/行为对齐**的纯 Rust 桌面 GUI 前端：输入、流式转写（markdown/工具调用/折叠/thinking）、21 个斜杠命令、模型/thinking/上下文状态、会话侧栏与 CRUD、未读/多客户端共享、附件、问题模态框、删除确认、通知、快捷键、草稿/历史、待发送队列（queue/steer/abort）。
- **只换前端**：继续通过 `dipi serve`（本机 socket/pipe 或 nb 的 `--http host:port`）复用同一份内核、工具、provider、session JSONL、MCP、skills、compaction；TUI 与 GUI 可同时连同一个 serve。不改协议（除非另行立项）。
- **首版平台仅 Windows 10/11 x64**（当前场景是 Windows GUI 连 nb 的 Linux serve）；跨平台暂不作为交付目标（代码可保持可移植，但不为 Linux/macOS 的字体、打包、测试排期）。
- "一模一样"指**行为/命令/状态语义对齐**，不是复制终端 cell 布局。
- **交互约定**：保留 TUI 原有键位（§11.2）；GUI 另按平台习惯提供菜单栏/按钮/右键菜单（具体条目后续讨论），两者操作同一状态机。
- **跨块选择复制**是首版必需功能（§3.3、§11.4）。
- **无障碍/读屏**是否纳入首版待进一步讨论（§8）；默认不承诺。
- 本轮先定 A vs H1（或先 Phase 0 双 spike 再定）；选定后再实施。其他方案（§19）只保留索引，不再展开细节。

现有规模参考（`wc -l`，含测试）：全仓库 Rust 44,152 行；`tui.rs` 15,144 行（生产约 9,794 + 测试约 5,350 / 87 个测试）；`cell_diff.rs` 575（GUI 不用）；客户端传输层 `backend.rs` 443 + `ws.rs` 579 + `local_ipc.rs` 194 + `tui_config.rs` 237 ≈ 1,453 行（**两方案共用**）；`server.rs` 1,536、`agent.rs` 2,241、`session.rs` 2,331 等内核约 32k 行完全不动。TUI 功能面：21 个斜杠命令（`tui.rs:1437`）、约 25+ RPC、约 90 个 `TuiApp` 字段 / 67 个方法、27 种 `Key` 事件、markdown 子集（内联粗斜体/删除线/链接/行内代码 + 代码块/表格/标题/分隔线/列表/引用）。

## 2. 两个方案总览

| 维度 | 方案 A（wgpu 自研 UI 层 + cosmic-text） | 方案 H1（egui 壳 + 局部 wgpu callback） |
|---|---|---|
| 技术栈 | `winit` + `wgpu` + `cosmic-text` + `glyphon`（+ 自写 quad/布局/控件/编辑器/IME） | `eframe`/`egui`（wgpu renderer）+ `egui_extras` + `egui_wgpu::CallbackTrait`（局部视觉） |
| 文本栈 | 单一 `cosmic-text`（含字体发现/回退、断行、光标/选区原语） | egui 自己的字体/galley（`LayoutJob`/`TextEdit`）；不引入 cosmic-text |
| UI 控制力 | 完全自控：绘制、布局、命中、滚动、动画、主题、组件全部自写 | 大部分控件/输入/弹窗用 egui，绘制可通过自定义 `Widget`/painter 高度定制；wgpu callback 只做局部 GPU 效果 |
| 新增代码（生产） | 2.0–3.5 万行 | 1.3–1.9 万行 |
| 单人工作量 | **100–170 人日 ≈ 20–34 周（4.5–7.5 人月）**；2 人并行约 10–17 周 | **54–81 人日 ≈ 11–16 周（约 2.5–3.7 人月）**；2 人并行约 6–8 周 |
| 主要收益 | 单栈干净；渲染/布局/选择/性能完全掌控；不依赖通用 UI 框架演进；可沉淀自研 UI 层 | 交付最快；输入/IME/弹窗/侧栏等开箱即用；egui 生态（rfd/arboard/图片等）现成；风险低 |
| 主要代价 | 窗口/渲染/布局/控件/滚动/编辑器/IME/无障碍全自写；IME 状态机与中文体验自己担；调试/测试成本高 | 无原生控件观感；跨块选择、复杂富文本需自研；egui 大版本升级/IME 小问题；wgpu callback 有集成摩擦（仅局部使用时可控） |
| 适合 | 想要长期掌控/自研 UI 框架、需要特殊 GPU 效果、接受 2–2.5 倍工期 | 优先交付 parity、中文输入稳定、低风险、小团队 |

两方案共享的部分：`dipi-client` 抽离、纯展示逻辑 `presentation`、`GuiApp` 非终端状态机、事件桥、附件/剪贴板规则、配置/日志/打包、parity 清单与测试，详见 §3；A/H1 的专属设计分别在 §4、§5。

## 3. 共用架构与代码组织（两方案共享）

### 3.1 Crate 划分

```
crates/
  dipi-client/        # 新：由 dipi-cli 抽出，TUI 与 GUI 共用（约 1.5k 行）
    backend.rs        # SessionBackend / RemoteInit / connect_remote_* / 本地 serve 启动
    ws.rs             # WebSocket 客户端（32MB 帧上限等）
    local_ipc.rs      # Unix socket / Windows named pipe
    tui_config.rs     # ~/.dipi/tui.json（host/token/autoStartServe*）
    presentation/     # 新：从 tui.rs 抽出的纯逻辑（无 ANSI）
      command_list.rs # builtin_commands 21 项
      markdown.rs     # 内联/块语法判定、表格切分、标题/列表/引用规则
      tool_summary.rs # tool_category_icon / file_edit_label / compact_args / status 归类
      session_text.rs # session_display_title / 侧栏文本 / format_tokens / 文件大小
      attachments.rs  # image_mime_for_path / 10MB / 512KB / 文本截断
  dipi-gui/           # 新：GUI 二进制
    main.rs           # 窗口/图标/主题/日志/参数（A: winit+wgpu；H1: eframe）
    bridge.rs         # tokio runtime + SessionBackend 事件泵 → GUI（channel + request_repaint）
    app.rs            # GuiApp：TuiApp 非终端状态机移植
    transcript.rs     # Entry → TranscriptBlock view model、折叠、详情、streaming 合并
    markdown_view.rs  # 结构化 spans → 绘制（A: cosmic-text/glyphon；H1: egui LayoutJob/Widget）
    input.rs          # 输入/编辑、/ 与 @ 补全、历史、草稿、附件 chip、队列条
    sidebar.rs        # 会话列表、未读、spinner、新建/重命名/删除
    modals.rs         # question modal / delete confirm
    notifications.rs  # 通知/toast 与 TTL
    selection.rs      # 跨块选择/复制模型（两方案都要自研）
    clipboard.rs      # arboard 文本/图片、文件拖放、rfd 文件选择
    fonts.rs          # 字体加载与回退（A: fontdb/system 扫描；H1: 注入 FontDefinitions）
    theme.rs          # TUI 配色映射（ANSI → RGB）
    state.rs          # ~/.dipi/gui-state.json（窗口/侧栏/主题）
```

- `dipi-cli` 的 TUI 改为依赖 `dipi-client`，传输层只维护一份；`tui.rs` 中被抽走的纯函数改为调用 `presentation`，现有 87 个测试护航（先重构、后功能）。
- GUI 不复用 ANSI 渲染函数（`RenderedLine`/布局几何/cell_diff/OSC 52/终端输入解析全部丢弃），只复用数据与语义。
- 两方案的 GUI 共享 `bridge.rs`/`app.rs`/`transcript.rs`/`selection.rs`/`clipboard.rs`/`state.rs` 等骨架；差别集中在渲染/文本/输入实现层（A 自研 vs H1 用 egui 控件）。

### 3.2 运行时与事件桥

- GUI 主线程（winit/eframe）同步绘制；后台 tokio runtime 跑 `SessionBackend`。
- 启动流程照搬 `run_tui`：读 `tui.json`（host/token/autoStartServe/autoStartServeWithHost；token 的 `$VAR`/`!command` 逻辑复用）→ 选远端/本地 → 需要时自动启动本地 serve → `init_client`/`attach_session`/`get_state`/`get_messages`（复用 `backend.rs`/`local_ipc.rs`/`ws.rs`）。
- 事件：`backend.subscribe()` receiver 在后台转 mpsc/crossbeam，桥接层调 `request_repaint()`（A 为 winit 的 redraw 请求）；GUI 每帧排空并合并高频事件。
- 请求：UI 动作 spawn 到 runtime，响应回通道；错误以通知/状态条展示；断线与重连语义与 TUI 一致（TUI 无自动重连则先只报错）。
- 任何 RPC 不阻塞 UI 线程。

### 3.3 状态机与功能 parity 清单

`GuiApp` 镜像 `TuiApp` 非终端字段：`entries`、`streaming`、`details_expanded`、`current_model_label`、`current_thinking`、`context_usage`、`current_session_*`、`drafts`、`sidebar_sessions`、`unread_sessions`、`workspace_cwd`、`pending_images`/`pending_text_files`、`autocomplete_*`、`fold_overrides`/`tool_overrides`/`thinking_overrides`、`notifications`、`pending_prompts`、`question_modal`、`delete_confirm_modal` 等；终端专属字段（`prev_frame`、`cell_diff`、布局几何/命中行、`resize_drag`、selection 屏幕坐标）丢弃。

必须对齐的行为：
- **21 个命令**：`/help /clear /new /cd /cwd /sessions /resume /delete /model /models /thinking /compact /context /name /attach /detach /session /skills /mcp /reload /quit`，提示/错误语义一致。
- **约 25+ RPC**：`prompt`、`abort`、`answer_question`、`cancel_queue_item`、`compact`、`get_state`、`get_messages`、`get_session_stats`、`get_available_models`、`set_thinking_level`、`cycle_model`、`cycle_thinking_level`、`get_commands`、`get_skills`、`get_mcp`、`reload_resources`、`search_files`、`set_cwd`、`set_session_name`、`list_sessions`、`list_live_sessions`、`new_session`、`switch_session`、`resolve_session`、`delete_session`、`rename_session` 等。
- **转写 entry 类型**：用户（含图片占位）、助手文本（markdown 子集）、thinking（可折叠）、工具调用（分类图标/摘要/参数折叠/状态/耗时）、工具结果（成功/错误/取消，默认折叠，展开最多 200 行 + `… N more lines`）、Info（error/success/dim）、工具 result 里的 image → `[image]`。
- **输入交互**：多行编辑、历史、按会话草稿、`/` 命令与 `@` 文件模糊补全（`search_files`）、Enter 发送/steer、Ctrl+Enter 入队（兼容 Alt+Enter 别名）、Ctrl+J 换行、Esc 中止、Ctrl+O 展开详情、Ctrl+N 新会话、Ctrl+P 切模型、Ctrl+R 重命名、Shift+Tab 切 thinking、PgUp/PgDn 滚动、待发送队列上限 5 + 单条取消（完整键位表见 §11.2）。
- **GUI 习惯补充**：菜单栏/按钮/右键菜单与 TUI 键位并存（如新建会话按钮、侧栏右键重命名/删除、转写区右键复制/展开折叠、输入区附件按钮与发送/中止按钮）；**具体菜单项后续讨论**，不改变上述键位。
- **跨块选择复制**：首版必须支持鼠标跨 entry 拖选 + 双击选词 + Ctrl+C 复制纯文本（两方案都要做选择模型，见 §4.1-9 / §5.1-2，约 3–5 人日）。
- **侧栏**：会话列表/当前/未读/流式 spinner/新建/重命名/删除确认/续接，live session 多客户端同步。
- **附件**：图片 png/jpg/jpeg/gif/webp/bmp ≤10 MB → base64；文本 ≤512 KB 二进制拒绝 → `<file name="...">` 块；`/attach <path>`（顺手修复 TUI 的坑：`arg` 整行当路径、不去引号）与 `/detach [n]`；GUI 另提供文件选择/拖拽/剪贴板图片。
- **通知/模态框**：状态/复制/错误通知（TTL 同 TUI：copied 3s / info 4s / error 6s）、question modal、删除确认。
- **主题/字体**：ANSI 配色映射为深色 RGB；中文字体注入与回退顺序（简体优先，避免日文字形变体）。

### 3.4 附件、剪贴板与远端边界

- 两方案都用 `arboard`（文本/图片剪贴板，带 `image` feature 时图片直接取 PNG/RGBA）、`rfd`（原生文件对话框）、`winit`/egui 拖放；附件以 chip 展示，支持移除。
- 远端语义不变：附件由 GUI 客户端本地读取并随 `prompt` 上传；agent 工具仍在 serve 主机执行，读不到 Windows 本地文件。工具本地访问需另设客户端文件 RPC 或本地内嵌内核，不在本设计。
- 协议限制：10 MB 图片 base64 约 13.4 MB，ws 单帧/分片上限 32 MB → 发送前检查 `pending_images` 总 base64 大小（≤ 约 30 MB）并给出明确错误（TUI 也应补）。

### 3.5 配置、日志、Windows 打包

- 配置：`~/.dipi/tui.json` 完全兼容（host/token/autoStartServe*/token 解析）；GUI 自己的窗口大小/位置、侧栏宽度、主题、字号写 `~/.dipi/gui-state.json`。
- 日志：release 隐藏控制台（`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`），日志写 `~/.dipi/gui.log`；错误可复制。
- 构建：`cargo build --release -p dipi-gui`；Windows 优先 `x86_64-pc-windows-gnu` 交叉编译，Phase 0 验证（A 的 glyphon/wgpu/winit 与 H1 的 eframe/wgpu 都需验证；失败可改 `glow` 或在 Windows 上 MSVC 构建）；图标用 `winresource`/`embed-resource`（windres 可用性一并验证）。
- 与 `dipi` 部署独立：`dipi-gui.exe` 不影响 `~/.me/bin/dipi` 和 `dipi serve`。

### 3.6 共用测试基线与验收

- 纯逻辑单测（Linux CI 可跑）：`presentation` 各模块 + GUI view model（markdown 内联/表格/折行、工具状态/折叠键/摘要、会话标题/未读、队列合并、附件识别/大小、命令过滤、草稿恢复），从 `tui.rs` 对应测试移植。
- 客户端集成测试（无 GUI 窗口）：起临时 `dipi serve`（Unix socket 或随机端口 HTTP + token），用 `dipi-client` 建会话/发 prompt（含图片 base64）/收事件流/abort/compact/list/resume/delete。
- TUI 回归：抽层重构后 `cargo fmt --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace` 全绿；TUI 手工冒烟。
- GUI 手工矩阵（Windows）：中文 IME 组合态/候选窗/上屏/退格/回车不误发送；`/`、`@` 补全；流式、折叠、Ctrl+O、200 行截断、错误着色；队列/steer/cancel/abort；模型/thinking/上下文/cwd；侧栏 CRUD 与多客户端未读；附件选择/拖拽/剪贴板/超限；长会话滚动性能；窗口缩放/DPI 100–200%；远程 token 错误/断线；深色主题与中文字体回退。

## 4. 方案 A 详细设计（wgpu 自研 UI 层 + cosmic-text）

### 4.1 技术栈与模块

- 依赖：`winit`（窗口/事件/IME/拖放/DPI）、`wgpu`（渲染 API）、`cosmic-text`（字体发现/回退、shaping、断行、`Buffer`、`Cursor`/`Selection`/`hit`/`edit` 原语）、`glyphon`（cosmic-text → wgpu 文本渲染）或自写 atlas+shader（若需更深控制）、`lyon`/`vello`（可选矢量）、`pulldown-cmark`（可选，或复用共享 markdown 解析）、`arboard`、`rfd`、`image`、`tokio`、`serde_json`、`dipi-client`。
- 自研层：
  1. **窗口/事件**：`winit` 事件循环、DPI、焦点/键盘/鼠标/滚轮、拖放、`set_ime_allowed`/`set_ime_cursor_area`、redraw 调度（仅事件/动画需要时请求重绘，不空转 60fps）。
  2. **渲染基础**：wgpu surface/pipeline、sRGB/混合、quad 批处理（矩形/圆角/描边/阴影/裁剪）、图片/纹理、蒙版（圆角/滚动条）、离屏/截图；文本走 glyphon 或自有 glyph atlas（含中文字体、符号、可选彩色 emoji）。
  3. **文本与字体**：`FontSystem` + `fontdb` 系统字体枚举（Windows `msyh.ttc`/`simsun.ttc` 等 + 可选内置 Noto Sans SC 兜底）；显式回退链（简体中文优先于日文，等宽字体回退 CJK）；行高/基线调校（1.4–1.5）；shaping 缓存（每块 `Buffer` 缓存，流式只重排末块）。
  4. **布局引擎（仅服务本应用）**：窗口分栏（侧栏/主区/输入区/footer/覆盖层）、块级布局与高度缓存、变高虚拟列表（`show_viewport` 等价物：总高度估算+已测量高度修正）、文本折行（UAX #14 由 cosmic-text 完成）、命中检测（矩形/字符/折叠标题/链接）、滚动条与分栏拖拽。
  5. **文本编辑器**：基于 cosmic-text `Buffer`/`Edit` 原语构建多行输入：光标/选区/双击词/拖选、按 CSS 行/列移动（Home/End、Ctrl+左右）、撤销重做（自写栈）、滚动跟随光标、剪贴板（arboard）、历史/草稿、`/` 与 `@` 补全弹窗定位。
  6. **中文 IME 状态机（A 独有，重点）**：焦点进入输入框时 `set_ime_allowed(true)`，光标移动/换行时 `set_ime_cursor_area(光标矩形)`；`WindowEvent::Ime`：`Enabled/Disabled`、`Preedit(text, cursor_range)`（在光标处渲染带下划线的组合文本，不写入提交缓冲）、`Commit(text)`（插入提交文本并清空组合态）；组合态期间拦截回车不发送、Esc/退格取消组合；中文输入法切换/焦点丢失清理状态。需 5–10 人日 + 微软拼音/搜狗/QQ 拼音回归。
  7. **控件层**：按钮、附件 chip、输入框、下拉/弹窗、toast、modal、tooltip、折叠头、活动动画（40ms 仅流式期间）、hover/cursor 形状。
  8. **转写渲染**：`transcript.rs` view model → cosmic-text 多 span 富文本（粗/斜/删除线/链接色/行内代码底色/代码块等宽/表格自绘/引用/列表）、工具折叠/thinking 展开、流式增量、错误/取消着色、200 行截断、图片占位。
  9. **选择/复制**：跨块选择模型（逻辑文本 + 字符→块/位置映射，拖选/双击/Ctrl+C 复制纯文本），高亮矩形由自绘层渲染。
  10. **无障碍**：wgpu 自绘无自然语义树；如需读屏，需接 AccessKit 手工建树（本版可先不做，属已知缺口）。
- 模块划分与 §3.1 一致：`main.rs`（winit/wgpu 初始化）、`render/`（pipeline/quad/text/layer）、`text/`（cosmic-text 封装、IME）、`layout/`、`widgets/`、`app.rs`/`transcript.rs` 等共用。

### 4.2 方案 A 的中文支持

- 字体发现/回退：`fontdb` 自动枚举系统字体，中文接入自然（需把简体中文字体排前，避免 Han 统一汉字选到日文字形变体；等宽代码字体需验证 CJK 回退）。
- 排版：cosmic-text 的 `rustybuzz` + UAX #14：无空格中文按字断行、标点避头尾、中英混排正常；无 OpenType locale 选择，简繁日字形靠选字体。
- IME：完全靠自写状态机（见 §4.1-6），winit 层与 H1 同源；做不好会出现候选窗不跟随/组合态错乱/回车误发送——所以列为独立工作项与 Phase 0 硬门槛。
- 分词/双击按词移动：cosmic-text 的 Unicode word segment 不做汉语词典分词，可能跳整段；可用标点规则近似，属可接受的次优。
- 字形质量：swash 灰度抗锯齿，无 ClearType 子像素；TUI 符号（braille/框线/✓✕ℹ）用普通字体或自绘矢量；彩色 emoji 需验证 glyphon/swash 兼容性，不稳可降级单色或占位。

### 4.3 方案 A 工作拆解（与 §2 的 100–170 人日一致）

| 模块 | 内容 | 人日 |
|---|---|---:|
| 窗口/渲染基础 | winit 事件循环、IME/拖放/DPI、wgpu surface/pipeline、quad/圆角/裁剪/图片、重绘调度 | 15–25 |
| 文本引擎接入 | cosmic-text/glyphon：系统字体+回退链、shaping/断行、多 span 富文本、选区高亮、代码/表格、缓存 | 12–20 |
| 应用布局与命中 | 侧栏/主区/输入/footer/覆盖层、变高块缓存、虚拟滚动、滚动条/分栏拖拽、焦点/命中 | 18–28 |
| 自研编辑器 + IME | 多行编辑/光标/选区/撤销/滚动跟随/历史/草稿/补全定位；IME 组合态/候选窗/上屏；中文回归 | 15–25 |
| 控件与小部件 | 按钮/chip/下拉/toast/modal/tooltip/折叠交互/动画 | 8–15 |
| 转写渲染 parity | markdown（标题/表格/代码/引用/列表/行内）、工具折叠/摘要、thinking、流式增量、截断/着色 | 12–20 |
| 应用集成 | 会话/命令/队列/附件/剪贴板图片/文件拖放/状态持久化/错误提示 | 12–20 |
| 测试/性能/打包 | 布局/选择单测、长会话压测、GPU/DPI 矩阵、Windows 交叉编译/图标/日志 | 8–17 |
| **合计** | | **100–170 人日 ≈ 20–34 周单人（4.5–7.5 人月）** |

### 4.4 方案 A 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 自研 IME（中文） | 高 | Phase 0 先写最小输入框实测微软拼音/搜狗；winit `Ime` 事件完整覆盖预编辑/提交/取消；失败则评估 iced/gpui 或推迟 |
| 自研编辑器/选区边界 bug | 中高 | 用 cosmic-text 原语，不手写 shaping；先支持常用键位；纯逻辑单测（字符索引/选区映射）+ 手工矩阵 |
| 变高虚拟列表滚动跳/性能 | 中 | 高度缓存 + 估算修正；先测 5k entry；流式只重排末块；必要时先非虚拟化再优化 |
| 字体加载/回退错误（简繁日、等宽中文） | 中 | 显式字体族优先级 + 单元测试（字体覆盖检查）；Windows 系统字体路径实测 |
| wgpu/glyphon 交叉编译或 backend 兼容 | 中 | Phase 0 验证 `x86_64-pc-windows-gnu`（或 Windows MSVC 构建），必要时 `glow`/降级方案 |
| 无论文/无障碍/测试工具缺少 | 中 | 接受先不做无障碍；布局/选择做成纯函数可单测；GPU 截图回归可选 |
| 工程量被低估 | 高 | 分阶段交付：先只读会话+输入最小闭环（spike），通过后再补全 commands/附件/侧栏等 |

## 5. 方案 H1 详细设计（egui 壳 + 局部 wgpu callback）

### 5.1 技术栈与模块

- 依赖：`eframe`（wgpu renderer）、`egui`、`egui_extras`、`egui-wgpu`（`CallbackTrait` 局部自绘）、`rfd`、`arboard`、`image`、可选 `fontdb`（读取系统中文字体字节）、`tokio`、`serde_json`、`dipi-client`。
- egui 负责：窗口/事件/DPI/IME（`egui-winit` 已实现 `WindowEvent::Ime` → `Preedit`/`Commit` 与 `set_ime_cursor_area`）、输入 `TextEdit`（多行/选区/撤销/剪贴板）、按钮/弹窗/toast/侧栏列表/滚动区域/拖放/焦点。
- 本地 wgpu callback（H1 的"点缀"范围，保持小且独立）：
  - 图片/缩略图/大图查看、特殊 GPU 效果（渐变/模糊/阴影可选）；
  - 活动扫描器/流式动画（如需比 egui 逐帧绘制更高效）；
  - 特殊 diff/高亮背景、代码块装饰（若 egui LayoutJob 不够）；
  - 未来可选：把转写区整体迁到自绘（变成"H2"）需另加 3–6 周并承担双文本栈成本（不在 H1 范围，只有 profile 证明必要时再做）。
- 自研部分（H1 仍需）：
  1. `transcript.rs` 视图模型与 `TranscriptBlock` 渲染组件：用 egui `LayoutJob`/自定义 `Widget` + `Painter` 画富文本 span、代码块、表格（`egui_extras::TableBuilder` 或自绘对齐列）、折叠头、工具状态、thinking、200 行截断、流式增量。
  2. **跨块选择/复制模型**（`selection.rs`）：egui 单 Label 只能选自身；在 view model 层维护逻辑文本与块内字符范围、拖选/双击/Ctrl+C 复制纯文本，叠加高亮矩形（`Painter` 画选区背景；可用 `Galley` 的字符位置 API）。
  3. 字体：egui 不自动枚举系统字体；用 `fontdb`/`font-kit` 从 Windows 读 `msyh.ttc`（或内置 Noto Sans SC）转为 `FontData` 注入 `FontDefinitions`，配置 `families` 回退（sans/monospace 都追加中文字体，注意 TTC index）。
  4. 中文断行/避头尾：egui 自研排版，逐字折行可用；若标点避头尾不满足，可在 span 文本插入不可断 U+2060 或自写换行预处理（基于 `presentation::markdown` 逻辑），成本可控。
  5. 输入增强：`TextEdit` 旁路 `/`、`@` 补全弹窗（定位光标）、历史、按会话草稿、附件 chip、队列/steer 条。
  6. 组件与交互：侧栏、通知 toast、question/delete 模态框、快捷键映射、滚动跟随底部、resize 分栏（侧栏宽度持 `gui-state.json`）、主题映射。
- 因为 H1 的 callback 只画局部元素，egui 文本栈始终唯一，不会出现 H2（自绘整块转写区）的双文本栈/滚动高度/无障碍归零问题。

### 5.2 方案 H1 的中文支持

- IME：`egui-winit` 已接 `WindowEvent::Ime`（Preedit/Commit）并调用 `set_ime_cursor_area`（`egui-winit-0.37.0/src/lib.rs:440,764,1296`），`TextEdit` 内置组合态；仍需实测微软拼音/搜狗/QQ 拼音与候选窗跟随，并拦截组合态回车不误发送（egui 通常按 Ime 事件处理，需验证版本行为）。
- 字体：需手动注入中文字体 + 配回退；Windows 用 `fontdb` 定位 `msyh.ttc`（或打包 Noto Sans SC），`FontDefinitions::font_data` 支持 TTC 时注意 face index；等宽族也追加中文字体兜底。
- 排版：egui 自动折行对 CJK 可用，标点避头尾不如 UAX #14；可通过预处理/测试接受或加规则；行高按中文调。
- 分词：egui/自定义模型都无汉语词典分词，双击/按词移动与 A 同等限制。
- 字形：egui 自己的字形图集灰度抗锯齿，无 ClearType 子像素；符号可用 egui 字体或自绘；彩色 emoji 需验证，可降级。
- 结论：H1 的中文**输入**路径依赖 egui-winit 成熟实现，风险低于 A 自写 IME；**显示/排版**需补字体注入与标点细节，可通过 Phase 0 验证。

### 5.3 方案 H1 工作拆解（与 §2 的 54–81 人日一致）

| 模块 | 内容 | 人日 |
|---|---|---:|
| 基础与拆层 | 抽 `dipi-client` + `presentation`（TUI 测试全绿）；eframe 脚手架；连远端 serve；字号/字体注入/主题 | 6–9 |
| 只读转写 | 事件桥、view model、markdown/代码/表格/折叠/thinking/截断、egui `LayoutJob`+自定义 Widget、虚拟滚动 | 11–15 |
| 输入与命令 | `TextEdit` 集成、快捷键/Enter 语义、`/`+`@` 补全、历史/草稿、队列/steer/abort、footer 状态 | 9–13 |
| 会话与交互 | 侧栏 CRUD、未读/live 同步、通知、question/delete 模态框、模型/thinking/上下文 | 8–12 |
| 附件与高级交互 | 文件选择/拖拽/剪贴板图片、附件 chip、`/attach` 修复、跨块选择复制、快捷键表、`gui-state.json`、局部 wgpu callback（H1 点缀，可选做） | 10–16 |
| 测试与打包 | parity 回归、长会话性能、Windows 交叉编译/图标/日志/DPI/中文矩阵 | 10–16 |
| **合计** | | **54–81 人日 ≈ 11–16 周单人（约 2.5–3.7 人月）** |

（若完全不做 wgpu callback、纯 egui：约 49–74 人日；H1 的 callback 部分按需上，控制在 +5–7 人日。）

### 5.4 方案 H1 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| egui 中文字体注入/回退失败或 TTC 加载问题 | 中 | Phase 0 实测 `msyh.ttc`（face index）/内置 OTF；字体覆盖单测；加载系统字体失败时 fallback 内置 |
| egui-winit IME 在微软拼音/搜狗下候选窗/组合态问题 | 中 | 尽早实测；锁定 egui 版本并记录已知 issue；必要时升级/补 patch；保底用 iced Spike 对比 |
| 跨块选择/复制自研复杂 | 中 | 先做 view model 选择模型 + 绘高亮 + 复制；降级方案：块级复制按钮可用，但目标完整 parity 需完成 |
| 长会话性能 | 中 | `ScrollArea::show_viewport` + 块高度缓存 + galley 缓存；流式只更新末块；5k entry 压测 |
| egui 升级破坏/回调 API 变动 | 低中 | 锁定版本、减少 callback 依赖；核心逻辑在 `dipi-client`/view model 不依赖 egui 类型 |
| 美观/原生观感需求超出 | 中 | egui 自绘风格；若必须原生 Windows 控件则 H1 不满足（见 §19 原生 Win32 备注） |

## 6. 方案 A vs H1 对比与选型

| 评价维度 | 方案 A（wgpu 自研 + cosmic-text） | 方案 H1（egui + 局部 wgpu） | 胜者 |
|---|---|---|---|
| 功能 parity 达成速度 | 慢（2–2.5 倍工期，自研控件/输入/滚动） | 快（控件/输入/弹窗现成） | H1 |
| 渲染/视觉控制力 | 完全掌控（单栈、自写 shader/布局/动画） | 高（自定义 Widget/painter 已可定制；局部 callback 加 GPU 效果）；受 egui 布局/主题体系约束 | A |
| 长会话性能 | 可做到最好（自控渲染管线/虚拟化/缓存） | 通常够用（虚拟化+galley 缓存后 5k entry 可接受） | A（但 H1 大概率达标） |
| 中文显示/排版 | 更好（自动系统字体发现 + UAX #14 避头尾 + cosmic-text shaping） | 可用（需注入字体/补标点规则/调行高） | A |
| 中文输入 IME | 需自写 5–10 人日状态机，风险自担 | egui-winit 已实现（同源 winit 基础上更成熟） | H1 |
| 自研/维护负担 | 高（长期养自研 UI 层/编辑器/IME/渲染） | 中（框架 + 少量 callback + view model/选择） | H1 |
| 依赖/包体/构建 | 依赖少而底层（winit/wgpu/cosmic-text/glyphon/arboard/rfd）；单 exe 小 | 依赖 egui 全家桶；单 exe 稍大（仍 <20 MB 级）；cross-compile 需验证 | A（略） |
| 无障碍/测试工具 | 无障碍需自建；测试需自研布局单测/截图 | egui 有 AccessKit 且截图/测试生态稍好（转写自绘部分仍缺） | H1（略） |
| 未来演进/可控性 | 可沉淀自有 GUI 框架；不受通用框架路线影响 | 跟随 egui 版本；大改可能受框架能力限制（可升级为 H2 但成本高） | A |

选型建议：
- **默认推荐 H1**：交付 parity 最快、中文输入最稳、风险最低；如后续真的遇到 egui 的文本/选择/性能瓶颈，再按 §5.1 评估把转写区迁到自绘（H2，+3–6 周），或直接转长期方案。不要把 H1 做成 H2 双栈混合态。
- **选 A 的条件**：公司/团队目标是沉淀自己的 Rust UI 框架、需要 egui 做不出的渲染/交互效果、愿意接受 20–34 周单人并自担 IME/无障碍/编辑器质量。选 A 就不要同时保留 egui（单栈才干净）。
- 如果"中文输入零风险 + 尽快可用"是硬约束 → H1；如果"渲染完全掌控 + 可长期投入"是硬约束 → A。

## 7. 实施路线与 Phase 0 决策门（两方案共用的第一周）

### Phase 0（约 1 周，产出选型依据；量化验收门槛见 §17）
1. 抽 `dipi-client`（`backend.rs`/`ws.rs`/`local_ipc.rs`/`tui_config.rs`）+ `presentation` 纯模块，TUI 改依赖并保证现有测试全绿（2–3 人日；也可先做接口骨架 + 只读验证）。
2. 两个最小 spike（各 1–2 人日，可并行）：
   - **A spike**：winit + wgpu + cosmic-text/glyphon 窗口：连接 nb 的 `dipi serve`，列出一个会话并渲染一段 markdown + 一行中文输入框，实现最小 `Ime` 预编辑/提交。
   - **H1 spike**：eframe 窗口：同连 nb serve，`TextEdit` 注入微软雅黑，显示一段 markdown，接入一个 `egui_wgpu` callback 画一张图/动画。
3. 两 spike 跑同一中文矩阵：微软拼音 + 搜狗/QQ 拼音（组合态/候选窗跟随/上屏/退格取消/组合中回车）、中英混排断行与标点避头尾、代码块中文回退、含中文选区复制、双击/按词移动、简繁日字形对照、DPI 100/150/200%、1k entry 滚动、Windows 交叉编译/打包可行性。
4. **决策门**：IME 是否可用、性能是否达标、构建/打包是否通过、投入产出是否符合预期。通过后按选定方案进入阶段 1；任一关键项失败则调整（H1 可升级依赖版本/换字体；A 可评估 iced/gpui 备选或降级到 H1）。

### Phase 1–5（选定方案后，里程碑相同，人日见 §4.3 / §5.3）
1. 只读转写：会话加载/事件流、markdown/工具折叠/thinking/流式、虚拟滚动。
2. 输入与命令：编辑/IME、发送/abort、`/` `@` 补全、历史/草稿、队列/steer、footer。
3. 会话与交互：侧栏/CRUD、未读/live 同步、模型/thinking/上下文、通知/模态框。
4. 附件与高级交互：文件选择/拖拽/剪贴板图片、`/attach` 修复、跨块选择复制、快捷键、状态持久化、（H1）局部 wgpu 点缀。
5. parity 审计、性能调优、Windows 交叉编译/图标/日志/DPI、测试与回归。

## 8. 已确认决策与待确认事项

### 8.1 已确认（2026-12-28）

1. 技术路线：纯 Rust（排除 Tauri/Electron/WebView2/C#）。
2. **平台：首版只做 Windows**（不做 Linux/macOS 交付）。
3. **共享层：是** —— 先抽 `dipi-client` + `presentation`（约 2–3 人日，现有 TUI 测试护航）。
4. **键位：保留 TUI 键位**；GUI 另按平台习惯加菜单栏/按钮/右键菜单（具体内容后续讨论，见 §12）。
5. **跨块选择复制：首版必须有**（鼠标跨 entry 拖选 + 双击 + Ctrl+C 纯文本复制，两方案都要做选择模型，约 3–5 人日）。

### 8.2 待确认事项

1. **方案选型**：A（wgpu 自研 + cosmic-text）还是 H1（egui + 局部 wgpu callback）；建议先跑 §7 / §17 的 Phase 0 双 spike 再定。
2. **无障碍/读屏范围**：需要进一步讨论——首版不做、首版做基础（H1 可借 egui AccessKit 覆盖标准控件）、还是做到转写区可读（两方案都需额外工作，A 需手工 AccessKit 树）。
3. **GUI 菜单/按钮/右键菜单的具体条目**（后续讨论；不影响“TUI 键位保留”）。
4. **视觉规范草案**（§12，配色/字号/间距/线框）是否需要调整。
5. 次要：单实例 vs 多实例、系统通知 vs 仅应用内 toast、代码签名/SmartScreen 是否处理（见附录 D/E）。
6. Ctrl+C 的冲突处理：有文本选区时优先复制选区（GUI 习惯），无选区时沿用 TUI 语义（流式 abort / 清输入 / 退出）——是否接受该细则，待确认。

## 9. 已知限制与范围外事项

- 远端模式 agent 工具仍在 serve 主机执行，读不到 Windows 本地文件；附件由客户端本地读取上传（同 TUI）。工具本地访问需另设客户端文件 RPC 或本地内嵌内核。
- 10 MB 图片 base64 后约 13.4 MB，受 ws 32 MB 帧上限约束；发送前需校验总量。
- 首个版本不做代码语法高亮（TUI 也没有）、不做多窗口/多标签页、不做主题商店；保留后续扩展。
- 无障碍范围待定（§8.2）：H1 可借 egui AccessKit 覆盖部分标准控件，但自绘转写区仍不可见；A 需手工接 AccessKit 树。确认范围后再更新工期。

## 10. 需求/验收要点（简要）

- 功能：§3.3 全部命令/entry/交互/侧栏/附件/通知/modal 与 TUI 行为一致（文案可读、错误不静默）；保留 TUI 键位（§11.2），额外 GUI 菜单/按钮/右键菜单不改变键位语义；跨块拖选复制可用。
- 中文：微软拼音/搜狗/QQ 拼音可正常组合输入、上屏、退格、候选窗跟随，组合态回车不误发；CJK 折行与标点避头尾可接受；代码块中文回退正确；复制含中文选区无乱码。
- 性能：5,000 entry 会话首屏 <300ms、滚动流畅（≈60fps 或视觉无卡顿）、流式追加单帧 <8ms、常驻内存合理。
- 构建：Windows 单 exe 可独立运行（不依赖外部 WebView/JS/C++ 运行库），日志写 `~/.dipi/gui.log`，可复制错误；配置兼容 `~/.dipi/tui.json`。
- 共存：GUI 与 TUI 同时连同一 serve 同一/不同 session 不互坏；session JSONL 仍由 serve 单写者。

## 11. 附录 A：逐项 parity 对照清单（开发时勾选）

来源：`tui.rs`（命令/键位/entry/通知）、`modes.rs`（dispatch_command）、`server.rs`（serve 会话级命令）。清单为验收基线，实现阶段逐项勾选；字段/文案以选定基线代码（`14442e5`）为准。

### 11.1 斜杠命令（21 项，定义见 `tui.rs:1437`）

| 命令 | 对齐要点 | GUI 入口（命令 + 可加菜单/按钮） |
|---|---|---|
| `/help` | 列出命令与提示信息 | `/` 补全 + Help 菜单 |
| `/clear` | 清空转写显示与待发附件（不是清 session 历史） | 命令 + 清空按钮（可选） |
| `/new [cwd]` | 新建会话，可选工作目录 | 命令 + 新建按钮/菜单（Ctrl+N 保留） |
| `/cd [dir]` | 无参显示 cwd；有参在新目录新会话 | 命令 |
| `/cwd [dir]` | 显示/更改工作目录 | 命令 + footer cwd 点击显示 |
| `/sessions` | 列出已保存会话 | 命令 + 侧栏 |
| `/resume <query>` | 按编号/id/路径恢复会话 | 命令 + 侧栏点击 |
| `/delete [query]` | 删除当前（需确认）或指定已保存会话 | 命令 + 侧栏右键删除（确认框） |
| `/model [query]` | 切换模型；无参循环 | 命令 + footer/菜单（Ctrl+P 保留） |
| `/models` | 列出可用模型 | 命令 + 模型下拉/菜单 |
| `/thinking [level]` | 设置或循环 thinking level | 命令 + footer/菜单（Shift+Tab 保留） |
| `/compact [instructions]` | 压缩上下文 | 命令 + 菜单 |
| `/context` | 显示上下文窗口用量 | 命令 + footer 点击 |
| `/name <name>` | 设置会话显示名 | 命令 + 侧栏/标题改名（Ctrl+R 保留） |
| `/attach <path>` | 附加图片/文本文件；修复 TUI 坑：剥引号、支持 `/attach <path> -- <message>` | 命令 + 附件按钮/拖放/剪贴板粘贴 |
| `/detach [n]` | 移除待发附件 | 命令 + 附件 chip 的 × |
| `/session` | 显示当前会话信息 | 命令 + 会话信息面板 |
| `/skills` | 列出已加载 skills | 命令 + 菜单 |
| `/mcp` | 显示 MCP server 状态 | 命令 + 菜单 |
| `/reload` | 重载 config/skills/MCP resources | 命令 + 菜单 |
| `/quit` | 退出 | 命令 + 菜单/关窗 |

### 11.2 键位表（保留 TUI 行为；GUI 可另加鼠标/菜单等价入口）

| 键 | TUI 行为（`tui.rs` 现状） | GUI 对齐 |
|---|---|---|
| Enter | 发送；流式时 steer（`submit_editor(false)`） | 同左；组合态期间不触发（IME 必须拦截） |
| Ctrl+Enter（Alt+Enter 兼容别名） | 流式时入队 followUp；空闲发送（`submit_editor(true)`） | 同左；队列上限 5，超限提示 `Cannot queue: pending limit reached (max 5)` |
| Ctrl+J / Shift+Enter | 输入框换行 | 同左 |
| Esc | 有补全先关补全；流式时 abort；关闭弹窗 | 同左（弹窗优先，其次补全，再 abort） |
| Ctrl+C | 流式 abort；非流式清空输入；空输入/无会话退出 | 无选区时同左；**有文本选区时优先复制（待确认）** |
| Ctrl+Q | 退出 | 同左 |
| Ctrl+N | 新会话（无会话时同样） | 同左 |
| Ctrl+P | 切换模型（等价 `/model` 循环） | 同左 |
| Ctrl+R | 进入 `/name ` 重命名；无会话时为恢复最近会话 | 同左 |
| Ctrl+G | 跳到最新输出（JumpBottom） | 同左 |
| Shift+Tab | 循环 thinking level（等价 `/thinking`） | 同左 |
| Ctrl+O | 切换当前可见折叠（工具/thinking 等） | 同左 |
| Up/Down | 补全列表上下选择；无补全时编辑器光标移动 | 同左 |
| Tab | 接受补全（目录补全后继续刷新） | 同左 |
| Left/Right/Home/End | 编辑器光标移动 | 同左（按字符/视觉行） |
| Backspace/Delete | 删除字符；有选区时删选区 | 同左 |
| PgUp/PgDn | 转写区滚动（编辑器内为移动） | 同左 |
| 鼠标拖选/双击/滚轮/点击 | 选择文本、点击折叠头、拖动侧栏分隔条、滚轮滚动 | 同左 + 右键菜单（条目待讨论）；跨块拖选为必需 |
| 粘贴 | 文本粘贴；图片粘贴为 GUI 新增能力（若支持） | 同左 + 文件拖放 |

### 11.3 entry 渲染对照

| entry/元素 | 对齐要点 | 验收 |
|---|---|---|
| 用户消息 | 文本 + 图片占位/附件 chip；换行保留 | ☐ |
| 助手文本 | markdown 子集：粗/斜/删除线/链接/行内代码、代码块、表格、标题、分隔线、列表、引用 | ☐ |
| thinking | 默认折叠/可展开、斜体/弱色；折叠状态可覆盖 | ☐ |
| 工具调用 | 分类图标/工具名/摘要（`tool_summary.rs` 规则）、参数可折叠、状态（运行/完成/错误/取消）、耗时 | ☐ |
| 工具结果 | 成功/错误/取消着色；默认折叠；展开最多 200 行 + `… N more lines`；图片结果 → `[image]` | ☐ |
| Info | error/success/dim 三类样式；与 TUI 文案兼容 | ☐ |
| 流式 | 增量拼接、自动跟底（用户上滚则停跟）、完成/中止后状态收敛 | ☐ |
| 长会话 | 虚拟滚动；折叠/展开后高度缓存失效正确 | ☐ |

### 11.4 状态与交互清单

- ☐ 会话：启动连接/自动起 serve、`init_client`、`attach_session`、新建/续接/切换/重命名/删除、live 多客户端同步。
- ☐ 状态栏/footer：模型、thinking、上下文用量、cwd、连接状态、流式状态、通知。
- ☐ 输入：多行编辑、按会话草稿、历史、`/` 与 `@` 补全、附件 chip、待发队列（上限 5、单条取消）、Enter/Ctrl+Enter。
- ☐ 附件：`/attach` 路径解析修复、图片格式/大小校验（10 MB）、文本 512 KB、二进制拒绝、拖放/文件对话框/剪贴板图片、超总量报错。
- ☐ 侧栏：未读标记、流式 spinner、当前高亮、宽度拖动、显隐。
- ☐ 通知：copied 3s / info 4s / error 6s（TUI 同款 TTL）；可复制错误文本。
- ☐ 模态框：question modal、删除确认、退出/中断确认（如有）。
- ☐ 设置持久化：窗口尺寸/位置、侧栏宽度、主题/字号写入 `~/.dipi/gui-state.json`。

## 12. 附录 B：视觉与布局规范（草案，待确认）

> 具体菜单/按钮/右键菜单条目后续讨论；以下为布局/尺寸/配色初值，开发时可在 `theme.rs` 调整。

- **窗口**：默认 1280×800，最小 960×600；可调整；记住上次尺寸/最大化状态；多显示器 DPI 变化时重算字体与行高。
- **区域**：左侧栏（默认 260 px，范围 200–360 px，可拖动分隔条、可隐藏）；主转写区（自适应，内容最大宽度约 900–1000 px 居中或左对齐 + 左右 16 px 边距）；输入区（最小 80 px，随内容增高最多占窗口 40%，内部滚动）；footer 状态栏 28 px；toast 右下浮层；modal 居中遮罩。
- **字体**：UI/正文 `Microsoft YaHei UI`（回退 `Microsoft YaHei`/`Segoe UI`），代码 `Cascadia Mono`/`Consolas` + 中文回退 `Microsoft YaHei`；正文 14 px、行高 1.45–1.55；thinking/次要 13 px；侧栏 13–14 px；代码 13 px、行高 1.4；标题加粗 +1–2 px；全部随 DPI 缩放。
- **色板（深色初值，按 TUI ANSI 映射校准）**：窗口背景 `#14171c`，面板 `#1a1f26`，边框 `#2a313b`，正文 `#d7dde5`，弱文本 `#8a94a3`，强调/链接 `#6ea8fe`，用户消息背景 `#1e2630`，助手正文 `#e6edf3`，代码块背景 `#0f1318`，成功 `#7ee787`，警告 `#e3b341`，错误 `#ff7b72`，选区 `rgba(110,168,254,0.35)`，悬停 `#232a34`。
- **组件规格**：侧栏行高 32 px（标题 + 时间/未读点 + spinner）；转写块间距 10–14 px；用户消息带浅背景/圆角 6 px；工具调用卡片头 28 px（图标+名称+摘要+状态+耗时+展开箭头），展开参数/结果用代码背景；错误条左侧 3 px 红边；输入框圆角 8 px，聚焦边框强调色，附件 chip 24 px；按钮 28–32 px 高；模态最大宽 560 px；toast 最大宽 360 px。
- **滚动与焦点**：默认贴底跟随，用户上滚时停止跟随并显示“回到底部”按钮；键盘焦点环清晰；输入框始终可见（窗口缩放不挤掉）；滚动条在滚动/悬停时可见。
- **GUI 惯例入口（条目待讨论）**：菜单栏（File/Session/View/Help 或中文菜单）；顶部或侧栏“新建会话”按钮；footer 可点模型/thinking/上下文；输入区回形针按钮、发送/中止按钮；侧栏右键（新建/重命名/删除/复制 ID/路径）；转写区右键（复制/复制全部/展开全部/折叠全部/查看图片）；菜单快捷键标注与 TUI 键位一致。

## 13. 附录 C：协议、错误语义与同步时序

### 13.1 帧格式（与 `backend.rs`/`server.rs`/`modes.rs` 一致，不改协议）

- **请求**（客户端 → serve）：JSON object，必填 `type` = 命令名，可选 `id`（递增整数，用于响应匹配），其余为命令参数；示例 `{"id":1,"type":"prompt","message":"hi","images":[],"streamingBehavior":"steer"}`。请求参数必须是 JSON object（`backend.rs:145`）。
- **成功响应**：`{"type":"response","id":1,"command":"prompt","success":true,"data":{...}}`。
- **失败响应**：`{"type":"response","id":1,"command":"prompt","success":false,"error":"..."}`；`error` 为服务端字符串（如 `prompt requires message`、`Unknown command: xyz`、连接关闭时客户端生成的 `dipi serve connection closed`）。
- **事件**（serve → 客户端）：`{"type":"event","event":<SessionEvent>}`，订阅后广播；GUI 用 `dipi-client` 的 `set_event_callback`/事件通道接收，不自行解析。
- 传输：Unix socket（Linux serve 本地）/Windows named pipe（本地 serve）/WebSocket `ws://` 或 `wss://`（`--http`，客户端 `Authorization: Bearer <token>` header，`ws.rs:427`），单帧上限 32 MB。

### 13.2 主要 RPC 字段与返回（实现时以 `modes.rs` 为准）

| 命令 | 请求参数（关键字段） | 返回 `data` / 备注 |
|---|---|---|
| `init_client`（server） | `options`（CliArgs JSON）、`cwd` | `{"cwd":...}`；连接后先调用 |
| `create_session` / `new_session` / `attach_session` / `switch_session`（server） | `options`/`cwd`/`query`/`sessionPath` | `{state,messages,diagnostics}` 或 `{cancelled:false}` |
| `list_sessions` / `list_live_sessions` / `resolve_session` | `query`（resolve） | `{"sessions":[...]}` / `{"path":...}`；含 `sessionId/sessionName/sessionFile/cwd/isStreaming/messageCount` 等 |
| `prompt` | `message`（必填）、`images:[{data,mimeType}]`、`streamingBehavior:"steer"|"followUp"` | `{"disposition":...}`；流式 steer/followUp 由 TUI `prompt_delivery_for` 决定 |
| `steer` / `follow_up` | `message`、`images` | `{"disposition":"queued"}` |
| `abort` / `abort_retry` / `abort_bash` | 无 | 无 data |
| `clear_queue` / `cancel_queue_item` | `kind`("steer"/"queue"/"follow_up")、`text` | `{steering,followUp}` / `{removed,text}` |
| `get_state` / `get_messages` / `get_entries` | `since`（get_entries） | state；`{messages,liveState,isStreaming}`；entries |
| `answer_question` | `questionId`（或 `question_id`）、`answer`、`cancelled` | 无 data |
| `set_model` / `get_available_models` / `cycle_model` | `provider`、`modelId` | model / `{models:[...]}` / model 或 null |
| `set_thinking_level` / `cycle_thinking_level` / `get_available_thinking_levels` | `level` | `{level}` / null / `{levels:[...]}` |
| `set_steering_mode` / `set_follow_up_mode` / `set_auto_compaction` / `set_auto_retry` | `mode` / `enabled` | 无 data |
| `compact` | 可选 `customInstructions` | compact result |
| `get_session_stats` | 无 | stats（token/context 等） |
| `set_cwd` / `set_session_name` | `cwd`（或 `path`） / `name` | `{cwd}` / 无 data |
| `rename_session` / `delete_session` | `sessionPath`、`name`（rename） | `{path,name}` / `{path}` |
| `get_commands` / `get_skills` / `get_mcp` / `reload_resources` | 无 | `{commands:...}` / `{skills:[{name,description,filePath}]}` / `{servers:[{name,transport,toolCount,connected,error}]}` / 无 data |
| `search_files` / `list_files` / `read_file` | `path`（list/read） | 文件/目录列表（只读 serve 主机 workspace） |
| `fork` / `clone` / `get_fork_messages` / `get_last_assistant_text` | `entryId` | `{text,cancelled:false}` / messages / `{text}` |
| `export_html` | `outputPath` | `{path}` |
| `bash` / `abort_bash` | `command`、`excludeFromContext` | bash result / 无 data |
| `shutdown`（server） | 无 | 关闭 serve（GUI 不应主动调用，除非用户确认退出 serve） |

### 13.3 错误、断线与同步语义

- 错误展示：命令失败用 error toast（6s）+ footer/状态条保留最近错误，文案至少包含服务端 `error` 原文；成功但 data 为 null 不提示。参数校验错误（缺必填字段）在发送前本地拦截并提示中文说明。
- 连接失败/认证失败：启动时连接失败用模态/横幅显示原因（如 `Remote serve rejected the auth token`、`cannot connect to dipi serve at ...`），提供重试/修改配置入口；不静默重连循环。
- **当前 `RemoteSession` 无自动重连**：连接关闭时所有 pending 请求失败为 `dipi serve connection closed`（`backend.rs:135` 附近），事件流停止。GUI 首版需检测通道关闭并显示“已断线 + 重连”按钮；重连流程 = 重新 `connect_remote_*` + `init_client` + `attach_session`（或 `list_live_sessions` 后选择）+ `get_messages` 重建当前转写。若后续要自动重连，先评估是否改 `backend.rs`/协议，不纳入首版。
- 初始同步时序：连接 → `init_client` → `attach_session`（或 `create_session`）→ `get_state` / `get_messages`（拿 `messages + liveState + isStreaming`）→ 订阅事件；事件可能先于 `get_messages` 到达，GUI 需按 entry/message id 去重或先缓存再合并，避免重复/丢流式增量。
- 多客户端/live 同步：serve 的 broadcaster 向所有订阅该 session 的连接广播 `SessionEvent`（`server.rs:150` 附近）；另一客户端切换 session 或流式产生事件都通过事件流通知。未读标记/侧栏刷新策略在首版采用“收到非当前 session 事件或 `list_live_sessions` 变化即刷新侧栏并标未读”，具体与 TUI 对齐（§11.4）。
- 附件编码：`images` 为 `[{data: base64, mimeType}]`；文本附件由客户端拼成 `<file name="...">\n...\n</file>\n` 前缀放进 `message`（`tui.rs:3840`），GUI 复用同一逻辑。

## 14. 附录 D：Windows 集成细节

- 目标：Windows 10/11 x64。构建优先 `cargo build --release --target x86_64-pc-windows-gnu` 交叉编译（沿用本机 Linux 开发）；若 wgpu/winit 该 target 编译/运行有阻塞，回退在 Windows 上用 MSVC 原生构建并记录。
- 入口：`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` 隐藏控制台；debug 可保留控制台。
- Manifest/DPI：PerMonitorV2 DPI 感知（winit/eframe 默认有 manifest 时验证）；Windows 资源（图标 `.ico`、VERSIONINFO/产品名）用 `winresource`/`embed-resource`；文件版本对齐 `Cargo.toml`。
- 配置路径：`%USERPROFILE%\.dipi\tui.json`（读取 host/token/autoStartServe*，与 TUI 同一格式）、`%USERPROFILE%\.dipi\gui-state.json`（窗口/侧栏/主题/字号）；日志 `%USERPROFILE%\.dipi\gui.log`（简单滚动大小上限，如 2 MB×2 份）。
- GPU/后端：wgpu 优先 DX12；无可用适配器或远程桌面场景尝试 fallback（GL/软件/WARP 视 wgpu 能力）；捕获 device lost 并提示/重建；渲染失败不崩溃，回退到报错对话框。
- IME：winit 0.30 提供 `Window::set_ime_allowed`、`set_ime_cursor_area` 与 `WindowEvent::Ime`（`egui-winit-0.37.0/src/lib.rs:440,764,1268,1296` 已封装 Preedit/Commit）；A 自写状态机，H1 走 egui-winit。
- 剪贴板/拖放/文件框：`arboard`（文本+图片）、`rfd`（打开文件、保存/导出如需要）、winit/egui 拖放事件；接收中文路径用 UTF-8/WTF-8 注意（Rust `OsStr` 处理）。
- 进程行为：首版可多实例（各自独立窗口）；除非产品要求，不做系统托盘、开机自启、自动更新、单实例互斥；退出时确保后台任务/本地自动起的 serve 与服务子进程退出逻辑与 TUI 一致。
- 通知：首版应用内 toast；系统通知（Windows toast）不在首版。
- 远程 cwd 限制：Windows 客户端把当前目录当 cwd 发给 Linux serve 会无效（已知），GUI 启动时对远程会话默认用 serve 已有 cwd 或提示用户选择 `/new /home/...`；在 UI 明确显示 workspace cwd 属于 serve 主机。
- 崩溃/异常：rust panic hook 写 `gui.log`；启动参数 `--config`/`--host`/`--token`/`--session` 等按 TUI 需求补齐（以 `tui.rs`/`cli.rs` 支持的为准）。

## 15. 附录 E：许可与合规

- **Rust crate**：在 CI 跑 `cargo deny check licenses`（或 `cargo about`）并生成第三方许可清单；优先 MIT/Apache-2.0/BSD；不得引入 GPL/AGPL/未声明许可的 crate（egui/eframe/egui-wgpu/egui-winit/winit/wgpu/cosmic-text/glyphon 等预期为 MIT/Apache-2.0 系，具体版本在 Phase 0 核实并记录）。
- **字体（关键）**：**不得随包分发 Microsoft YaHei（微软雅黑）或 Segoe UI Emoji**——它们是微软专有字体。Windows 上运行时从 `%WINDIR%\Fonts\msyh.ttc`（或 `msyh.ttf`、`simsun.ttc`）读取，找不到时给清晰错误/回退（可用内置 Noto Sans SC 作为可选兜底）。
- 若内置 Noto Sans SC（SIL OFL-1.1）：可再分发，但需随包附 OFL 许可文本；**不要只打包小子集**（转写要显示任意 LLM 输出，子集会缺字），完整 CJK 字体约 10–17 MB，需在安装包/单 exe 体积上确认可接受。
- 图标/资源：自绘矢量或选用 MIT/Apache/OFL 资源，并在 `THIRD_PARTY_LICENSES` 记录；不复制第三方截图/字体图标。
- 发布物：exe + 许可文件（`LICENSE`、`THIRD_PARTY_LICENSES.md`，如内置 Noto 附 OFL）；版本号与 `dipi` 发布同步策略后续定。
- 代码签名：首版可不做，但需预期 SmartScreen “未知发布者”提示；若要做需采购证书并排入发布流程（待确认）。

## 16. 附录 F：安全边界

- **Token**：存在 `%USERPROFILE%\.dipi\tui.json`（支持 `$VAR`/`!command` 解析与 `--token`）；**禁止写入日志/错误弹窗/崩溃报告**；日志输出前脱敏 `Authorization`/`token`/`DIPI_SERVE_TOKEN`。Windows 上文件权限依赖用户 Profile ACL（无 Unix 0600 等价），至少在文档提示不要把 token 放在共享目录；本地 socket/pipe 的 token 文件在 Unix 上保持 0600（已有）。
- **传输**：`ws://` 明文（token 在 `Authorization: Bearer` header 中传输）；跨 LAN 使用时建议 `wss://`（客户端已支持 `wss` + rustls platform verifier，经反向代理终止 TLS）或走 Tailscale/SSH 隧道/内网；serve 默认只绑 `127.0.0.1`，对外绑定需用户显式 `--http`。GUI 应在设置 host 为非 loopback 且非 `wss` 时给出一次明文传输警告（不阻断）。
- **附件读取**：仅读取用户显式选择/拖入/`/attach` 的本地文件；图片限制 png/jpg/jpeg/gif/webp/bmp ≤10 MB、文本 ≤512 KB、二进制拒绝；发送前校验 base64 总量（约 ≤30 MB，避免碰撞 ws 32 MB 帧上限）；错误信息不泄露文件内容。
- **远端边界**：agent 工具（read/bash/grep 等）在 serve 主机执行，GUI 的本地文件只通过附件上传；UI 应提示“附件会上传到 serve 主机，工具可读的是 serve 主机文件系统”。
- **本地持久化**：`gui-state.json` 只存 UI 状态；`gui.log` 默认不记录会话正文/提示词/图片 base64；草稿含用户文本如需持久化则放 `~/.dipi/` 且不写日志。
- **不新增攻击面**：不在首版加入远程任意文件读取 RPC、自动更新下载执行、或绕过 token 的入口；任何协议扩展另行设计评审。

## 17. 附录 G：Phase 0 spike 验收门槛（决策门量化）

时间盒：约 1 周（5 个工作日；`dipi-client`/`presentation` 抽离 2–3 人日 + A/H1 各 1–2 人日 spike 可并行）。产出：抽离后的共享层 + 两个可运行 spike + 一张对照评分表 + 更新后的工期估算。

| 门槛 | 通过标准（硬性） | 不通过处理 |
|---|---|---|
| 共享层 | `dipi-client` + `presentation` 抽出；`cargo fmt --check`、`clippy --workspace --all-targets`、`cargo test --workspace` 全绿；TUI 手工冒烟通过；耗时 ≤3 人日 | 先修回归，不带病进入 GUI |
| 连通性 | 两 spike 均能连 nb `dipi serve --http`（带 token）：`init_client`→`attach_session`/`create_session`→`get_messages`→`prompt` 流式→`abort` 全通 | 修 spike；检查是否需扩 `dipi-client` API |
| 中文 IME | 微软拼音 + 搜狗/QQ 拼音各跑 8 项用例（组合态显示、候选窗跟随、上屏、退格取消、Esc 取消、组合中 Enter 不发送、失焦清理、长拼音串）无阻断性缺陷；A spike 必须至少跑通微软拼音与一个第三方 IME | A 不通过则改修或降级选 H1；H1 不通过则升级 egui 版本/换字体并复测，仍失败则回 §19 评估 iced/gpui |
| 中文排版/字体 | 系统字体加载成功；简体优先（不出现日文字形变体）；20 条中英混排折行样本无标点落行首；代码块中文回退正常；跨块复制中文精确；DPI 100/150/200% 无裁切 | 记录缺陷并给修复路径；影响选型时按缺陷严重度扣分 |
| 性能（spike 级） | 1,000 entry 合成会话滚动平均帧 ≤16.7ms（1080p，目标 Windows 机器）；首屏 <500ms；常驻内存 <300 MB | 瓶颈可定位且有修复计划可接受；否则扣分/换方案 |
| 构建/打包 | 两 spike 均产出 standalone Windows exe（优先 `x86_64-pc-windows-gnu` 交叉编译，失败则 MSVC 原生构建）；无缺 DLL/运行库；带图标/版本资源；日志可写 | 确定可行构建路径并写入文档；若某方案无法在合理流程内打包则视为硬伤 |
| 估算复核 | 两方案自底向上估算不超过本文 §2 上限 +25%（H1 ≤101 人日；A ≤213 人日）；超线需说明原因并重新选型 | 重新评估范围/方案 |

决策规则：任一方案在“中文 IME / 打包 / 性能”上有硬伤即淘汰；两者均通过时，按 §6 选型建议（默认 H1，除非 A 的完全掌控/自研 UI 层是明确需求）由用户拍板，并把结论写入本文与仓库 `DECISIONS.md`。Spike 代码允许作为后续骨架，但未选定前不合并到主分支。

## 18. 附录 H：依赖版本核实清单（Phase 0 必须完成）

本机 cargo 缓存现状：仅有 `egui-0.37.0`、`eframe-0.37.0`、`egui-wgpu-0.37.0`、`egui-winit-0.37.0`、`winit-0.30.13` 源码；**无 cosmic-text/glyphon/iced 源码**，因此其 API 与版本匹配必须在 Phase 0 通过镜像拉取核实（构建用 `cargo --config 'source.crates-io.replace-with="sjt"' --config 'source.sjt.registry="sparse+https://mirrors.sjtug.sjtu.edu.cn/crates.io-index/"'`；`--offline` 不可用）。

| 方案 | 依赖 | 待核实项 |
|---|---|---|
| H1 | `eframe`/`egui`/`egui-wgpu`/`egui-winit` 0.37.0（已有缓存） | 与 `winit 0.30.13`/`wgpu` 版本匹配；`egui_extras` 表格/布局；`egui_kittest` 可选；`egui-wgpu::CallbackTrait`（`egui-wgpu-0.37.0/src/renderer.rs:88`）API；Windows GNU target 编译 |
| H1 | `fontdb`、`arboard`、`rfd`、`image`、`tokio`、`serde_json`、`dipi-client` | `fontdb` 对 `.ttc` face index 支持；`arboard` image feature 与 Windows 剪贴板；`rfd` Windows 后端静态/动态库；许可扫描；版本锁定 |
| A | `winit 0.30.x`、`wgpu`、`cosmic-text`、`glyphon` | **glyphon 必须与 cosmic-text/wgpu 版本对齐**（最容易踩坑）；`cosmic-text` 的 `Buffer`/`Attrs`/`Cursor`/`Selection`/`hit`/`edit` API；`glyphon` 多 span/颜色/选区高亮/裁剪能力；`raw-window-handle` 兼容；`lyon` 是否需要；Windows GNU target 下 wgpu DX12 编译 |
| A | `fontdb`/`rustybuzz`/`swash`（cosmic-text 传递）、`arboard`、`rfd`、`image`、`tokio`、`serde_json`、`pulldown-cmark`（可选） | 传递依赖版本/许可；纹理图集上限与大字体；系统字体热加载；`set_ime_cursor_area` 实际行为（winit 0.30） |
| 共用 | 构建/发布 | `cargo tree -d` 检查重复 crate；`cargo deny check licenses`；lockfile 锁定精确版本；不使用 git 依赖（除非必要并记录）；Rust edition 2024/MSRV 兼容；Windows 资源/图标构建依赖（`windres` 可用性） |

核实结果（实际版本号、API 结论、已知 issue/规避）记录到本文末尾或 Phase 0 决策记录中，作为实现依据。

## 19. 其他备选方案（仅索引，不再展开）

| 方案 | 定位 | 优势 | 劣势/不选原因 |
|---|---|---|---|
| 纯 egui（不含 wgpu callback） | H1 的子集 | 最简单、最少代码；同上 IME/字体需验证 | 视觉/自定义 GPU 效果控制少；若有特殊效果需求需回补 H1 callback |
| iced | 纯 Rust retained/Elm + wgpu；文本层为 cosmic-text/glyphon 系（选型时验证版本） | 框架完整、架构清晰、文本引擎好；前期评估约 12–16 周 | 富文本转写/跨块选择仍需大量自研；大版本 API 变动；IME 封装需 spike |
| gpui / gpui-component（Zed） | GPU 自绘 retained | 文本/选择/IME/编辑器级能力最强 | pre-1.0、API 频繁变动、文档少、依赖 git 生态、Windows 后端较新 |
| Floem | 响应式 Rust GPU UI（Lapce 使用） | 思路好、有编辑器案例 | 社区小、文档少、长期演进不确定 |
| Slint | 声明式 DSL + Rust | 桌面成熟、工具链好 | 非纯 Rust（.slint DSL）；GPL/商业/royalty-free 许可需核对；富文本自研 |
| Dioxus Native / Blitz | Rust + RSX，HTML/CSS 渲染引擎 | 接近 Web 开发体验 | 早期；默认桌面仍走 WebView，不符纯 Rust |
| Xilem / Masonry | linebender 函数式视图树 | 架构先进 | 实验期（0.x），组件/文档不足 |
| Makepad | Rust DSL + GPU shader | 性能好、Demo 炫 | 生态小、学习曲线陡、富文本/IME/无障碍自研 |
| Ribir / Freya / Vizia / Azul | 声明式/响应式小项目 | 尝试性选择 | 维护/文档/成熟度不足，不建议押注 |
| 原生 Win32/DirectWrite（`windows` crate） | Win32 窗口 + Direct2D/DirectWrite | 文本/IME/无障碍最稳，纯 Rust 绑定 | 界面/富文本/选择/布局全手写，仅 Windows，成本 ≥ A；`native-windows-gui` 封装老旧 |
| gtk-rs/Relm4、fltk-rs、cxx-qt、wx 绑定 | 绑定 C/C++ 工具包 | 现成控件丰富 | 不符纯 Rust，Windows 打包/交叉编译麻烦 |
| Tauri / Electron / WebView2 | Web 前端 | 开发最快、UI 生态最成熟 | 非纯 Rust/带 WebView/JS，用户已排除；包体和内存大 |
| 浏览器 Web UI（serve 托管） | 浏览器访问 | 无需安装、跨平台；约 4–7 周 | 仓库已移除 Web UI、只保留 serve HTTP/WS；需重新确认范围与安全 |
| C++ 全量重写 | 整体换语言 | 评估过 | 收益不匹配成本，已搁置，见 `cpp-rewrite-assessment.md` |

（以上仅作后续 AI/团队备查，具体细节如需要再单独展开。）

## 20. 建议下一步

1. 已确认：仅 Windows、先抽 `dipi-client`+`presentation`、保留 TUI 键位并加 GUI 菜单/按钮/右键菜单、首版跨块选择复制。待讨论：无障碍范围、GUI 菜单/右键具体条目、视觉规范草案（§12）、Ctrl+C 选区冲突细则（§8.2）。
2. 执行 §7 的 Phase 0（约 1 周，量化门槛见 §17）：抽共享层 + A/H1 双 spike + 同一中文 IME/字体/性能/打包矩阵；核实 §18 的依赖版本。
3. Phase 0 决策门后由用户选定 A 或 H1（或按 §19 回退其他方案），再按 §4.3 / §5.3 的阶段推进；按 §11 parity 清单逐项验收，每阶段做回归。
