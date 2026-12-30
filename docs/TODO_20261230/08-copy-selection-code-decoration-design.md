# 拖选复制时去掉代码块装饰行（`╰─ code ─` / `╰─ end code ─`）——讨论稿

状态：**讨论中，未定方案，未改代码**
日期：2026-12-30
仓库：`dipi-work/dipi`，`HEAD = c696052`

## 目标

用户在 TUI 里**拖选复制**一段包含代码块的内容时，剪贴板文本里带上：

```
    ╰─ code ─
    │ PID USER   PRI NI ...
    ╰─ end code ─
```

期望：粘到剪贴板/编辑器里的文本**不含 `╰─ code ─` 和 `╰─ end code ─` 这两行装饰**（见“待确认”的 Q1，`│ ` 前缀是否一并去掉）。

约束：只影响**复制到剪贴板的结果**，不影响屏幕上的显示；不改 Markdown 解析/存储的原文。

## 现状（代码事实）

1. **渲染**：Markdown 代码块由 `render_markdown_lines`（`crates/dipi-cli/src/tui.rs:10606-10660`）渲染成三行：
   - `  ╰─ {label} ─`（`10640`；无语言信息时 label = `code`、`10629-10635`）
   - `  │ {wrapped}`（`10652-10655`，`wrap_text` 硬换行，`inner_width = width - 4`）
   - `  ╰─ end code ─`（`10645`）
   外层再 `prepend` 2 列缩进/圆点：`render_phase_texts`（`11469-11476`，"● " / "  "）、
   `render_entry`（`12461-12470`）。所以屏幕上是 `● ` / `  ` + `  ╰─ …`。
2. **拖选复制走屏幕帧**：`extract_selected_text_with_metadata`（`tui.rs:9387-9452`）读取
   `app.prev_frame`（已渲染 ANSI 行），按行裁剪后用 `TextSelection` 拼文本。逐行元数据
   `last_copy_prefix_ends` / `last_copy_content_ends` / `last_copy_join_previous`
   在渲染时写入（`7647-7649`、`7774-7784`、`7941-7945`、`8134-8136`）。
   - `copy_prefix_ends[row]`：该行第几列之前是“纯装饰”，复制时剔除
     （`9414`、`9431-9434`）。
   - `copy_content_ends[row]`：有精确内容宽度时裁掉行尾 padding。
   - `copy_join_previous[row]`：本行是上一行的软换行续行，拼回不再插 `\n`（`9451-9455`）。
3. **元数据来源**：每行的 `RenderedLine.copy_prefix_width` / `copy_join_previous`
   （`9897-9910`），由构造器 `with_copy_prefix(width)`（`9949`）、
   `with_copy_join_previous()`（`9953`）设置。
4. **现状差距**：
   - 只有 tool output / MCP output / thinking 设了 `with_copy_prefix`
     （`11553`、`11580`、`11617`、`12577`、`12628`），**Markdown 代码块三行都没设**
     → `copy_prefix_width = 0` → 整行原样进剪贴板。
   - 没有任何“整行跳过”的机制 → `╰─ … ─` 两行必然作为文本行进剪贴板。
   - `prepend()`（`9965-9975`）只往首段里插字符串，**不会**调整 `copy_prefix_width`。
5. **所有复制入口共用同一条提取路径**，改一处即全部生效：
   - 鼠标拖选松手：`tui.rs:6481-6530`（`MouseUp` → `extract_selected_text_with_metadata`）
   - `/copy selection`：`5206-5232` → `selection_as_text()`（`7240-7255`）
   - 键盘选区 `Ctrl+T` 后 Enter：`7176-7190` → `selection_as_text()`
   - 写入剪贴板：`deliver_clipboard`（`7200-7212`，OSC 52 或 `DIPI_CLIPBOARD_COMMAND`）
6. **已有的“干净复制”替代路径**（无需改代码，可立即用）：
   - `/copy code [n]`（`5252-5261`）→ 取原始 Markdown 代码块内容（
     `code_blocks_latest_first`，`7329-7347`，用
     `dipi_client::presentation::markdown::fenced_code_blocks`）→ 纯代码、无装饰、无软换行问题。
   - `/copy message [n]`（`5234-5241`）→ 原始 Markdown 全文（带 ``` 围栏）。
   - `/copy prompt [n]`、`/copy tool [n]` 同理。
   - 局限：只能整块/整条消息复制，不能自由框选任意片段；`n` 是倒数序号，需要用户数。
7. `wrap_text`（`crates/dipi-client/src/presentation/session_text.rs:98-128`）按字符硬切、
   不吞字符、不丢空格 → 被软换行的续行**用 `copy_join_previous` 拼回可完全还原原文**。

## 方案比较

### 方案 A（推荐）：在复制元数据里加“整行跳过” + 给代码内容行设前缀宽度

改动点（都在 `tui.rs`）：
1. `RenderedLine` 加 `copy_skip: bool`（默认 false），加 `with_copy_skip()` 构造器；
   `App` 加 `last_copy_skip_rows: Vec<bool>`，渲染时与 `copy_prefix_ends` 一并写入，
   传入 `extract_selected_text_with_metadata` 新参数。
2. `render_markdown_lines` 里：
   - `╰─ {label} ─`、`╰─ end code ─` 两行 `.with_copy_skip()`；
   - `  │ {wrapped}` 行 `.with_copy_prefix(4)`（`"  │ "` = 4 列）；
   - 续行（`wrap_text` 返回的第 2..n 个 part）`.with_copy_join_previous()`（见 Q2）。
3. 因为外层 `prepend` 还会加 2 列（`"  "` 或 `"● "`），实现时必须在 `prepend` 处
   同步 `copy_prefix_width += 2`（或在两个调用点 `render_phase_texts` / `render_entry`
   对 `i > 0` 的续行补宽度），否则只剥掉前 4 列，会残留 `│ `。**这是最容易出错的细节。**
4. `extract_selected_text_with_metadata` 里：命中 `copy_skip` 的行直接 `continue`
   （不 push 空行），其余逻辑不变。

代价：小、局部、无数据结构变更（不涉及会话文件/协议）。
风险：复制文本与屏幕文本不再逐字符一致（这是需求本身）；需新增/更新单测。
覆盖：鼠标拖选、`/copy selection`、`Ctrl+T` 键盘选区全部自动生效。

### 方案 B：把代码块渲染成真正的 ``` 围栏

