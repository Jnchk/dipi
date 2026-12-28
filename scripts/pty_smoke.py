#!/usr/bin/env python3
"""PTY smoke test for the dipi TUI.

Drives a real `dipi serve` + `dipi` TUI pair inside a pseudo-terminal and checks
startup, new session creation, streaming prompt, fold toggle, scrolling, search,
OSC 52 copy, resize, disconnect notice + /reconnect recovery, and exit.

Intended to be invoked from `crates/dipi-cli/tests/integration.rs` (Unix only)
with a mock LLM server configured via the agent directory, or manually.
"""
import argparse
import errno
import fcntl
import os
import pty
import re
import select
import signal
import socket
import struct
import subprocess
import sys
import termios
import time

ANSI_CSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
ANSI_OSC = re.compile(r"\x1b\].*?(?:\x07|\x1b\\)", re.S)


def strip_ansi(text: str) -> str:
    text = ANSI_OSC.sub("", text)
    return ANSI_CSI.sub("", text)


class PtySession:
    def __init__(self, argv, env, cwd, rows=30, cols=100):
        self.rows = rows
        self.cols = cols
        master_fd, slave_fd = pty.openpty()
        fcntl.ioctl(slave_fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

        def setup_child():
            os.setsid()
            try:
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)
            except OSError:
                pass

        self.raw = ""
        self.proc = subprocess.Popen(
            argv,
            stdin=slave_fd,
            stdout=slave_fd,
            stderr=slave_fd,
            cwd=cwd,
            env=env,
            close_fds=True,
            preexec_fn=setup_child,
        )
        os.close(slave_fd)
        self.master_fd = master_fd
        self._set_nonblocking()

    def _set_nonblocking(self):
        flags = fcntl.fcntl(self.master_fd, fcntl.F_GETFL)
        fcntl.fcntl(self.master_fd, fcntl.F_SETFL, flags | os.O_NONBLOCK)

    def pump(self, timeout=0.2):
        deadline = time.time() + timeout
        got = False
        while True:
            remaining = deadline - time.time()
            if remaining < 0:
                break
            try:
                readable, _, _ = select.select([self.master_fd], [], [], max(remaining, 0.01))
            except (OSError, ValueError):
                break
            if not readable:
                if got:
                    break
                continue
            try:
                data = os.read(self.master_fd, 65536)
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    break
                if exc.errno in (errno.EAGAIN, errno.EWOULDBLOCK):
                    continue
                raise
            if not data:
                break
            self.raw += data.decode("utf-8", "replace")
            got = True
        return got

    def plain(self):
        return strip_ansi(self.raw)

    def send(self, data):
        if isinstance(data, str):
            data = data.encode()
        os.write(self.master_fd, data)

    def wait_for(self, needle, timeout=12.0, desc=None, plain=True):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.1)
            haystack = self.plain() if plain else self.raw
            if needle in haystack:
                return haystack
            if self.proc.poll() is not None:
                self.pump(0.1)
                haystack = self.plain() if plain else self.raw
                if needle in haystack:
                    return haystack
                raise RuntimeError(
                    f"TUI exited ({self.proc.returncode}) while waiting for {desc or needle!r}; tail:\n{self.plain()[-2000:]}"
                )
        raise RuntimeError(
            f"timeout waiting for {desc or needle!r}; plain tail:\n{self.plain()[-2000:]}\nraw tail:\n{self.raw[-1000:]}"
        )

    def wait_new(self, start_len, needle, timeout=12.0, desc=None):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.1)
            if needle in self.plain()[start_len:]:
                return
            if self.proc.poll() is not None:
                raise RuntimeError(
                    f"TUI exited ({self.proc.returncode}) while waiting for {desc or needle!r}; tail:\n{self.plain()[start_len:][-2000:]}"
                )
        raise RuntimeError(
            f"timeout waiting for new {desc or needle!r}; new plain tail:\n{self.plain()[start_len:][-2000:]}"
        )

    def resize(self, rows, cols):
        self.rows, self.cols = rows, cols
        fcntl.ioctl(
            self.master_fd,
            termios.TIOCSWINSZ,
            struct.pack("HHHH", rows, cols, 0, 0),
        )
        try:
            os.kill(self.proc.pid, signal.SIGWINCH)
        except ProcessLookupError:
            pass

    def close(self):
        try:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
        finally:
            try:
                os.close(self.master_fd)
            except OSError:
                pass


