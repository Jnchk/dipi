# 远程 Windows TUI 报 `No API key`（API key/配置路径解析问题）

Status: **问题 A（API key/配置路径解析）已修复**；问题 B（远程 workspace cwd）按用户决定暂不改。远程 TUI 把本机路径作为 workspace cwd 的问题属于独立现象，用户明确**现在暂不修改**；本文保留该现象作记录。

## 环境

- 服务端：Linux `nb`，`dipi serve --socket /run/user/1000/dipi/serve.sock --http 192.168.101.91:8765`
- 服务端工作目录：`/proc/3593142/cwd -> /home/jinchk`
- 客户端：Windows 上的 dipi TUI（通过远程 serve 连接）
- 服务端配置：`~/.dipi/settings.json` 默认 provider `opencode-go`，模型 `deepseek-v4.1-flash`
- 服务端 agent 目录默认：Linux `/home/jinchk/.dipi`；如果 server 运行在 Windows，则应是服务端自己的 `C:\Users\<server-user>\.dipi`（不是远程客户端用户目录）

## 症状（事实记录）

1. Windows 上打开 dipi 后，TUI 显示/落盘的工作目录为：

   `~/C:\Users\jinchk/C:\Users\jinchk/C:\Users\jinchk`

   （属于远程 workspace cwd 传递问题，见下文“独立问题”；**本次不改**）

2. 发送 `hi` 失败，报错：

   `No API key found for provider "opencode-go"`

3. 服务端生成的会话目录名出现重复拼接的 Windows 路径，例如：

   `~/.dipi/sessions/--C--Users-jinchk-C--Users-jinchk-C--Users-jinchk-...--/`

4. 对应会话文件头中的 `cwd` 已经是重复拼接后的路径：

   `"cwd":"C:\\Users\\jinchk/C:\\Users\\jinchk/C:\\Users\\jinchk/C:\\Users\\jinchk"`

## 证据

### 服务端凭据与命令

- `~/.dipi/auth.json` 内容为 `{}`。
- `~/.dipi/models.json` 中 `opencode-go.apiKey` 的值是命令：

  `!/usr/bin/systemd-creds decrypt --user "$HOME/.dipi/opencode-go.cred" -`

- `~/.dipi/opencode-go.cred` 存在（223 字节）。
- 对照验证：
  - 在有效目录 `/home/jinchk/jinchk/self-working-panel` 下执行该命令，标准输出有 51 字节；
  - 在无效 cwd（例如 `C:\Users\jinchk`）下，命令因工作目录不存在而失败。
- `dipi-serve` 进程环境中没有 `OPENCODE_API_KEY` 等 API key 环境变量，仅有 `DIPI_SERVE_TOKEN`。

## 根因（已澄清）

### A. API key 报错的真正根因（本次要修）

**解析 `models.json` 中的 API key / 配置（尤其是 `!command`）时，不应该使用“会话工作目录”作为 `$HOME`/路径基准，而应该由 server 使用自己的配置上下文解析。**

- 服务端自己的配置根应为服务端 agent/config 目录，默认 `.dipi`：
  - Linux server：`/home/xxx/.dipi`
  - Windows server：`C:\Users\xxx\.dipi`
  - 若启动时指定 `--agent-dir` / `PI_CODING_AGENT_DIR`，则以服务端解析后的 agent 目录为准。
- 配置值中的 `$HOME` / `~` 应使用服务端进程自身的 home/环境变量，`!command` 的 working directory 也应使用服务端自己的配置/启动上下文，不应随会话 workspace cwd 改变，更不应使用客户端本地路径。
- 当前实现错误地把 `session_cwd` 传入 `ModelRegistry::load` 并用于配置值/命令解析；命令因为无效 session cwd 启动失败，失败被静默转换为空字符串，最后才表现为误导性的 `No API key found for provider "opencode-go"`。
- 即使远程 workspace cwd 本身有效，配置解析绑定 session cwd 也是错误设计，会导致切换会话目录时凭据/配置路径行为漂移；本次必须将两者解耦。

