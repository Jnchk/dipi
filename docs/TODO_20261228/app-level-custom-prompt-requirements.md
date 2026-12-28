# 应用级自定义提示词 — 现状确认与需求对照

Status: **已确认（能力已存在，无需改代码）**。核对基线：`dipi` `14442e5`（工作副本 `~/jinchk/pi-work/dipi-cell-diff`），当前部署二进制 `~/.me/bin/dipi` 0.1.0 同样包含这些能力（本地 `~/jinchk/pi-work/dipi` 停在 `2f47849`，`context.rs` 中已有相同实现）。

## 1. 需求

- 用户希望能添加一批新的 agent 行为要求（自定义提示词），
- 这些要求对**所有会话**生效（不依赖每次启动命令行参数，也不依赖某个具体仓库）。

## 2. 结论

**支持。** dipi 已有三套"应用级"机制，其中文件方式对之后创建的每个会话自动生效：

| 机制 | 路径 / 参数 | 语义 | 全局性 |
|---|---|---|---|
| 追加系统提示 | `~/.dipi/APPEND_SYSTEM.md` | 追加为 `<addendum>` 段 | 全局，除被项目 `.pi/APPEND_SYSTEM.md` 遮蔽的情况（见 §5.2） |
| 替换系统提示 | `~/.dipi/SYSTEM.md` | **替换**基础提示词（preamble/tools/rules/docs 全部不再生成） | 全局，项目 `.pi/SYSTEM.md` 优先 |
| 全局上下文指令 | `~/.dipi/AGENTS.md`（或 `AGENTS.override.md`、`CLAUDE.md`） | 作为 `<project_context>` / `<project_instructions>` 注入 | 全局且分层累加，不会被项目文件遮蔽 |
| 命令行（单次启动） | `--append-system-prompt <text\|path>`（可重复）、`--system-prompt <text\|path>` | 追加 / 替换 | 仅当次进程（`dipi serve` 则为该守护进程） |
| 项目级 | `<cwd>/.pi/APPEND_SYSTEM.md`、`<cwd>/.pi/SYSTEM.md` | 同上 | 仅该工作目录及其子目录 |

- 默认 agent 目录：`~/.dipi`（`--agent-dir` 或 `PI_CODING_AGENT_DIR` 可改；`config.rs:40-41`）。
- `settings.json` **没有**自定义提示词字段（`config.rs` 的 `Settings` 结构无相关键），TUI 里也没有编辑入口；只能通过上述文件或命令行。
- README 已记录：`README.md:94`（agent 目录）、`README.md:108-109`（上下文文件与 SYSTEM/APPEND 文件，注明 "project `.pi/` takes precedence"）。

## 3. System prompt 的组装顺序

`build_system_prompt()`（`crates/dipi-core/src/context.rs:329`）按以下顺序生成分段；各段除 `preamble` 外都包成 `<name>...</name>`：

1. `preamble` —— 默认是内置 harness 简介；**若存在 `SYSTEM.md`（项目或 agent 目录）或 `--system-prompt`，则用自定义内容替换**，同时跳过下面的 `tools` / `rules` / `docs` 三段
2. `tools`（仅默认 preamble 时）
3. `rules`（仅默认 preamble 时）
4. `docs`（仅默认 preamble 时）
5. `addendum` —— `APPEND_SYSTEM.md` 或 `--append-system-prompt` 的内容
6. `project_context` —— `AGENTS.md`/`AGENTS.override.md`/`CLAUDE.md`（agent 目录 + cwd 及祖先目录，逐层累加）
7. `skills` —— 技能索引
8. `mcp_servers` —— MCP 服务器工具列表
9. `model` —— 当前模型信息
10. `cwd` —— 当前工作目录

补充说明（`APPEND_SYSTEM.md` 到底追加到哪儿）：

- 它是作为**独立的 `<addendum>` 段**追加在默认系统提示之后，而不是拼进 `preamble` 文本内部。实际顺序：`preamble` → `tools` → `rules` → `docs` → `<addendum>…</addendum>` → `<project_context>` → …
- 即使使用 `SYSTEM.md` / `--system-prompt` 替换了 `preamble`（跳过 tools/rules/docs），`APPEND_SYSTEM.md` 的 `<addendum>` 依然保留并追加在替换后的 `preamble` 之后。
- 发送给模型的文本由 `system_message_text()`（`crates/dipi-core/src/messages.rs:12`）把 `preamble` 与其余各段按插入顺序用空行连接；`sections` 是带 `preserve_order` 的 JSON 对象（`Cargo.toml` 中 `serde_json` 开启了 `preserve_order`），所以顺序稳定。

## 4. 生效范围与生命周期（关键）

