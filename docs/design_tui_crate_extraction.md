# dipi TUI crate 化与模块拆解实施规格（一步到位 + 兼容层）

> 状态：已执行完成（2027-01-01；后续仓库结构重构已移除临时 `dipi-cli` 兼容 re-export，见 `docs/design_repo_structure_refactor.md`）  
> 基线提交：`185c0d005a3996dd27dbaf0b84ab02b4f6588dc9df4e7101e33972a81b23bbb3`  
> 目标：把 `crates/dipi-cli/src/tui.rs` 拆成独立的 `dipi-tui` crate 并按职责拆成清晰模块；保留 `dipi_cli::tui` 与 `dipi_cli::debug_log` 的兼容路径；**不改变任何 TUI 行为、协议、键位、布局、文案、序列化格式或测试断言**。

---

## 1. 目标与非目标

### 1.1 必须达成的目标

1. 新增 workspace 成员 `crates/dipi-tui`（package name `dipi-tui`）。
2. 把 TUI 的生产代码和现有 TUI 单元测试完整迁移到 `dipi-tui`，不再留在 `dipi-cli`。
3. TUI 依赖方向必须单向：
   - `dipi-cli`（二进制入口、serve、doctor、web_auth）依赖 `dipi-tui`
   - `dipi-tui` 依赖 `dipi-client` / `dipi-core` / `dipi-ai` 等底层库
   - `dipi-tui` **绝不能依赖 `dipi-cli`**
4. 保留旧 Rust 路径兼容：
   - `dipi_cli::tui::run_tui`
   - `dipi_cli::tui::TuiReconnect`（字段与 trait 不变）
   - `dipi_cli::debug_log::*`
5. 把 `debug_log` 提升为共享模块放到 `dipi-client`，避免 `dipi-tui -> dipi-cli` 的循环依赖。
6. 把原来 23k 行的 `tui.rs` 按职责拆成多个可维护模块；最终 crate 内外部公共 API 只保留 `run_tui` 和 `TuiReconnect`。
7. 更新所有受影响的依赖和文档，并通过完整的 Linux/macOS/Windows 验证矩阵。
8. 最终交付一个干净、可推送的提交序列；不留下“以后再拆”的 TODO。

### 1.2 明确不在本次范围的内容

- 不改 TUI 的任何行为、布局、颜色、文案、快捷键、鼠标语义、协议命令名。
- 不改 `dipi-client::presentation` / `dipi-client::view_model` / `dipi-client::terminal_caps` 的边界；这些仍属于 `dipi-client`，不得复制进 `dipi-tui`。
- 不新增第三方依赖版本，不引入新功能，不重写渲染算法，不做无关格式化。
- 不修改 `scripts/pty_smoke.py` 的行为；它属于完整二进制集成测试，继续留在 `dipi-cli`。
- 不修改真实 `~/.dipi` 配置/会话，不调用真实模型 API。

---

## 2. 基线事实（必须在开始前核对）

当前基线：

- `crates/dipi-cli/src/tui.rs`：23,331 行
  - 生产代码约 13,950 行
  - 测试约 9,380 行，两个末尾测试模块：`mod tests`、`mod stale_session_rpc_tests`
- `crates/dipi-cli/src/debug_log.rs`：218 行，包含 2 个单元测试
- workspace 成员（`Cargo.toml`）当前不含 `crates/dipi-tui`
- `dipi-cli` 的 TUI 外部耦合点：
  - `crate::backend` → 实际是 `dipi_client::backend` 的 re-export
  - `crate::modes` → `dipi_client::modes` 的 re-export
  - `crate::cli` → `dipi_client::cli` 的 re-export
  - `crate::debug_log` → 目前在 `dipi-cli`，需要提升到 `dipi-client`
- TUI 对外唯一 public API：
  - `pub async fn run_tui(...) -> i32`
  - `pub struct TuiReconnect`（`Clone`，字段：`args: CliArgs`, `cwd: PathBuf`, `host: Option<String>`, `socket: PathBuf`, `token: Option<String>`, `agent_dir: PathBuf`, `auto_start_serve: bool`）
- 基线测试数量（当前环境实测，执行前仍应重新采集一次）：
  - `cargo test -p dipi-cli --lib -- --list`：152 个测试，其中 `tui::` 下 136 个
  - `cargo test -p dipi-cli --test integration -- --list`：68 个集成测试
- golden fixtures：`crates/dipi-cli/tests/golden/` 下 4 个文件
  - `markdown_table_cjk.txt`
  - `folds_collapsed.txt`
  - `folds_expanded.txt`
  - `status_footer_cjk.txt`
- `pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect` 在 `crates/dipi-cli/tests/integration.rs` 中，通过 `CARGO_MANIFEST_DIR + ../../scripts/pty_smoke.py` 调用脚本；该路径在迁移后必须继续成立。
- 现有 `render_golden_snapshots_markdown_folds_and_status_lines` 用 `env!("CARGO_MANIFEST_DIR").join("tests/golden")` 定位 fixtures；如果测试和 fixtures 一起搬到 `dipi-tui`，该相对路径保持不变。

### 2.1 执行前检查命令

```bash
git status --short
# 必须为空；若不空先停止并确认用户工作，不要覆盖。

cargo test -p dipi-cli --lib -- --list > /tmp/dipi-tui-baseline-lib.txt
cargo test -p dipi-cli --test integration -- --list > /tmp/dipi-tui-baseline-integration.txt
rg -c '^tui::' /tmp/dipi-tui-baseline-lib.txt
# 基线期望：136（或当前实际值；记录实际值作为后续对账基准）

rg -c ': test$' /tmp/dipi-tui-baseline-integration.txt
# 基线期望：68（或当前实际值）

# 保存原文件用于对比是否只做了移动/可见性/导入调整
git show HEAD:crates/dipi-cli/src/tui.rs > /tmp/dipi-tui-original.rs
git show HEAD:crates/dipi-cli/src/debug_log.rs > /tmp/dipi-debug-log-original.rs
```

---

## 3. 目标架构

### 3.1 依赖方向

