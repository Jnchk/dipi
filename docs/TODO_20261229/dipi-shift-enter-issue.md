# dipi TUI Shift+Enter / Ctrl+Enter 键位异常问题记录

- Status: 高概率定位到终端按键编码路径，待抓包确认原始字节
- 日期: 2026-12-29
- 影响范围: `dipi` TUI 输入编辑器快捷键
- 性质: bug description / issue（本 session 不改代码）

## 1. 症状（用户报告）

1. `Shift+Enter` 有时候不好使；进一步确认：**按 Shift+Enter 会直接发送消息**（而不是在输入框换行）。
2. `Ctrl+Enter` 实际表现为**换行**。

预期行为（README / 源码 / help）：

| 按键 | 空闲时 | 流式输出时 |
|---|---|---|
| Enter | 发送消息 | steer（追加引导） |
| Ctrl+Enter | 正常发送 | queue（排队 followUp） |
| Shift+Enter | 输入框换行 | 输入框换行（与 Ctrl+J 等效） |
| Ctrl+J | 输入框换行 | 输入框换行 |

实际观察到：

- `Shift+Enter` → 直接发送（在有文本时触发提交；空输入时可能看起来“没反应/不好使”）。
- `Ctrl+Enter` → 输入框换行。

## 2. 当前环境事实

- 当前 dipi 进程 PID `3630748`，运行在 `/dev/pts/2`。
- 通过 SSH 连接：`SSH_CLIENT=192.168.101.2 52081 22`，`SSH_CONNECTION=192.168.101.2 52081 192.168.101.91 22`。
- 进程环境：`TERM=xterm-256color`、`LANG=zh_CN.UTF-8`。
- 进程树中未见 tmux（dipi 直接挂在 sshd-session → bash 下），未见 Windows Terminal 环境变量（SSH 通常不转发 `WT_SESSION`/`TERM_PROGRAM`）。
- 因此只能确认是“从 192.168.101.2 通过 SSH 连接的 xterm-256color 终端”，具体终端模拟器/版本尚不能从服务器侧确定。

## 3. 代码证据（事实）

### 3.1 当前字节到按键的映射

`crates/dipi-cli/src/tui.rs:795-796`：

```rust
0x0d => Some(Key::Enter),
0x0a => Some(Key::Newline),
```

- `0x0d` (CR) → `Key::Enter` → `submit_editor(false)`（`tui.rs:5617`）
- `0x0a` (LF) → `Key::Newline` → `self.editor.newline()`（`tui.rs:5619`）

这意味着：**如果终端发送 CR，就会发送消息；如果终端发送 LF，就会换行**。终端在 legacy 模式下无法表达 Shift/Ctrl 修饰时，最典型的结果正是：

- Shift+Enter 与普通 Enter 一样发送 CR `0x0d` → 走 `Key::Enter` → 提交/发送（流式时 steer）；
- Ctrl+Enter 发送 LF `0x0a`（与 Ctrl+J 相同） → 走 `Key::Newline` → 换行。

这与用户报告的两个现象完全吻合。

### 3.2 Ctrl+Enter / Shift+Enter 的处理路径

- `Key::CtrlEnter` 在 `tui.rs:5618` 调用 `self.submit_editor(true)`；空闲时 `prompt_delivery_for(false, true)` 返回 `Normal`（正常发送），流式时返回 `Queue`（`tui.rs:2145-2152`）。
- 代码中没有任何路径把 `Key::CtrlEnter` 映射成 `Key::Newline`。
- 因此“Ctrl+Enter 换行”只能说明最终进入编辑器的是 `Key::Newline`，而最可能就是终端发了 LF `0x0a`。

### 3.3 Shift+Enter 的识别范围

`tui.rs:963-985` 的 `is_shift_enter_csi` 只识别精确 Shift 修饰的以下形式：

- CSI-u / kitty：`13;2u`、keypad `57414;2u`
- xterm modifyOtherKeys：`27;2;13~`
- 变体：`13;2~`

对应测试在 `tui.rs:12290-12307`、`tui.rs:16020-16028`。若终端实际只发普通 CR `0x0d`，这些分支完全不会命中，而是落到 `Key::Enter`，从而直接发送。