- **每会话创建时写入一次**：`ensure_system_message()`（`crates/dipi-core/src/agent.rs:600`）在会话还没有 System 消息时构建并持久化到会话 jsonl；之后不再变。
- **已有旧会话不会自动更新**：打开/继续（`-c`/`--resume`）旧会话时，如果 jsonl 里已有 System 消息，就直接沿用。
- **`/reload` 的边界**：`reload_resources`（`agent.rs:2144`，RPC 处理在 `modes.rs:1024`）只重载 `ResourceLoader`，**不会**重写当前会话已持久化的 System 消息。修改 `APPEND_SYSTEM.md` 后：需 `/new` 新建会话、或切换 cwd（`set_cwd` 会重建 System 消息）、或重启进程。
- **`dipi serve` 常驻守护进程**：`ResourceLoader` 在进程启动时构建（`runtime.rs:272`）。改了 `~/.dipi/APPEND_SYSTEM.md` 之后，要给守护进程发 `/reload`（或重启 `dipi serve`），之后新建的会话才使用新提示词。
- **项目遮蔽规则（易踩坑）**：
  - `SYSTEM.md`：`<cwd>/.pi/SYSTEM.md` 优先于 `~/.dipi/SYSTEM.md`（`context.rs:80-84`）——项目文件生效时全局 `SYSTEM.md` 完全不起作用。
  - `APPEND_SYSTEM.md`：`<cwd>/.pi/APPEND_SYSTEM.md` 存在时，`~/.dipi/APPEND_SYSTEM.md` **不会被包含**（实现为 `if 项目 { ... } else if agent_dir { ... }`，`context.rs:92-106`），不是拼接。也就是说：在一个自带 `.pi/APPEND_SYSTEM.md` 的仓库里，写在 `~/.dipi/APPEND_SYSTEM.md` 的全局规则会"消失"。
  - `AGENTS.md` 不存在遮蔽：agent 目录的 `AGENTS.md` 与 cwd 各级的 `AGENTS.md` 全部累加（同一目录内 `AGENTS.override.md` 优先于 `AGENTS.md`/`CLAUDE.md`）。
- **`--no-context-files` / `-nc`** 只关闭 `AGENTS.md`/`CLAUDE.md` 的发现（`runtime.rs` → `include_context_files: !args.no_context_files`），**不关闭** `SYSTEM.md` / `APPEND_SYSTEM.md`。
- **命令行追加的位置**：`extra_append_system_prompt`（`--append-system-prompt`）排在 agent/项目 APPEND 之后一起拼进同一个 `addendum`。

## 5. 对你的需求的推荐做法

目标：新增一批要求，对所有会话生效，且不想每次启动都加参数。

**首选：`~/.dipi/APPEND_SYSTEM.md`**（追加，不动内置 harness 提示词）：

- 优点：语义就是"补充规则"，自动加载，`--no-context-files` 也关不掉。
- 前提：确认你的常用仓库里没有 `.pi/APPEND_SYSTEM.md`（有则全局文件被遮蔽）。可这样检查：
  ```sh
  find ~/00code ~/jinchk /home/jinchk -maxdepth 4 -path '*/.pi/APPEND_SYSTEM.md' 2>/dev/null
  ```
- 修改后生效路径：`/reload` + `/new`（或重启 dipi；serve 常驻则 `/reload` 后新建会话）。

**若存在项目 `.pi/APPEND_SYSTEM.md` 的仓库较多**，两个方案：

1. 把全局规则写进 `~/.dipi/AGENTS.md`：它是分层累加的，项目再怎么写 AGENTS 都不会遮蔽它；代价是归到 `<project_context>` 段，且会被 `-nc/--no-context-files` 关掉；
2. 接受遮蔽，在每个项目的 `.pi/APPEND_SYSTEM.md` 里也保留一份（不推荐，易漂移）。

**不要用 `~/.dipi/SYSTEM.md`** 来加规则：它是替换而非追加，会连带丢掉内置的 tools/rules/docs 段，削弱工具使用约束。只有想完全接管提示词时才用它。

## 6. 验收标准（建议你这边核对一次）

1. 在 `~/.dipi/APPEND_SYSTEM.md` 写入一条测试规则（例如 `Always answer in English.`）。
2. 启动 dipi 新建一个会话，发送任意一句话。
3. 检查新会话文件第一行 System 消息内容，包含 `<addendum>Always answer in English.</addendum>`：
   ```sh
   ls -t ~/.dipi/sessions/*/*.jsonl | head -1 | xargs head -1
   ```
4. 在一个存在 `.pi/APPEND_SYSTEM.md` 的仓库里重复第 2–3 步，确认全局规则**不在**其中（验证遮蔽行为），并据此决定是否改用 `~/.dipi/AGENTS.md`。

## 7. 代码证据索引

- `crates/dipi-core/src/context.rs:80-116` —— `SYSTEM.md` / `APPEND_SYSTEM.md` 的读取、优先级与遮蔽逻辑
- `crates/dipi-core/src/context.rs:329-432` —— `build_system_prompt()` 的分段与顺序
- `crates/dipi-core/src/context.rs:210-255` —— `AGENTS.md`/`AGENTS.override.md`/`CLAUDE.md` 的分层加载
- `crates/dipi-core/src/agent.rs:600-616` —— `ensure_system_message()`（每会话写入一次）
- `crates/dipi-core/src/agent.rs:2144-2147`、`crates/dipi-cli/src/modes.rs:1024-1034` —— `reload_resources`
- `crates/dipi-cli/src/cli.rs:38-39,176-179,286-288` —— `--system-prompt` / `--append-system-prompt`
- `crates/dipi-core/src/config.rs:40-41,166-213` —— 默认 agent 目录；`Settings` 无提示词字段
- `README.md:94,108-109` —— 用户文档

## 8. 可选后续需求（本次不实现，仅记录）

- 把项目 `APPEND_SYSTEM.md` 与全局 `~/.dipi/APPEND_SYSTEM.md` 由"遮蔽"改为"拼接"（当前 `if/else` 是潜在陷阱）。
- 在 `settings.json` 增加应用级字段（例如 `appendSystemPrompt`），便于统一配置/多环境分发。
- TUI 增加查看/刷新系统提示的命令（目前只有 `/reload`，且不重写当前会话的 System 消息）。
- `SYSTEM.md` 替换时保留 `tools`/`rules`/`docs` 的可选开关（目前一并跳过）。
