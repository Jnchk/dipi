# 拖选复制能否输出原始 Markdown —— 讨论稿

状态：**讨论中，未定方案，未改代码**
日期：2026-12-30
仓库：`dipi-work/dipi`，`HEAD = c696052`
关联：`dipi-copy-selection-code-decoration-design.md`（只讨论去掉代码块装饰行）

## 结论先行

- **能，但取决于粒度**；现在就有零改动的办法拿到整条原文（`/copy message [n]`、
  `/copy prompt [n]`、`/copy code [n]`）。
- 若要求“**拖选任意片段 → 剪贴板是原始 Markdown**”，需要对渲染行建立
  “屏幕行 → 源文件行”的映射。**行级映射可行、改动中等**；**字符级精确映射代价大**，
  不建议现在做。
- 不建议把**所有**拖选复制直接切成原文：拖选平时还用来复制命令输出、错误行、
  路径片段，那些本来就是要“屏幕文本”。

## 事实（代码依据）

1. **有原文可取**：会话原文一直在内存里——`App.entries`（`tui.rs:2276` 附近字段、
   `Entry::Assistant { blocks: Vec<ContentBlock> }`、`ContentBlock::Text { text }`、
   `Entry::User { text }`、`Entry::Tool { output }`、`Entry::ToolResult { content }`）。
   - `/copy message [n]`（`tui.rs:5234-5241`，`assistant_messages_latest_first`
     `7299-7315`）→ 原始 Markdown 文本块，用 `\n\n` 拼接；
   - `/copy prompt [n]`（`7317-7327`）→ 用户原文；
   - `/copy code [n]`（`5252-5261`，`code_blocks_latest_first` `7329-7347`，
     用 `dipi_client::presentation::markdown::fenced_code_blocks`）→ 代码块内容。
2. **拖选复制目前是屏幕文本**：`extract_selected_text_with_metadata`（`9387`）读
   `app.prev_frame`（ANSI 帧），仅靠逐行 `copy_prefix_ends` / `copy_content_ends` /
   `copy_join_previous` 做裁剪与续行拼接；没有任何行带“来源”（entry/block/源行号）。
3. **渲染管线结构（加来源映射的落点）**：
   - `build_transcript_with_all_overrides`（`12282`）从 `entries` 全量重建，
     产出 `BuiltTranscript`（`11133-11149`）；其中已有按渲染行号索引的映射
     `fold_lines` / `tool_fold_lines` / `thinking_fold_lines` / `prompt_fold_lines`。
   - `App.cached_rendered = built.lines`（`7039`），渲染时按 `view_start..view_end`
     切片（`7747-7750`）。**注意视口只是切片，行号是全局的**（`view_start + i`），
     所以一张 `Vec<Option<SourceSpan>>` 按全局行号存即可，和现有 fold 映射同构。
   - 文本渲染入口只有两处：`render_phase_texts`（`11463-11476`）与
     `render_entry`（`12461-12470`），都调用 `render_markdown_lines`（`10606`）；
     后者内部 `lines: Vec<&str>` 是**按 `\n` 切出的源行**（`10615`），
     每行 `idx` 已知——**源行号在渲染函数内部是现成的**。
   - `render_markdown_lines` 会做变换：去掉 `**`/`` ` ``/`[]()`/标题 `#`/列表标记、
     表格重排（`10580-10604`）、软换行 `wrap_text`（`10648`）、
     `sanitize_control_chars`（`10607`）。**渲染行数 ≠ 源行数**（一段文字软换行后
     1 源行 → N 渲染行；表格 1 逻辑块 → N 行）。所以映射只能是“渲染行 → 源行/源块”，
     反过来“屏幕列 → 源字符”只能对未变换的文本（代码块）做精确。
4. **折叠/展开**：折叠块会隐藏原文行（`fold_blocks`、`prompt_fold_lines` 等），
   被折叠的源行**在屏幕上没有渲染行**，因此不在选区里。

## 三条路线

### R1：整条/整块原文（已存在，零改动）