### 3.4 终端初始化没有启用增强键盘上报

`tui.rs:406-414` 的 `terminal_setup_sequence` 只发送：

- `ESC[?1049h` 进入备用屏
- `ESC[?25l` 隐藏光标
- `ESC[?2004h` 括号粘贴（若能力允许）
- `ESC[?1000h` 等鼠标模式

没有发送：
- kitty keyboard protocol 启用/推栈序列（如 `CSI > ... u`）
- xterm modifyOtherKeys 启用序列（如 `CSI > 4 ; 2 m`）
- Windows win32-input-mode（`CSI ? 9001 h`）等

如果终端本身不主动发送扩展序列，dipi 收不到任何 Shift/Ctrl+Enter 区分信息。

### 3.5 文档已知限制

`README.md:750-765` 明确写了：

- Windows Terminal 默认不发送独立的 Ctrl+Enter 序列，也不支持 modifyOtherKeys；
- 需要用户在 Windows Terminal 配置 `sendInput` keybinding（如 `\u001b[13;2u` / `\u001b[13;5u`）；
- `README.md:998-1001` 终端矩阵也说明 macOS Terminal.app、tmux、Windows Terminal 可能需要手工绑定或 `extended-keys`。

所以当前现象与现有代码路径/文档声明一致。

## 4. 假设与可反驳预测

### H1（当前最符合现象）：终端在 legacy 模式下发送 CR/LF

假设：当前 SSH 终端没有启用扩展键盘协议；按 Shift+Enter 时发送与普通 Enter 相同的 CR `0x0d`；按 Ctrl+Enter 时发送 LF `0x0a`（相当于 Ctrl+J）。

预测：
- 原始字节抓包：Shift+Enter = `0d`；普通 Enter = `0d`；Ctrl+Enter = `0a`；Ctrl+J = `0a`。
- dipi 行为：Shift+Enter 触发 `Key::Enter` → 有内容时发送/流式 steer；Ctrl+Enter 触发 `Key::Newline` → 换行。
- 在 Windows Terminal 添加 `sendInput` keybinding 后，Shift+Enter 输出 `ESC[13;2u`，Ctrl+Enter 输出 `ESC[13;5u`，行为恢复正常。
- 若 Shift+Enter 在空输入/不同状态下看起来“没反应/不好使”，是因为空内容提交被 `submit_editor` 忽略或流式状态变成 steer，而不是按键被识别成换行。

### H2：终端发送了未支持的 Shift+Enter 序列

假设：终端/版本发送了 `is_shift_enter_csi` 未覆盖的变体（例如带事件类型/附加字段的 CSI-u、其他 keypad code、其他 modifier 组合），导致解析为 `None` 或被当成 Enter。

预测：
- 抓包可见 Shift+Enter 不是 `0d`，而是一段 ESC 开头序列，且不同于 `13;2u` / `57414;2u` / `27;2;13~` / `13;2~`。
- 若序列被完全吞掉，不会出现“直接发送”；若被解析成 Enter，需看是否某条前缀/默认分支误判。

### H3：ESC 解析超时导致间歇性失败

假设：Shift+Enter 若以 ESC 序列发送，SSH 延迟导致 `ESC` 与后续字节间隔超过 `PI_TUI_ESC_TIMEOUT`（默认 60ms），`parse_escape` 先把 ESC 当成 `Esc`，剩余字符落入编辑器或触发取消。

预测：
- 问题出现时输入框出现异常字符（如 `[13;2u`）或界面退出当前模式/取消操作。
- 设置 `PI_TUI_ESC_TIMEOUT=500` 后 Shift+Enter 稳定性明显提高。
- 该假设不能解释当前确定性的“Shift+Enter 直接发送 / Ctrl+Enter 换行”，属于次要可能。

### H4：终端侧自定义键位绑定

假设：Windows Terminal 或系统输入法/工具把 Shift+Enter 绑定成了发送 CR / Enter，把 Ctrl+Enter 绑定成了 LF 或 Shift+Enter 序列。

预测：
- 检查 Windows Terminal `settings.json` 的 `actions` / keybindings 能看到 `ctrl+enter`、`shift+enter`、`sendInput` 相关配置。
- 修改/清空绑定后，抓包字节随之变化。