```text
dipi-cli (binary/server/doctor/web_auth)
   ├── dipi-tui ──> dipi-client ──> dipi-core / dipi-ai / dipi-mcp
   │                  └──> debug_log (shared)
   ├── dipi-hub
   ├── dipi-mcp
   └── dipi-core
```

约束：

- `dipi-tui` 不允许出现在 `dipi-client/core/ai/hub/mcp` 的依赖中。
- `dipi-tui` 不依赖 `dipi-hub`、`dipi-mcp`、`dipi-tools`、`dipi-skills`、`dipi-session-api`。
- `dipi-cli` 只作为薄入口/传输适配器，不重新复制 TUI 实现。

### 3.2 目标文件树

```text
crates/dipi-tui/
  Cargo.toml
  src/
    lib.rs                    # 仅模块声明 + 公开 API 导出
    theme.rs                  # ANSI/布局/通知/动画等常量
    terminal.rs               # raw mode/TerminalGuard/终端尺寸/底层字节读取
    input.rs                  # Key 枚举、ESC/CSI/SS3 解析、输入线程
    events.rs                 # TuiMsg 与事件相关辅助
    state.rs                  # TuiState 持久化、布局偏好、读写路径
    model.rs                  # 纯 UI 模型类型（列表、弹窗、待发送项等）
    editor.rs                 # Editor 状态、编辑操作、换行/光标/选择几何、编辑器渲染
    sessions.rs               # SessionChoice、sidebar 数据辅助、unread 同步、右侧面板数据
    notifications.rs          # 通知类型、级别分类、过期/合并、覆盖层渲染
    selection.rs              # TextSelection、ANSI 清理/提取/覆盖/高亮、选择边界
    clipboard.rs              # OSC 52 与外部剪贴板命令
    markdown.rs               # RenderedLine/RenderedSource、行内解析、表格、换行、搜索匹配
    transcript/
      mod.rs                  # Entry/Phase/ProcessStats/ContextUsage/构建 transcript
      render.rs               # 阶段/工具/思考/折叠/用户 prompt 渲染
      activity.rs             # ActivityKind/ActivityScanner/活动状态判定
    app/
      mod.rs                  # TuiApp 结构体与字段、构造、布局/命中等核心方法
      events.rs               # SessionEvent/ViewFrame/snapshot/patch/history/compaction 应用
      sessions.rs             # session 列表/切换/草稿/unread、右侧面板操作、删除确认流程
      rpc.rs                  # RPC 请求/后台任务、slash 命令、附件与 prompt 发送
      input.rs                # key/click 处理、editor 选择/搜索/复制、modal 键盘处理
      notifications.rs        # 通知 push/prune/sync/action 方法
    render/
      mod.rs                  # TuiApp::render 主流程与帧差输出
      ansi.rs                 # ANSI 宽度/填充/截断/行工具
      layout.rs               # layout metrics/divider/scrollbar/autocomplete 几何
      footer.rs               # input footer、activity scanner、pending prompt strips
      sidebar.rs              # sidebar 与右侧面板渲染
      modal.rs                # question/delete 确认弹窗行构建
    runtime.rs                # TuiReconnect、run_tui、reconnect/open/create/delete 流程
    tests.rs                  # 原 `mod tests`（或拆分后的测试模块入口）
    stale_session_rpc_tests.rs# 原 `mod stale_session_rpc_tests`
  tests/
    golden/                   # 原 4 个 golden fixture（git mv，内容不变）
```

允许根据编译依赖把纯渲染小函数放在相邻模块，但必须满足：

- 每个原 `tui.rs` 顶层项只出现一次，不复制。
- 不允许 `include!` 宏拼接旧文件。
- 不允许把 `tui.rs` 整体塞进一个 `mod legacy;` 作为最终状态。
- 生产代码文件应明显小于 23k 行；`app`、`render`、`transcript`、`markdown` 等按上表职责拆分。
- 测试可暂时保留为 `tests.rs` + `stale_session_rpc_tests.rs`；若继续拆分测试文件，必须保留全部测试函数和断言，不能删除/跳过/改名导致覆盖减少。

---

## 4. 精确 Cargo 变更

### 4.1 workspace `Cargo.toml`

在 `members` 加入 `"crates/dipi-tui"`，放在 `dipi-client` 之后、`dipi-cli` 之前较清晰：

```toml
members = [
    "crates/dipi-ai",
    "crates/dipi-core",
    "crates/dipi-mcp",
    "crates/dipi-skills",
    "crates/dipi-tools",
    "crates/dipi-session-api",
    "crates/dipi-hub",
    "crates/dipi-client",
    "crates/dipi-tui",
    "crates/dipi-cli",
]
```

### 4.2 `crates/dipi-tui/Cargo.toml`

```toml
[package]
name = "dipi-tui"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
dipi-ai = { path = "../dipi-ai" }
dipi-client = { path = "../dipi-client" }
dipi-core = { path = "../dipi-core" }
serde.workspace = true
serde_json.workspace = true
tokio.workspace = true
base64.workspace = true

[target.'cfg(unix)'.dependencies]
libc.workspace = true

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = [
    "Win32_Foundation",
    "Win32_System_Console",
    "Win32_System_Threading",
] }

[dev-dependencies]
tempfile = "3"
```

说明：
- 现有 TUI 代码在 Windows 只使用 `Win32_Foundation`、`Win32_System_Console`、`Win32_System_Threading` 中的符号；若实际编译需要 `Win32_Storage_FileSystem`，按编译器错误补上，但不要保留无依据的 feature。
- `libc` 只在 Unix TUI 终端层使用，必须放在 `cfg(unix)` 依赖下；这样 Windows 构建不会拉入或编译 Unix 终端代码。
- 不新增未在 workspace 里已有的外部 crate。

### 4.3 `crates/dipi-client/Cargo.toml`

新增 `chrono.workspace = true`（`debug_log.rs` 的 `chrono::Utc` 需要它；workspace 已有 chrono 版本，不引入新版本）。

### 4.4 `crates/dipi-cli/Cargo.toml`

新增：

```toml
dipi-tui = { path = "../dipi-tui" }
```

