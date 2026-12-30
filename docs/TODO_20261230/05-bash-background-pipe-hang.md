# dev 会话卡在 bash 工具（后台进程占用输出管道）——问题分析与处理

日期：2026-12-30
对象：dev 会话 `01a2c5a0-d668-7567-b452-5b09af3ebd95`（`dipi serve` pid 3669411，二进制 `~/.me/bin/dipi`，
仓库 `dipi-work/dipi` HEAD `c696052`）
性质：故障处理记录 + 根因分析 + 修复建议；**未改代码**，`dipi/` 干净；临时文件已清理。

---

## 1. 摘要

- 现象：dev 会话最后一个 `bash` 工具调用一直显示 `[running]`，约 30 分钟不返回；期间用户发的 steer
  （“告诉我现在什么进展了…按照原计划继续”）排队但不生效。
- 根因：那条命令把 `cd … && rm -f … && setsid nohup ./dipi serve … &` 整条 `&&` 链放到了后台，
  bash 为这条链 fork 了一个**后台子 shell**；子 shell **继承了工具用来抓输出的 stdout/stderr 管道**，
  且在等它的子进程（测试用 serve）。工具顶层 shell 正常退出后，dipi 的 bash 工具会无超时地 await
  两个读管道任务的 EOF（`crates/dipi-tools/src/bash.rs:370-371`），管道不关 ⇒ 永远等下去。
- 处置：只 kill 了那个后台子 shell（pid 3709781）。工具立刻返回（耗时 1,796,169 ms ≈ 29.9 分钟），
  排队的 steer 被消费，dev 恢复并继续执行原计划；测试 serve（3709784）因用 `setsid` 脱离会话，未受影响。
- 教训/预防：后台起守护进程时，重定向要作用在**整个后台组**上（或者把 `cd`/`rm` 放到别的语句，
  让后台部分是简单命令）；产品侧建议给“子进程退出后的管道读取”加 grace timeout 并 abort reader。

---

## 2. 时间线（CST）

| 时间 | 事件 |
|---|---|
| ~17:56 | dev 发出命令：`cd /home/jinchk/jinchk/dipi-work/dipi-for-web && rm -f /tmp/dipi-web-test.sock && setsid nohup ./target/release/dipi serve --socket /tmp/dipi-web-test.sock --http 127.0.0.1:18766 --token dipiweb-test-token --agent-dir /tmp/dipi-web-test-agent > /tmp/dipi-web-test-serve.log 2>&1 < /dev/null & sleep 2; cat …; curl /health; curl /auth/login(错误 token); curl /auth/login(正确 token)` |
| ~17:56 | 命令输出其实已完整产出（`{"ok":true}`、401、200+Set-Cookie），但工具调用进入 `running` 不返回 |
| ~18:00–18:24 | 用户发 steer 数次 / 一次，均无响应（`meta.steering` 中挂着，未被消费） |
| 18:24 左右 | 排查：`ps` / `/proc/<pid>/fd` / `/proc/<pid>/syscall` 定位到后台子 shell 3709781 与管道归属 |
| 18:25 | `kill 3709781` |
| 18:25+ | bash 工具返回（duration 1,796,169 ms），`meta.steering` 变空；dev 输出进展报告并继续 |
| 18:26 | dev 部署 `/var/www/dipi-web`（dist 复制）、配置 nginx 8766 站点、curl 验证 200 |
| 18:27+ | dev 用 rustwright 做浏览器端到端自测（进行中） |

---

## 3. 现场证据

### 3.1 进程树与阻塞点

```
$ ps -o pid,ppid,pgid,stat,wchan:20,etime -p 3709781,3709784
3709781  634  3709780  S  do_wait   28:20  /bin/bash -c cd … && rm -f … && setsid nohup ./target/release/dipi serve …
3709784 3709781 3709784 Ssl futex_wait_queue 28:20 ./target/release/dipi serve --socket /tmp/dipi-web-test.sock --http 127.0.0.1:18766 …
```

- 3709780（工具直接 spawn 的 `/bin/bash -c …`）**已退出**，3709781 是它为后台 `&&` 链 fork 的子 shell
  （`/proc/3709781/cmdline` 仍显示原始完整命令，这是 bash 子 shell 的固有表现），父进程已变为
  `systemd --user`(634)。
- `/proc/3709781/syscall` → `61 (wait4) -1 …`：子 shell 在 `wait4(-1)` 等它的子进程（3709784 那个 serve）。
- 3709784 用 `setsid` 成为新会话/进程组 leader（`Ssl`，pgid=pid），所以后来 kill 子 shell 不会波及它。

### 3.2 管道归属（关键）

```
$ ls -l /proc/3709781/fd
0 -> /dev/null
1 -> pipe:[46230774]      ← 工具的 stdout 管道写端
2 -> pipe:[46230775]      ← 工具的 stderr 管道写端

$ 谁打开了这两个管道
/proc/3669411/fd/13 -> pipe:[46230774]   ← dipi serve 进程持有的读端（读任务）
/proc/3669411/fd/15 -> pipe:[46230775]
/proc/3709781/fd/1  -> pipe:[46230774]   ← 后台子 shell 持着写端不放
/proc/3709781/fd/2  -> pipe:[46230775]
```

