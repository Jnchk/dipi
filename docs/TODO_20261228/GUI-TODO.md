# GUI-TODO

> 用途：GUI 项目的可执行待办清单。设计依据、工期、协议细节见 `tui-gui-rust-design.md`（特别是 §3、§7、§8、§11、§17、§18）。
> 基线：`dipi-cell-diff`（本地 HEAD `14442e5`，与本地 `origin/master` 一致；`git fetch` 曾因网络超时未更新远端信息）。
> 平台：**首版仅 Windows 10/11 x64**；代码保持可移植即可，不为 Linux/macOS 交付排期。
>
> 标记：`[ ]` 待办；`[x]` 完成；`P0` 必须先做，`P1` 首版必需，`P2` 可延后/可选。本文档只列待办，不替代设计文档。

> **2026-12-28 范围调整**：当前先**不做 GUI**（GUI 相关 Phase 0 双 spike、`dipi-gui`、打包等全部暂缓），只先执行其中可复用的非 GUI 工作：抽 `dipi-client` + `presentation`、修 `/attach` 参数解析等；`cell-diff` 暂缓不做。其余按 `GENERAL-TODO.md` / `USER-FEEDBACK-TODO.md` 的非 GUI 项推进。

---

## 0. 已确认与待确认（开始前快照）

### 已确认

- [ ] 纯 Rust 路线（排除 WebView/JS/C#/Electron/Tauri）。
- [ ] 首版只做 Windows。
- [ ] 先抽 `dipi-client` + `presentation`，TUI 改为依赖共享层。
- [ ] 保留 TUI 键位；GUI 另加菜单栏/按钮/右键菜单（具体条目后续讨论）。
- [ ] 首版必须支持跨块选择复制。
- [ ] 默认推荐 H1（egui + 局部 wgpu callback）；方案未定前先做 Phase 0 双 spike。

### 待确认（需要用户拍板）

- [ ] `P0` **最终方案**：A（wgpu 自研 + cosmic-text）还是 H1（egui）；是否跑 Phase 0 双 spike 后再定。
- [ ] `P0` **无障碍/读屏范围**：首版不做 / 基础控件级 / 转写区可读；确认后更新设计文档工期。
- [ ] `P1` GUI 菜单/按钮/右键菜单的具体条目。
- [ ] `P1` 视觉规范草案（`tui-gui-rust-design.md` §12）是否需要调整。
- [ ] `P1` Ctrl+C 冲突细则：有选区时优先复制选区，无选区时沿用 TUI 语义（流式 abort / 清输入 / 退出）。
- [ ] `P2` 单实例 vs 多实例、系统通知 vs 仅应用内 toast、是否处理代码签名/SmartScreen。

---

## 1. 立即执行（进入 Phase 0 前）

- [ ] `P0` 处理 `dipi-cell-diff` 的未提交 cell-diff 改动，避免与 GUI 工作混杂：
  - `crates/dipi-cli/src/cell_diff.rs`（新增，未暂存）
  - `crates/dipi-cli/src/lib.rs`（修改，未暂存）
  - `crates/dipi-cli/src/tui.rs`（修改，未暂存）