迁移完成后删除已确认不再使用的直接依赖：
- 应从 `dipi-cli` 移走的：`base64`、`chrono`、`libc`、`serde`、`tempfile`（dev）
- `windows-sys` 也在确认 `crates/dipi-cli/src` 及 `tests` 中不再引用后从 `dipi-cli` 移除（由 `dipi-tui` 持有）
- 保留 `dipi-ai`、`dipi-client`、`dipi-core`、`dipi-hub`、`dipi-mcp`、`dipi-tui`、`serde_json`、`tokio`、`futures-util`、`uuid`（以 `cargo check`/`rg` 实际使用为准，不要机械删除仍被 `main/server/doctor/web_auth` 使用的依赖）

---

## 5. 兼容层要求（必须静态可验证）

### 5.1 `dipi-cli/src/lib.rs`

当前：

```rust
pub use dipi_client::{backend, cli, local_ipc, modes, tui_config, ws};
```

改为保留所有旧路径：

```rust
pub use dipi_client::{backend, cli, debug_log, local_ipc, modes, tui_config, ws};

pub mod tui {
    pub use dipi_tui::*;
}
```

要求：

- `dipi_cli::backend::...`、`dipi_cli::cli::...`、`dipi_cli::modes::...` 等旧 re-export 保持原样。
- `dipi_cli::tui::run_tui` 与 `dipi_cli::tui::TuiReconnect` 继续存在，并且就是 `dipi_tui` 的同一类型/函数，不是 wrapper 或重写。
- `dipi_cli::debug_log::{DebugLogSink, init_global, log_event}` 继续存在。
- `dipi-cli/src/main.rs` 可以继续使用 `use dipi_cli::tui;`（或改成 `use dipi_tui`），但无论选哪种，都要有一条兼容编译测试证明旧路径可用。

### 5.2 必须新增的兼容测试

在 `dipi-cli/src/lib.rs`（或 `dipi-cli` 现有测试模块）加一个最小 compile-time/路径测试，例如：

```rust
#[cfg(test)]
mod compatibility_tests {
    #[test]
    fn legacy_tui_and_debug_log_paths_still_resolve() {
        let _ = crate::tui::run_tui;
        let _ = std::mem::size_of::<crate::tui::TuiReconnect>();
        let _ = crate::debug_log::log_event;
        let _ = crate::debug_log::init_global;
    }
}
```

不要用 `#[allow(unused)]` 隐藏问题；该测试本身就是验证 re-export 存在。

### 5.3 公共 API 逐字保持

`dipi-tui/src/runtime.rs`（由 `lib.rs` 重导出）：

- `pub async fn run_tui(backend: SessionBackend, plan: PromptPlan, attached: bool, startup_cwd: PathBuf, agent_dir: PathBuf, reconnect: Option<TuiReconnect>) -> i32`
- `pub struct TuiReconnect` 必须有相同的字段、类型和 `#[derive(Clone)]`；字段类型改用 `dipi_client::cli::CliArgs`（因为 `CliArgs` 原本就在 `dipi-client` 中）。

不能在 `dipi-tui` 的 `lib.rs` 暴露其他内部类型为 `pub`。内部跨模块可见性一律 `pub(crate)`；仅在本模块使用的保持私有。

---

## 6. `debug_log` 迁移

1. `git mv crates/dipi-cli/src/debug_log.rs crates/dipi-client/src/debug_log.rs`。
2. 在 `crates/dipi-client/src/lib.rs` 增加 `pub mod debug_log;`。
3. 把 `dipi-client/Cargo.toml` 加 `chrono.workspace = true`。
4. `dipi-client/src/debug_log.rs` 内不需要逻辑改动；已有 2 个测试随文件迁移到 `dipi-client`。
5. `dipi-cli/src/lib.rs` 加 `debug_log` re-export（见 5.1），因此：
   - `crate::debug_log::log_event` 在 `dipi-cli/src/server.rs`、`doctor.rs` 等继续工作
   - `dipi_cli::debug_log::*` 对外路径继续工作
6. `dipi-tui` 中的原 `crate::debug_log::...` 改为 `dipi_client::debug_log::...`。
7. 不修改 `GLOBAL_SINK` 单例语义、日志字段、脱敏逻辑、文件格式和测试断言。

---

## 7. 原 `tui.rs` 模块归属清单

> 行号仅基于基线 `185c0d0` 作定位参考；拆分后不要按旧行号剪切，必须按 Rust 项名移动。  
> 原则：每个顶层项只归属一个模块；模块之间通过 `crate::...` 引用；跨模块可见性用 `pub(crate)`；不得修改函数体逻辑。

### 7.1 基础/终端/输入

- `theme.rs`
  - 顶部全部 ANSI 样式常量（`RESET`、`BOLD`、`DIM`、`CYAN`、`GREEN`、`YELLOW`、`RED`、`LIGHT_RED`、`LIGHT_ORANGE`、`MAGENTA`、`ITALIC`、`UNDERLINE`、`STRIKE`、`GRAY`、`SUMMARY_STYLE`、`COMPACTION_STATUS_STYLE`、`COMPACTION_SUMMARY_STYLE`、`EDITOR_FILE_REF_STYLE`、`REVERSE`、`SIDEBAR_*`、`SELECT_STYLE`、`ATTACHMENT_PREVIEW_STYLE`、`SEARCH_*`、`COPIED_NOTICE`、`NOTIFICATION_*`、`SCROLLBAR_*`、`INPUT_FOOTER_*`、`PROMPT_STYLE`、`BOLD_CYAN` 等）
  - 动画/布局常量：`ACTIVITY_*`、`FOOTER_HINTS`、`AUTOCOMPLETE_MAX_ROWS`、`SIDEBAR_*`、`MAIN_CONTENT_MIN_WIDTH`、`RIGHT_SPACE_DEFAULT_WIDTH`、`DIVIDER_HIT_HALF_WIDTH`、`EDITOR_*`、`SCROLLBAR_WIDTH`、`INPUT_FOOTER_*`、`MAX_PENDING_PROMPTS`、`PENDING_PROMPT_*`、`CONTENT_COLUMN`、`NESTED_*`、`OUTPUT_*` 等
  - `content_marker`、`indented_marker`、`bottom_button_position` 等纯样式/布局小函数可按依赖放入此模块或 `render/layout.rs`（不得改变行为）
