use dipi_client::terminal_caps::TerminalCapabilities;
use std::io::Write;

pub(crate) fn terminal_setup_sequence(caps: TerminalCapabilities) -> String {
    let mut setup = String::from("\x1b[?1049h\x1b[?25l");
    if caps.bracketed_paste {
        setup.push_str("\x1b[?2004h");
    }
    if caps.mouse {
        setup.push_str("\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
    }
    setup
}

pub(crate) fn terminal_teardown_sequence(caps: TerminalCapabilities) -> String {
    let mut teardown = String::new();
    if caps.mouse {
        teardown.push_str("\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l");
    }
    if caps.bracketed_paste {
        teardown.push_str("\x1b[?2004l");
    }
    teardown.push_str("\x1b[0m\x1b[?25h\x1b[?1049l");
    teardown
}

#[cfg(unix)]
pub(crate) struct TerminalGuard {
    pub(crate) orig: libc::termios,
    pub(crate) caps: TerminalCapabilities,
}

#[cfg(unix)]
impl TerminalGuard {
    pub(crate) fn enter(caps: TerminalCapabilities) -> std::io::Result<Self> {
        unsafe {
            let mut term: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut term) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let orig = term;
            term.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
            term.c_iflag &= !(libc::IXON | libc::ICRNL | libc::BRKINT | libc::INPCK | libc::ISTRIP);
            term.c_cc[libc::VMIN] = 1;
            term.c_cc[libc::VTIME] = 0;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Alternate screen + hidden cursor; optional bracketed paste and SGR
            // mouse press/release/drag/motion tracking based on detected caps.
            print!("{}", terminal_setup_sequence(caps));
            let _ = std::io::stdout().flush();
            Ok(Self { orig, caps })
        }
    }
}

#[cfg(unix)]
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.orig);
        }
        print!("{}", terminal_teardown_sequence(self.caps));
        let _ = std::io::stdout().flush();
    }
}

#[cfg(windows)]
pub(crate) struct TerminalGuard {
    pub(crate) input: windows_sys::Win32::Foundation::HANDLE,
    pub(crate) output: windows_sys::Win32::Foundation::HANDLE,
    pub(crate) orig_input: u32,
    pub(crate) orig_output: u32,
    pub(crate) orig_output_cp: u32,
    pub(crate) caps: TerminalCapabilities,
}

#[cfg(windows)]
impl TerminalGuard {
    pub(crate) fn enter(caps: TerminalCapabilities) -> std::io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_EXTENDED_FLAGS, ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT,
            ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT, ENABLE_QUICK_EDIT_MODE,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
            GetConsoleMode, GetConsoleOutputCP, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
            SetConsoleMode, SetConsoleOutputCP,
        };
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if input.is_null()
                || input == INVALID_HANDLE_VALUE
                || output.is_null()
                || output == INVALID_HANDLE_VALUE
            {
                return Err(std::io::Error::last_os_error());
            }
            let mut orig_input = 0u32;
            if GetConsoleMode(input, &mut orig_input) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut orig_output = 0u32;
            if GetConsoleMode(output, &mut orig_output) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let new_input = (orig_input
                & !(ENABLE_ECHO_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_PROCESSED_INPUT
                    | ENABLE_MOUSE_INPUT
                    | ENABLE_QUICK_EDIT_MODE
                    | ENABLE_WINDOW_INPUT))
                | ENABLE_EXTENDED_FLAGS
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            let new_output =
                orig_output | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            if SetConsoleMode(output, new_output) == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Windows console does not support virtual terminal processing",
                ));
            }
            if SetConsoleMode(input, new_input) == 0 {
                let _ = SetConsoleMode(output, orig_output);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Windows console does not support virtual terminal input (use Windows Terminal or Windows 10+)",
                ));
            }
            let orig_output_cp = GetConsoleOutputCP();
            let _ = SetConsoleOutputCP(65001);
            print!("{}", terminal_setup_sequence(caps));
            let _ = std::io::stdout().flush();
            Ok(Self {
                input,
                output,
                orig_input,
                orig_output,
                orig_output_cp,
                caps,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::{SetConsoleMode, SetConsoleOutputCP};
        print!("{}", terminal_teardown_sequence(self.caps));
        let _ = std::io::stdout().flush();
        unsafe {
            let _ = SetConsoleMode(self.input, self.orig_input);
            let _ = SetConsoleMode(self.output, self.orig_output);
            let _ = SetConsoleOutputCP(self.orig_output_cp);
        }
    }
}

#[cfg(unix)]
pub(crate) fn terminal_size() -> (usize, usize) {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            (ws.ws_col as usize, ws.ws_row as usize)
        } else {
            (80, 24)
        }
    }
}

#[cfg(windows)]
pub(crate) fn terminal_size() -> (usize, usize) {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(handle, &mut info) != 0 {
            let cols = info.srWindow.Right - info.srWindow.Left + 1;
            let rows = info.srWindow.Bottom - info.srWindow.Top + 1;
            if cols > 0 && rows > 0 {
                return (cols as usize, rows as usize);
            }
        }
        (80, 24)
    }
}

