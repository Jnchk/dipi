# 两个前置缺口的详细修复方案（暂不实施）

Status: 修复设计文档（2026-12-30）。用户已决定**本轮不修**（Web 端先按 5A 用 TS 等价实现 + 契约测试），本文供以后实施时直接照做。只做文档，不改代码。
背景与证据见 `dipi-web-ui-prerequisite-gaps-issue.md`。基于 dipi HEAD `c696052`。

---

## 缺口 1：内置命令目录与 `/help` 文案分散在客户端，无单一来源

### 1.1 现状回顾（证据）

- 补全清单：`crates/dipi-client/src/presentation/command_list.rs:14-49` `builtin_commands()`（23 项）。
- TUI dispatch 还支持未进补全的命令/别名：`/copy`（`tui.rs:5206`）、`/find`（:5278）、`/find-next` `/find-prev`（:5305）、`/exit`（:5327）、`/file`（:5373）、`/rename`（:5519）、`/mcp:<server>:<prompt>`（`/help` 文案提到，处理在 `/mcp` 分支 :5566 附近）。
- `/help` 文案：`tui.rs:5171` 硬编码字符串（与补全清单不一致：有 `/copy`、`/mcp:<server>:<prompt>`，没有 `/find*`、`/exit`）。
- `get_commands` RPC 只返回 prompt templates / skills / MCP prompts（`context.rs:137-166`、`agent.rs:2211-2245`、`modes.rs:929-935`）。
- TUI 本地合并：`tui.rs:3264-3288` `apply_commands_data`（`builtin_commands()` + RPC 列表按 value 去重）。

### 1.2 目标

1. 命令目录/描述/别名/是否可补全/`/help` 文案**单一来源**；
2. 旧 TUI + 新 serve、新 TUI + 旧 serve、Web + 新 serve 均正常；
3. 不破坏现有 `get_commands` 消费方（TUI + 任何外部脚本）。

### 1.3 设计（推荐方案 A'：命令表放 dipi-core + `get_commands` 扩展）

**依赖方向**：`dipi-core` 不能依赖 `dipi-client`；`dipi-client` 已依赖 `dipi-core`。因此常量下沉到 `dipi-core`，`dipi-client::presentation::command_list` 改为 re-export，TUI/现有测试引用路径不变。

#### 步骤 A：新增 `crates/dipi-core/src/commands.rs`（并在 `lib.rs` `pub mod commands;`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinCommand {
    pub name: &'static str,          // 不带斜杠，如 "help"
    pub description: &'static str,
    pub aliases: &'static [&'static str],  // 如 ["rename"] 属于 "name"；["file"] 属于 "attach"
    pub completable: bool,           // 是否进入 `/` 补全列表
}

