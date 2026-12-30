# 修复 02：服务端校验提示词/附件大小（prompt payload validation）

Status: 已修复（在 `dipi-for-web` 工作副本），patch 已导出并验证可干净应用到 `dipi/` HEAD `c696052`（需先应用 01）。
- Patch：`dipi-work/patches/02-prompt-payload-validation.patch`（`git format-patch` 格式，含 docs 更新）
- 工作副本提交：`dipi-for-web` 分支 `web-fixes` commit `eaebbd3`（基于 `aa21081`）
- 应用：`git -C dipi apply /path/to/01-command-catalog.patch && git -C dipi apply /path/to/02-prompt-payload-validation.patch`

## 问题

附件/提示词大小限制只在客户端执行，服务端没有校验：

1. 限制常量在客户端 crate：`crates/dipi-client/src/presentation/attachments.rs:7-11`
   （图片 `MAX_IMAGE_BYTES = 10 MiB`、文本 `MAX_TEXT_BYTES = 512 KiB`、整帧
   `MAX_PROMPT_FRAME_BYTES = 32 MiB - 64 KiB`）。
2. 客户端校验：`load_attachment`（图片超限报错；文本按 512 KiB **截断**，不是报错，`attachments.rs:88-130`）；
   TUI `validate_prompt_payload_size`（`tui.rs:5875-5906`）在发送前校验。
3. 服务端无校验：`modes.rs:561-583` `prompt`（以及 `steer` :584、`follow_up` :610）只把
   `images` 交给 `parse_images`（`modes.rs:207-228`，仅检查 base64 `data` 非空），
   `session.submit` / `agent.rs` 无大小检查。
4. 唯一上限：WebSocket 单帧 32 MiB（`server.rs:115`、`ws.rs:138`，超限直接断开）；
   本地 UDS / embedded 路径没有帧上限。
5. 影响：任何客户端可发送 >10 MB 图片（32 MiB 内通过）；多客户端规则/文案各自实现易漂移；
   文案无法统一（TUI 显示带文件名的 `Image <name> is too large ...`）。
6. 语义边界：文本 512 KiB 是客户端截断（`<file>` 块已拼进 `message`），服务端无法从 `message`
   区分截断附件与普通长 prompt，因此**不新增** message 长度限制；`prompt.images` 只有
   `data` 与 `mimeType`（无原始 size），服务端按 base64 长度换算判定。

## 修改方案

1. 在 `presentation::attachments` 增加共享校验函数（规则与客户端同源，常量复用）：
   - `max_image_base64_len()`（`base64_encoded_len(MAX_IMAGE_BYTES)`）；
   - `base64_decoded_len(b64_len)`（4→3 字节近似）；
   - `validate_prompt_images(Option<&Value>)`：数组内每项取 `data`（非空）检查 base64 长度 ≤ 上限，
     超限报错 `Image [<name> ]attachment is too large (base64 ... / raw ~...; max 10 MB raw, ... base64); compress or remove it before sending`
     （有 `name` 字段时带上文件名；TUI 仍保留自己的带名详细文案，规则一致）；
   - `estimate_prompt_frame_bytes(message, images)`（`message.len()+2048` + 每图 `data/mimeType/name + 128`）；
   - `validate_prompt_payload(message, images)`：先校验图片，再校验整帧估值 ≤ `MAX_PROMPT_FRAME_BYTES`，
     超限报错 `Prompt too large after base64 encoding (~... > ...); compress or remove attachments`。
2. 在 `modes::dispatch_command` 的 `prompt`、`steer`、`follow_up` 三个分支中，取到 `message` 之后、
   `parse_images` 之前调用共享校验（经 `validate_prompt_request(&message, &value)`），失败返回
   现有 `response_error(id, command, msg)`。覆盖路径已核实：WS/UDS serve（`server.rs` 各入口）、
   embedded 本地 backend（`backend.rs:362`）、RPC 模式（`modes.rs:1191`）都走 `dispatch_command`。
