# 修复 04：Web `/attach <服务器路径>` 读取 RPC（`read_attachment`）

Status: 已实现（在 `dipi-for-web` 工作副本），patch 导出并验证可干净应用到 `dipi/` HEAD `c696052`（需先应用 01、02、03）。
- Patch：`dipi-work/patches/04-read-attachment.patch`
- 工作副本提交：`dipi-for-web` 分支 `web-fixes` commit `30f4c0c`（基于 `c5ac1e3`）
- 应用：`git apply 01-command-catalog.patch` → `02` → `03` → `04`

## 问题

Web 端 `/attach <path>` 需要按 TUI 相同规则读取**服务器上的路径**（相对当前会话 cwd 或绝对路径/`~`）：图片 ≤10 MiB 转 base64 作为 `prompt.images`，文本文件 ≤512 KiB 截断后拼 `<file name="...">` 块。现有 `/ws` 命令无法满足：

- `read_file`（`modes.rs:398-445`）只允许 cwd 内路径（`canonicalize` 后必须 `starts_with(root)`），拒绝二进制（含 NUL），文本上限 512 KiB 返回 `content`（无 base64、无图片支持），且错误文案（`Cannot open ...`）与附件规则（`file not found:`、`binary file not supported:`、`image too large (max 10 MB):`）不同。
- 附件规则与错误文案在共享 `presentation::attachments::load_attachment`（`attachments.rs:68-130`），但此前只在客户端 Rust（TUI）里调用，服务端没有入口。

浏览器本地上传（文件选择/拖拽/粘贴）在 JS 侧用相同规则读取即可（dipi-web 已实现），不依赖此 RPC；但 `/attach <path>` 指向 nb 上的文件（可跨 cwd、可为图片）时必须有服务端读取入口。

## 修改方案

在 `dipi-client::modes` 增加一个薄封装 + 一条命令，复用既有 `load_attachment`，不改协议语义/存储：

1. `pub fn read_attachment_payload(cwd: &Path, requested: &str) -> Result<Value, String>`（`modes.rs`，放在 `read_workspace_file` 之后）：
   - 空白路径 → `Err("read_attachment requires path")`；
   - `cwd` 为空时回退进程当前目录；用 `dipi_core::config::normalize_path`（支持 `~`、相对/绝对、`..` 归一）解析；
   - 调用 `presentation::attachments::load_attachment`：
     - 图片 → `{kind:"image", name, mimeType, data(base64), size}`；
     - 文本 → `{kind:"text", name, content, size, truncated}`；
   - 错误原样返回（`file not found: ...`、`is a directory: ...`、`binary file not supported: ...`、`image too large (max 10 MB): ...` 等）。
2. `dispatch_command` 新增分支：
   ```rust
   "read_attachment" => {
       let Some(path) = as_string(&value, "path") else {
           return Err(err("read_attachment requires path".into()));
       };
       let cwd = session.cwd().await;
       match read_attachment_payload(&cwd, &path) {
           Ok(data) => Ok(response_success(id, "read_attachment", Some(data))),
           Err(e) => Err(err(e)),
       }
   }
   ```
   走 `modes::dispatch_command`，因此 WS/UDS serve、embedded backend、RPC 模式全部可用。
3. 单测 `read_attachment_payload_loads_text_and_images_with_shared_limits`：相对路径解析、文本/图片返回字段与大小、缺失/目录/二进制/空白路径错误。
4. 文档同步：`README.md`（命令表 + `read_attachment` 说明）、`DECISIONS.md`、`SUMMARY.md`、`PROGRESS.md`。

## 动手点（逐文件）

基线：dipi HEAD `c696052`；提交 `30f4c0c`。

| 文件 | 改动 |
|---|---|
| `crates/dipi-client/src/modes.rs` | 新增 `pub fn read_attachment_payload(cwd, requested)`（约 40 行，复用 `dipi_core::config::normalize_path` + `presentation::attachments::load_attachment`）；`dispatch_command` 在 `"read_file"` 分支后新增 `"read_attachment"` 分支；`tests` 新增 `read_attachment_payload_loads_text_and_images_with_shared_limits`。 |
| `README.md` | RPC 命令列表加 `read_attachment`；资源限制段落补充其行为（10 MiB 图片 base64、512 KiB 文本截断、错误文案复用）。 |
| `DECISIONS.md` | 新增「Web `/attach` server-path loader RPC (2026-12-30)」：为何不用 `read_file`、复用 `load_attachment`、浏览器本地文件仍走 File API。 |
| `SUMMARY.md` / `PROGRESS.md` | 记录实现与测试。 |

## 验证

`dipi-for-web` 中全部通过：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline     # 0 warning
cargo test --workspace --offline                     # 全通过（含新测试）
cargo build --release --offline                      # 通过
bash scripts/check_legacy_brand.sh                   # clean
```

- 新增测试 `modes::tests::read_attachment_payload_loads_text_and_images_with_shared_limits`：`notes.txt` 文本 `hello\n`（size 6）、`pic.png`（PNG magic → `image/png`、base64 前缀 `iVBORw0KGg`、size 正确）、`missing.txt` → `file not found:`、`.` → `is a directory:`、`bin.dat`（含 NUL）→ `binary file not supported:`、空白路径报错。
- Patch 应用验证（`/tmp/apply-check` 的 dipi 克隆，不动 `dipi/`）：01 → 02 → 03 → 04 顺序 `git apply --check`/`git apply` 全部成功。

## 回滚

`git revert 30f4c0c`（或 `git apply -R 04-read-attachment.patch`）。纯新增命令，无数据/协议破坏；回滚后 `read_attachment` 返回 `Missing command type`/未知命令错误，其余命令不受影响。

## 备注

- 限制与 TUI 完全一致（共用 `presentation::attachments` 常量与函数）；`read_file` 保持原语义（工作区浏览/限制）。
- 浏览器本地上传由 dipi-web 的 `src/lib/attachments.ts` 按同一套常量/错误文案实现（已与 Rust 做 fixture 契约测试）。