### B. 远程 workspace cwd 重复拼接（独立问题，本次不改）

- Windows 客户端把本机当前目录 `C:\Users\jinchk` 作为远程 workspace cwd 发给 Linux 服务端；服务端创建/初始化会话时直接接收并按 Linux 路径规范化，导致重复拼接。
- 这与上面的 `No API key` 报错**没有因果关系**：API key 报错的根因是配置解析错误地使用了 session cwd。用户明确该 workspace cwd 问题现在可以不改；后续若需要再单独处理远程 workspace 语义（服务端校验/回退或显式选择服务端目录）。

## 预期行为

- API key 和配置中的命令/路径由 server 使用自己的配置根解析；Windows server 使用 `C:\Users\xxx\.dipi`，Linux server 使用 `/home/xxx/.dipi`（或服务端指定/解析后的 agent dir）。
- 在服务端已有可用凭据的情况下，发送消息不应因 session/客户端 cwd 报缺少 API key。
- 远程 TUI workspace cwd 显示/会话目录问题本次保持不变（记录为独立待办）。

## 代码位置（当前工作区核对）

- `crates/dipi-cli/src/runtime.rs`：
  - 使用 session 的 cwd 构造 `ModelRegistry::load(&agent_dir, &session_cwd, ...)`（约 `runtime.rs:211-214`）。
- `crates/dipi-core/src/model_registry.rs`：
  - `load_models_file(..., cwd)` 用传入 cwd 调用 `resolve_value()` 解析 `apiKey`/`baseUrl`/`headers` 等配置值；
  - `resolve_value()` 对 `!` 开头的命令执行 `sh -c`（Windows 为 `cmd /C`），并设置 `.current_dir(cwd)`；
  - `provider_api_key()` 又重新用 `Path::new(".")` 调用 `resolve_value()`（依赖服务端进程当前目录，与加载时的 cwd 不一致）；
  - 命令启动/执行失败时返回空字符串，最终 `resolve_for_stream()` 返回 `No API key found for provider "opencode-go"`。
- `crates/dipi-core/src/config.rs`：
  - `normalize_path()` 对非绝对路径执行 `base.join(expanded)`；远程 TUI 的 `C:\Users\...` 在 Linux 被当相对路径拼接（属于独立 workspace cwd 问题，本次不改）。

## 修复方向

1. 将 `ModelRegistry` 的配置解析基准改为 **server 自己拥有的固定上下文**（服务端 agent 目录/服务端 home/服务端启动目录，按实现统一约定；默认 `~/.dipi`，Linux `/home/xxx/.dipi`，Windows `C:\Users\xxx\.dipi`），不再传/使用 `session_cwd` 解析 API key/配置值。
2. `!command` 不再 `.current_dir(session_cwd)`；使用服务端配置基准或服务端自身启动 cwd，并与 `provider_api_key()` 的重解析路径保持一致，避免两处解析基准不同。
3. 对 `!command` 失败保留可诊断信息（如状态/ stderr 摘要，敏感值脱敏），不要把命令失败静默伪装成“没有 API key”。
4. 远程 workspace cwd 问题（TUI 把本机路径当 workspace 发给 serve）本次不改；坏会话清理也暂不处理。

## 验证要点

- 在服务端配置 `apiKey: "!<command>"` 时，无论会话 cwd 是什么（有效目录、无效目录、远程 Windows 传回路径），API key 都能从服务端自己的 `.dipi`/home 配置解析成功。
- 服务端在 Linux 时使用 `/home/xxx/.dipi`；模拟服务端在 Windows 时使用 `C:\Users\xxx\.dipi`（通过 home/agent dir 解析测试覆盖），不依赖客户端路径。
- `$HOME`/`~`/相对配置路径均使用服务端环境与配置根，不随 session cwd 改变。
- `!command` 失败时出现明确错误/诊断，而不是误导性的 `No API key found`。
