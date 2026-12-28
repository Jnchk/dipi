# 用 C++ 重写 dipi：影响评估

Status: 讨论用评估（2026-12-28），未做任何代码改动。

## 现状体量（`~/jinchk/pi-work/dipi`，master）

| 指标 | 值 |
|---|---|
| Rust 代码 | 38,089 行（`crates/` 下全部 `.rs`，含测试） |
| crate 分布 | dipi-cli 19,181 / dipi-core 8,015 / dipi-ai 4,662 / dipi-mcp 2,741 / dipi-tools 2,547 / dipi-skills 943 |
| 最大文件 | `tui.rs` 11,907、`integration.rs` 3,304、`session.rs` 2,252、`agent.rs` 2,165、`server.rs` 1,524 |
| 依赖 | `Cargo.lock` 158 个包（tokio、reqwest/native-tls、serde+serde_json(preserve_order)、chrono、uuid、base64、sha2、regex、walkdir、libc、tracing） |
| 提交 | 41 个 commit |
| 功能面 | TUI（手写 ANSI、cell diff）、CLI print/JSON/RPC、`dipi serve`（Unix socket/named pipe + HTTP/WebSocket + token）、4 家 LLM API 流式客户端、MCP 客户端（stdio + Streamable HTTP）、skills、compaction、JSONL 会话/迁移、Linux/macOS/Windows |

## 会发生什么：按子系统映射

| Rust 现有 | C++ 等价物 | 主要风险/代价 |
|---|---|---|
| tokio + async/await | Asio（C++20 coroutine）或 Boost.Asio | 生命周期/取消语义要手写；agent loop + 流式响应 + 多客户端广播的并发 bug |
| serde/serde_json（开 `preserve_order`） | nlohmann/json（默认保序）或 RapidJSON | 结构体 <-> JSON 的双向兼容（会话 JSONL 版本迁移 `version 1→3`）要全部手写；字段名/缺省/未知字段策略易漂移 |
| reqwest + native-tls | libcurl 或 Boost.Beast + OpenSSL/Schannel | 四家 API 的 SSE/流式解析、TLS 证书（`wss://` 用平台校验）、超时/重试/取消 |
| UUID v4/v7、chrono、sha2、base64、regex、walkdir | 各自 C++ 库或自行实现 | 依赖数量不减，只是从 Cargo 换成 vcpkg/conan/系统包 |
| Unix socket / Windows named pipe | POSIX socket / Win32 `CreateNamedPipe` | Windows 分支本来就是条件编译，C++ 里用 `#ifdef` 重写一遍 |
| libc termios + Windows Console VT raw mode | termios / Win32 Console API | 手写 TUI 的终端部分本来就在这一层，可移植，但调试成本高 |
| HTTP/WebSocket server（手写，`server.rs`） | Boost.Beast 或手写 | WebSocket 帧/掩码/分片/ping-pong 已经手写过一次，换语言再写一次 |
| MCP stdio + Streamable HTTP | 子进程管道 + HTTP client | 跨平台子进程/进程树终止（`taskkill /T /F` 等）需要重做 |
| cargo test（单测 + 3.3k 行集成测试） | GoogleTest/Catch2/CTest | 测试要重写；golden 测试（TUI 渲染、协议帧）需逐条对齐 |

## 量化预期

- 代码量：C++ 版本通常比 Rust 多 20%–80%，即约 **5–7 万行**（其中手写 JSON 序列化、TLS/HTTP、字符串/路径处理是膨胀来源）。
- 工期（单人、保持当前功能与跨平台 parity）：粗估 **1.5–3 个月**，不含把行为差异（compaction、工具输出截断、TUI 交互细节、system prompt 顺序）逐个对齐的时间；对齐这些细节通常才是主要成本。
- 新增风险集中在内存安全与并发：TUI 的 UTF-8 宽度计算、字节切片、流式 buffer 拼接、多线程 broadcast、长连接断开重连——Rust 里这些是编译期保证的，C++ 里靠 review/sanitizer。
- 可维护性：**失去** `cargo clippy --workspace --all-targets` 这种一键静态检查；构建从一条 `cargo build --release` 变成 CMake + 依赖管理（vcpkg/conan）+ 平台工具链。当前 Windows 交叉编译只额外需要 mingw-w64；C++ 下 OpenSSL/libcurl 的交叉编译是额外工作量。
- 收益只有在你确实需要时才存在：例如要与现有 C++ 代码库/运行时链接、要嵌入进程内而不走 IPC、团队只维护 C++、或想彻底摆脱 Rust 工具链。与语言无关的指标（二进制 9.7 MB 单文件、TUI 延迟、serve 内存）不一定更好：`--release` + LTO 已经给出很小产物；C++ 链接静态 OpenSSL 容易反而更大。

