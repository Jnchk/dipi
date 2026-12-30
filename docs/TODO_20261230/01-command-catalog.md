# 修复 01：内置命令目录与 `/help` 文案单一来源（command catalog）

Status: 已修复（在 `dipi-for-web` 工作副本），patch 已导出并验证可干净应用到 `dipi/` HEAD `c696052`。
- Patch：`dipi-work/patches/01-command-catalog.patch`（`git format-patch` 格式，含提交信息与 docs 更新）
- 工作副本提交：`dipi-for-web` 分支 `web-fixes` commit `aa21081`
- 应用：`git -C dipi apply /path/to/01-command-catalog.patch`（依赖：无；先于 02 应用）

## 问题

内置命令目录/文案分散且已经不一致：

1. 补全清单只在 Rust 常量 `dipi-client::presentation::command_list::builtin_commands()`
   （原 `command_list.rs:14-49`，23 项）。
2. `get_commands` RPC 只返回 prompt templates / skills / MCP prompts
   （`context.rs:137-166`、`agent.rs:2211-2245`、`modes.rs:929-935`），不含内置命令。
3. TUI dispatch 还支持未进补全的命令/别名：`/copy`（`tui.rs:5206`）、`/find`（:5278）、
   `/find-next` `/find-prev`（:5305）、`/exit`（:5327）、`/file`（:5373）、`/rename`（:5519）、
   `/mcp:<server>:<prompt>`。
4. `/help` 文案是 `tui.rs:5171` 另一份硬编码字符串（列了 `/copy` 与
   `/mcp:<server>:<prompt>`，但补全里没有 `/copy`、`/find*`、`/exit`）。

可见不一致：`/copy` 可用且 `/help` 有，但 `/` 补全不提示。对非 Rust 前端（dipi-web 的 TS
客户端）是协议缺口：拿不到内置命令清单/描述/`/help` 文案，只能再抄一份。

## 修改方案

1. **命令目录下沉到 `dipi-core`**（保持依赖方向：`dipi-core` 不依赖 `dipi-client`）：
   新增 `crates/dipi-core/src/commands.rs`，定义 `BuiltinCommand { name, description,
   usage, aliases, completable, help_visible }` 的 `BUILTIN_COMMANDS` 表，内容：
   - 23 个可补全命令（名称与描述逐字保留）；
   - `/copy`（`completable: false`, `help_visible: true` —— 保持它出现在 `/help` 但不在补全）；
   - `/find`、`/find-next`、`/find-prev`（`completable: false`, `help_visible: false`，
     保持只在 dispatch 支持）；
   - 别名：`name.aliases=["rename"]`、`attach.aliases=["file"]`、`quit.aliases=["exit"]`；
   - `help_text()` 由目录生成，逐字维持原 `/help` 文案（Commands 行 + Hints 行），并用单测锁死。
2. **`dipi-client::presentation::command_list` 复用目录**：`builtin_commands()` 映射
   `BUILTIN_COMMANDS` 中 `completable` 项；新增 `help_text()` 转发。
3. **`get_commands` 返回单一来源数据**：
   - `dipi-core::agent::get_commands` 在列表前部追加内置项
     `{name, description, source:"builtin", aliases, completable}`，后面照旧接
     templates/skills/MCP prompts；
   - `modes.rs` 的 `get_commands` 响应增加 `helpText`（与 TUI `/help` 同一份）。
4. **TUI `/help` 改用共享函数**：`tui.rs` `/help` 分支调用
   `dipi_client::presentation::command_list::help_text()`。
5. **兼容性**：旧 TUI + 新 serve（补全按 value 去重跳过重复 builtin，行为不变）；
   新 TUI + 旧 serve（本地 `builtin_commands()` 兜底，完整）；旧客户端忽略新增字段；无协议破坏。
6. **文档同步**（同一 patch 内）：`README.md`、`DECISIONS.md`、`SUMMARY.md`、`PROGRESS.md` 均补条目。

## 动手点（逐文件）

基线：dipi HEAD `c696052`。提交：`aa21081`（`dipi-for-web` `web-fixes`）。

| 文件 | 改动 |
|---|---|
| `crates/dipi-core/src/commands.rs` | **新增**（303 行）：`BuiltinCommand`、`HINTS_TEXT`、`MCP_PROMPT_USAGE`、`BUILTIN_COMMANDS`（23 可补全 + copy + find/find-next/find-prev + aliases）、`builtin_commands()`、`help_text()`、3 个单测（目录 23 项/无空描述/别名冲突、`help_text()` 逐字相等）。 |
| `crates/dipi-core/src/lib.rs` | 加 `pub mod commands;`。 |
| `crates/dipi-client/src/presentation/command_list.rs` | 删除原 23 项 `entries` 数组；`builtin_commands()` 改为从 `dipi_core::commands::BUILTIN_COMMANDS` 过滤 `completable` 映射为 `AutocompleteItem`；新增 `help_text()`。 |
| `crates/dipi-core/src/agent.rs`（`get_commands` ~:2211） | `commands` 初始为 builtin 项 JSON（`name`/`description`/`source:"builtin"`/`aliases`/`completable`），再 `extend(resources.commands_json())`，MCP prompts 逻辑不变。 |
| `crates/dipi-client/src/modes.rs`（`get_commands` ~:929） | 响应从 `{"commands": commands}` 变为 `{"commands": commands, "helpText": crate::presentation::command_list::help_text()}`。 |
| `crates/dipi-cli/src/tui.rs`（`/help` ~:5169） | 硬编码字符串替换为 `self.info(dipi_client::presentation::command_list::help_text(), "info")`。 |
| `README.md` | RPC 段落补充：`get_commands` 含 builtin（`source:"builtin"`、`aliases`、`completable`）与 `helpText`；目录单一定义在 `dipi-core::commands`。 |
| `DECISIONS.md` | 新增「Built-in command catalog single source (2026-12-30)」条目（决策与兼容说明）。 |
| `SUMMARY.md` / `PROGRESS.md` | 新增对应中文/英文记录（内容与验证命令）。 |

## 验证（在 `dipi-for-web` 中执行，全部通过）

```sh
cd /home/jinchk/jinchk/dipi-work/dipi-for-web
cargo fmt --all -- --check                 # 通过
cargo clippy --workspace --all-targets --offline   # 通过（无警告）
cargo test --workspace --offline           # 全通过（含 commands.rs 3 个单测、command_list 既有测试、TUI /help 测试）
cargo build --release --offline            # 通过
bash scripts/check_legacy_brand.sh         # clean
```

补丁应用验证（在 `/tmp/apply-check` 的 dipi 克隆上，不动 `dipi/`）：
`git apply --check 01-command-catalog.patch` 与 `git apply` 均成功（与 02 顺序应用成功）。

## 回滚

`git revert aa21081`（或 `git apply -R 01-command-catalog.patch`）。无数据/协议破坏；
`get_commands` 恢复只返回 templates/skills/MCP prompts，`/help` 恢复原硬编码字符串。

## 对 dipi-web 的影响（后续）

- 缺口 1 修好后，`get_commands` 可直接提供内置命令目录与 `helpText`；dipi-web 可优先消费服务端数据，
  保留 TS 常量作为旧 serve 的 fallback；fixture-gen（3A）的 `commands.json` 用例可直接对比此响应。