- `terminal.rs`
  - `TerminalGuard`（Unix + Windows 两套 `cfg` 实现及其 `Drop`）
  - `terminal_setup_sequence`、`terminal_teardown_sequence`
  - `terminal_size`（Unix/Windows）
  - `read_byte_timeout`、`read_byte_blocking`、`win_wait_input`、`win_read_wchar`、`win_read_byte`、`esc_timeout_ms`、`read_utf8_char`
  - 保持所有 `#[cfg(unix)]` / `#[cfg(windows)]` 边界和终端转义序列字节完全不变
- `input.rs`
  - `Key` 枚举
  - `spawn_input_thread`
  - `parse_escape`、`parse_ss3_sequence`、`parse_csi_sequence`、`parse_modified_arrow`、`csi_modifier_has_ctrl`、`is_shift_enter_csi`、`is_ctrl_enter_csi`
- `events.rs`
  - `TuiMsg` 枚举
  - 与事件会话匹配相关的小辅助（如 `session_event_matches` 可按实现放 `app/events.rs`，但保持单一归属）

### 7.2 状态/数据模型

- `state.rs`
  - `TuiLayoutPrefs`、`TuiSessionState`、`TuiState`、`tui_state_version`、`Default for TuiState`
  - `tui_state_path_in`、`load_tui_state_from`、`save_tui_state_to`、`load_tui_state_in`、`save_tui_state_in`
  - 所有 `#[serde(...)]` 属性、`rename_all = "camelCase"`、`version = 1` 字段格式必须原样保留
- `model.rs`
  - `ResizeHandle`、`HoverDivider`、`ScrollbarGeometry`、`ScrollbarDrag`
  - `QueueKind`、`PendingPrompt`、`PendingPromptBlock`、`PendingCancelHit`、`PromptDelivery`、`prompt_delivery_for`、`prompt_request_payload`、`QuestionAction`
  - `QuestionModal`、`DeleteConfirmModal`、`SidebarAction`、`ActiveSkillInfo`、`ActiveMcpInfo`、`RightPanelGroup`
  - 其他不承载终端/渲染/网络逻辑的纯 UI 数据结构按归属放这里或所属领域模块；禁止复制类型
- `sessions.rs`
  - `SessionChoice`、`session_display_title`、`sidebar_session_hit_rows`、`unattached_center_lines`、`session_choice_key`、`session_matches_filter`、`observe_session_unread`、`next_active_session_after_delete`、`sidebar_maps_from_state`、`sync_tui_state_with_sessions`、`toggle_visible_fold_overrides`（若其主要操作 TuiState/Draft 可放这里；以单一归属为准）
  - sidebar/right-panel 数据辅助（`RightPanelRow`/`build_right_panel_rows` 等若与渲染耦合可放 `render/sidebar.rs`，但不要在两处重复）
- `notifications.rs`
  - `NotificationKey`、`NotificationLevel`、`Notification`
  - `notification_level_for_info`、`classify_status_notification`、`upsert_notification_item`、`prune_notification_items`、`with_notification_bg`
  - `NotificationOverlayRow`、`build_notification_overlay_rows`、`ansi_prefix_to_width`、`draw_notification_overlay`
  - 级别颜色/TTL 映射和文本分类规则不得改动

### 7.3 编辑器/选择/剪贴板/文本渲染

- `editor.rs`
  - `EditorSnapshot`、`Editor` 及其全部 `impl Editor` 方法
  - `SessionInputDraft`、`restore_editor_state`
  - `EditorVisualLine`、`EditorRowGeometry`、`editor_content_width`
  - `file_reference_char_ranges`、`render_editor_line_ansi`
  - `editor_selection_char_range`、`editor_cursor_at_screen_pos`、`wrap_editor_lines`、`editor_visual_text`
  - `editor_cursor_visual`、`editor_visible_rows`、`editor_visible_slice`
  - 编辑器自身的换行、宽度、光标、Undo/Redo、历史导航、IME/CJK 处理逻辑完全保持不变
- `selection.rs`
  - `ScreenPos`、`TextSelection`、`impl TextSelection`
  - `strip_ansi_sequences`、`extract_selected_text`、`extract_selected_text_with_prefixes`、`extract_selected_text_with_metadata`
  - `update_active_sgr`、`overlay_ansi_columns`、`highlight_ansi_range`
  - `selection_pane_bounds_with`、`selection_pane_bounds`、`clamp_screen_pos`、`clip_display`
- `clipboard.rs`
  - `osc52_clipboard_sequence`、`copy_via_external_command`
- `markdown.rs`
  - `LineSource`、`RenderedSource`、`RenderedLine` 及其 `impl RenderedLine`
  - `LinkSpan`、`SearchMatch`、`compute_search_matches`
  - `sanitize_rendered_segment`、`push_ansi_chunk`、`push_rendered_span`
  - `MarkdownSpan`、`push_markdown_span`、`flush_raw_markdown_span`、`strip_inline_controls`、`parse_inline_markdown*`、`push_link_span`
  - `starts_with_chars`、`find_marker`、`wrap_spans`、`markdown_cell_plain`、`pad_table_cell`、`render_markdown_table`、`render_markdown_lines*`
  - 所有链接、OSC 8、表格、CJK 宽度和终端控制符清理行为保持不变

### 7.4 转录显示

建议目录 `transcript/`：

- `transcript/mod.rs`
  - `Entry`（所有变体和字段完全一致）、`ContextUsage` 及 impl、`ProcessStats` 及 impl
  - `PhaseItem`、`Phase` 及 impl、`BuiltTranscript`、`FoldBlockInfo`、`StickyKind`、`ChildFoldInfo`、`StickyHeader`
  - `layout_viewport`、`ensure_blank`
  - `compaction_failure_text`、`compaction_status_line`
  - `build_transcript`、`build_transcript_with_tool_overrides`、`build_transcript_with_all_overrides`、`result_content_text`
