# TODO 2026-12-30 — 问题与设计归档索引

> 2026-12-30 更新：用户已确认方案并完成实施，实际变更与验证见 `PROGRESS.md` / `SUMMARY.md`；本目录保留原始材料与讨论记录。

基线：`master` @ `c696052`（2026-12-30）。
本目录归档本日收到的全部附件与整理结果；我的整体理解、实施顺序和待讨论问题见仓库根目录
`TODO_20261230.md`。2026-12-30 晚更新：**全部已确认方案（01–09、06a 完整项、用户 6 条及
skill/template 优先级）均已实现并部署**；本目录保留原始材料与讨论记录。

## A. 已实现、待合入本仓库的补丁（01–04）

这些修复已在 `dipi-for-web` 工作副本完成并导出 patch，但不属于当前 `dipi/` 分支；
已在临时副本验证四个 patch 可按顺序干净应用到 `c696052`（`git apply --check`）。

| 文档 | 内容 | Patch |
|---|---|---|
| [01-command-catalog.md](01-command-catalog.md) | 内置命令目录下沉 `dipi-core::commands` 单一来源，`get_commands` 返回 builtin 项与 `helpText`，TUI `/help` 共用 | [patches/01-command-catalog.patch](patches/01-command-catalog.patch) |
| [02-prompt-payload-validation.md](02-prompt-payload-validation.md) | 服务端校验 `prompt`/`steer`/`follow_up` 图片 base64 上限与整帧估值上限（复用客户端附件常量/函数；不限制普通 message 长度） | [patches/02-prompt-payload-validation.patch](patches/02-prompt-payload-validation.patch) |
| [03-auth-cookie.md](03-auth-cookie.md) | `dipi serve --http` 浏览器会话鉴权（2A）：`/auth/login`、`/auth/session`、`/auth/logout`、`/ws` 接受 HttpOnly cookie；内存票据 12h 滑动续期、上限 1024 | [patches/03-auth-cookie.patch](patches/03-auth-cookie.patch) |
| [04-read-attachment.md](04-read-attachment.md) | 新增 `read_attachment` RPC：按共享 `load_attachment` 规则读取服务器路径（图片 base64、文本 512 KiB 截断），服务 Web `/attach <server path>` | [patches/04-read-attachment.patch](patches/04-read-attachment.patch) |

应用顺序必须为 01 → 02 → 03 → 04（03、04 依赖前序 patch 的上下文/docs 变更）。
Patch 内部已包含 `README.md`/`DECISIONS.md`/`PROGRESS.md`/`SUMMARY.md` 的同步更新。

## B. 故障调查与待实施的可靠性修复（05–06）

| 文档 | 结论 / 待办 |
|---|---|
| [05-bash-background-pipe-hang.md](05-bash-background-pipe-hang.md) | bash 工具在“顶层 shell 已退出、后台子 shell 仍持有 stdout/stderr 管道写端”时会无限等待 reader EOF，导致整个 turn 卡死且 abort/steer 失效。建议采用方案 A：`child.wait()`（含超时/取消分支）结束后对有界 grace（如 250ms）等待两个 reader，超时 abort 并附注后台进程仍持有输出；顺手让 abort 路径也可中断 reader 等待；加集成/单测复现。 |
| [06-serve-memory-connection-investigation.md](06-serve-memory-connection-investigation.md) | 调查未发现内存泄漏证据（RSS 随 live 会话/消息量波动、idle 会话回收 + `malloc_trim` 正常）。但发现两项真实隐患：(1) 帧上限不对称：WS 32 MiB、UDS 读行无上限、服务端发出帧无显式超限处理/日志；(2) 每连接串行处理 RPC：`compact` 阻塞连接直至完成（期间 `abort` 排队，真卡场景），`bash` 等长命令也会阻塞同连接其他请求。建议：UDS 行上限与 WS 对齐 + 出帧超限显式报错/日志；`compact` 启动即返回；重命令 `spawn`（保序/优先级设计：`abort`、`answer_question` 等交互命令优先）；补充轻量耗时埋点以定位“TUI 卡 2–3 秒”。 |
| [06a-serve-concurrency-and-framing-design.md](06a-serve-concurrency-and-framing-design.md) | 06 的更完整方案讨论稿：统一有界帧层（UDS/WS/named pipe + 字节预算出站队列）、控制优先分层调度（attachment 屏障 + 有界 worker + 每会话变更顺序、非阻塞 abort/compact-start）、snapshot 分块/`get_messages` 分页/响应去重、连接关闭取消语义与观测/测试清单。未实施。 |

## C. 设计/讨论稿（07–09）

| 文档 | 说明 |
|---|---|
| [07-web-ui-gaps-fix-design.md](07-web-ui-gaps-fix-design.md) | Web 前置缺口 1/2 的详细设计。对应实现已落地为 patch 01/02；保留作背景与备选方案记录。 |
| [08-copy-selection-code-decoration-design.md](08-copy-selection-code-decoration-design.md) | **讨论稿，未定方案**：拖选复制去掉代码块装饰行（`╰─ code ─` / `╰─ end code ─`），推荐方案 A（`RenderedLine.copy_skip` + 代码行 `copy_prefix_width`，软换行续行用 `copy_join_previous` 拼回）。文末 Q1–Q5 待确认。 |
| [09-copy-raw-markdown-design.md](09-copy-raw-markdown-design.md) | **讨论稿，未定方案**：拖选复制输出原始 Markdown 的可行性。R1 整条原文已有 `/copy message|prompt|code`；R2 行级来源映射可行但要定入口/边界（Q1–Q4），不建议字符级 R3。 |

## D. 用户本轮新增的 6 条 TUI 需求（10）

| 文档 | 摘要 |
|---|---|
| [10-user-reported-tui-issues.md](10-user-reported-tui-issues.md) | Windows 终端颜色检测、跳底按钮改为聊天区内独立方形按钮、skill 补全显示/语法、删除确认弹窗横向布局与键位/视觉、TUI 自动重连、`Waiting for model` 卡顿排查。 |
