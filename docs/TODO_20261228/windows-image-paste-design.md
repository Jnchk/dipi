# Windows TUI 图片粘贴（剪贴板截图）设计

Status: 设计草案（2026-12-28）。基线代码：`~/jinchk/pi-work/dipi-cell-diff`（`14442e5` + cell-diff 未提交改动）。

## 1. 现状（已核对代码）

- **任何平台都没有剪贴板图片读取**：TUI 只有把文本写入剪贴板的 OSC 52（`tui.rs:6904`），没有任何读剪贴板代码（Linux/macOS 也没有）。所以不是「Windows 缺了」而是这个功能整体未实现。
- 图片附件管线已经存在且是**客户端侧**加载：
  - `/attach <path>`（`tui.rs:3795`）→ `load_attachment`（`tui.rs:1631`）：按扩展名识别 png/jpg/jpeg/gif/webp/bmp，限制 10 MB，读文件后 base64 存入 `PendingImage { name, mime_type, data, size }`（`tui.rs:1586`）。
  - 发送时 `spawn_prompt`（`tui.rs:3833`）把 `pending_images` 转成 `{"data": base64, "mimeType": ...}` 放进 `prompt` 请求的 `images` 字段；服务端 `AgentSession` 转成 `ContentBlock::Image`，由各 provider 适配器发成 `image_url`/base64/`inlineData`。
  - 远端 Windows TUI 也走这条链路：图片在**客户端**读进内存、随 JSON 帧发给 nb 的 `dipi serve`，服务端无需改动。
- Windows 输入层（`tui.rs:388-700`）：`ENABLE_VIRTUAL_TERMINAL_INPUT` + `ReadConsoleW`；bracketed paste（`ESC[200~…ESC[201~`）文本粘贴可解析；`parse_escape`（`tui.rs:733`）只把粘贴内容当文本插入编辑器（`Key::Paste`）。Windows Terminal 自己拦截 Ctrl+V 并作为**文本**粘贴，不会把剪贴板里的位图交给应用。
- 依赖：`crates/dipi-cli/Cargo.toml:29` 已有 `windows-sys 0.61`，features 仅 `Win32_Foundation`、`Win32_System_Console`、`Win32_System_Threading`、`Win32_Storage_FileSystem`。

### 1.1 远端模式下「Windows 本地文件」的边界（补充澄清）

- **服务端工具读不到 Windows 文件**：`read`/`ls`/`glob`/`grep`/`edit`/`write`/`bash` 以及 `@` 文件补全、文件监听，全部在 nb 的 `dipi serve` 进程里执行，只能看到 Linux 文件系统。Windows TUI 只是薄客户端。
- **附件是客户端本地读的例外**：`/attach <path>` 在 TUI 进程（Windows 上就是 `dipi.exe`）里调用 `load_attachment`（`tui.rs:1631`）：图片 ≤10 MB 读成 base64；文本 ≤512 KB 读成 `PendingTextFile`（`tui.rs:3833` 处拼成 `<file name="...">` 随 prompt 发送）。所以**理论上** `/attach C:\Users\<you>\Pictures\Screenshots\xxx.png` 能读 Windows 本地文件并传给 nb 的模型，不需要服务端访问该路径。
- `/attach` 的已知交互坑（2026-12-28 实测）：`handle_slash_command` 用 `splitn(2, char::is_whitespace)` 取 `arg` 后 `.trim()`，**整行剩余文本都当路径**。输入 `/attach c:\Users\jinchk\probe.js 你能看到这个文件吗？` 会报 `Cannot open c:\Users\jinchk\probe.js 你能看到这个文件吗？: The system cannot find the file specified. (os error 2)`。此外 `attach_file` 不做去引号，资源管理器「复制为路径」带双引号也会失败。改进建议（待定）：① 剥掉首尾成对双引号；② 若末段含空白/非路径字符，只取第一个引号段或首个存在的文件前缀；③ 支持 `/attach <path> -- <message>` 或把附件命令独立于消息输入（附件 chip + 单独的 prompt 编辑器，本来就是现在 `pending_images` 的模型）。
- **本设计（剪贴板图片）不受此限制**：剪贴板在 Windows 客户端进程读取并编码，随 `prompt` 发到服务端，和 `/attach` 同一路径。若以后要模型直接读 Windows 文件（工具、`@` 补全），那是另一套设计：需要新增客户端文件 RPC（serve 反调客户端列目录/读文件）或改为本地 serve，不在本文档范围。

## 2. 目标 / 非目标