- [ ] `P0` 对上述改动运行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline`、`cargo test --workspace --offline`、release 构建与 TUI 手工冒烟；完成后提交或隔离。
- [ ] `P0` 准备干净的 GUI 工作分支/基线；补一次 `git fetch origin` 确认远端最新（网络恢复后）。
- [ ] `P0` 冻结范围：Windows only、保留 TUI 键位、不做 H2 双栈、无障碍待定前不投入工时。
- [ ] `P1` 按仓库规则维护文档（`README.md`/`PROGRESS.md`/`SUMMARY.md`/`DECISIONS.md`/`AGENTS.md`）。

---

## 2. Phase 0（约 1 周，决策门）

### 2.1 抽共享层（约 2–3 人日）

- [x] `P0` 新建 `dipi-client` crate（或等价共享 crate）并加入 workspace members。
- [x] `P0` 迁入客户端传输/配置模块：`backend.rs`、`ws.rs`、`local_ipc.rs`、`tui_config.rs`（含 `RemoteSession`、帧分发、连接、token 解析）。
- [x] `P0` 抽出 `presentation` 纯模块：`command_list`、`markdown`、`tool_summary`、`session_text`、`attachments`；不依赖 egui/wgpu/winit。
- [x] `P0` `dipi-cli`/TUI 改为依赖共享层，保持行为不变，现有测试全绿（89 个 TUI 测试 + workspace 全量测试）。
- [x] `P0` 修复共享层里的 `/attach` 参数解析 bug（去掉引号、只把目标路径当参数，处理剩余消息文本），补单元测试。
- [x] `P1` 为共享层补测试：response 匹配/错误传播、连接关闭错误 `dipi serve connection closed`、事件回调转发、token/host 配置解析。
- [x] `P0` 更新设计文档/`DECISIONS.md` 记录共享层 API 与迁移结果。

### 2.2 依赖与工具链核实（设计 §18）

- [ ] `P0` 使用镜像配置拉取依赖并锁定精确版本：
  `cargo --config 'source.crates-io.replace-with="sjt"' --config 'source.sjt.registry="sparse+https://mirrors.sjtug.sjtu.edu.cn/crates.io-index/"'`
  记录 H1（egui/eframe/egui-wgpu/egui-winit 0.37.0、winit 0.30.13、wgpu、egui_extras、fontdb、arboard、rfd、image）与 A（winit/wgpu/cosmic-text/glyphon/fontdb/lyon 等）的可用版本。
- [ ] `P0` 核实关键兼容性：`glyphon` ↔ `cosmic-text` ↔ `wgpu` 版本匹配；`egui 0.37` ↔ `winit 0.30.13` ↔ `wgpu` 匹配；`raw-window-handle`。
- [ ] `P0` 检查 `cargo tree -d`、`cargo deny check licenses`（或等价工具），确认许可合规；不使用不必要的 git 依赖。
- [ ] `P0` 验证 `x86_64-pc-windows-gnu` 交叉编译路径；不可行则记录改用 Windows MSVC 原生构建的方案。
- [ ] `P1` 把实际版本与 API 结论写回设计文档附录 H。

### 2.3 H1 spike（eframe，约 1–2 人日）

- [ ] `P0` 最小 eframe 窗口，能连接 nb 的 `dipi serve --http`（带 token），完成 `init_client` → `attach_session`/`create_session` → `get_messages`。
- [ ] `P0` `fontdb` 加载 `%WINDIR%\Fonts\msyh.ttc`（验证 TTC face index）并注入 `FontDefinitions`；准备 `Noto Sans SC`/`Segoe UI` 回退方案。
- [ ] `P0` `TextEdit` 中文输入测试：Preedit 显示、Commit 上屏、组合态 Enter 不误发送、Esc/退格取消、候选窗跟随。
- [ ] `P0` 渲染一段包含中文、代码块和 markdown 的会话内容；验证 `LayoutJob`/自定义 widget 路线。
- [ ] `P0` 跨块选择/复制原型：选择模型 + 高亮 + Ctrl+C 精确复制中文。
- [ ] `P2` 接一个最小 `egui_wgpu::CallbackTrait` 绘制示例，验证 H1 点缀可行。
- [ ] `P0` 产出能独立运行的 Windows exe（图标/版本资源/日志可写）。

### 2.4 A spike（winit + wgpu + cosmic-text，约 1–2 人日）

- [ ] `P0` 最小 winit 0.30 + wgpu 窗口（优先 DX12），连接同一 serve，完成初始化与会话读取。
- [ ] `P0` 接入 cosmic-text/glyphon：加载系统中文字体 + 回退链，渲染中文/英文/代码多 span 文本。
- [ ] `P0` 写最小 IME 状态机：接 `WindowEvent::Ime`（Preedit/Commit）、`set_ime_allowed`、`set_ime_cursor_area`，跑通微软拼音基本输入。
- [ ] `P0` 自研输入框与选择模型原型：光标、选区、跨块复制中文。
- [ ] `P1` 简单测 1,000 entry 合成转写滚动帧时间，定位瓶颈。
- [ ] `P0` 产出能独立运行的 Windows exe（图标/版本资源/日志可写）。

### 2.5 共用验收矩阵（两个 spike 跑同一套）

- [ ] `P0` 真实 serve 连通性：`init_client`、`attach_session`、`create_session`、`get_messages`、`prompt` 流式、`abort`、`steer`、`follow_up`。
- [ ] `P0` 中文 IME 矩阵：微软拼音 + 搜狗/QQ 拼音各跑 8 项（组合态显示、候选窗跟随、上屏、退格取消、Esc 取消、组合中 Enter 不发送、失焦清理、长拼音串），无阻断性缺陷。
- [ ] `P0` 字体/排版矩阵：简体优先不出现日文字形变体；中英混排折行与标点避头尾；代码块中文回退；跨块复制精确；DPI 100/150/200% 无裁切。
- [ ] `P0` 性能门槛：1,000 entry 滚动平均帧 ≤16.7ms（1080p 目标 Windows 机器）；首屏 <500ms；常驻内存 <300MB。
- [ ] `P0` 打包门槛：独立 exe、无缺 DLL/运行库、图标/版本资源、日志可写。
- [ ] `P0` 工期复核：两方案自底向上估算不超过设计文档 §2 上限 +25%（H1 ≤101 人日；A ≤213 人日）。
- [ ] `P0` 决策门：中文 IME / 打包 / 性能有硬伤即淘汰；通过则按默认 H1 或用户拍板选定，并更新设计文档与 `DECISIONS.md`。

---

## 3. Phase 1–5（选定方案后）

> 共同里程碑；具体模块拆解与人日见设计文档 §4.3（A）/ §5.3（H1）。

### Phase 1：只读转写

- [ ] `P0` 搭建应用窗口骨架：侧栏、转写区、输入区、footer；字体注入/主题/DPI。
- [ ] `P0` 连接与初始同步：`init_client` → `attach_session`/`create_session` → `get_state`/`get_messages` → 订阅事件；事件先到时的缓存/去重。
- [ ] `P0` 事件桥到 GUI 状态机（`GuiApp` 镜像 `TuiApp` 非终端状态）。
- [ ] `P0` entry 渲染：用户消息、助手 markdown 子集、thinking 折叠、工具调用/结果折叠、Info、图片结果 `[image]`；工具结果展开上限 200 行 + `… N more lines`。
- [ ] `P0` 长会话虚拟滚动、块高度缓存、自动贴底/用户上滚停跟、回到底部按钮。
- [ ] `P1` 流式增量更新（只重排末块）、自动滚动、完成/中止状态收敛。
- [ ] `P1` 1k/5k entry 性能回归与首屏 <300ms（最终目标按设计 §10；spike 门槛按 §17）。

### Phase 2：输入与命令

- [ ] `P0` 多行编辑器 + 中文 IME 完整接入（预编辑、候选窗位置、提交/取消、组合态不触发发送）。
- [ ] `P0` 键位语义：Enter（空闲 Normal/流式 Steer）、Ctrl+Enter（流式 Queue，兼容 Alt+Enter 别名）、Ctrl+J 换行、Esc（补全→弹窗→abort）、Ctrl+C 语义按待确认细则实现。
- [ ] `P0` 21 个斜杠命令全部接入并可 `/` 补全（见设计 §11.1）。
- [ ] `P0` `@` 文件补全走 `search_files`，Tab 接受补全、Up/Down 选择、目录继续展开。
- [ ] `P0` 发送/`abort`、`steer`/`follow_up`、待发队列上限 5、单条取消、超限文案 `Cannot queue: pending limit reached (max 5)`。
- [ ] `P1` 输入历史、按会话草稿、多行编辑撤销/重做、光标移动（按字符/视觉行）。
- [ ] `P1` footer：模型、thinking、上下文用量、cwd、连接状态、流式状态、错误提示。
- [ ] `P1` 命令错误在本地拦截（必填字段/参数类型）并显示中文说明。

### Phase 3：会话与交互

- [ ] `P0` 侧栏：会话列表、当前高亮、未读点、流式 spinner、新建/切换/续接/重命名/删除确认。
- [ ] `P0` `list_sessions` / `list_live_sessions` / `resolve_session` / `rename_session` / `delete_session` 对齐。
- [ ] `P0` live 多客户端同步：收到其他客户端事件时刷新会话状态；与 TUI 未读策略对齐。
- [ ] `P0` 模型/thinking：`/model`、`/models`、Ctrl+P、Shift+Tab、`cycle_model`/`cycle_thinking_level`/`set_thinking_level`。
- [ ] `P0` question modal、删除确认 modal；`answer_question` 参数对齐。
- [ ] `P1` 通知：copied 3s / info 4s / error 6s；错误可复制原文。
- [ ] `P1` 断线检测 + 横幅提示 + 手动重连（重连 = 重连客户端 + `init_client` + `attach_session` + `get_messages` 重建）；不静默死循环重连。
- [ ] `P1` 状态持久化：窗口尺寸/位置、侧栏宽度、主题/字号写入 `~/.dipi/gui-state.json`；远程会话 cwd 显示为 serve 主机路径。
- [ ] `P2` 会话导出/克隆等非核心命令入口按设计 §11 补齐（`fork`/`clone`/`export_html`/`get_fork_messages` 等）。

### Phase 4：附件与高级交互

- [ ] `P0` 附件入口：`/attach <path>`（使用修复后的解析）、`/detach [n]`、附件 chip 与移除、回形针文件对话框（`rfd`）、文件拖放。
- [ ] `P0` 附件校验：图片 png/jpg/jpeg/gif/webp/bmp ≤10 MB；文本 ≤512 KB；二进制拒绝；错误提示明确。
- [ ] `P0` 图片编码 `[{data: base64, mimeType}]`；文本附件拼入 `<file name="...">` 块；发送前校验 base64 总量 ≤约 30 MB（避开 ws 32 MB 帧上限）。
- [ ] `P1` 剪贴板图片粘贴（`arboard`），以及剪贴板文本粘贴。
- [ ] `P0` 跨块选择复制：鼠标拖选跨 entry、双击选词、Ctrl+C 纯文本精确复制（含中文）。
- [ ] `P0` 保留完整 TUI 键位表（设计 §11.2）；GUI 新增菜单/按钮/右键菜单（具体条目待确认）。
- [ ] `P1` 视觉规范落地：深色色板、字号行高、间距、圆角、toast/modal 规格（设计 §12）。
- [ ] `P2` H1 局部 `egui_wgpu` callback（按需，控制在 +5–7 人日）；A 的渲染细节优化。

### Phase 5：parity、性能、打包与发布

- [ ] `P0` 按设计 §11 的 parity 清单逐项勾选验收（21 命令、键位、entry 类型、状态交互、附件、通知、模态框）。
- [ ] `P0` 回归测试：共享层单测、view model 单测、选择/布局纯函数单测、真实 serve 集成冒烟。
- [ ] `P0` 性能调优与压测：5,000 entry 首屏 <300ms、流式追加单帧 <8ms、滚动流畅、内存合理。
- [ ] `P0` Windows 打包：独立 exe、图标/版本资源、PerMonitorV2 DPI、隐藏控制台（`windows_subsystem`）、`~/.dipi/gui.log`、无缺 DLL。
- [ ] `P1` wgpu 后端健壮性：DX12 优先、软件回退/`device lost` 处理；多显示器 DPI 切换重算字体与布局。
- [ ] `P1` 安全：日志脱敏（token/`Authorization`/附件 base64 不落日志）；非 loopback 明文 `ws://` 提示；不自增远程文件读取 RPC。
- [ ] `P0` 许可合规：生成 `THIRD_PARTY_LICENSES.md`；不随包分发微软雅黑/Segoe；如内置 Noto Sans SC 附 OFL。
- [ ] `P0` 发布前在干净 Windows 机器上冒烟（启动、连接、输入中文、复制、断线重连、退出清理）。
- [ ] `P0` 更新 `README.md`/`PROGRESS.md`/`SUMMARY.md`/`DECISIONS.md`/`AGENTS.md`（按仓库规则），记录验证结果。

