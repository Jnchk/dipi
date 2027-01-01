# dipi TUI crate 化与模块结构

> 状态：已完成（2027-01-01）  
> 适用范围：`crates/dipi-tui` 的 crate 边界、模块拆分、公共 API、测试与验证  
> 关联文档：仓库整体结构见 [`design_repo_structure_refactor.md`](design_repo_structure_refactor.md)

## 1. 目标与结果

把原先位于 `dipi-cli` 内的 TUI 实现独立为 workspace crate `dipi-tui`，并把原先 2.3 万行的单文件拆分为职责清晰的模块。最终结果：

- `dipi-tui` 成为独立 workspace crate，不再由 `dipi-cli` 承载 TUI 实现。
- 生产代码只依赖下层 crate，不依赖 `dipi-cli`/`dipi-hub`/`dipi-mcp`/`dipi-tools`/`dipi-skills`/`dipi-session-api`。
- `dipi-tui` 对外只暴露 `run_tui` 和 `TuiReconnect`；内部模块/类型/方法全部 `pub(crate)` 或私有。
- TUI 的用户可见行为、布局、颜色、英文文案、键位、鼠标语义、协议命令名、JSON 格式和测试断言保持不变。
- TUI 单元测试、golden snapshots、性能基准与真实二进制集成/PTY 测试继续覆盖该 crate。
- `debug_log` 作为共享基础设施放在 `dipi-client`，供 `dipi-tui`、`dipi-serve`、`dipi-cli` 等直接使用。
- 不使用旧路径兼容 re-export：`dipi-cli` 不重导出 `dipi-tui`/`dipi-client`/`debug_log`；调用方直接依赖并使用所属 crate 的公开路径。

## 2. Crate 边界与依赖方向

```text
dipi-cli (binary: main + doctor)
  ├── dipi-serve ──> dipi-hub ──> dipi-core ──> dipi-session ──> dipi-ai
  ├── dipi-tui ────> dipi-client / dipi-core / dipi-ai
  ├── dipi-client ─> dipi-session / dipi-core / dipi-ai
  └── dipi-hub / dipi-mcp / dipi-ai
```

约束：

- `dipi-tui` 不得出现在 `dipi-client`/`dipi-core`/`dipi-ai`/`dipi-hub`/`dipi-serve`/`dipi-cli` 的反向依赖中。
- `dipi-cli` 只保留二进制入口 `main` 与 `doctor`；serve daemon 在 `dipi-serve`，TUI 在 `dipi-tui`。
- `debug_log` 归 `dipi-client`；其他 crate 通过 `dipi_client::debug_log::*` 使用。
- `dipi-tui` 的 Windows 平台依赖（`windows-sys`）和 Unix 平台依赖（`libc`）保持 target-gated。

## 3. 最终模块布局

```text
crates/dipi-tui/
  Cargo.toml
  src/
    lib.rs
    runtime.rs
    theme.rs
    terminal.rs
    input.rs
    events.rs
    state.rs
    model.rs
    sessions.rs
    notifications.rs
    editor.rs
    selection.rs
    clipboard.rs
    markdown.rs
    stale_session_rpc_tests.rs
    transcript/
      mod.rs
      activity.rs
      render/
        mod.rs
        phase.rs
        tool.rs
        thinking.rs
        prompt.rs
        entry.rs
    app/
      mod.rs
      sessions.rs
      notifications.rs
      events/
        mod.rs
        history.rs
        view.rs
        patch.rs
        compaction.rs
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
    render/
      mod.rs
      ansi.rs
      layout.rs
      footer.rs
      sidebar.rs
      modal.rs
      frame.rs
      header.rs
      overlays.rs
    tests/
      mod.rs
      prelude.rs
      common.rs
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
  tests/
    golden/
      markdown_table_cjk.txt
      folds_collapsed.txt
      folds_expanded.txt
      status_footer_cjk.txt
```

模块职责：

| 模块 | 职责 |
|---|---|
| `theme` | ANSI 样式、颜色、布局与通知/动画常量 |
| `terminal` | Unix/Windows raw mode、终端尺寸、输入字节读取与终端清理保护 |
| `input` | `Key` 枚举、ESC/CSI/SS3/鼠标/粘贴序列解析、输入线程 |
| `events` | `TuiMsg` 与跨线程 UI 消息 |
| `state` | `tui-state.json`、布局偏好、会话 unread/seen 游标持久化 |
| `model` | 纯 UI 状态模型（弹窗、待发送项、侧栏动作、布局偏好等） |
| `editor` | 编辑器文本、光标、CJK 宽度换行、选区与历史 |
| `sessions` | 会话列表、标题、侧栏过滤、排序、unread 同步、删除后切换 |
| `notifications` | 通知中心模型、分类、TTL、堆叠与绘制辅助 |
| `selection` / `clipboard` | 屏幕文本选择、复制元数据、OSC 52/外部命令剪贴板 |
| `markdown` | Markdown/表格/代码块/CJK 宽度渲染与搜索匹配 |
| `transcript` | phase/fold/timeline 模型、活动状态、按 entry 渲染与折叠命中 |
| `app` | `TuiApp` 核心状态与会话/事件/RPC/输入/通知处理 |
| `app/events` | 历史加载、view snapshot/patch/effect、compaction 状态、增量事件 |
| `app/rpc` | 后台 RPC 标签/上下文、结果分派、slash 命令、附件、prompt 提交 |
| `app/input` | 键盘分派、鼠标锁定/点击、弹窗、自动补全、选择、搜索、剪贴板 |
| `render` | 布局计算、header、transcript、sidebar/right panel、编辑器、footer、overlay、帧 diff 输出 |
| `runtime` | `run_tui`、`TuiReconnect`、连接/自动启动/重连/重绘循环 |