- 目标：在 Windows 上按快捷键或用斜杠命令，把剪贴板里的截图（Snipping Tool / Win+Shift+S / 浏览器右键复制图片 / 资源管理器复制的图片文件）加入待发送附件，和 `/attach` 的图片等价；支持远端 TUI（连 nb 的 serve）。
- 非目标（可后续）：Linux（wl-paste/xclip）、macOS（osascript/pngpaste）；图片编辑/预览；自动压缩到模型限制（现有代码也只做 10 MB 拒绝）。

## 3. 触发方式

| 方式 | 建议 | 说明 |
|---|---|---|
| 斜杠命令 `/attach-clipboard`（别名 `/paste-image`） | **必须做** | 不依赖终端键位；加入 `builtin_commands()`（`tui.rs:1440` 附近）和 `/help` 文本（`tui.rs:3169`），补全可发现 |
| 快捷键 Alt+V（`ESC v`）或 Ctrl+Shift+V | 可选 | Ctrl+V 在 Windows Terminal 里通常被终端截为文本粘贴，TUI 收不到；Alt+V 在 `parse_escape` 里是「ESC + 非 `[` 字符」，现在被丢弃，可安全接入；若终端也拦截则仍可用斜杠命令 |
| 粘贴文本是图片路径 | 可选 | 现在 bracketed paste 只会插入文本。可检测「整段粘贴是单个已存在的图片文件绝对路径（含引号）」时自动走 `attach_file`；有歧义，建议放二期 |

键位实现点：`Key` 枚举加 `PasteImage`，`spawn_input_thread` 在 `0x1b` 后若下一字节是 `v`/`V` 返回它；`handle_key` 调用新方法 `attach_clipboard_image()`。

## 4. Windows 剪贴板读取

用 Win32 API（`windows-sys` 需新增 features：`Win32_System_DataExchange`（`OpenClipboard`/`CloseClipboard`/`IsClipboardFormatAvailable`/`GetClipboardData`/`RegisterClipboardFormatW`）、`Win32_System_Memory`（`GlobalLock`/`GlobalUnlock`/`GlobalSize`），`Win32_Foundation` 已有 `HGLOBAL`/`HWND`）：

1. `OpenClipboard(NULL)`：可能被其他进程占用，重试 5 次 × 20 ms；用 RAII guard 保证任何分支都 `CloseClipboard`（只读，不调用 `EmptyClipboard`）。
2. 按优先级取格式：
   - **注册格式 `"PNG"`**（`RegisterClipboardFormatW("PNG")`）：Windows 10+ 的截图工具/浏览器/部分应用直接放 PNG 字节，最省事，无需转码，直接 base64。
   - **`CF_DIBV5`**（格式 17）→ 含 alpha 的 DIB，转 PNG（见 §5）。
   - **`CF_DIB`**（格式 8）→ 24/32bpp DIB → 转 PNG。
   - **`CF_HDROP`**（格式 15，`DragQueryFileW`）：资源管理器里复制的是文件列表；仅当恰好 1 个文件且扩展名是支持的图片时读出并走现有 `load_attachment`。
   - 只有纯文本（`CF_UNICODETEXT`）时提示「剪贴板里没有图片」，不自动当文本粘贴。
3. 读取方式：`GetClipboardData(fmt)` 得 `HGLOBAL` → `GlobalLock` → `GlobalSize` → 先校验 ≤ 10 MB（与 `load_attachment` 一致），再拷贝 → `GlobalUnlock`。
4. 结果交给统一入口 `attach_clipboard_image()`：构造 `PendingImage`（名字如 `clipboard-<epoch_ms>.png`，`mime_type = "image/png"`，`data = base64`，`size = 原始字节数`）塞进 `pending_images`，`status_message = "Attached clipboard image ..."`，`dirty = true`。`/detach`、草稿保存、`/clear`、`spawn_prompt` 自动复用，无需改。

## 5. CF_DIB → PNG 转码

- 原因：OpenAI/Anthropic 等不保证接受 `image/bmp`；现有代码虽接受 `.bmp` 附件，但剪贴板最常见格式正是 CF_DIB。
- 建议轻量实现：新增 `image-encode`/`png` crate（纯 Rust，无 C 依赖，不破坏 Windows 交叉编译），只做编码；不用引入庞大的 `image` crate 全功能。
- 解析 `BITMAPINFOHEADER`/`BITMAPV5HEADER` 需要注意的边界：
  - `biHeight` 为负 = top-down，否则 bottom-up 行序要翻转；
  - `biBitCount` 24（BGR，行按 4 字节对齐）和 32（BGRA；`BI_RGB` 时 alpha 可能全 0，需按「无 alpha」处理成不透明，`CF_DIBV5`/`BI_BITFIELDS` 才信 alpha）；
  - ≤8bpp 调色板（少见，截图不会出现；可以返回明确错误）；
  - `biCompression` 必须 `BI_RGB` 或 `BI_BITFIELDS`，`BI_JPEG`/`BI_PNG` 直接拒绝或按对应格式处理；
  - `biSizeImage == 0` 时按 stride×height 计算。