当前证据最支持 H1；仍需一次原始字节抓包确认字节，不能把“抓包结论”直接当成已验证事实。

## 5. 诊断步骤（需要用户执行一次）

在同一个 Windows 终端另开一个 SSH 标签页，运行原始字节抓取程序（不修改仓库，仅命令行临时执行）：

```bash
python3 - <<'PY'
import select, sys, termios, tty

fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
try:
    tty.setraw(fd)
    print("raw mode: press Enter / Shift+Enter / Ctrl+Enter / Ctrl+J / Alt+Enter; Ctrl+C to quit", flush=True)
    while True:
        b = sys.stdin.buffer.read(1)
        if not b or b == b"\x03":
            break
        seq = b
        while select.select([sys.stdin], [], [], 0.05)[0]:
            nxt = sys.stdin.buffer.read(1)
            if not nxt:
                break
            seq += nxt
        print(seq.hex(" "), repr(seq), flush=True)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
PY
```

依次按：
1. 普通 Enter
2. Shift+Enter
3. Ctrl+Enter
4. Ctrl+J
5. Alt+Enter

记录每次输出的十六进制字节，重点确认：

- 普通 Enter 是否为 `0d`
- Ctrl+Enter 是否为 `0a`
- Shift+Enter 是否为与 Enter 相同的 `0d`
- 是否收到 CSI-u/modifyOtherKeys 序列 `1b 5b 31 33 3b 32 75` / `1b 5b 31 33 3b 35 75` 等

同时检查 Windows Terminal 设置中的自定义 keybinding（是否有此前照 README 配过的 `sendInput`），以及终端类型/版本。

## 6. 修复方向（待确认后再实施）

### 方案 A：在 TUI 初始化和退出时启用增强键盘协议（推荐优先验证）

- 初始化时按终端能力发送相应启用序列，退出时成对恢复：
  - kitty keyboard protocol（push/pop，至少开启 disambiguate 标志）；
  - xterm modifyOtherKeys；
  - 或 Windows Terminal 支持的 win32-input-mode。
- 需先确认目标终端版本支持哪种协议、启用后是否影响现有输入（方向键、F1-F12、粘贴、鼠标、Esc 超时）。
- 同时让 `parse_escape`/`parse_csi_sequence` 兼容协议产生的额外字段（如事件类型、alternate key）。
- 加单测覆盖所有新旧序列；PTY/integration 测试注入序列验证行为。

### 方案 B：保留现状，依赖终端 keybinding（临时绕过）

- README 已有说明；用户可在 Windows Terminal 配：
  - `shift+enter` → `sendInput` `\u001b[13;2u`
  - `ctrl+enter` → `sendInput` `\u001b[13;5u`
- 缺点：不是默认可用，需要每个终端手工配置；且仍可能被 H3 的 60ms ESC 超时影响。

### 方案 C：调整 `0x0a` 映射（不推荐，需慎重）

- 不能简单把 LF 改成 Ctrl+Enter：Ctrl+J 在现有键位中是换行，改了会破坏 `Ctrl+J` 换行语义，而且终端发送 LF 时仍无法判断用户按的是 Ctrl+J 还是 Ctrl+Enter。

## 7. 验收标准（修复后）

- [ ] 抓包确认的终端序列均被正确解析。
- [ ] 空闲/流式状态下：
  - Enter：空闲发送；流式 steer；
  - Ctrl+Enter：空闲发送；流式 queue；
  - Shift+Enter / Ctrl+J：编辑器插入换行，不触发发送或 queue；
  - Esc：正常中止/退出当前模式，不误吞或残留序列字符。
- [ ] 现有解析单测通过，并新增目标终端序列测试。
- [ ] `scripts/pty_smoke.py` 或对应 PTY 测试覆盖 Shift+Enter / Ctrl+Enter 序列注入。
- [ ] `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline`、`cargo test --workspace --offline`、`cargo build --release --offline` 通过。
- [ ] Windows Terminal / 当前 SSH 环境手工验证；修复后部署 `~/.me/bin/dipi` 并验证。