- `transcript/render.rs`
  - `render_phase_texts`、`tool_status_icon_color`、`has_unfinished_tool_call`、`push_child_fold_summary`
  - `render_tool_output_lines`、`render_thinking_lines`、`render_synthetic_tool_call`
  - `render_phase_details`、`flush_phase`、`render_user_prompt`、`push_wrapped_prefixed`、`render_entry`
  - 折叠统计顺序、空白行规则、缩进列、颜色、历史 ToolResult 图标、thinking dot 对齐、prompt 折叠规则不得改动
- `transcript/activity.rs`
  - `ActivityKind` 及 impl、`ActivityScannerState`、`activity_scanner_state`、`activity_scanner_color_index`、`activity_scanner_inactive_style`、`activity_scanner_cell`
  - `tool_activity_kind`、`phase_activity_status`
  - 8 字符扫描器、40ms 帧、轨迹颜色、反色逻辑必须保持字节级一致

### 7.5 `TuiApp` 方法拆分

`app/mod.rs` 定义 `pub(crate) struct TuiApp` 和全部字段（字段改为 `pub(crate)`，仅供同 crate 的 impl/测试使用），并持有：

- `new`、`has_session`、`any_sidebar_streaming`、`layout_widths`、`jump_to_bottom`
- `input_footer_content`、`input_footer_rows_now`、`pending_prompt_rows_now`、`editor_rows_now`、`transcript_view_height_now`
- `divider_hit_at`、`update_hover`、`scrollbar_hit_at`、`set_scroll_top_from_scrollbar`、`update_scrollbar_drag`、`start_scrollbar_drag`、`scroll_transcript`、`apply_resize_drag`
- `request`、`hit_bottom_button`、`right_panel_hit_at`、`toggle_right_panel_group`、`scroll_right_panel`
- `is_compacting`（若未放入 events 也可保留在这里，但只允许一份定义）

`app/events.rs`：

- `accepts_session_event`、`handle_connection_closed`
- `apply_model_value`、`apply_view_model_meta`、`apply_state_value`、`apply_context_stats`
- `compaction_statuses_match`、`set_compaction_status`、`apply_compaction_status`
- `load_history`、`handle_message_history`、`handle_event`
- `entry_from_view_kind`、`apply_question_meta`、`apply_view_meta`、`apply_view_effect`
- `remove_entry_and_reindex`、`reconcile_optimistic_user`、`push_view_entry`、`sync_view_item`
- `apply_view_snapshot`、`apply_view_patch`、`handle_view_frame`、`handle_tui_message`、`update_tool_result`

`app/sessions.rs`：

- `current_session_key`、`is_current_session`
- `save_current_session_draft`、`restore_current_session_draft`
- `observe_sidebar_unread`、`sidebar_filtered`、`apply_sidebar_sessions`、`apply_live_sessions_data`、`apply_commands_data`、`apply_workspace_data`、`next_attention_session_path`
- `start_new_session`、`start_switch_session`
- `open_delete_current_confirmation`、`open_delete_confirmation_for`、`cancel_delete_confirmation`、`confirm_delete_confirmation`
- 如 `handle_delete_confirm_key` 的实际实现绑定 modal 键盘输入，可放 `app/input.rs`；严禁复制两份

`app/rpc.rs`：

- `new_bg_tag`、`spawn_bg`、`spawn_bg_for_tag`、`spawn_session_bg`
- `attach_file_async`、`handle_rpc_result`、`handle_slash_command`
- `attach_file`、`apply_attachment_result`、`attachment_count`、`attachment_kind_label_image`、`attachment_kind_label_text`、`attachment_detail_list`、`attachment_preview_block`、`remove_attachment_by_index`
- `prompt_payload_estimated_bytes`、`validate_prompt_payload_size`、`spawn_prompt`、`submit_editor`
- `queue_question_answer`
- 保持 `bg_session` / `bg_context` 的 stale response 过滤逻辑、后台 tag 规则和所有 RPC 命令名不变

`app/input.rs`：

- `clear_autocomplete`、`set_autocomplete`、`update_autocomplete`、`accept_autocomplete`
- `delete_selected_editor_text`、`selection_bounds_for_point`、`place_editor_cursor_from_click`
- `handle_key`、`handle_delete_confirm_key`、`handle_question_key`、`toggle_visible_folds`、`cancel_pending_prompt`、`handle_click`
- `ensure_transcript_cache`、`update_search_matches`
- `begin_keyboard_transcript_selection`、`handle_keyboard_selection_key`
- `deliver_clipboard`、`copy_text_with_notice`、`selection_as_text`、`selection_as_raw_text`、`raw_source_lines`
- `editor_keyboard_selection_screen_ranges`
- `assistant_messages_latest_first`、`user_prompts_latest_first`、`code_blocks_latest_first`、`tool_outputs_latest_first`
- `clear_search`、`show_search_status`、`set_search`、`search_ranges_for_line`
- 键位、鼠标命中优先级、选择边界、复制规则不得改动

`app/notifications.rs`：

- `info`、`notify_keyed`、`notify_action`
- `push_notification`、`prune_expired_notifications`、`next_notification_expiry`、`sync_notifications`

`render/mod.rs`：

- `impl TuiApp { fn render(&mut self, out: &mut String) }` 及渲染所需主流程辅助（不得改写绘制顺序/条件）
- `render/ansi.rs`：`styled_line`、`pad_ansi_to_width`、`frame_row_updates`、`pad_display`、`fixed_style`、`truncate_left_with_ellipsis`、`clip_display` 等通用 ANSI 工具
- `render/layout.rs`：`model_display_label`、`transcript_content_width`、`scrollbar_geometry`、`scrollbar_top_for_pointer`、`scrollbar_track_cells`、`LayoutMetrics`、`layout_metrics`、`input_rows_from_drag_y`、`layout_widths_with/widths`、`sidebar_width_for`、`divider_line_ansi`、`autocomplete_overlay_geometry` 等几何辅助
- `render/footer.rs`：`footer_text`、`activity_status_text`、`activity_status_text_width`、`activity_status_style`、`activity_status_visible_width`、`max_active_activity_status_width`、`activity_status_ansi`、`input_footer_*`、`with_input_footer_bg`、`wrap_input_footer_inner`、`render_input_footer_rows`、`merge_pending_prompts`、`build_pending_prompt_block`、`pending_prompt_block_height`、`transcript_height_for`、`scroll_offset_for_pinned_top`
- `render/sidebar.rs`：`streaming_spinner`、`render_sidebar_heading`、`RightPanelRow`/`build_right_panel_rows`/`render_right_panel_lines`、`sidebar_session_style/text/spinner`、`styled_sidebar_session_text`
- `render/modal.rs`：`build_question_modal_rows`、`DeleteModalHit`、`DeleteModalRow`、`build_delete_confirm_modal_rows`