→ 子 shell 只要还活着，写端不关，读端就等不到 EOF。

### 3.3 会话侧状态

```
attach dev 会话后的 snapshot meta:
  streaming: True   steering: ['告诉我现在什么进展了，大概还需要多长时间，然后按照原计划继续']   question: False
  最后一个 tool item: ('bash', 'running', None)
```

→ run loop 卡在等工具结果；steer 只是排进 `meta.steering`，要等当前 run 走到下一个可插入点才消费。

### 3.4 代码位置

`crates/dipi-tools/src/bash.rs`：

- 16 行 / 177 行：`timeout` 是可选参数，**没有默认超时**；
- 320–321 行：`out_handle`/`err_handle` 两个任务从 stdout/stderr 管道持续读（流式 on_update）；
- 332–369 行：`child.wait()`（带可选 deadline）返回后，超时/取消分支会 `kill_group(pid)`；
- **370–371 行：`let _ = out_handle.await; let _ = err_handle.await;` —— 无超时、无取消 select**。
  → 子进程已退出但管道仍被别的进程持有 ⇒ 永远挂在这里。
- 同一路径也服务于 RPC `bash`（`agent.rs:2396 run_bash` → 同一 BashTool），所以 RPC 版也有同样问题。

**推论（代码推断，未做实验）**：这种挂法下 `abort`/Ctrl+C 也救不回来——tool 内部已经越过了
`select(cancel)` 阶段，卡在无 select 的 `out_handle.await` 上；`AgentSession::abort()` 会一直等
`is_streaming()` 变 false，而 run loop 正卡在 tool 里，于是 abort 自己也会挂着并堵住该连接的后续 RPC。

---

## 4. 最小复现（已验证）

```sh
# 注意：stdout 重定向到文件，避免复现本身把当前会话的工具管道也占住
timeout 10 /bin/bash -c 'cd /tmp && setsid nohup sleep 77 > /tmp/y 2>&1 < /dev/null & sleep 0.4; echo ok' \
  > /tmp/repro.out 2>&1
```

实测结果：内层 bash 0.4 s 就退出了（说明顶层 shell 不慢），但留下：

```
3711819  634  3711817  S  /bin/bash -c cd /tmp && setsid nohup sleep 77 … & sleep 0.4; echo ok
3711821 3711819 3711821 Ss sleep 77
$ ls -l /proc/3711819/fd
1 -> /tmp/repro.out    ← 后台子 shell 继承了外层 stdout/stderr（在真实故障里就是工具管道）
2 -> /tmp/repro.out
```

即：**只要后台部分是复合命令（`a && b &`、`(...) &` 等）且重定向只写在链尾，它就是子 shell，
会继承并长期持有外层 stdout/stderr**。而 `cd /tmp; setsid nohup … &`（后台是简单命令）不会复现——
bash 会直接 exec 该命令，不额外留 shell。

---

## 5. 现场处置（实际做的）

1. 读 `/proc/<pid>/syscall`、`/proc/<pid>/fd`、管道归属，确认原因是“后台子 shell 占管道”而不是：
   - 命令本身还在跑（curl 结果早已输出）；
   - serve 卡住（`/health` 正常；测试 serve 在 18766 上正常响应）；
   - 会话/工具队列问题（`meta.steering` 线程正常挂起，等 tool 返回）。
2. `kill 3709781`（只杀后台子 shell）。
3. 观察结果：
   - dev 的 bash 工具返回：最后一个 tool item 变为 `('bash','done', 1796169)`（ms，≈29.9 分钟）；
   - `meta.steering` 变空 → steer 被消费；
   - dev 立刻输出进展报告并继续执行（见 §6）；
   - 测试 serve 3709784（`setsid` 独立会话）仍在运行，端口 18766 仍可用；
   - `dipi serve`(3669411) 未重启，其它会话不受影响。

为什么不用 `abort`：由 §3.4 推论，abort 会卡在等 `is_streaming` 变 false，救不回来，还会堵住该连接；
而且 abort 会丢掉当前回合（已消耗的模型上下文/工具结果），不如 kill 子 shell 让 turn 自然继续。

---

## 6. dev 会话恢复后的进展与预计

dev 自己给出的进展（18:26 左右）：

**已完成**
- dipi 侧（都在 `dipi-for-web` 副本，`dipi/` 只读且干净）：
  - 01 命令目录、`/help` 单一来源 —— 已打 patch 并验证可 apply；
  - 02 服务端 prompt 附件大小校验 —— 已打 patch；
  - 03 cookie 认证（新增 `web_auth.rs`，7 单测 + 2 HTTP 集成测试，fmt/clippy/test/build 通过）—— 已打 patch；
  - 04 `read_attachment` RPC —— 已打 patch（待验证）。