---

## 4. 范围外 / 不要做（首版）

- [ ] 不做 WebView/Tauri/Electron/C#；不修改内核/agent 逻辑（除非另立设计评审）。
- [ ] 不在 Phase 0 决策前开始大规模 GUI 实现；不把 H1 扩成 H2 双文本栈。
- [ ] 不新增协议字段或 RPC（除非先补设计评审与测试）。
- [ ] 不做代码语法高亮、主题商店、多窗口/多标签页、自动更新、系统托盘、开机自启（首版不承诺）。
- [ ] 不承诺无障碍/读屏直到范围确认；不做 Linux/macOS 字体/打包适配排期。
- [ ] 不把 cell-diff 未提交改动与 GUI 改动混在同一批提交里。

---

## 5. v1 完成定义（Definition of Done）

- [ ] Windows 独立 GUI exe 可运行并连上远端 `dipi serve`（token 认证正常，断线可提示/重连）。
- [ ] 设计文档 §11 parity 清单全部勾选；TUI 键位保留，GUI 菜单/按钮/右键菜单可用。
- [ ] 中文 IME（微软拼音 + 至少一个第三方拼音）与中文字体/排版矩阵通过；跨块选择复制精确。
- [ ] 性能达标：5,000 entry 首屏 <300ms、流式追加 <8ms/帧、滚动无明显卡顿。
- [ ] 打包/日志/图标/DPI/许可合规完成；发布前干净 Windows 冒烟通过。
- [ ] 相关文档（README/PROGRESS/SUMMARY/DECISIONS/AGENTS 及本文件）同步更新，待办勾选并记录遗留问题。