说明：`render()` 方法可引用 `pub(crate)` 的 `TuiApp` 字段/方法；不要为了拆分而复制渲染函数到 `render` 和领域模块两份。

### 7.6 `runtime.rs`

迁移并保持签名/行为：

- `pub struct TuiReconnect`
- `session_id_from_open_response`
- `open_and_subscribe_after_reconnect`
- `reconnect_backend`
- `open_and_subscribe`
- `create_and_subscribe`
- `run_delete_current_session_flow`
- `spawn_backend_rpc`
- `pub async fn run_tui`
- 原有自动启动本地 serve、remote host、重连、事件循环、渲染节流/动画 tick 逻辑完全不变

### 7.7 测试与 golden fixtures

1. 把原 `tui.rs` 末尾 `mod tests` 的内容迁到 `src/tests.rs`（或拆分后的测试模块）；保持所有测试函数体断言不变，只调整 `use` 和内部路径。
2. 把 `mod stale_session_rpc_tests` 迁到 `src/stale_session_rpc_tests.rs`；保持测试函数体断言不变。
3. `git mv crates/dipi-cli/tests/golden crates/dipi-tui/tests/golden`；4 个文件内容必须完全不变。
4. 原 `golden_fixture_path` 使用 `env!("CARGO_MANIFEST_DIR").join("tests/golden")`，迁移后自然指向 `crates/dipi-tui/tests/golden`；不要改成硬编码绝对路径。
5. 原测试中的 `use super::*;` 需调整为新模块路径；推荐测试文件显式 `use crate::...`，若使用 `pub(crate) use` 做测试导入，不得产生 clippy warning。
6. `dipi-cli/tests/integration.rs` 的 68 个测试继续留在 `dipi-cli`，包括 PTY smoke；不要搬走或改变脚本相对路径。
7. 不得删除、忽略（`#[ignore]`）或改写任何现有测试断言；仅允许为搬迁调整可见性/导入/路径。

---

## 8. 实施检查点（内部必须逐步验证，最终一次交付完整结果）

> 用户要求“一步到位”，意思是最终不能只做一半或留下后续拆解任务；为了可靠性，执行时仍必须按下列内部检查点逐步编译/测试，每个检查点通过后再进入下一个。最终所有检查点全部完成并统一文档/验证后才能提交。

### Checkpoint 0：基线与保护

- 执行第 2.1 节命令，记录测试数量和原始文件到 `/tmp`。
- 确认干净工作区。
- 如果需要使用临时目录测试，只使用 `/tmp/opencode` 等临时路径，不碰真实 `~/.dipi`。

### Checkpoint 1：抽出 `dipi-tui` crate（先保证零行为变化）

1. 创建 `crates/dipi-tui/Cargo.toml`，加入 workspace `members`。
2. `git mv crates/dipi-cli/src/tui.rs crates/dipi-tui/src/lib.rs`（或先放 `src/lib.rs` 再拆分）。
3. `git mv crates/dipi-cli/src/debug_log.rs crates/dipi-client/src/debug_log.rs`，更新 `dipi-client/src/lib.rs`、Cargo.toml、`dipi-cli/src/lib.rs` 兼容 re-export。
4. 修改 `crates/dipi-cli/Cargo.toml` 依赖；更新 `dipi-cli/src/lib.rs` 的 `tui` 兼容模块；`main.rs` 可继续走旧路径。
5. 在 `crates/dipi-tui/src/` 全局替换：
   - `crate::backend` → `dipi_client::backend`
   - `crate::modes` → `dipi_client::modes`
   - `crate::cli` → `dipi_client::cli`
   - `crate::debug_log` → `dipi_client::debug_log`
   - 原 `crate::` 指向 `tui.rs` 内部模块的路径在拆模块阶段再统一变为 `crate::<module>`。
6. 移动 golden fixtures 到 `crates/dipi-tui/tests/golden`。
7. 先编译验证：
   ```bash
   cargo check --workspace --all-targets
   ```
8. 此阶段运行 `cargo test -p dipi-tui` 应保留全部 136 个 TUI 测试；失败时先修导入/可见性，不改变断言。

### Checkpoint 2：按第 7 节拆生产模块

推荐移动顺序（每完成一组先 `cargo check -p dipi-tui`）：

1. `theme.rs`（常量、无逻辑依赖）
2. `terminal.rs` + `input.rs`
3. `state.rs` + `model.rs` + `events.rs`
4. `sessions.rs` + `notifications.rs`
5. `editor.rs` + `selection.rs` + `clipboard.rs`
6. `markdown.rs`
7. `transcript/{mod,render,activity}.rs`
8. `app/{mod,events,sessions,rpc,input,notifications}.rs`
9. `render/{mod,ansi,layout,footer,sidebar,modal}.rs`
10. `runtime.rs`

移动规则：

- 每次移动保持函数/类型定义文本尽可能原样，只改可见性 `pub(crate)` 和路径 `crate::...`。
- 删除迁移过程中发现的无用 import，但不得用 `#[allow(unused_imports)]`/`#[allow(dead_code)]` 掩盖问题。
- `TuiApp` 字段跨模块访问统一 `pub(crate)`；方法跨模块调用统一 `pub(crate) fn`；同一模块内保持私有。
- 任何编译器报错优先修路径/visibility，不改逻辑；出现“找不到符号”说明漏移或路径错误，不能复制一份。

### Checkpoint 3：测试模块与兼容行为验证

1. 迁移 `tests` 与 `stale_session_rpc_tests` 到指定测试模块，保持断言不变。
2. 加第 5.2 节兼容测试。
3. 运行：
   ```bash
   cargo test -p dipi-tui
   cargo test -p dipi-cli --lib
   ```
