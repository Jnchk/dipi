# 让 Windows TUI 与 Linux TUI 共用 nb 上的同一个 dipi serve

Status: **已配置**（2026-12-28）。nb = `192.168.101.91`。

## 1. nb 上的 serve（已改）

单进程同时开两个监听：

- 本地 Unix socket：`/run/user/1000/dipi/serve.sock`（Linux TUI 不变）
- HTTP/WebSocket：`192.168.101.91:8765`（Windows TUI 远程连接，`/health`、`/ws`）

改动文件：

- `~/.dipi/serve-http.env`（`0600`）：`DIPI_SERVE_TOKEN=<64 位随机 hex>`，作为 `--token` 的来源
- `~/.config/systemd/user/dipi-serve.service`：
  - `ExecStart=%h/.me/bin/dipi serve --socket %t/dipi/serve.sock --http 192.168.101.91:8765`
  - `EnvironmentFile=%h/.dipi/serve-http.env`
  - 备份：`~/.config/systemd/user/dipi-serve.service.bak-<timestamp>`

纯文件配置方式已先用临时实例验证：`/health` 返回 `{"ok":true,"service":"dipi-serve"}`，无 token 访问 `/ws` 返回 `401`。

因为 Linux TUI 与 Windows TUI 连的是**同一个 serve 进程**（同一个 `SessionHub`），所以：

- 两侧看到同一批会话/同一个 live `AgentSession`；
- 同一会话两端同时 attach 时共享事件流与状态（serve 是 session JSONL 的唯一写者）；
- 模型、API key、MCP、skills、sessions 等全部仍在 nb 上的 `~/.dipi`；Windows 端不需要拷贝 `models.json`/`auth.json`/`mcp.json`。

## 2. Windows 端配置

把 `~/jinchk/pi-work/windows-tui.json` 拷到 Windows 的：

```
%USERPROFILE%\.dipi\tui.json
```

内容：

```json
{
  "autoStartServe": false,
  "autoStartServeWithHost": false,
  "host": "192.168.101.91:8765",
  "token": "<64 位 token，与 nb 的 ~/.dipi/serve-http.env 一致>"
}
```

- `autoStartServe: false`：Windows 上不拉起本地 daemon；
- `token` 也可以不写进文件，改用环境变量 `DIPI_SERVE_TOKEN`（优先级：`--token` > 环境变量 > `tui.json`）。`tui.json` 的 `token` 支持 `$VAR` / `!command` 语法。
- 然后直接运行 `dipi.exe`（上一轮产物：`~/jinchk/pi-work/dipi-x86_64-pc-windows-gnu.exe`）。

## 3. Windows 端已知限制：首个会话的 cwd

远程 TUI 会把**客户端当前目录**作为 `cwd` 发给 serve（`init_client` / `new_session`）。Windows 路径在 Linux 上不存在，直接点 "New Session" 会用 `C:\...` 建出 cwd 无效的会话（实测会被拼成 `C:\Users\...` 这种相对路径）。

规避方式（选一个）：

- 首次新建会话用 `/new /home/jinchk/jinchk`（或其它 nb 上存在的绝对路径）——服务端 `resolve_working_dir` 会按 Linux 路径校验并采用；
- 或直接打开已有会话：`dipi.exe -r`、`dipi.exe -c`、或 TUI 里 `/resume`——会话自带服务端 cwd；
- 之后的 `/new` 会继承当前会话的 cwd，不再需要写路径。

另有一个纯显示差异：Linux 端状态栏显示 `~/jinchk/pi-work`，Windows 端显示 `/home/jinchk/jinchk/pi-work`。原因是 `display_cwd()`（`crates/dipi-cli/src/tui.rs:5375`）用**客户端自己的** `dipi_core::config::home_dir()` 去缩短路径：Linux 客户端 home 是 `/home/jinchk`，能匹配；Windows 客户端 home 是 `C:\Users\<name>`，匹配不上服务端 Linux 路径，于是原样显示。功能不受影响，后续若要统一可在服务端返回 state 时附带已缩短的 `cwdDisplay`。

## 4. 验证步骤

nb 上：

```sh
ss -ltn | grep 8765
curl -s http://192.168.101.91:8765/health
systemctl --user status dipi-serve.service --no-pager | head
```

Windows 上（PowerShell）：

```powershell
Test-NetConnection 192.168.101.91 -Port 8765
```

然后启动 `dipi.exe`，`/resume` 或 `/new /home/jinchk/jinchk`，与 Linux 端确认能看到同一会话。

## 5. 安全与注意

- `ws://` + Bearer token 在局域网上明文传输，token 文件在 nb 为 `0600`、Windows 的 `tui.json` 也应保持仅本人可读；不要把 8765 暴露到公网。需要跨公网时走 SSH 隧道或 TLS 反向代理（客户端 `host` 支持 `wss://`/`https://`，使用平台证书校验）。
- 若 nb 重启后 systemd 用户服务按 `WantedBy=default.target` 自启；token 持久存在 `~/.dipi/serve-http.env`，Windows 配置无需更新。
- 当前这台 TUI 所用的 serve 在配置生效时需要重启一次，会断开现有 TUI 连接；会话已落盘，重开 `dipi` 后 `/resume` 即可继续（本次配置用 30 秒延迟重启，避免打断正在输出的回答）。