## 更划算的替代路线

1. **只写 C++ 客户端**：`dipi serve` 的协议是传输无关 JSON 帧（本地 socket/pipe 或 `ws://` + Bearer token），C++ 侧只需实现 TUI + WebSocket/JSON 客户端即可复用全部服务端能力（agent loop、模型、工具、MCP、会话）。工作量约为全量重写的 1/4–1/3。
2. **Rust 内核 + C ABI**：把 `dipi-core` 编译成 `cdylib`/`staticlib` 暴露 `extern "C"` 接口，C++ 宿主调用。保留内存安全与 async 引擎，不重写业务逻辑。
3. **按模块替换**：只重写确有需要的一块（如 TUI 或某个工具），其余保留。项目本来已拆成 6 个 crate，边界清晰。

## 关于「C++ 更底层、编译更快」的澄清

- **同层**：C++ 和 Rust 都是 AOT 编译的原生语言、无 GC、无托管运行时；Rust 有 `unsafe`、裸指针、`extern "C"`、inline asm、no_std。差别在默认规则：Rust 把内存/数据竞争错误变成编译期错误，C++ 交给程序员。对 dipi 这种 IO 密集型（等 LLM 流式响应、等用户输入、偶尔跑子进程）的程序，性能差异基本是噪声；真正收益来自算法/分配/缓冲策略，这部分 Rust 版本已经做了（`MALLOC_*`、cell diff 等）。
- **「更底层」更多是控制感**：C++ 优势在 ABI/FFI 简单（暴露 C 接口给别的语言）、现有 C/C++ 生态庞大、内存布局可精确控制。这些对独立 CLI/TUI 项目的直接价值有限。
- **编译更快**：不绝对。dipi 当前清空目标目录后交叉编译 Windows release（含全部依赖）是 1m09s；Linux 增量 `cargo build` 秒级。C++ 全量构建如果用 Boost.Asio + nlohmann + OpenSSL，仅头文件解析+模板实例化就常常比这慢，而且配置（vcpkg/conan/系统库版本）更易出坑。真正拖慢 Rust 编译的是泛型单态化；dipi 没有重度泛型，目前不是瓶颈。
- **AI 全量重写不等于风险消失**：AI 能把 3.8 万行翻成看似完整的 C++，但 Rust 里那些细节修复（compaction 阈值、工具输出截断、system prompt 顺序、JSONL 迁移 v1→v3、TUI 宽度/滚动）会被悄悄改掉；更危险的是异步回调生命周期、字节切片、终端 UTF-8 宽度这类在 Rust 编译期被拦下的错误，C++ 里要等 sanitizer/线上才暴露。
- **全量切换的可行护栏**（既然「不换则已，换就全换」）：
  1. 保留 Rust 二进制作为 oracle，不删；
  2. 同一套黑盒协议测试（JSON 帧 / TUI golden 快照）同时跑 Rust 和 C++ 实现，做差分比对；
  3. 强制 ASan/UBSan/TSan + clang-tidy 进 CI；
  4. parity 全绿后再一次性切换，Rust 保留一个 tag 可回退。

## 建议

先明确重写的动机：如果是「想嵌入 C++ 项目」，选 2 或 1；如果是「不想用 Rust」，需要接受 5–7 万行 + 1.5–3 个月 + 跨平台依赖管理变重的代价，并且重写期间两份实现都会漂移。建议先写一份功能清单 + parity 验收标准（现有 TUI/协议/集成测试作为对照）再评估。