4. 核对：
   - `dipi-tui` 单元测试数量 = 基线 `tui::` 数量（136）
   - `dipi-client` 测试包含原 2 个 `debug_log` 测试
   - `dipi-cli --lib` 不包含 `tui::` 测试，但包含兼容测试
   - 所有 TUI 测试名称（去掉原模块前缀差异）无丢失
   - golden 测试通过且 fixtures 无内容 diff

### Checkpoint 4：完整验证、跨平台、发布产物与文档

执行第 9 节完整验证矩阵；通过后更新第 10 节列出的所有文档；最后再执行 `git diff --check` 和完整测试确认。

---

## 9. 验证矩阵（全部必须执行并记录结果）

### 9.1 静态/格式/Clippy

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
# 必须零 warning、零 error；不得新增 #[allow(...)] 掩盖

scripts/check_legacy_brand.sh
```

### 9.2 单元测试/集成/PTY/golden/性能

```bash
cargo test -p dipi-tui
cargo test -p dipi-client
cargo test -p dipi-cli --lib
cargo test -p dipi-cli --test integration
cargo test --workspace
```

测试数量对账（写入执行报告）：

```bash
cargo test -p dipi-tui --lib -- --list | rg -c ': test$'
# 期望等于基线 tui:: 测试数量（基线：136）

# 核对 golden fixtures 是 rename 而非内容修改
git diff --find-renames --summary HEAD -- crates/dipi-cli/tests/golden crates/dipi-tui/tests/golden
# 期望：4 个 R100 rename，无内容改动

cargo test -p dipi-tui render_golden_snapshots_markdown_folds_and_status_lines -- --nocapture
cargo test -p dipi-tui performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory -- --nocapture
# 期望：PERF 输出正常且断言通过

cargo test -p dipi-cli --test integration pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect -- --nocapture
# Unix 环境必须通过；若当前平台不适用，至少确认 Windows check 编译 cfg
```

检查 old paths 静态可用：

```bash
rg -n 'pub mod tui|pub use dipi_tui|debug_log' crates/dipi-cli/src/lib.rs
rg -n 'dipi_cli::tui::|dipi_cli::debug_log::|crate::tui::|crate::debug_log::' crates/dipi-cli/src crates/dipi-cli/tests
# 确保旧路径引用无断链，server/doctor/main 的 crate::debug_log 仍能编译
```

### 9.3 跨平台

```bash
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

Linux 静态发布构建：

```bash
cargo build --release --target x86_64-unknown-linux-musl
```

macOS 共用 Unix 代码路径；`terminal.rs` 中 `#[cfg(unix)]` 分支不得遗漏，Windows 由 GNU check/build 验证；两条分支都不能出现 `libc` 在非 Unix 目标上被引用的编译错误。

### 9.4 真实二进制冒烟（临时目录）

用临时 `HOME`/`--agent-dir`/`--socket`（不得碰真实 `~/.dipi`），至少验证：

1. 构建出的 `dipi --version` 可执行。
2. mock OpenAI-compatible SSE 服务器下：
   - `dipi --agent-dir <tmp> --no-session -p "hello"` 成功并输出 mock 文本。
   - `dipi --agent-dir <tmp> --no-session --mode json "FAIL ..."` 返回非零且包含 provider 错误；成功 prompt 返回 0。
3. `dipi serve --socket <tmp.sock> --agent-dir <tmp>` 启动后：
   - `dipi serve status --socket <tmp.sock>` 返回 0 且显示 running。
   - `dipi serve stop --socket <tmp.sock>` 返回 0 且进程退出。
4. 不重启系统中已有的运行中 `dipi` 进程（遵守 AGENTS.md 只读安全规则）。

### 9.5 部署

```bash
cp target/x86_64-unknown-linux-musl/release/dipi ~/.me/bin/.dipi.new
chmod 755 ~/.me/bin/.dipi.new
mv -f ~/.me/bin/.dipi.new ~/.me/bin/dipi
~/.me/bin/dipi --version
```

只部署 release musl 二进制，不能部署 debug。

---

## 10. 文档同步（强制）

实现完成后同步更新以下文件，不能留下旧架构描述或重复段落：

- `README.md`
  - crate 架构、`dipi-tui` 职责、`dipi-cli` 薄适配层、兼容 re-export 路径说明
  - 如涉及目录结构/开发说明，加入新 crate
- `AGENTS.md`
  - 增加 `dipi-tui` 边界规则：只依赖 `dipi-client/core/ai`，不依赖 `dipi-cli`；`dipi-cli::tui`/`dipi_cli::debug_log` 兼容层保留；终端 TUI 行为/测试必须先过 `dipi-tui` 单测和 PTY smoke；`dipi-client` 保持无终端/GUI依赖
- `DECISIONS.md`
  - 记录为什么拆出 `dipi-tui`、为什么 `debug_log` 放 `dipi-client`、为什么保留兼容 re-export、为何不复制实现
- `PROGRESS.md`
  - 记录 crate 拆分、模块拆分、兼容层、debug_log 迁移、测试数量与完整验证结果、发布部署状态
- `SUMMARY.md`
  - 累积摘要增加本次架构拆分
- `TODO.md`
  - 更新或勾掉本次拆解事项；不得留下“以后再拆”的未完成项
- 如有 `PARITY.md` 且架构架构/平台描述受影响，同步更新；否则不要制造无关改动

文档必须写实际执行过的命令结果，不能写未验证的“应该通过”。

---

## 11. 最终验收 checklist

全部都必须为 `[x]` 才能提交/推送：

