# dipi 消除 Pi 痕迹设计方案

- Status: Draft — 待确认兼容策略
- 日期: 2026-12-29
- 目标仓库: `/home/jinchk/jinchk/pi-work/dipi`
- 性质: 设计方案（本 session 不改代码）

## 1. 目标

让 dipi 当前工作树及其运行时行为中不再出现对 Pi 的引用/依赖痕迹：

- 源码、配置、文档、测试中不再出现 `Pi` / `pi` 品牌、`PI_*` 环境变量、`.pi/` 项目配置路径、`pi.dev`、`packages/coding-agent` 等引用。
- 对用户可见的输出（help、version、系统提示词、HTML 导出、错误信息、provider 请求头）统一使用 dipi 身份。
- 不追求“抹除历史来源说明”以外的功能变化；不因去痕迹而盲目改变已验证有效的 agent 行为。

## 2. 当前痕迹盘点（基线）

在排除 `target/`、`.git/` 后统计当前工作树：

| 模式 | 命中总数 | `.rs` | `.md` | 其它 |
|---|---:|---:|---:|---:|
| `\bPi\b` | 74 | 27 | 47 | 0 |
| `\bpi\b` | 104 | 34 | 70 | 0 |
| `\bPI_[A-Z0-9_]+` | 77 | 48 | 25 | 4 |
| `.pi/` 路径或目录 | 40 | 13 | 27 | 0 |
| `pi.dev` | 3 | 2 | 1 | 0 |
| `packages/coding-agent` | 8 | 5 | 3 | 0 |

> 统一说明：以上统计包含大量注释、文档和历史说明；其中部分属于兼容协议/路径，不能只靠文本替换，需要迁移策略。

### 2.1 已识别的运行时痕迹

1. 身份与文案
   - 系统提示 preamble: `You are a coding assistant running inside pi...`（`crates/dipi-core/src/context.rs:337`）
   - 系统提示 docs 段: `Pi documentation ... this is a Rust reimplementation of Pi coding agent`（`context.rs:363`）
   - `--help`: `Rust reimplementation of Pi`（`crates/dipi-client/src/cli.rs:248`）
   - HTML 导出 `<title>Pi Session ...`（`crates/dipi-core/src/session.rs:2007`）
   - 错误信息 `not a valid pi session`（`session.rs:516,524,715`）
2. 配置与环境变量
   - 项目配置目录 `.pi/`：`settings.json`、`mcp.json`、`skills/`、`prompts/`、`SYSTEM.md`、`APPEND_SYSTEM.md`（`CONFIG_DIR_NAME = ".pi"` 等）
   - 环境变量：`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`、`PI_TUI_ESC_TIMEOUT`
   - Bash 工具注入变量：`PI_SESSION_ID`、`PI_SESSION_FILE`、`PI_PROVIDER`、`PI_MODEL`、`PI_REASONING_LEVEL`
3. Provider HTTP 身份/归属头
   - `User-Agent: pi/{version} (os; rust; arch)`
   - OpenRouter：`HTTP-Referer: https://pi.dev`、`X-OpenRouter-Title: pi`
   - NVIDIA：`X-BILLING-INVOKE-ORIGIN: Pi`
   - OpenCode：`x-opencode-client: pi`
4. 测试与协议夹具
   - `load_pi_fixture_session` 硬编码 `../../../pi/...` 与 `/home/jinchk/jinchk/pi-work/pi/...`，缺失即 panic
   - 集成测试断言 `user-agent` 以 `pi/` 开头
   - 测试中 env 清理变量仍为 `PI_*`
5. 文档/注释
   - README 首行 “Rust reimplementation of Pi coding agent”、PARITY.md 整篇 Pi parity、DECISIONS/PROGRESS/SUMMARY/TODO 中的 Pi 描述、源码注释 “Mirrors Pi / matching Pi”。

### 2.2 不属于可见痕迹、但需决定是否改变的部分

