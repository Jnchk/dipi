# dipi serve 内存、传输层（WS/UDS）与串行 RPC 调查记录

日期：2026-12-30
对象：nb 上的 `dipi serve`（pid 3669411，`--socket /run/user/1000/dipi/serve.sock --http 127.0.0.1:8765`，
2026-12-30 14:12:06 启动，`~/.me/bin/dipi`，仓库 `dipi-work/dipi` HEAD `c696052`）
性质：调查记录 + 建议；**未修改任何代码**，`git status` 干净；临时测试进程/目录已清理。

---

## 0. 结论摘要

1. **没有发现内存泄漏的证据**。RSS 随 live 会话数/会话消息量在 16–50 MB 间波动；空闲且无人订阅的会话被
   serve 主动回收（prune + `malloc_trim`）。压测（200 次 attach/detach、200 次会话切换、1000 次轮询等）
   均无残留增长；线程数（7–8）与 fd 数（16–18）稳定。
2. **`wss` 和 UDS 在会话/协议层是同一份代码**，差异只在传输层（见 §2 表）。其中两处是真实隐患：
   (a) 帧大小上限不对称（§3）；(b) 每个连接**串行**处理请求，长命令会队头阻塞该连接上的其它请求（§4，实测确认）。
3. **目前“TUI 卡住 2–3 秒”不能归因到串行 RPC**：生产 serve 上所有常见 RPC 实测 0.1–10 ms，TUI 侧渲染
   全量重建约 2 ms/帧，TUI 的 RPC 都是异步 spawn 的。唯一已确认会真卡的是 `/compact`（及压缩中按 Esc：
   abort 排在 compact 后面）。其余可能（wss/Windows 终端路径）在 nb 上无法验证，见 §5。

---

## 1. 内存占用与泄漏排查

### 1.1 生产 serve 观测（同一进程 3669411，无重启）

| 时间（CST） | VmRSS | 备注 |
|---|---|---|
| ~15:00（早先观测） | ~16.3–18.4 MB（VmHWM 20.7 MB） | 少量小会话 |
| ~17:14 | 50.3 MB（VmHWM 58.1 MB） | live 会话 3 个（240/523/285 条消息） |
| ~17:20 | 40.2 MB | 3→2：idle 会话被 prune |
| 17:21（连续 60 s 采样） | 33.6 MB，全程持平 | threads 8→7 |
| ~17:26 | 32.1 MB | 继续回收 |
| 17:30–17:31（90 s 采样） | 33.86 → 34.04 → 34.85 MB | dev 会话 255→316 条消息（正在 streaming），数据量增长 |
| ~17:33 | 39.6 MB | 仍在 streaming 中 |
| 全程 | VmSwap 0.4–0.6 MB，threads 7–8，fds 16–18 | 稳定 |

VmHWM 峰值 58.1 MB，之后未再刷新。

### 1.2 回收机制（代码确认，`crates/dipi-cli/src/server.rs`）

- `prune_inactive`（862–882 行）：后台任务每 30 s 跑一次（`prune_interval()`，可用 `DIPI_PRUNE_INTERVAL_MS` 调整），
  TTL 默认 120 s（`idle_session_ttl()`，1752 行，可用 `DIPI_IDLE_SESSION_TTL_SECS` 调整）；
  只清理 **没有订阅者**（`EventBroadcaster::is_idle_for`，496–504 行）且 **不在 streaming/compacting** 的 live 会话。
  会话文件在磁盘上，之后 `switch_session` 会重新加载。
- 清理后调用 `release_free_memory()`（544–548 行）→ `libc::malloc_trim(0)`，把释放的堆真正还给 OS。
- 这也解释了为什么生产 RSS 会“自己降下去”：3 个 live 会话里那个 idle 的 `01a2c4a9…`（285 条消息）被回收，
  正好对应约 10 MB 的下降。

### 1.3 隔离 serve 压测（独立 `--socket /tmp/leak/serve.sock` + 独立 agent dir，不触碰生产）

| 操作 | RSS 变化 |
|---|---|
| 基线（1 个空会话 live） | 8456 kB（threads 7） |
| 200 × 连接 → `attach_session` → 断开 | 8456 → 8496 kB（+40 kB，噪声） |
| 200 × 同一连接上在两个会话间 `switch_session` | +0 kB |
| 60 × `bash` 工具调用（带订阅者，走 patch/publisher 路径） | 8652 → 9360 kB（+708 kB，约 2 kB/次且递减；是会话 transcript/view item 数据增长） |
| 20 × `new_session` | +768 kB（约 38 kB/会话） |
| 200 × `list_live_sessions` | +300 kB；随后再加 1000 次仅 +16 kB（平台期） |
| 1000 × 连接 → `get_state` → 断开 | +8 kB |
| 空闲等待 150 s（> 120 s TTL） | −824 kB（prune + malloc_trim 归还） |