- `dipi-web`（Vue 3.5.48 + Vite 8.4.6 + Pinia 4.1.1 + markdown-it 15.3.0 + DOMPurify 3.5.2，
  TypeScript 锁 6.0.3 以兼容 vue-tsc）：协议层、store、UI 组件、命令、补全、附件、队列、查找、通知、键位、
  fixture-gen、golden fixtures 完成；29 个契约测试通过；`pnpm build` 通过（gzip 后 109 KB）。
- 测试用 serve 已起（`dipi-for-web` release 二进制，`127.0.0.1:18766`，独立 agent-dir），
  `/auth/login` 200+HttpOnly/Secure/SameSite=Strict/Max-Age=43200 cookie、错 token 401 已验证。
- 已部署 `/var/www/dipi-web`（dist 已复制）、nginx 8766 站点配好并验证 200（含 CSP 等响应头）。

**剩余（按原计划）**
- 浏览器端到端自测（rustwright）：登录、会话、命令、附件、question 流程等，并修问题；
- patch 04 的说明文档、patch 03/04 整理；dipi-web 的 README/DECISIONS 和文档；git 提交；
  最终产物同步到下载目录。

**预计时间**：约 1～1.5 小时（若模型流式/ question 流程出问题，可能再延 30 分钟）。

---

## 7. 怎么处理这类问题

### 7.1 现场急救（当某个会话又出现“工具一直 running、steer/abort 没反应”）

1. 先看是不是同样的模式：`ps -ef | grep <命令片段>`，找 `wchan=do_wait` 的 `/bin/bash -c <那条命令>` 子 shell；
   `ls -l /proc/<它的 pid>/fd` 看 1/2 是不是 `pipe:[...]`；再在 `/proc/<dipi serve pid>/fd` 里找同 inode 的读端。
2. 确认后 `kill <子 shell pid>`（只杀子 shell；如果后台进程用 `setsid` 起的，不会被一起杀掉）。
3. 工具会立刻返回，steer 队列会被消费，会话自动继续。

### 7.2 写命令时的规避规则（给模型/自己用）

**坏**（本次事故）：

```sh
cd dir && rm -f sock && setsid nohup ./bin serve … > log 2>&1 < /dev/null & sleep 2; curl …
```

**好**（任选其一）：

```sh
# A. 把重定向放在整个后台组上
( cd dir && rm -f sock && setsid nohup ./bin serve … ) > log 2>&1 < /dev/null & sleep 2; curl …

# B. 后台部分只留简单命令（cd/rm 单独成句）
cd dir; rm -f sock
setsid nohup ./bin serve … > log 2>&1 < /dev/null & sleep 2; curl …
```

另外给 bash 调用带 `timeout`（工具参数）也能兜底：超时分支会 `kill_group(pid)`，把同一进程组的子 shell 一并清掉。

### 7.3 产品侧修复建议（crates/dipi-tools/src/bash.rs）

| 方案 | 改法 | 代价 | 评价 |
|---|---|---|---|
| **A（推荐，改动最小）** | `bash.rs:370-371` 改为：`child.wait()` 结束后用 `tokio::time::timeout(250ms, out_handle)` / 对 err 同样处理；超时就 abort 两个 reader，并在输出末尾附注“后台进程仍持有 stdout/stderr，输出可能截断” | 约 15 行 | 保留流式输出与正常命令行为；彻底消除“工具永久挂起”，让 run loop 不再被卡死 |
| B | 把 stdout/stderr 落到临时文件（而不是管道），退出后读文件 | 较大（需改流式 on_update 逻辑） | 彻底无 EOF 问题，但改动面大 |
| C | `timeout` 设默认值（如 30 分钟） | 1 行 | 只是缓解：带 timeout 时 `kill_group` 能清掉子 shell，但用户/模型没传 timeout 时仍会挂 30 分钟 |

额外建议：
- 子 shell 挂住时 `abort` 救不回来（§3.4）——修了 A 之后这个死角自然消失；顺手可让 `abort` 路径也能中断 reader 等待。
- 测试建议（单测/集成）：调用 bash 工具执行 `sh -c 'sleep 5 & echo ok'`（后台进程持有 stdout），断言工具在 < 2 s 内返回。

---

## 8. 影响范围与风险

- 任何“后台启动守护进程 + 复合命令（`&&`/`(…)`）+ 只把重定向写在链尾”的 bash 调用都会永久挂住整个 run；
- 挂住期间该会话的 steer / abort / answer_question 全部不可用（同一连接还被 abort 阻塞时更糟），
  但 `dipi serve` 本身和其它会话不受影响（实测生产 serve 一直正常，其它会话继续 streaming）；
- 会话数据未损坏（工具最终以 done 结束，输出完整保留）。

## 9. 后续

- [ ] 是否按 §7.3-A 出补丁：需要在 `dipi-for-web` 副本做 commit + 导出 patch + 写设计/说明文档（按 `dipi-work/AGENTS.md` 交付流程）。
- [ ] dev 会话剩余工作（浏览器自测 → 修问题 → 文档/提交/产物同步）在进行中。
- 临时复现文件（`/tmp/repro.out`、`/tmp/y`）与临时进程已清理；`dipi/` 未改动；生产 serve 未重启。