- [x] workspace 包含 `crates/dipi-tui`，`Cargo.lock` 仅出现依赖边变化，无新外部 crate 版本。
- [x] `crates/dipi-cli/src/tui.rs` 与 `crates/dipi-cli/src/debug_log.rs` 已删除（用 `git mv` 保留 rename 历史）。
- [x] `crates/dipi-tui/src/lib.rs` 公共导出仅包含 `run_tui`、`TuiReconnect`（及 `TuiReconnect` 的 public 字段）；内部类型不对外暴露。
- [x] `dipi-tui` 的 `Cargo.toml` 不依赖 `dipi-cli`/`dipi-hub`/`dipi-mcp`/`dipi-tools`/`dipi-skills`/`dipi-session-api`。
- [x] `dipi_cli::tui::run_tui`、`dipi_cli::tui::TuiReconnect`、`dipi_cli::debug_log::*` 兼容路径编译通过并有测试。
- [x] `TuiReconnect` 字段/derive/类型身份与原来一致；`run_tui` 签名一致。
- [x] `dipi-tui` 生产代码按第 7 节拆成 `terminal`、`input`、`editor`、`state/model`、`sessions`、`notifications`、`selection`、`markdown`、`transcript`、`app`、`render`、`runtime` 等职责模块，不存在把原 23k 行整体塞入单个文件。
- [x] 原 136 个 TUI 测试全部迁移且通过；2 个 debug_log 测试迁移到 `dipi-client` 且通过；新增兼容测试通过；`dipi-cli/tests/integration.rs` 68 个测试通过。
- [x] 4 个 golden fixture `R100` 迁移，golden 输出无变化。
- [x] PTY smoke、性能测试、`cargo test --workspace` 全部通过。
- [x] `cargo fmt --all -- --check` 通过。
- [x] `cargo clippy --workspace --all-targets` 零 warning。
- [x] `scripts/check_legacy_brand.sh` 通过。
- [x] Windows GNU check + release build 通过；musl release build 通过。
- [x] 临时目录真实二进制冒烟通过；未触碰真实 `~/.dipi`；未重启运行中 `dipi` 进程。
- [x] `~/.me/bin/dipi` 已更新为 musl release 且 `--version` 正常。
- [x] `README.md`、`AGENTS.md`、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md`、`TODO.md` 同步完成。
- [x] `git status --short` 干净；无 `#[allow(dead_code)]`、`#[allow(unused_imports)]` 掩盖迁移错误；无 `TODO/FIXME` 遗留。
- [x] 最终汇报明确列出修改的仓库相对路径、行为不变原则、测试命令结果、部署状态；未经用户确认不要 push，除非用户明确要求提交/推送。

---

## 12. 常见失败模式与防错

1. **循环依赖**：绝不能让 `dipi-tui` 依赖 `dipi-cli`；`debug_log` 必须上移。
2. **Windows 编译失败**：`libc` 必须放 `cfg(unix)`，`windows-sys` 放 `cfg(windows)`；不要删掉 `#[cfg]`。
3. **测试被静默丢弃**：移动 `tui.rs` 时最容易只搬生产代码、忘搬末尾 9k 行测试。必须先用 `rg '^#\[cfg\(test\)\]'` 和对账脚本确认 136 个 `tui::` 测试全部出现。
4. **golden 路径错位**：fixtures 必须与测试一起移动到 `crates/dipi-tui/tests/golden`；不能只移动测试不改 fixture，也不能用 `UPDATE_GOLDEN=1` 掩盖差异。
5. **私有可见性错误**：拆分 `impl TuiApp` 后很多方法/字段需从私有改为 `pub(crate)`；只改可见性，不改字段布局/逻辑/顺序语义。
6. **路径替换遗漏**：`crate::backend`/`crate::modes`/`crate::cli`/`crate::debug_log` 在生产和测试里都可能出现；用 `rg` 全量检查，不只改文件顶部 `use`。
7. **用 `include!` 或复制函数快速过关**：禁止；这会把 23k 文件问题藏起来，无法算作拆解完成。
8. **删依赖误伤**：删除 `dipi-cli` 的依赖前先 `rg` 生产+测试；`Cargo.lock` 变化只应是已有依赖边移动，不新增第三方 crate 版本。
9. **兼容层写错方向**：`pub mod tui { pub use dipi_tui::*; }` 和 `pub use dipi_client::debug_log;` 必须放在 `dipi-cli/src/lib.rs`；不要用 wrapper 重新声明 `run_tui`。
10. **重启运行中服务**：遵守仓库安全规则，不要动现有 `dipi` 进程；部署用临时文件 + `mv -f` 原子替换即可。
11. **文档漂移**：拆分后 AGENTS/README 仍写“TUI 在 dipi-cli 内”或旧测试位置即视为失败；PR 验收前做 `rg 'tui.rs|dipi-cli/src/tui|23,331' README.md AGENTS.md DECISIONS.md PROGRESS.md SUMMARY.md TODO.md` 检查并修正。
12. **Cloning/moving 时改行为**：注意 `TuiState` 的 serde 字段名、notification key TTL、键位、折叠层数缩进、ANSI 颜色、鼠标点击区块坐标、TUI 文本必须全英文；拆分不是重构行为的借口。

---

## 13. 交付报告模板

完成时按以下格式汇报：

```text
## 变更
- 新增 crates/dipi-tui（模块：...）
- 删除 crates/dipi-cli/src/tui.rs（迁入 dipi-tui，...）
- 移动 crates/dipi-cli/src/debug_log.rs -> crates/dipi-client/src/debug_log.rs
- 更新 crates/dipi-cli/src/lib.rs 兼容 re-export
- 更新 Cargo.toml/Cargo.lock 与相关 crate 依赖
- 迁移 golden fixtures 与 TUI 单测
- 更新 docs/README/AGENTS/DECISIONS/PROGRESS/SUMMARY/TODO

## 行为不变原则
- 公共 API 签名/字段不变，旧路径继续可用
- 仅拆分模块、移动代码、调整可见性和导入；无逻辑/文案/布局/协议变化
- 依赖方向：dipi-cli -> dipi-tui -> dipi-client/core/ai；无循环依赖

## 验证结果
- fmt: ...
- clippy: ... zero warnings
- dipi-tui tests: 136 passed
- dipi-client tests: ... passed (含 2 个 debug_log 测试)
- dipi-cli lib tests: ... passed (含兼容测试)
- integration tests: 68 passed（含 PTY smoke）
- cargo test --workspace: ...
- golden: 4 个 R100，无内容差异
- Windows GNU check/build: ...
- musl release: ...
- 临时 serve/CLI smoke: ...
- deploy: ~/.me/bin/dipi 0.1.0（未重启运行中服务）

## 提交状态
- git status: clean / not pushed（除非用户明确要求）
```