线程数全程 7，fd 数 10 不变 → 无连接/任务/fd 泄漏。

### 1.4 代码层面复核（未发现会无限增长的路径）

- 连接断开：`ConnHandler::drop` 必定 `unsubscribe`（`server.rs:895-903`）；`emit` 里用
  `subscribers.retain(|sub| !sub.out_tx.is_closed())` 兜底清理（515–535 行）。
- 每个订阅者的 `publisher_task` 在 `input_rx` 关闭（`input_tx` 全部 drop）后 `break` 退出（`subscribe` 442–470）。
- 发送路径全部 `try_send`（`ConnHandler::send`、`flush_patch`、`emit`），队列满时标记 degraded 并重发 snapshot，
  不会无界堆积。
- agent 事件走 `EventBus::callback`（`dipi-core/src/agent.rs:33-58`），serve 端同步调用 `broadcaster.emit`，
  没有无界通道积压。
- 订阅/退订、publisher、prune 这些“泄漏相关”代码对 WS 和 UDS 是**同一份**。

### 1.5 未覆盖（诚实说明）

- 没有对 Windows 经 nginx 的 `wss` 长时间重连循环做压测（只做了 UDS 的 200 次 attach/detach）。
- 没有测 TUI 客户端进程内存（调查时无 TUI 进程在跑）。
- 单会话 transcript 常驻内存是设计行为（不是泄漏）；要更省只能更积极卸载或压缩。

---

## 2. wss 与 UDS 的异同

**相同**：两条路径都构造 `ConnHandler::new(hub, out_tx)` 后逐条 `handler.handle_value(value).await`
（UDS：`server.rs:1449-1468`；WS：`server.rs:1616-1670`）。会话状态机、订阅/退订、`publisher_task`、
`prune_inactive`、`out_tx` 有界队列（`OUT_QUEUE_CAPACITY = 256`）与 `try_send` 策略完全共享。

**不同（传输层）**：

| 方面 | UDS | WS（`/ws`，nginx/TLS 前面） |
|---|---|---|
| 帧格式 | 换行分隔 JSON，`BufReader::read_line` | RFC6455 文本帧，一帧一个 JSON；支持 0x0 分片重组 |
| 大小上限 | **无上限** | 单帧/重组后 ≤ 32 MiB（`MAX_WS_FRAGMENTED_BYTES`：`server.rs:115`、`ws.rs:261`、`ws.rs:138`） |
| 鉴权 | 无（靠 socket 权限 0600） | `/ws` 需 token（`?token=` 或 `Authorization: Bearer`，否则 401，`server.rs:1705-1717`） |
| 心跳/关闭 | 无，EOF 即断 | ping/pong(0x9/0xA)、close(0x8)；应答需拿同一把写锁（`server.rs:1622-1634`） |
| 写方向拷贝 | 直接写 `String` 字节 + `\n` | 多一次整帧拷贝：`serde_json::to_string` → `ws::ws_frame` 复制进 Vec（`ws.rs:82-97`） |
| 客户端缓冲 | 直连 socket | `WsStream` 包在 256 KiB duplex 管道（`WS_IO_BUFFER_BYTES`，`ws.rs:260-290`），双向有界背压 |
| 中间层 | 无 | nginx + TLS：`proxy_buffering off`、`proxy_read_timeout/send_timeout 1h`（空闲 1h 会被断开，需重连） |
| 处理顺序 | 串行（读循环内 await） | 串行（同） |

---

## 3. 问题一：帧大小上限不对称

**事实**：

- WS 单帧/重组上限 32 MiB（`ws.rs:138` 在 `read_ws_frame` 里检查，客户端与服务端共用这个函数）；
  UDS `read_line`（`server.rs:1451-1456`）没有长度上限。
- 服务器发出的帧（`snapshot_frame`/`flush_patch`）不做大小检查。
- 实测快照大小：dev 会话 366 KB（283 条消息）、本会话 271 KB（537 条）→ 359 KB（575 条，156 个 view item）。
  离 32 MiB 差约 90 倍。

**影响**：