屏幕上显示 ```` ```rust ```` / ```` ``` ````，复制天然是标准 Markdown。
**不满足需求**（用户要的是不要那两行），且改变视觉风格、影响现有渲染测试与文档，
不推荐。

### 方案 C：不改复制逻辑，引导用 `/copy code [n]`（现状已可用）

零改动、结果最干净（不丢软换行、无任何装饰），且 `/copy message` 给带围栏原文。
缺点：不能自由框选片段、要知道块序号、一次只能拿一个块。**可先作为临时替代**。

### 方案 D（可选增量）：仅做方案 A 的第 2 步里 `copy_prefix_width` 部分

只剥 `│ ` 前缀、保留 `╰─ code ─` 两行。改动更小，但用户明确点名要去掉那两行，
不满足需求，不单独采用。

## 边界情况与取舍（需在实现前定）

1. **选区只覆盖装饰行**（只框住 `╰─ code ─`）：提取结果为空 →
   鼠标路径 `tui.rs:6509` `if text.is_empty() { self.selection = None; }`（无剪贴板写入、
   无提示）；`/copy selection` 提示 `No selected content to copy`。可接受，需在文档/测试写明。
2. **选区跨代码块边界**：`╰─ … ─` 行消失后，代码行紧贴上下文行，不额外插空行
   （`copy_skip` 行直接不产出）。
3. **空行保留**：代码块内真正的空行（`  │ ` 后无内容）应保留为空行；注意别和
   `copy_skip` 混淆。
4. **`copy_content_ends` 与代码行**：代码行被 `wrap_text` 切到 `inner_width` 后不会
   超宽，`content_end` 走 `text_width() - copy_prefix_width` 即可；如果 `prepend`
   后宽度未同步（见 A.3），`content_end` 也会算错。
5. **行尾空格**：`content_end != 0` 时 `extract` 不做 `trim_end`（`9440`），
   代码行行尾空格会保留；这与“屏幕=剪贴板”略有差异，属预期。
6. **表格 / 其它装饰**：Markdown 表格边框（`─ 10580-10604`）不在本次范围。
7. **`/copy message` 不变**：仍给原始 Markdown（含 ``` 围栏）——它是“原文”语义，
   与“拖选=所见即所得但去装饰”分开。

## 测试计划（方案 A）

- 单元：`render_markdown_lines("```rust\nlet x = 1;\n```", 80, GREEN)`
  → 3 行中首尾 `copy_skip == true`、中间 `copy_prefix_width == 4`。
- 集成（仿 `tui.rs:17260-17335` 的元数据拼装）：构造含代码块的帧 + 元数据，
  全选复制 → 结果不含 `╰─`、不含 `│`，含 `let x = 1;`。
- 续行拼回：长代码行（> inner_width）拖选整块 → 结果含完整原行、无插入换行（若 Q2 采纳）。
- 回归：现有 `copy_commands_copy_message_prompt_code_tool_and_selection`
  （`17327-17440`）、`13428-13444` 渲染断言不受影响（若改渲染则需同步）。
- `/copy selection` 与 `Ctrl+T` 路径各补一例。

## 文档同步（若实现）

- `README.md:778` 附近（复制语义说明）、`:800-801`（`/copy` 用法）、`:983`；
- `PROGRESS.md`、`SUMMARY.md`（按仓库规则每次改动同步）。

## 待确认

- **Q1**：`│ ` 缩进前缀是否一并去掉？（建议：是，否则粘回去不是可运行代码）
- **Q2**：软换行的长代码行是否拼回原行？（建议：是，`copy_join_previous` 现成）
- **Q3**：是否也处理 thinking/tool 输出里类似装饰？（`11553/11617/12577/12628`
  已经设了 `with_copy_prefix`，但 `╰─ … ─` 这类**整行**装饰目前只有代码块有）
- **Q4**：`● ` 圆点 / `▸ ⌘ 6 commands` 折叠行等其余前缀是否也要在复制时去掉？
  （建议：不动，只处理代码块装饰）
- **Q5**：是否接受“只框选 `╰─ code ─` 行时无任何剪贴板动作”的行为？（见边界 1）