3. TUI 客户端保留发送前提前校验（体验不变）；文本截断逻辑不变；不新增 message 长度限制。
4. **文档同步**（同一 patch 内）：README、DECISIONS、SUMMARY、PROGRESS 均补条目。

## 动手点（逐文件）

基线：dipi HEAD `c696052`。提交：`eaebbd3`（依赖 01 的 commit `aa21081`）。

| 文件 | 改动 |
|---|---|
| `crates/dipi-client/src/presentation/attachments.rs` | 新增 `use crate::presentation::session_text::format_file_size;`、`max_image_base64_len()`、`base64_decoded_len()`、`image_size_error()`、`validate_prompt_images()`、`estimate_prompt_frame_bytes()`、`validate_prompt_payload()`（约 90 行）；tests 新增 `prompt_validation_enforces_limits`（恰好上限通过、+1 字节拒绝、带/不带 name 文案、base64 换算、缺 images/非数组通过、超长 message 拒绝）。 |
| `crates/dipi-client/src/modes.rs` | 新增 `fn validate_prompt_request(message: &str, value: &Value) -> Result<(), String>`（调用 `validate_prompt_payload(message, value.get("images"))`）；在 `"prompt"`、`"steer"`、`"follow_up"` 三个分支的 `as_string(... "message")` 之后、`parse_images` 之前调用并 `return Err(err(e))`；tests 新增 `prompt_request_validation_rejects_oversized_images`（恰好上限通过、超限文案、`response_error` 形状 `type=response`/`command=prompt`/`success=false`/`id` 保留）。 |
| `README.md` | 附件段落补充：服务端同样校验 `prompt`/`steer`/`follow_up` 的图片 base64 上限与整帧估值上限，超限在入队前返回错误。 |
| `DECISIONS.md` | 新增「Server-side prompt payload validation (2026-12-30)」：为何加服务端兜底、为何不限制 message、文案差异。 |
| `SUMMARY.md` / `PROGRESS.md` | 新增对应记录（改动与验证命令）。 |

## 验证（在 `dipi-for-web` 中执行，全部通过）

```sh
cd /home/jinchk/jinchk/dipi-work/dipi-for-web
cargo fmt --all -- --check                 # 通过
cargo clippy --workspace --all-targets --offline   # 通过（无警告）
cargo test --workspace --offline           # 全通过（新增 attachments/modes 单测通过）
cargo build --release --offline            # 通过
bash scripts/check_legacy_brand.sh         # clean
```

补丁应用验证（`/tmp/apply-check` 的 dipi 克隆，不动 `dipi/`）：按 01 → 02 顺序 `git apply --check` 与 `git apply` 均成功。

## 行为与兼容性

- 正常 TUI 已受同等限制：服务端兜底不改变正常路径；仅异常大 payload 由“被接受”变为“被拒绝”。
- 无协议结构变化，错误响应沿用 `response_error`；本地 UDS / embedded 路径同样生效。
- 文案：服务端无客户端 `name`/`size` 字段时输出 `Image attachment is too large (...)`；
  若 `prompt.images` 未来带 `name` 字段则输出 `Image <name> is too large (...)`；
  TUI 发送前仍用原带文件名文案（规则一致，措辞略详）。
- 文本附件 512 KiB 截断仍只在客户端；服务端不新增 message 长度限制（仅受整帧 32 MiB-64 KiB 约束）。

## 回滚

`git revert eaebbd3`（或 `git apply -R 02-prompt-payload-validation.patch`）；B1 无副作用函数可保留，
风险极低。

## 备注（未做，可作为后续）

- 未把 TUI 的 `validate_prompt_payload_size` 改为调用共享函数（避免扩大 diff；当前规则一致）。
- 未改 `agent.rs` core 层（服务端拦截在 `modes.rs`，已覆盖 embedded/RPC/WS/UDS；若未来有绕过
  `dispatch_command` 的直接 `agent.submit` 调用，再把常量/校验下沉到 `dipi-core`）。