`/copy message [1]`（最新一条助手消息的原始 Markdown，含 ``` 围栏与 `**`）、
`/copy prompt`、`/copy code n`。
也可在此之上加**快捷键**（例如把 `/copy message` 绑成一个未占用键）减少输入成本，
但当前 `Key` 枚举（`356-400`）只有固定的 Ctrl/Shift 组合（CtrlA/CtrlD/CtrlL
等尚未占用），改动很小。
**精度**：只能整块/整条，不能任意片段。

### R2：渲染行 → 源行的“行级映射”（推荐评估）

数据：`BuiltTranscript` 增 `source_map: Vec<Option<SourceSpan>>`（或与 `lines` 等长
的 `Vec<Option<..>>`），`SourceSpan { entry: usize, block: u16, src_line: u32, src_cols: Option<(u16,u16)> }`。
调用点把 `entry_idx` / `block_idx` 传进 `render_markdown_lines`（或渲染后按 offset
回填），每个渲染行记下它来自哪条源行。

复制规则：

- 选区覆盖的渲染行 → 取其 `SourceSpan` 对应**源行原文**，按源行顺序去重拼接；
- 代码块：渲染行与源行 1:1（未换行时），**可额外用 gutter 宽度（4 列）+ 选中列范围
  映射回源行内字符范围**，做到列级精度；被 `wrap_text` 切开的续行记 `copy_join_previous`，
  拼回原行（`wrap_text` 按字符硬切、无字符丢失，`session_text.rs:98-128`）；
- 无映射的渲染行（tool 输出前缀行、折叠摘要行、`▸ ⌘ 6 commands`、状态行、侧栏）：
  **回退现有屏幕文本提取**（即“混合模式”）；
- 折叠块的隐藏源行**不参与**（选区里没有它们的渲染行）。

**取舍**：选区列边界在非代码块行上被忽略（选中半行 → 复制整条源行）。
**代价**：中。落点集中在 `render_markdown_lines` 返回结构 + 2 个调用点 +
`BuiltTranscript`/`App` 字段 + 提取函数 + 测试；不动协议/会话格式。
**风险**：映射错位（软换行行数、表格重排、CJK 宽字符、`sanitize_control_chars`
还原）需要单测覆盖。

### R3：字符级映射（屏幕列 → 源字符偏移）

精度最高（拖选半行也能得到对应原文片段），但要在 Markdown 行内解析
（粗体/斜体/行内代码/链接/转义/表格/列表）处逐字符记录来源，改动面大、回归风险高。
**不建议现在做**；R2 上线后若确有需求再评估。

## 作为什么入口暴露（重要取舍）

如果把“拖选复制”整体改成原文，用户复制的命令输出/错误行/thinking 会变成整块原文，
属于行为倒退。三个选项：

| 选项 | 做法 | 评价 |
|---|---|---|
| E1 | 保持拖选复制现状（或按上一文档方案 A 去装饰），另加 `/copy selection raw` | 推荐；显式、零意外 |
| E2 | 加配置项/环境变量（如 `DIPI_COPY_MODE=rendered\|markdown`）控制默认 | 可接受，多一个开关 |
| E3 | 拖选松手默认给原文 | 不推荐，误伤复制输出/错误行 |

## 边界情况（需在定方案时明确）

1. 选区只覆盖渲染行的一段文字（非代码块）→ R2 扩展为整条源行（需用户知情）；
2. 选区跨消息/跨块 → 按源顺序拼接，块间用原文中的空行语义（`\n\n`）；
3. 折叠块内隐藏内容不复制；
4. `mdc` 表格：源行是多行 `| a | b |`，屏幕是重排后的框线 → R2 只能给到源行组；
5. 转义还原：屏幕上是 `sanitize_control_chars` 后的“控制图片符”，复制原文时用原字符
   （无需 `decode_control_chars`）；
6. 流式中（`streaming`）文本块也在 `entries` 里实时更新，原文可取；
7. 用户提示（`Entry::User`）在屏幕上是高亮带 + 折行，原文就是 `Entry::User.text`；
8. 性能：映射是渲染期顺带写入的 `Vec`，无额外解析开销；会话 5k+ 行时与现有
   `fold_lines` 同量级。

## 测试计划（若做 R2）

- 单元：`render_markdown_lines` 返回 `(lines, spans)`，断言代码块 3 类的 span；
- 集成：仿 `tui.rs:17260-17335` 构造帧 + `source_map`，全选复制 → 断言含 ``` 围栏、
  `**bold**` 原文、不含 `│`/`╰─ code ─`；
- 回退：tool 输出行、折叠摘要行仍走屏幕文本；
- 折叠态：折叠块不被复制；
- 混合选区（代码块 + 段落）顺序正确。

## 待确认

- **Q1**：你要的是“整条消息原文”（现在 `/copy message` 就能用），还是
  “拖选片段 → 原文”（需 R2）？
- **Q2**：若做 R2，非代码行的“行级扩展”（选半行给整行原文）能接受吗？
- **Q3**：入口选 E1（`/copy selection raw`）还是 E2（配置项）？
- **Q4**：是否与上一份文档的方案 A（去 `╰─ code ─`/`│ `）一起做，还是二选一？
  （两者可叠加：默认拖选=屏幕文本去装饰；`/copy selection raw`=原文）