- 会话 JSONL 的形状本身多数是通用字段（`type:"session"`、`parentId`、`parentSession`、`branchedFrom`、tree 等），不含 `pi` 字面量；是否把它视为“Pi 痕迹”取决于是否要求协议也不再“Pi-compatible”。
- 工具语义、系统提示分节结构、skills 格式、compaction 行为、thinking clamp 等是从 Pi 对齐来的行为。去掉名字不等于必须改行为；建议保留行为，避免无故回归。

## 3. 约束与原则

1. **行为不变优先**：除为去除身份/兼容命名所必需外，不改工具 schema、系统提示结构、compaction、thinking 等行为语义，除非有单独测试证明。
2. **先新后旧、两阶段清理**：若存在外部用户/已有会话，先发一版同时支持 dipi 新名与 Pi 旧名（带 warning），下一版删除旧名；否则直接硬切。
3. **旧会话不丢**：即使去掉 Pi 配置/环境变量，也应保留读取既有 JSONL 会话文件的能力（格式字段本身不含 Pi 品牌时无需破坏）。
4. **不做半永久兼容层**：兼容别名只能存在于过渡版本，最终必须删除，否则无法达成目标。
5. **provider 头单独验证**：改 provider 身份头可能影响归属/配额/风控，必须逐个 provider 捕获请求验证，不可仅文本替换。

## 4. 方案选项（需要确认）

### 选项 A：直接硬切（不保留旧名）

做法：一次性把 `.pi/` → `.dipi/`、`PI_*` → `DIPI_*`、UA/头全部改掉，删除旧兼容代码。  
优点：工作树立刻无 Pi 痕迹，代码最简单。  
缺点：已有 `.pi/` 项目配置、`PI_*` 环境变量、依赖工具的 shell 脚本、旧会话路径（如有）全部失效；用户体验破坏明显。

### 选项 B：两阶段迁移（推荐用于已有真实使用/会话的场景）

1. 过渡版本：
   - 新主名：`.dipi/`、`DIPI_*`、`User-Agent: dipi/...` 等；
   - 读旧名（`.pi/`、`PI_*`）并输出 deprecation warning，写入只走新名；
   - 增加迁移命令/自动复制配置（需另评估是否需要 `dipi migrate`）。
2. 清理版本：
   - 删除所有旧名读取、兼容测试和 warning，达到零 Pi 痕迹；
   - 验收 grep 通过。

优点：用户可平滑迁移，最终仍能完全消除。  
缺点：过渡版本仍暂时包含 Pi 兼容字符串，需要两个发布周期。

### 选项 C：永久兼容别名（不推荐）

保留 `.pi/`、`PI_*` 长期可读。永远无法达到“消除痕迹”的最终目标，只适用于外部生态强依赖且不能迁移的情况。

**建议**：如果当前主要是你本机/内部使用且可接受手动迁移，选 A；如果有不确定的外部用户/会话，选 B。无论 A/B，最终清理阶段都执行相同的零痕迹验收。

## 5. 分阶段执行计划

### Phase 0：基线与决策

- 固化当前 grep 基线（第 2 节）。
- 决定 A/B 兼容策略。
- 确认“消除痕迹”的验收范围是否包含：git 历史、文档历史、协议格式、provider 头。默认只要求当前工作树 + 运行时输出，不改 git 历史。

### Phase 1：低风险文案/品牌清理（不改行为结构）

- `context.rs` preamble: `running inside pi` → `running inside dipi`；docs 段改写为 dipi 文档说明或删除该段。
- `cli.rs` help 描述改为 `dipi - AI coding assistant` 之类，不再提 Pi。
- `session.rs` HTML 标题 `Pi Session` → `dipi Session`；错误信息 `not a valid pi session` → `not a valid session file`。
- 注释中的 `Mirrors Pi...` / `Match Pi...` 改为中性描述或删除。
- README/DECISIONS/PROGRESS/SUMMARY/PARITY 等文档统一改写；PARITY.md 可删除或改名为与 Pi 无关的内部兼容矩阵（若保留历史来源说明需确认与目标冲突）。
- 更新相关快照/golden 测试与断言。