- 测试可分离：把「DIB 字节 → RGBA → PNG」写成纯函数，在 Linux 上用构造的 DIB 夹具做单测（覆盖 24bpp bottom-up、32bpp top-down、alpha 全 0、行对齐）；Win32 剪贴板调用本身只在 Windows 上编译，用 `cargo check --target x86_64-pc-windows-gnu` 保编译，手工验证。

## 6. 远端 TUI 与协议约束

- 图片在 Windows 客户端编码为 base64 进入 `prompt` 的 `images`，经 `ws://` 发到 nb 的 `dipi serve`，服务端现有处理不变。
- 帧上限：`ws.rs:137` 单帧 32 MB、`ws.rs:334` 分片累计 32 MB。10 MB 原始图片 base64 后约 13.4 MB，因此**一条 prompt 最多约 2 张 10 MB 图**；再多会报帧过大。建议客户端在发送前对 `pending_images` 总量做校验（例如 base64 总和 ≤ 30 MB），给出明确错误而不是等 WebSocket 断开。
- 服务端 `read_line` 无行长上限，13–26 MB 的 JSON 行可解析（已有 `/attach` 支持 10 MB，非新风险）。
- 若未来做远端且服务端也需要读剪贴板（如服务器侧截图），不在本设计范围。

## 7. 涉及文件与文档

- `crates/dipi-cli/Cargo.toml`：`windows-sys` 增 features；新增 `png`（或 `image` 仅编码特性）依赖。
- `crates/dipi-cli/src/tui.rs`：
  - `#[cfg(windows)] mod clipboard` 或同文件函数：`read_clipboard_image()`；
  - `PendingImage` 构造辅助 / `attach_clipboard_image()`；
  - `builtin_commands()`、`/help` 文本、`handle_key` 新分支、`Key::PasteImage`、`parse_escape` Alt+V；
  - DIB 解码纯函数 + `#[cfg(test)]` 单测。
- `README.md`：`/attach`/新命令说明、Windows 剪贴板支持、快捷键表；
- `PROGRESS.md` / `SUMMARY.md`（按 AGENTS.md 规则同步）；
- 不改 serve 协议、不改 provider、不改 `dipi-core`。

## 8. 验证清单

1. Linux：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline`、`cargo test --workspace --offline`（DIB 纯函数 + 文本粘贴回归）。
2. 交叉编译：`cargo build --release --target x86_64-pc-windows-gnu`（镜像配置同已有流程）；确认 `clipboard` 代码只在 `cfg(windows)` 下编译。
3. Windows 手工矩阵（Windows Terminal，必要时 conhost）：
   - Win+Shift+S 截图后 `/attach-clipboard` → 出现 `Attached clipboard image …` → 发送 → 模型正确描述图片；
   - 浏览器右键「复制图片」（通常 PNG 格式）→ 同上；
   - 资源管理器复制单个 png → CF_HDROP 路径生效；
   - 复制纯文本 → 明确提示不含图片；
   - 剪贴板被其他程序占用 → 重试后要么成功、要么清晰报错、进程不挂起；
   - 远端模式（Windows TUI 连 nb serve）：远端 prompt 带图成功、`/detach` 移除、草稿切换会话保留；
   - 超过 10 MB 的图 → 明确错误；多图总量超限 → 明确错误。

## 9. 风险与回退

- 风险：Win32 剪贴板格式兼容性（不同应用放的格式不同）、DIB 解码边界、终端键位差异（Alt+V 被终端占用）、二进制体积增加（`png` 编码器约几十 KB）。
- 回退：整套功能仅在 TUI 附件层；出问题可去掉 `/attach-clipboard` 与快捷键注册，`/attach <path>` 仍可用。当前可用的替代操作：Win+Shift+S 保存截图文件后 `/attach C:\Users\<you>\Pictures\Screenshots\xxx.png`（Windows TUI 里绝对 Windows 路径会由客户端直接读取，已支持）。