- 会话特别长时，`snapshot` 帧若超过 32 MiB：UDS 客户端能收，WS 客户端在 `read_ws_frame` 直接 `None` → 静默断连。
- 反向：UDS 单行无上限，一个异常/恶意客户端可以一次请求吃掉任意内存。

**建议**：

- **A（可立即做，防御性，改动小）**：
  1. UDS 读行加同一个上限（累计超限 → 错误响应 + 断开），与 WS 对称；
  2. 服务器出帧前检查大小，超限时 `log_event` 记录并给客户端显式错误，而不是让 WS 侧静默断连；
  3. 客户端读到超限帧时记录明确日志（现在 `read_ws_frame` 返回 None，静默）。
- **B（等真的接近时再做，根治）**：snapshot 分片（`snapshot_chunk` 帧 + 客户端重组），或 snapshot 只发最近
  N 条、旧条目按需 `get_messages` 分页取；单帧体积不再随会话长度线性增长。
- 取舍：A 是十几行级别的防护；B 要改协议（新增帧类型/客户端重组），成本高，以当前 360 KB 的实测值不紧急。

---

## 4. 问题二：每连接串行处理（队头阻塞）

**事实（实测）**：在隔离 serve 上先发 `{"type":"bash","command":"sleep 3; echo done"}`，紧接着发 `get_state`：

```
bash(id=2) 响应到达: 3.0s
get_state(id=3) 响应到达: 3.0s   ← 被 bash 堵住
```

根因：读循环里 `handler.handle_value(value).await`（`server.rs:1462` / `1639`）一次只处理一条。

**会长时间 await 的命令**（`crates/dipi-client/src/modes.rs`）：

| 命令 | 行 | 说明 | 实测 |
|---|---|---|---|
| `bash` | 809 | 等命令完全结束 | sleep 3 → 3.0 s |
| `compact` | 758 | 等整次压缩完成（LLM 调用） | 数十秒~分钟（未测，需模型） |
| `abort` | 636 | `AgentSession::abort` 等 `is_streaming() \|\| is_compacting` 落定（`agent.rs:735-749`） | 视运行状态 |
| `switch_session` | 841 | 读+解析会话文件 | 1.78 MB / 316 条消息：48.8 ms |
| `export_html` | 830 | 写 HTML | 12.0 ms（输出 689 KB） |
| `fork`/`clone`/`delete_session`/`reload_resources` | 854/867/963/1059 | 文件 IO | 0.2–0.4 ms（空/小会话） |
| 其余读命令（`get_state` `get_messages` `list_*` `search_files` `get_skills` `get_mcp` …） | — | — | 0.1–10 ms（见 §5.1） |

**建议（按性价比）**：

1. **`compact` 改成“启动即返回”**（收益最大）：`modes.rs:758` 现在 `await` 完整压缩；TUI 不依赖返回值
   （`tui.rs:5516` `let _ = backend.request("compact", args).await;`），进度靠已有 `meta.compaction` patch。
   改成返回 `{"started":true}` 后连接不会被压缩堵死，Ctrl+C 也能中断压缩（现在 abort 会排在 compact 后面，
   得等压缩自己结束——这是已确认的“真卡”场景）。
2. **重命令 spawn、快命令留在读循环**：`bash`、`compact`、`export_html`、`reload_resources` 用
   `tokio::spawn` 执行，用同一个 `out_tx` 回响应（响应靠 `id` 匹配，客户端本来就按 id 分发）。
   需要把 `Arc<SessionEntry>`、`hub`、`out_tx` 克隆进任务；改动局部。
3. **保序**：`new_session` 后紧跟 `prompt` 这类顺序敏感组合仍留在读循环；只 spawn 明确不依赖顺序的（上面 4 个）。
   若要更彻底，可给每连接加“重命令串行队列”（mpsc + 单消费 task），保证重命令之间保序且不堵快命令。
4. **取消/交互类走优先通道**：`abort`、`abort_bash`、`answer_question`、`clear_queue`、`cancel_queue_item`
   任何时候都必须立刻处理，不能被长命令挡住。

---

## 5. “TUI 卡住 2–3 秒”与串行 RPC 的关系

### 5.1 实测：常见 RPC 都很快（生产 serve，UDS）