### Phase 2：命名与配置迁移（主要破坏点）

推荐映射：

| 旧 | 新 |
|---|---|
| 项目目录 `.pi/` | `.dipi/` |
| `.pi/settings.json` / `.pi/mcp.json` | `.dipi/settings.json` / `.dipi/mcp.json` |
| `.pi/skills` / `.pi/prompts` | `.dipi/skills` / `.dipi/prompts` |
| `.pi/SYSTEM.md` / `.pi/APPEND_SYSTEM.md` | `.dipi/SYSTEM.md` / `.dipi/APPEND_SYSTEM.md` |
| `PI_CODING_AGENT_DIR` | `DIPI_AGENT_DIR` |
| `PI_CODING_AGENT_SESSION_DIR` | `DIPI_SESSION_DIR` |
| `PI_TUI_ESC_TIMEOUT` | `DIPI_TUI_ESC_TIMEOUT` |
| `PI_SESSION_ID` / `PI_SESSION_FILE` | `DIPI_SESSION_ID` / `DIPI_SESSION_FILE` |
| `PI_PROVIDER` / `PI_MODEL` / `PI_REASONING_LEVEL` | `DIPI_PROVIDER` / `DIPI_MODEL` / `DIPI_REASONING_LEVEL` |

（脚本工具注入变量改名会影响用户脚本，属于主要兼容风险；若选 B，过渡版本可同时注入新旧变量并告警，最终版本只留 `DIPI_*`。）

同时：
- 集中定义常量，避免字符串散落多处（当前 `home_dir`、`.pi` 拼接等已有重复）。
- 若选 B：新增旧路径/旧 env 的兼容读取模块，统一标记 deprecated；测试覆盖“读旧写新 + warning”。
- 若选 A：直接删除旧路径/旧 env，更新所有测试与 README。

### Phase 3：Provider 身份头

- 改为 dipi 身份：
  - `User-Agent: dipi/{version} (os; rust; arch)`
  - OpenRouter：`X-OpenRouter-Title: dipi`，`HTTP-Referer` 项目地址（如 `https://github.com/Jnchk/dipi`，需确认）
  - OpenCode：`x-opencode-client: dipi`
  - NVIDIA：`X-BILLING-INVOKE-ORIGIN` 改为 dipi 可接受值或移除（**需按 NVIDIA 规则验证**）
- 新增/更新 `request_headers` 单测与 mock HTTP 捕获测试（断言 `dipi/` 前缀、无 `pi.dev`/`pi` 值）。
- 风险说明：若某 provider 明确要求 Pi 归属/白名单，去掉可能导致计费/配额/访问变化；若验证不通过，需要单列为“无法消除的 provider 必需项”并请 owner 决策，不能静默保留。

### Phase 4：会话格式与协议

- 保留现有 JSONL 会话格式的兼容读取能力（字段本身不含 Pi 品牌时不需要破坏旧会话）。
- 移除源码/错误/文档中对“Pi session”的命名，统一称 “dipi session format v3”（或内部兼容格式名）。
- 若决定连格式协议也去 Pi 化：
  - 定义新版本号/新 header 字段，实现旧格式只读迁移，输出新格式；
  - 更新 RPC/JSON 事件流文档与客户端版本协商；
  - 这属于大改，建议单独立项，不与文案清理混在一起。

### Phase 5：测试与夹具

- 删除 `load_pi_fixture_session` 中的硬编码绝对路径及 Pi 仓库相对路径：
  - 方案 1：在 dipi 仓库内放置自有的人工构造 session fixture（推荐自建，避免直接复制 Pi 文件的许可/来源问题）；
  - 方案 2：若必须用现有 fixture，先确认许可/归属，再放入固定目录并改名（不再出现 `pi` 路径）。