#[cfg(unix)]
pub(crate) fn read_byte_timeout(timeout_ms: i32) -> Option<u8> {
    unsafe {
        let mut fds = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let r = libc::poll(&mut fds, 1, timeout_ms);
        if r > 0 && (fds.revents & libc::POLLIN) != 0 {
            let mut b = 0u8;
            if libc::read(
                libc::STDIN_FILENO,
                &mut b as *mut u8 as *mut libc::c_void,
                1,
            ) == 1
            {
                return Some(b);
            }
        }
        None
    }
}

#[cfg(unix)]
pub(crate) fn read_byte_blocking() -> Option<u8> {
    // Read directly from the fd: mixing std::io::stdin()'s internal buffer with
    // poll()/libc::read() in the escape parser would split sequences like ESC [ A
    // and leak "[A" into the editor when the wheel/arrow key is used.
    let mut b = 0u8;
    loop {
        let n = unsafe {
            libc::read(
                libc::STDIN_FILENO,
                &mut b as *mut u8 as *mut libc::c_void,
                1,
            )
        };
        if n == 1 {
            return Some(b);
        }
        if n == 0 {
            return None;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return None;
    }
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct WinInputPending {
    pub(crate) bytes: std::collections::VecDeque<u8>,
    pub(crate) high_surrogate: Option<u16>,
}

#[cfg(windows)]
thread_local! {
    pub(crate) static WIN_INPUT_PENDING: std::cell::RefCell<WinInputPending> =
        std::cell::RefCell::new(WinInputPending::default());
}

#[cfg(windows)]
pub(crate) fn win_wait_input(timeout_ms: Option<i32>) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        match timeout_ms {
            Some(ms) => WaitForSingleObject(handle, ms.max(0) as u32) == WAIT_OBJECT_0,
            None => WaitForSingleObject(handle, u32::MAX) == WAIT_OBJECT_0,
        }
    }
}

#[cfg(windows)]
pub(crate) fn win_read_wchar(timeout_ms: Option<i32>) -> Option<u16> {
    use windows_sys::Win32::System::Console::{GetStdHandle, ReadConsoleW, STD_INPUT_HANDLE};
    if !win_wait_input(timeout_ms) {
        return None;
    }
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let mut ch: u16 = 0;
        let mut read = 0u32;
        if ReadConsoleW(
            handle,
            &mut ch as *mut u16 as *mut core::ffi::c_void,
            1,
            &mut read,
            std::ptr::null(),
        ) != 0
            && read == 1
        {
            Some(ch)
        } else {
            None
        }
    }
}

#[cfg(windows)]
pub(crate) fn win_read_byte(timeout_ms: Option<i32>) -> Option<u8> {
    if let Some(byte) = WIN_INPUT_PENDING.with(|p| p.borrow_mut().bytes.pop_front()) {
        return Some(byte);
    }
    loop {
        let high = WIN_INPUT_PENDING.with(|p| p.borrow().high_surrogate);
        let ch = win_read_wchar(timeout_ms)?;
        let code_point = if let Some(high) = high {
            WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = None);
            if (0xDC00..=0xDFFF).contains(&ch) {
                0x10000 + (((high as u32 - 0xD800) << 10) | (ch as u32 - 0xDC00))
            } else {
                if (0xD800..=0xDBFF).contains(&ch) {
                    WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = Some(ch));
                }
                0xFFFD
            }
        } else if (0xD800..=0xDBFF).contains(&ch) {
            WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = Some(ch));
            continue;
        } else {
            ch as u32
        };
        let c = char::from_u32(code_point).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        let encoded = c.encode_utf8(&mut buf).as_bytes();
        if encoded.is_empty() {
            continue;
        }
        let rest = encoded[1..].to_vec();
        WIN_INPUT_PENDING.with(|p| {
            let mut state = p.borrow_mut();
            for b in rest.into_iter().rev() {
                state.bytes.push_front(b);
            }
        });
        return Some(encoded[0]);
    }
}

#[cfg(windows)]
pub(crate) fn read_byte_timeout(timeout_ms: i32) -> Option<u8> {
    win_read_byte(Some(timeout_ms))
}

#[cfg(windows)]
pub(crate) fn read_byte_blocking() -> Option<u8> {
    win_read_byte(None)
}

pub(crate) fn esc_timeout_ms() -> i32 {
    std::env::var("DIPI_TUI_ESC_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(60)
}

pub(crate) fn read_utf8_char(first: u8) -> char {
    if first < 0x80 {
        return first as char;
    }
    let len = if first & 0xe0 == 0xc0 {
        2
    } else if first & 0xf0 == 0xe0 {
        3
    } else {
        4
    };
    let mut bytes = vec![first];
    for _ in 1..len {
        if let Some(b) = read_byte_blocking() {
            bytes.push(b);
        }
    }
    String::from_utf8_lossy(&bytes)
        .chars()
        .next()
        .unwrap_or('?')
}