## 4. 公共 API 与行为约束

`dipi-tui` 的公共 API 仅为：

```rust
pub async fn run_tui(
    backend: SessionBackend,
    plan: PromptPlan,
    attached: bool,
    startup_cwd: PathBuf,
    agent_dir: PathBuf,
    reconnect: Option<TuiReconnect>,
) -> i32;

#[derive(Clone)]
pub struct TuiReconnect {
    pub args: CliArgs,
    pub cwd: PathBuf,
    pub host: Option<String>,
    pub socket: PathBuf,
    pub token: Option<String>,
    pub agent_dir: PathBuf,
    pub auto_start_serve: bool,
}
```

约束：

- `run_tui` 签名、`TuiReconnect` 字段/类型/derive 在后续重构中保持稳定，或仅在全部调用方同步更新时变更。
- 内部模块、`TuiApp` 字段与方法保持 `pub(crate)`，不扩大为库公开 API。
- 渲染顺序、行 diff、同步输出、光标定位、鼠标命中优先级、内存缓存、8ms 重绘节流等行为不得因模块拆分改变。
- TUI 文案全部为英文；CJK 宽度、编辑器换行、折叠缩进、状态颜色和键盘/鼠标语义遵循 `AGENTS.md` 中现有规则。
- 新增 TUI 行为必须同时在 `src/tests/` 增加单测，并保持 golden/PTY 测试通过。

## 5. 测试组织

- 单元测试放在 `crates/dipi-tui/src/tests/`，按领域拆分：
  - `editor`：编辑器/CJK/光标/终端按键解析/历史/自动补全/粘贴
  - `selection`：文本选择/清稿复制/剪贴板回退/搜索
  - `markdown`：Markdown/表格/链接/代码块
  - `transcript`：phase/fold/thinking/tool/compaction/活动状态/用户 prompt
  - `notifications`：通知分类/堆叠/TTL/复制提示
  - `render`：布局/侧栏/右侧面板/输入底栏/滚动条/弹窗/终端能力降级
  - `state`：`tui-state.json` 读写、恢复 unread、草稿与布局偏好
  - `sessions`：侧栏交互、会话切换/删除/重连、view snapshot/patch、slash/RPC 会话行为
  - `perf`：长会话首帧/滚动/流式/折叠/内存基准
  - `golden`：4 个 golden fixture 对比
- `common.rs` 放置跨领域测试辅助；`prelude.rs` 统一测试导入，避免每个文件重复维护导入列表。
- golden fixtures 固定在 `crates/dipi-tui/tests/golden/`；`render_golden_snapshots_markdown_folds_and_status_lines` 使用 `CARGO_MANIFEST_DIR/tests/golden` 定位。
- 真实二进制/PTY/集成覆盖在 `crates/dipi-cli/tests/integration/`（按 domain 拆分，共享 `common.rs`），不再放在 TUI crate。

## 6. 验证要求

每次涉及 TUI 或相关边界的变更至少验证：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test -p dipi-tui --lib
cargo test -p dipi-client
cargo test -p dipi-serve
cargo test -p dipi-cli --test integration
cargo test --workspace
scripts/check_legacy_brand.sh
```

跨平台与发布：

```bash
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
cargo build --release --target x86_64-unknown-linux-musl
```

验收基线：

- TUI 单元测试 136 项全部通过（含 golden 与性能基准）。
- `dipi-cli` 集成/E2E 测试 68 项全部通过（含 mock provider 与 PTY smoke）。
- `debug_log` 测试随模块位于 `dipi-client` 并通过。
- 临时目录真实二进制冒烟覆盖 CLI print/JSON、`serve status`/`serve stop`，不触碰真实 `~/.dipi`。
- `cargo fmt`、`cargo clippy`、全工作区测试、legacy brand 检查、Windows GNU check/release、musl release 构建全部通过。
- 发布产物只部署 release musl 二进制到 `~/.me/bin/dipi`。

## 7. 验收 checklist

- [x] workspace 包含 `crates/dipi-tui`，公共 API 仅 `run_tui`/`TuiReconnect`。
- [x] `dipi-tui` 不依赖 `dipi-cli`/`dipi-hub`/`dipi-mcp`/`dipi-tools`/`dipi-skills`/`dipi-session-api`。
- [x] 原 TUI 单文件已拆成 `theme/terminal/input/events/state/model/sessions/notifications/editor/selection/clipboard/markdown/transcript/app/render/runtime` 等模块。
- [x] `app/{events,input,rpc}` 与 `transcript/render` 已按领域继续拆分；`render` 的 header/frame/overlays/sidebar 辅助已独立。
- [x] 136 个 TUI 单元测试、golden fixtures（4 个）、性能基准保留并通过。
- [x] `dipi-cli/tests/integration` 的 68 个集成/E2E/PTY 测试保留并通过。
- [x] `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 零警告。
- [x] Windows GNU check/release、musl release 构建通过。
- [x] 临时 HOME/agent-dir/socket 的真实二进制冒烟通过。
- [x] `~/.me/bin/dipi` 为 musl release 构建，`--version` 正常。
- [x] README、AGENTS、DECISIONS、PROGRESS、SUMMARY、TODO 与本设计文档已同步。