pub const BUILTIN_COMMANDS: &[BuiltinCommand] = &[ ... ]; // 见下表
pub fn builtin_commands() -> &'static [BuiltinCommand];
pub fn help_text() -> String;   // 由 BUILTIN_COMMANDS 生成 "Commands: ..." 行
pub const HINTS_TEXT: &str = "Enter send/steer · ..."; // 抽取 tui.rs /help 第二行 hints（可从 tui.rs:5171 的 Hints 段复制，去掉与命令相关的重复）
```

建议的目录内容（`completable=true` 的 23 项保持现有 name/description 原文不动）：

| name | 可补全 | aliases | 说明 |
|---|---|---|---|
| help, clear, new, cd, cwd, sessions, resume, delete, model, models, thinking, compact, context, name, workspace-name, attach, detach, session, skills, mcp, reload, reconnect, quit | 是 | name 另含 `rename`；attach 另含 `file` | 23 项，description 与 `command_list.rs` 原文逐字一致 |
| copy | 否 | — | 仅 dispatch 支持（`tui.rs:5206`） |
| find | 否 | — | `tui.rs:5278` |
| find-next, find-prev | 否 | — | `tui.rs:5305` |
| exit | 否 | `quit` 别名方向：`quit` 也可含 `exit` 作为 alias（二选一，建议 exit 作为 quit 的 alias 且 completable 由 quit 控制） | `tui.rs:5327` |
| `mcp:<server>:<prompt>` | 否 | — | 动态命令形式；在 `/help` 文案中说明；不进静态表 |

- `/help` 生成规则（与现文案保持一致，避免行为漂移）：
  - 第一行 `Commands: ` + 可补全项按现顺序拼 `/name` + 参数占位（`new [dir]`、`cd [dir]`、`resume [n|id|path]`、`delete [n|id|path]`、`model [pattern]`、`thinking [level]`、`compact [instructions]`、`name <name>`、`workspace-name [name|-]`、`attach <path>`、`detach [n]`、`mcp [prompts]`、`mcp:<server>:<prompt> [key=value ...]`）+ 隐藏命令 `/copy`（是否显示可终定）。
  - 可用 `BuiltinCommand { usage: &'static str }` 字段存参数占位，避免在 `help_text()` 里再写一套表。
  - 第二行 Hints 原样保留 `tui.rs:5171` 的 Hints 文本（具名常量）。
- `dipi-client/src/presentation/command_list.rs`：
  - `pub use dipi_core::commands::{builtin_commands, help_text, ...}` 或保留旧函数签名做薄包装：
    ```rust
    pub fn builtin_commands() -> Vec<AutocompleteItem> {
        dipi_core::commands::builtin_commands().iter()
            .filter(|c| c.completable)
            .map(|c| AutocompleteItem { value: c.name.into(), label: c.name.into(), description: c.description.into(), is_dir: false })
            .collect()
    }
    ```
    这样 TUI 现有调用点（`tui.rs:2397, 3265, 15613`）零改动。

#### 步骤 B：扩展 `get_commands` 响应

- `agent.rs:2211-2245` `get_commands()`：把内置命令加入返回数组（放最前），每项：
  ```json
  {"name":"help","description":"Show available slash commands and hints","source":"builtin","aliases":["rename"],"completable":true}
  ```
  - 非补全项同样返回（`completable:false`），让客户端有完整目录；`mcp:<server>:<prompt>` 不入静态项（动态形式写在 helpText 里）。
- `modes.rs:929-935` `get_commands` 响应：
  ```json
  {"commands":[...],"helpText":"Commands: ...\nHints: ..."}
  ```
  - 向后兼容：旧客户端只看 `commands` 字段（忽略未知字段 `helpText`）。
- `mcp` prompts 的 JSON 项保持原字段（name/description/source/sourceInfo）。

#### 步骤 C：TUI 消费

- `tui.rs:5171` `/help` 输出：改为 `dipi_client::presentation::command_list::help_text()`（同源生成，避免 async 依赖）；或若 RPC 的 `helpText` 已到达则直接用（二选一；推荐本地生成同源函数，简单且离线可用）。
- `apply_commands_data`（`tui.rs:3264-3288`）：保持现有合并逻辑（`builtin_commands()` + 服务端列表按 value 去重）——新 serve 返回的 builtin 与本地相同 value → 跳过，无重复；旧 serve 不返回 builtin → 本地列表仍完整。若要彻底单一来源，可在新 serve 响应带 `"builtinIncluded": true` 时跳过本地 builtin（可选，不作为必须）。
- `/help` 文案测试（`tui.rs:17837` 断言含 `/reconnect`）更新为对比 `help_text()`。

#### 步骤 D：兼容矩阵与测试

| 组合 | 行为 |
|---|---|
| 旧 TUI + 新 serve | TUI 本地 builtin + server 返回 builtin 重复项按 value 去重 → 与现在一致 |
| 新 TUI + 旧 serve | `apply_commands_data` 得到 templates/skills/mcp，本地补全 builtin 兜底 → 与现在一致 |
| Web + 新 serve | 直接使用 `commands` + `helpText`（包含 builtin/aliases/completable） |
| 脚本只看 `commands` | 多出 builtin 项（预期变更，已在 DECISIONS 记录） |

测试：`dipi-core` 单测（目录项数/描述非空/alias 无冲突/`help_text` 含 23 项与 `/copy` 等）、`modes` 单测（`get_commands` 返回 builtin + helpText）、TUI 单测（旧响应 fallback、新响应不重复、`/help` 文本）、可选 CLI 快照。

工作量：约 0.5–1 人日（主要是整理目录表与测试）。

### 1.4 备选方案

- **方案 B**：不动 `get_commands`，新增只读 RPC `get_ui_meta` 返回 builtin/helpText/hints/附件限制/链接白名单。兼容风险最小，但多一个协议面；`get_commands` 仍缺内置命令。若同时要放附件限制等常量，B 更整齐；否则 A' 更直接。
- **方案 C**（当前选择）：不修，Web 端 TS 常量 + fixture 契约测试（见 `dipi-web-ui-frontend-details.md` §2）。

### 1.5 回滚

- 命令表迁到 dipi-core 后，dipi-client 仍导出同名函数，TUI 行为不变；回滚仅需还原 `get_commands` 的响应扩充与 `commands.rs`（或保留 `commands.rs` 只恢复旧响应）。

---

## 缺口 2：附件/提示词大小限制只在客户端校验

### 2.1 现状回顾（证据）

- 常量：`crates/dipi-client/src/presentation/attachments.rs:7-11`（`MAX_IMAGE_BYTES=10MiB`、`MAX_TEXT_BYTES=512KiB`、`MAX_PROMPT_FRAME_BYTES=32MiB-64KiB`）。
- 客户端校验：`load_attachment`（图片超限报错；文本 `take(512KiB+1)` 截断，`attachments.rs:88-130`）；TUI `validate_prompt_payload_size`（`tui.rs:5875-5906`：图片原始/编码后超限报错、整帧估值超限报错）。
- 服务端无校验：`modes.rs:561-583` `prompt`（以及 `584-635` `steer`/`follow_up`）→ `parse_images`（`modes.rs:207-228`）只检查 base64 `data` 非空；`agent.rs` 的 `submit`/`prompt` 无大小检查。
- 传输层：WS 单帧 32MiB（`server.rs:115`、`ws.rs:138`）；embedded/UDS 无此帧上限。
- 调用路径：`modes::dispatch_command` 同时被 `server.rs`（WS/UDS serve）、`backend.rs:362`（embedded 本地 backend）、`modes.rs:1191`（RPC/GUI 用）使用 → 在这里加校验可以一次覆盖所有客户端路径（**已核实**）。

### 2.2 目标与语义边界（重要）

| 项 | 客户端（现状） | 服务端新增 |
|---|---|---|
| 单张图片 > 10 MiB | 拒绝（含 name/raw 大小文案） | **拒绝**（只能按 base64 长度判断：`prompt.images[i].data`） |
| 文本文件 > 512 KiB | **截断**（`truncated=true`，不报错） | 无法判断（`message` 里已是截断后的 `<file>` 文本），**不加** `message` 长度限制 |
| 整帧估值 > `32MiB-64KiB` | 拒绝 | **拒绝**（`message` + 各图片 base64 长度 + 固定 JSON 余量） |
| 普通长 prompt（无附件） | 只受整帧限制 | 只受整帧限制；不新设 512KiB 之类的 message 限制（避免误伤） |

### 2.3 设计

#### 步骤 A：共享校验函数（`crates/dipi-client/src/presentation/attachments.rs`）

```rust
/// 单张图片 base64 长度上限（与 MAX_IMAGE_BYTES 对应）。
pub fn max_image_base64_len() -> usize { base64_encoded_len(MAX_IMAGE_BYTES) }

/// 估算 base64 字符串解码后的原始字节数（用于错误文案里的尺寸）。
pub fn base64_decoded_len(b64_len: usize) -> u64 {
    // decoded = b64_len / 4 * 3 - padding（padding 最多 2，按保守值或忽略 padding 取上界）
    ((b64_len as u64).saturating_add(3) / 4 * 3).min(...) // 具体实现需与 base64 解析误差对齐 ±2 字节
}

/// 校验 prompt.images 数组（每项需有 "data": string；其他字段忽略）。
pub fn validate_prompt_images(images: &serde_json::Value) -> Result<(), String> {
    // 非数组/缺 data 的行为保持与 parse_images 一致（由 parse_images 报原错误），
    // 本函数只做已存在且非空 data 的尺寸校验。
    // 错误文案（与服务端/客户端统一）：
    //   format!("Image attachment is too large (base64 {} > max {}); compress or remove it before sending", fmt(b64_len), fmt(max_b64))
}

/// 估算并校验整个 prompt 请求帧大小。
pub fn validate_prompt_payload(message: &str, images: &serde_json::Value) -> Result<(), String> {
    // total = message.len() + 2048 + Σ(128 + mimeType.len() + data.len())
    // 超限：format!("Prompt too large after base64 encoding (~{} > {}); compress or remove attachments",
    //               fmt(total), fmt(MAX_PROMPT_FRAME_BYTES))
}
```

- 文案中的 `fmt` 复用 TUI 现有 `format_file_size` 逻辑（在 `attachments.rs` 新增 `pub fn format_file_size(bytes: u64) -> String`，TUI 改为调用它，保证同一格式化）。
- TUI 的 `validate_prompt_payload_size` 改为调用这些共享函数（保留额外用 `PendingImage.name/size` 生成的更详细错误？**决定**：统一用共享的通用文案，去掉 name 差异，避免服务端/客户端文案不一致；或共享函数接受可选 `name` 参数，TUI 传 name、服务端不传 → 文案 `Image {name} is too large...` vs `Image attachment is too large...` 两种。推荐：共享函数签名
  ```rust
  pub fn validate_prompt_images_named(images: &[(Option<&str>, &str)]) -> Result<(), String>
  ```
  文案模板：有 name 时 `Image <name> is too large (...)`，否则 `Image attachment is too large (...)`。两处都调用它。

#### 步骤 B：服务端拦截（`crates/dipi-client/src/modes.rs`）

- 在 `"prompt"` 分支（:561）`parse_images` 之后、`session.submit` 之前：
  ```rust
  if let Err(e) = validate_prompt_images(value.get("images")) { return Err(err(e)); }
  if let Err(e) = validate_prompt_payload(&message, value.get("images")) { return Err(err(e)); }
  ```
- `"steer"`（:584）与 `"follow_up"`（:610）分支同样校验（这两个也带 `message` + `images`）。
- 覆盖范围（已核实调用点）：WS/UDS serve（`server.rs:1224,1350,1370,1394,1419` → `modes::dispatch_command`）、embedded 本地 backend（`backend.rs:362`）、RPC 模式（`modes.rs:1191`）。
- 也建议在 `agent.rs::submit`/`prompt` 加一层防御性校验？**不加**（保持 core 不依赖 client 侧的 `presentation` 常量；若 future 需要在 core 加，需把常量下沉到 core——列为可选项，不在本次范围）。

#### 步骤 C：TUI/Rust 客户端保留提前校验

- TUI `validate_prompt_payload_size` 继续保留（体验：发送前在本机报错，无需等 RPC 往返），但改为调用共享函数，文案统一。
- `load_attachment` 不变（文本截断/图片拒绝语义）。

#### 步骤 D：测试

- `attachments.rs` 单测：边界（恰好 `MAX_IMAGE_BYTES` 通过、+1 字节拒绝；`base64_decoded_len` 与真实 base64 解码长度误差 ≤2；多图片合计超 `MAX_PROMPT_FRAME_BYTES` 拒绝；空 images/缺 images 通过）。
- `modes.rs` 单测（或集成测试）：构造 `prompt` 请求：
  - 超大 base64 图片 → 返回 `success:false`、`command:"prompt"`，错误文案与 TUI 相同；`session` 未被污染（无新消息、不进入 streaming）；
  - `steer`/`follow_up` 同样拒绝；
  - 正常大小通过，行为不变；
  - 旧测试更新（若有依赖“服务端不拒绝”的用例）。
- `cargo fmt/clippy/test --workspace --offline` 全绿。

### 2.4 兼容性

- 正常 TUI/旧客户端已受同等限制 → 无行为变化；异常大 payload 会从“被接受”变为“被拒绝”（预期）。
- 无协议/schema 变更，错误响应沿用现有 `response_error` 形状。
- 本地 UDS / embedded 路径也获得同样校验（行为统一）。

### 2.5 备选与回滚

- **方案 B**（不推荐）：只把常量/规则以文档或 `get_ui_meta` 下发给 Web，服务端不校验 → 不解决绕过与多端不一致。
- **方案 C**（当前选择）：不修，Web 端 TS 复刻 + fixture 契约测试。
- 回滚：删除 `modes.rs` 两处调用即可（共享函数保留无副作用）；风险极低。

工作量：约 0.5–1 人日（含测试与文案统一）。

---

## 3. 两项修复的落地顺序建议（以后做时）

1. 先做缺口 2（独立、低风险、收益明确）；跑全量测试 + PTY/WS 冒烟。
2. 再做缺口 1（涉及 `dipi-core` 新模块 + 响应扩展 + TUI `/help` 改同源）；同步更新 `README.md`（`get_commands` 响应字段）、`DECISIONS.md`、`PROGRESS.md`、`SUMMARY.md`。
3. 两项都会改变 dipi 侧协议/行为 → 完成后 dipi-web 需要同步：
   - 缺口 1 后：`commands.ts` 可直接消费 `get_commands` 的 `commands`/`helpText`，fixture 相应更新；
   - 缺口 2 后：Web 可依赖服务端报错文案，TS 侧只需体验性预校验（或保留同源常量）。