| RPC | 耗时 | 响应大小 |
|---|---|---|
| `get_state` | 0.2 ms | 3.5 KB |
| `get_messages`（dev，316 条） | 3.8 ms | 585 KB |
| `list_sessions` | 9.8 ms | 2.3 KB |
| `list_live_sessions` | 0.3 ms | 2.5 KB |
| `get_commands` | 0.2 ms | 7.9 KB |
| `get_skills` | 0.1 ms | 6.7 KB |
| `get_mcp` | 0.1 ms | 198 B |
| `get_session_stats` | 0.2 ms | 607 B |
| `get_available_models` / `_thinking_levels` | 0.1 ms | — |
| `list_files` | 0.1 ms | 486 B |
| `search_files` | 2.7 ms | 88 KB |

隔离 serve 上：`switch_session`（1.78 MB / 316 条）48.8 ms；`get_messages`（801 KB 响应）5.6 ms；
`export_html` 12.0 ms（689 KB 输出）；`new_session` 0.4 ms；`reload_resources` 0.2 ms。

### 5.2 实测：TUI 侧渲染不是瓶颈

用假 serve（本地 UDS）回放生产大会话的 snapshot（`01a2c46b…`，156 个 view item / 575 条消息，359 KB），
2 s 后以 16 ms 间隔连续发 60 个 `{"op":"append_text", …}` patch（与 serve 的 `PUBLISH_INTERVAL = 16 ms` 一致），
用真实 `~/.me/bin/dipi`（120×40 pty）观测：

- snapshot 发出后 5 ms 出现首次渲染输出；
- TUI 进程整段 20 s 的 CPU 时间：**0.12 s**（约 2 ms/帧的全量重建 + 绘制）；
- pty 输出 146 KB / 290 chunk（diff 渲染）；
- threads/fds 无异常。

（另注 `tui.rs:4319-4321` 的代码注释自己也说了：patch 只增量同步 item，但 transcript 布局在渲染时全量重建，
“add per-item layout caching if very large streaming histories regress”——实测该规模下重建很便宜。）

### 5.3 结论（有证据的部分）

- 普通使用（流式输出、敲字、切换会话、轮询 state）下，**串行 RPC 不会造成 2–3 秒卡顿**：
  这些命令都在 0.1–10 ms 量级，且 TUI 的 RPC 都是 `tokio::spawn` 出去的（`spawn_bg` / `tokio::spawn`），
  不阻塞 UI 循环；TUI 也从不发 `bash` RPC（只有测试里有），所以 `bash` 那条队头阻塞路径 TUI 走不到。
- **已确认会真卡的场景**：`/compact` 期间（`compact` RPC 阻塞连接；期间按 Esc/Ctrl+C 的 `abort` 排队等压缩结束）。
- **无法在 nb 上验证、需要 Windows 端证据的部分**：wss/nginx/TLS 路径上大帧传输（360 KB snapshot、
  585 KB `get_messages`）、Windows 终端写输出阻塞导致服务器 `out_tx` 满 → degraded → 重发 snapshot 的连锁；
  以及断线重连（`reconnect_backend`，`tui.rs:12990-13004` 是 spawn 的，但会从 snapshot 重建整个会话）。

### 5.4 若要确认 2–3 秒卡顿的真实来源，建议

1. 加轻量埋点（目前 `DIPI_DEBUG_LOG=1` 只记录 `connection_lost`/`reconnected`/`listening`/`shutdown_requested`，
   没有 RPC 与渲染耗时）：
   - TUI 主循环：每次 `select!` 迭代耗时、渲染耗时、收到 patch 的时间戳；
   - serve：每条请求的 `command` + 处理耗时（超过阈值才打）。
2. 复现时记录：卡的时候是流式输出中还是静止；打字是否同时延迟；是否在 `/compact` 附近；
   是 Windows 经 wss 的 TUI 还是 SSH 本地 TUI；有没有 “Connection lost”。

---

## 6. 遗留 / 下一步

- [ ] （可选）把 §3 A 和 §4 的 1/2/4 做成 patch（走 `dipi-for-web` 流程 + design doc）。
- [ ] （需要用户信息）复现 2–3 秒卡顿的场景，决定要不要加 §5.4 的埋点。
- [ ] （可选）对 `wss` 路径补一次 attach/detach + 大帧压测（需 token，经 nginx）。

## 附：本次调查用到的临时脚本/位置（已清理）

- `/tmp/leak/`（隔离 serve + 压测脚本）、`/tmp/bench/`（TUI 回放假 serve + pty 采集）、
  `/tmp/lat.py`、`/tmp/snap_size.py` —— 均已删除；隔离 serve 进程已 kill；生产 serve 未重启。