def wait_socket(path, timeout=8.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
                sock.settimeout(0.2)
                sock.connect(path)
                return
        except OSError:
            time.sleep(0.05)
    raise RuntimeError(f"serve socket did not become ready: {path}")


def start_serve(binary, agent_dir, home, cwd, socket_path, log_file):
    env = os.environ.copy()
    env["HOME"] = home
    env["DIPI_SOCKET"] = socket_path
    env.pop("PI_CODING_AGENT_DIR", None)
    env.pop("PI_CODING_AGENT_SESSION_DIR", None)
    log = open(log_file, "ab")
    proc = subprocess.Popen(
        [binary, "serve", "--agent-dir", agent_dir, "--socket", socket_path],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=log,
        start_new_session=True,
    )
    log.close()
    try:
        wait_socket(socket_path)
    except Exception:
        proc.terminate()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
        raise
    return proc


def stop_serve(proc):
    if proc is None:
        return
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", required=True)
    parser.add_argument("--agent-dir", required=True)
    parser.add_argument("--home", required=True)
    parser.add_argument("--cwd", required=True)
    parser.add_argument("--socket", required=True)
    args = parser.parse_args()

    log_dir = os.path.dirname(args.socket)
    serve_log = os.path.join(log_dir, "serve-pty-smoke.log")
    serve = None
    tui = None
    try:
        serve = start_serve(args.bin, args.agent_dir, args.home, args.cwd, args.socket, serve_log)

        # Make sure the TUI does not auto-start another daemon; we manage one.
        tui_config = os.path.join(args.agent_dir, "tui.json")
        with open(tui_config, "w", encoding="utf-8") as f:
            f.write('{"autoStartServe": false, "autoStartServeWithHost": false}\n')

        env = os.environ.copy()
        env.update(
            {
                "HOME": args.home,
                "TERM": "xterm-256color",
                "COLORTERM": "truecolor",
                "DIPI_SOCKET": args.socket,
                "DIPI_OSC52": "1",
                "DIPI_SYNC_OUTPUT": "1",
                "DIPI_MOUSE": "1",
                "DIPI_BRACKETED_PASTE": "1",
            }
        )
        env.pop("NO_COLOR", None)
        env.pop("PI_CODING_AGENT_DIR", None)
        env.pop("PI_CODING_AGENT_SESSION_DIR", None)

        tui = PtySession(
            [
                args.bin,
                "--agent-dir",
                args.agent_dir,
                "--provider",
                "mock",
                "--model",
                "mock-model",
            ],
            env,
            args.cwd,
        )

        # 1. Startup / unattached view.
        tui.wait_for("dipi ", desc="startup header")
        tui.wait_for("Ctrl+N", desc="startup shortcut hint")

        # 2. Create a session and stream a tool call + final reply.
        tui.send("\x0e")  # Ctrl+N
        tui.pump(0.5)
        tui.send("hello smoke")
        tui.send("\r")
        tui.wait_for("final smoke reply", timeout=20, desc="streamed final reply")
        tui.wait_for("1 command", desc="collapsed command fold summary")

        # 3. Expand folds with Ctrl+O twice (outer phase then child command).
        tui.send("\x0f")
        tui.pump(0.3)
        tui.send("\x0f")
        tui.wait_for("smoke-tool", timeout=8, desc="expanded command output")
        tui.send("\x0f")
        tui.pump(0.2)
        tui.send("\x0f")
        tui.pump(0.2)

        # 4. Scroll with PgUp/PgDn and jump to bottom with Ctrl+G.
        start = len(tui.plain())
        tui.send("\x1b[5~")
        tui.pump(0.2)
        tui.send("\x1b[6~")
        tui.pump(0.2)
        tui.send("\x07")
        tui.wait_new(start, "Jumped to latest output", timeout=5, desc="jump-to-bottom notice")

        # 5. Transcript search + next + clear.
        tui.send("/find smoke\r")
        tui.wait_for("for smoke", timeout=6, desc="search match notice")
        tui.send("/find\r")
        tui.wait_for("Search cleared", timeout=6, desc="search clear notice")

        # 6. Keyboard copy emits OSC 52.
        tui.send("/copy message\r")
        deadline = time.time() + 6
        while time.time() < deadline and "\x1b]52;c;" not in tui.raw:
            tui.pump(0.1)
        if "\x1b]52;c;" not in tui.raw:
            raise RuntimeError("OSC 52 clipboard escape was not emitted by /copy message")

        # 7. Resize and verify the UI redraws and remains responsive.
        tui.resize(40, 120)
        tui.pump(0.4)
        resize_start = len(tui.plain())
        tui.send("/help\r")
        tui.wait_new(resize_start, "Commands: /help", timeout=6, desc="help after resize")
        tui.resize(30, 100)
        tui.pump(0.3)

        # 8. Kill serve -> persistent Connection lost notice; restart + /reconnect.
        stop_serve(serve)
        serve = None
        tui.wait_for("Connection lost", timeout=8, desc="connection lost notice")
        tui.wait_for("use /reconnect", timeout=4, desc="reconnect hint")
        serve = start_serve(args.bin, args.agent_dir, args.home, args.cwd, args.socket, serve_log)
        tui.send("/reconnect\r")
        tui.wait_for("Reconnected", timeout=10, desc="reconnect success notice")

        # 9. Clean exit.
        tui.send("\x11")  # Ctrl+Q
        deadline = time.time() + 6
        while time.time() < deadline and tui.proc.poll() is None:
            tui.pump(0.1)
        if tui.proc.poll() is None:
            raise RuntimeError(f"TUI did not exit after Ctrl+Q; tail:\n{tui.plain()[-1500:]}")
        if tui.proc.returncode != 0:
            raise RuntimeError(f"TUI exited with code {tui.proc.returncode}")
        print("PTY smoke OK")
    finally:
        if tui is not None:
            tui.close()
        stop_serve(serve)


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(f"PTY smoke FAILED: {exc}", file=sys.stderr)
        sys.exit(1)