- 集成测试中 `PI_*` 断言/环境清理全部改为 `DIPI_*` 或 chdir 后的隔离环境。
- 新增零痕迹验收检查（脚本/CI）。

### Phase 6：文档与发布

- README 去掉 “reimplementation of Pi”，改为 dipi 自身定位、功能、配置路径。
- 处理 PARITY.md 与历史文档：删除/归档/改写，确保当前文档与代码一致。
- 发布说明记录破坏性变更（若选 A）或 deprecation（若选 B）。
- 按项目规则完成验证、release 构建、部署 `~/.me/bin/dipi`、更新 `PROGRESS.md`/`SUMMARY.md`/`DECISIONS.md`（更新时同样不引入 Pi 痕迹）。

## 6. 验收标准

### 6.1 静态验收

在仓库根目录（排除 `target/`、`.git/`）执行，结果应为空：

- `rg -n '\bPi\b'`
- `rg -n '\bpi\b'`（需人工复核纯大小写/词边界规则，避免误伤未来新增单词）
- `rg -n '\bPI_[A-Z0-9_]+'`（注意 `DIPI_` 不应命中词边界 `PI_`）
- `rg -n '\.pi(/|\b)'`
- `rg -n 'pi\.dev|packages/coding-agent|mariozechner'`

### 6.2 运行时验收

- `dipi --help` / `--version` 无 Pi 字样。
- 捕获一次模型请求：`User-Agent` 以 `dipi/` 开头，无 `pi.dev`、`x-opencode-client: pi`、`X-BILLING-INVOKE-ORIGIN: Pi`（若 Phase 3 验证通过）。
- 系统提示导出无 `running inside pi` / `Pi documentation` 字样。
- HTML 导出标题为 dipi。
- `.dipi/` 项目配置优先加载；若选 B 过渡版，`.pi/` 可加载并输出 warning；最终清理版 `.pi/` 不再生效。
- 会话创建/恢复/fork/compact/export 正常，旧会话迁移覆盖测试通过。
- 全部测试通过：
  `cargo fmt --all -- --check`
  `cargo clippy --workspace --all-targets --offline`
  `cargo test --workspace --offline`
  `cargo build --release --offline`
- 部署后 `~/.me/bin/dipi --version`。

## 7. 风险与待确认项

1. **是否允许破坏 Pi 兼容**：`.pi/`、`PI_*`、旧会话格式、RPC/JSON 协议、provider 头是否必须继续兼容？决定选 A/B/C。
2. **Provider 归属头**：OpenRouter/NVIDIA/OpenCode 是否接受 dipi 身份；尤其 NVIDIA `X-BILLING-INVOKE-ORIGIN` 的规则需要单独查证和实测。
3. **文档历史**：是否删除 PARITY.md / 重写所有历史文档？历史 git 提交保留 Pi 字样是否可接受（本方案不改 git 历史）。
4. **测试 fixture 来源**：不能直接依赖本机 Pi 仓库路径；是否允许复制 Pi fixture（需确认版权/许可）还是改写为自建 fixture。
5. **协议格式阈值**：若要求 JSONL/RPC 协议本身也完全不再是 Pi 兼容格式，需要独立协议版本设计，工作量和破坏性都显著更大。

## 8. 推荐最小可行路线

1. 先执行 Phase 1 + Phase 5 + Phase 6 的纯文案/文档/测试路径清理（风险最低）。
2. 再按 A/B 决定 Phase 2/3 破坏性迁移；优先在过渡版同时支持新主名与旧名，随后删除旧名。
3. Phase 4 只做“命名中立化”，除非明确要求，不重写会话/RPC 协议。
4. 每阶段完成后运行零痕迹 grep 与完整测试；最终清理版本以零 grep 命中作为完成门槛。
