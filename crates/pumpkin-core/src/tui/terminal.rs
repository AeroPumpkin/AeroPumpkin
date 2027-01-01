use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// High-level terminal key events consumed by the TUI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    Key(KeyEvent),
    Resize(u16, u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    BackTab,
    Esc,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
}

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII guard that enters raw mode + alternate screen and restores the terminal on drop.
pub struct TerminalGuard {
    _private: (),
}

impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        platform::enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        let mut stdout = io::stdout().lock();
        // Enter alternate screen buffer, hide cursor, clear screen, move home.
        stdout.write_all(b"\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H")?;
        stdout.flush()?;

        Ok(Self { _private: () })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Restores the terminal to normal mode and exits the alternate screen.
///
/// Safe to call multiple times, including from a panic hook before printing a crash report.
pub fn restore_terminal() {
    if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut stdout = io::stdout().lock();
        // End synchronized output (in case interrupted mid-frame), reset SGR,
        // show cursor, and leave alternate screen.
        let _ = stdout.write_all(b"\x1b[?2026l\x1b[0m\x1b[?25h\x1b[?1049l");
        let _ = stdout.flush();
        platform::disable_raw_mode();
    }
}

/// Writes an entire rendered frame atomically using synchronized output sequences.
pub fn write_frame(frame: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(b"\x1b[?2026h")?;
    stdout.write_all(frame.as_bytes())?;
    stdout.write_all(b"\x1b[?2026l")?;
    stdout.flush()
}

/// Returns `(columns, rows)` of the attached terminal, falling back to `(100, 30)`.
#[must_use]
pub fn terminal_size() -> (u16, u16) {
    platform::terminal_size().unwrap_or((100, 30))
}

/// Waits up to `timeout_ms` for the next keyboard or resize event.
pub fn poll_event(timeout_ms: u32) -> Option<TermEvent> {
    platform::poll_event(timeout_ms)
}

/// Returns the current OS thread count for this process, if supported on the platform.
#[must_use]
pub fn process_thread_count() -> Option<usize> {
    platform::process_thread_count()
}

#[cfg(windows)]
mod platform {
    use super::{KeyCode, KeyEvent, TermEvent};
    use std::ffi::c_void;
    use std::io;
    use std::sync::atomic::{AtomicU32, Ordering};

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    const ENABLE_WINDOW_INPUT: u32 = 0x0008;
    const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const DISABLE_NEWLINE_AUTO_RETURN: u32 = 0x0008;

    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const KEY_EVENT: u16 = 0x0001;
    const WINDOW_BUFFER_SIZE_EVENT: u16 = 0x0004;

    const RIGHT_ALT_PRESSED: u32 = 0x0001;
    const LEFT_ALT_PRESSED: u32 = 0x0002;
    const RIGHT_CTRL_PRESSED: u32 = 0x0004;
    const LEFT_CTRL_PRESSED: u32 = 0x0008;
    const SHIFT_PRESSED: u32 = 0x0010;

    const VK_BACK: u16 = 0x08;
    const VK_TAB: u16 = 0x09;
    const VK_RETURN: u16 = 0x0D;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_PRIOR: u16 = 0x21;
    const VK_NEXT: u16 = 0x22;
    const VK_END: u16 = 0x23;
    const VK_HOME: u16 = 0x24;
    const VK_LEFT: u16 = 0x25;
    const VK_UP: u16 = 0x26;
    const VK_RIGHT: u16 = 0x27;
    const VK_DOWN: u16 = 0x28;
    const VK_DELETE: u16 = 0x2E;
    const VK_F1: u16 = 0x70;
    const VK_F12: u16 = 0x7B;

    const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;

    static ORIG_IN_MODE: AtomicU32 = AtomicU32::new(0);
    static ORIG_OUT_MODE: AtomicU32 = AtomicU32::new(0);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }

    #[repr(C)]
    struct ConsoleScreenBufferInfo {
        dw_size: Coord,
        dw_cursor_position: Coord,
        w_attributes: u16,
        sr_window: SmallRect,
        dw_maximum_window_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeyEventRecord {
        b_key_down: i32,
        w_repeat_count: u16,
        w_virtual_key_code: u16,
        w_virtual_scan_code: u16,
        unicode_char: u16,
        dw_control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WindowBufferSizeRecord {
        dw_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputEventUnion {
        key_event: KeyEventRecord,
        window_buffer_size_event: WindowBufferSizeRecord,
        raw: [u32; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct InputRecord {
        event_type: u16,
        _pad: u16,
        event: InputEventUnion,
    }

    #[repr(C)]
    struct ThreadEntry32 {
        dw_size: u32,
        cnt_usage: u32,
        th32_thread_id: u32,
        th32_owner_process_id: u32,
        tp_base_pri: i32,
        tp_delta_pri: i32,
        dw_flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn GetConsoleMode(h_console_handle: *mut c_void, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: *mut c_void, dw_mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(
            h_console_output: *mut c_void,
            lp_console_screen_buffer_info: *mut ConsoleScreenBufferInfo,
        ) -> i32;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn ReadConsoleInputW(
            h_console_input: *mut c_void,
            lp_buffer: *mut InputRecord,
            n_length: u32,
            lp_number_of_events_read: *mut u32,
        ) -> i32;
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Thread32First(h_snapshot: *mut c_void, lpte: *mut ThreadEntry32) -> i32;
        fn Thread32Next(h_snapshot: *mut c_void, lpte: *mut ThreadEntry32) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    fn std_handle(which: u32) -> io::Result<*mut c_void> {
        // SAFETY: `GetStdHandle` is safe to call with standard Win32 handle constants.
        let handle = unsafe { GetStdHandle(which) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(handle)
        }
    }

    pub fn enable_raw_mode() -> io::Result<()> {
        let h_in = std_handle(STD_INPUT_HANDLE)?;
        let h_out = std_handle(STD_OUTPUT_HANDLE)?;

        let mut in_mode = 0u32;
        let mut out_mode = 0u32;
        // SAFETY: Valid console handles and stack-allocated mode pointers.
        unsafe {
            if GetConsoleMode(h_in, &raw mut in_mode) == 0 {
                return Err(io::Error::last_os_error());
            }
            if GetConsoleMode(h_out, &raw mut out_mode) == 0 {
                return Err(io::Error::last_os_error());
            }
        }

        ORIG_IN_MODE.store(in_mode, Ordering::SeqCst);
        ORIG_OUT_MODE.store(out_mode, Ordering::SeqCst);

        // Raw stdin: no line buffering, no echo, no quick-edit freeze, keep window resize events.
        let new_in_mode = ENABLE_WINDOW_INPUT | ENABLE_EXTENDED_FLAGS;
        // Enable VT sequences on stdout.
        let new_out_mode =
            out_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN;

        // SAFETY: Valid console handles with valid Win32 console mode bitmasks.
        unsafe {
            if SetConsoleMode(h_out, new_out_mode) == 0 {
                // Fallback without DISABLE_NEWLINE_AUTO_RETURN for older consoles.
                let fallback = out_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
                if SetConsoleMode(h_out, fallback) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if SetConsoleMode(h_in, new_in_mode) == 0 {
                let _ = SetConsoleMode(h_out, out_mode);
                return Err(io::Error::last_os_error());
            }
        }

        Ok(())
    }

    pub fn disable_raw_mode() {
        if let Ok(h_in) = std_handle(STD_INPUT_HANDLE) {
            let mode = ORIG_IN_MODE.load(Ordering::SeqCst);
            if mode != 0 {
                // SAFETY: Restores the previously queried console mode on a valid handle.
                unsafe {
                    let _ = SetConsoleMode(h_in, mode);
                }
            }
        }
        if let Ok(h_out) = std_handle(STD_OUTPUT_HANDLE) {
            let mode = ORIG_OUT_MODE.load(Ordering::SeqCst);
            if mode != 0 {
                // SAFETY: Restores the previously queried console mode on a valid handle.
                unsafe {
                    let _ = SetConsoleMode(h_out, mode);
                }
            }
        }
    }

    pub fn terminal_size() -> Option<(u16, u16)> {
        let h_out = std_handle(STD_OUTPUT_HANDLE).ok()?;
        let mut info = ConsoleScreenBufferInfo {
            dw_size: Coord { x: 0, y: 0 },
            dw_cursor_position: Coord { x: 0, y: 0 },
            w_attributes: 0,
            sr_window: SmallRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dw_maximum_window_size: Coord { x: 0, y: 0 },
        };
        // SAFETY: Valid console output handle and properly initialized struct pointer.
        let ok = unsafe { GetConsoleScreenBufferInfo(h_out, &raw mut info) };
        if ok == 0 {
            return None;
        }
        let cols = (info.sr_window.right - info.sr_window.left + 1).max(1) as u16;
        let rows = (info.sr_window.bottom - info.sr_window.top + 1).max(1) as u16;
        Some((cols, rows))
    }

    pub fn poll_event(timeout_ms: u32) -> Option<TermEvent> {
        let h_in = std_handle(STD_INPUT_HANDLE).ok()?;
        // SAFETY: `h_in` is a valid console input handle.
        let wait = unsafe { WaitForSingleObject(h_in, timeout_ms) };
        if wait != WAIT_OBJECT_0 {
            return None;
        }

        let mut record = InputRecord {
            event_type: 0,
            _pad: 0,
            event: InputEventUnion { raw: [0; 4] },
        };
        let mut read_count = 0u32;
        // SAFETY: Single `InputRecord` buffer with length 1 and valid out-pointer.
        let ok = unsafe { ReadConsoleInputW(h_in, &raw mut record, 1, &raw mut read_count) };
        if ok == 0 || read_count == 0 {
            return None;
        }

        match record.event_type {
            WINDOW_BUFFER_SIZE_EVENT => {
                let (cols, rows) = terminal_size().unwrap_or_else(|| {
                    // SAFETY: `event_type == WINDOW_BUFFER_SIZE_EVENT` selects this union field.
                    let sz = unsafe { record.event.window_buffer_size_event.dw_size };
                    (sz.x.max(1) as u16, sz.y.max(1) as u16)
                });
                Some(TermEvent::Resize(cols, rows))
            }
            KEY_EVENT => {
                // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union field.
                let key = unsafe { record.event.key_event };
                if key.b_key_down == 0 {
                    return None;
                }
                decode_win_key(key).map(TermEvent::Key)
            }
            _ => None,
        }
    }

    fn decode_win_key(key: KeyEventRecord) -> Option<KeyEvent> {
        let state = key.dw_control_key_state;
        let ctrl = (state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
        let alt = (state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED)) != 0;
        let shift = (state & SHIFT_PRESSED) != 0;

        let code = match key.w_virtual_key_code {
            VK_BACK => KeyCode::Backspace,
            VK_TAB => {
                if shift {
                    KeyCode::BackTab
                } else {
                    KeyCode::Tab
                }
            }
            VK_RETURN => KeyCode::Enter,
            VK_ESCAPE => KeyCode::Esc,
            VK_PRIOR => KeyCode::PageUp,
            VK_NEXT => KeyCode::PageDown,
            VK_END => KeyCode::End,
            VK_HOME => KeyCode::Home,
            VK_LEFT => KeyCode::Left,
            VK_UP => KeyCode::Up,
            VK_RIGHT => KeyCode::Right,
            VK_DOWN => KeyCode::Down,
            VK_DELETE => KeyCode::Delete,
            vk if (VK_F1..=VK_F12).contains(&vk) => KeyCode::F((vk - VK_F1 + 1) as u8),
            vk => {
                // Ctrl+A..Z on Windows sends control chars 1..=26 in `unicode_char`.
                if ctrl && !alt && (0x41..=0x5A).contains(&vk) {
                    let ch = char::from((vk as u8).to_ascii_lowercase());
                    return Some(KeyEvent {
                        code: KeyCode::Char(ch),
                        ctrl: true,
                        alt: false,
                        shift,
                    });
                }
                // Alt+1..9 for quick tab switching.
                if alt && !ctrl && (0x30..=0x39).contains(&vk) {
                    let ch = char::from(vk as u8);
                    return Some(KeyEvent {
                        code: KeyCode::Char(ch),
                        ctrl: false,
                        alt: true,
                        shift,
                    });
                }
                let u = key.unicode_char;
                if u == 0 || (0xD800..=0xDFFF).contains(&u) {
                    return None;
                }
                let ch = char::from_u32(u32::from(u))?;
                // AltGr on international keyboards sets both Ctrl and Alt.
                let is_altgr = ctrl && alt;
                return Some(KeyEvent {
                    code: KeyCode::Char(ch),
                    ctrl: if is_altgr { false } else { ctrl },
                    alt: if is_altgr { false } else { alt },
                    shift,
                });
            }
        };

        Some(KeyEvent {
            code,
            ctrl,
            alt,
            shift,
        })
    }

    pub fn process_thread_count() -> Option<usize> {
        let pid = std::process::id();
        // SAFETY: `TH32CS_SNAPTHREAD` takes a system-wide thread snapshot.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return None;
        }

        let mut entry = ThreadEntry32 {
            dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
            cnt_usage: 0,
            th32_thread_id: 0,
            th32_owner_process_id: 0,
            tp_base_pri: 0,
            tp_delta_pri: 0,
            dw_flags: 0,
        };

        let mut count = 0usize;
        // SAFETY: `snapshot` is valid and `entry.dw_size` is initialized to the struct size.
        unsafe {
            if Thread32First(snapshot, &raw mut entry) != 0 {
                loop {
                    if entry.th32_owner_process_id == pid {
                        count += 1;
                    }
                    if Thread32Next(snapshot, &raw mut entry) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }

        (count > 0).then_some(count)
    }
}

#[cfg(unix)]
mod platform {
    use super::{KeyCode, KeyEvent, TermEvent};
    use std::io;
    use std::sync::Mutex;

    static ORIG_TERMIOS: Mutex<Option<libc::termios>> = Mutex::new(None);

    pub fn enable_raw_mode() -> io::Result<()> {
        let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: `STDIN_FILENO` is a valid fd and `termios` is valid out-storage.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, termios.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `tcgetattr` succeeded, so `termios` is fully initialized.
        let orig = unsafe { termios.assume_init() };
        if let Ok(mut slot) = ORIG_TERMIOS.lock() {
            *slot = Some(orig);
        }

        let mut raw = orig;
        raw.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        raw.c_cflag |= libc::CS8;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 0;

        // SAFETY: `raw` is a valid modified `termios` struct.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn disable_raw_mode() {
        if let Ok(mut slot) = ORIG_TERMIOS.lock()
            && let Some(orig) = slot.take()
        {
            // SAFETY: Restores the original `termios` saved before entering raw mode.
            unsafe {
                let _ = libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const orig);
            }
        }
    }

    pub fn terminal_size() -> Option<(u16, u16)> {
        let mut ws = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `TIOCGWINSZ` writes terminal dimensions into `ws`.
        let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &raw mut ws) };
        if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            Some((ws.ws_col, ws.ws_row))
        } else {
            None
        }
    }

    fn read_byte(timeout_ms: i32) -> Option<u8> {
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: Valid single-element `pollfd` array.
        let ready = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
        if ready <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            return None;
        }
        let mut b = 0u8;
        // SAFETY: Reading 1 byte from `STDIN_FILENO` into stack byte `b`.
        let n = unsafe { libc::read(libc::STDIN_FILENO, (&raw mut b).cast(), 1) };
        (n == 1).then_some(b)
    }

    pub fn poll_event(timeout_ms: u32) -> Option<TermEvent> {
        let first = read_byte(timeout_ms.min(i32::MAX as u32) as i32)?;
        decode_unix_key(first).map(TermEvent::Key)
    }

    fn decode_unix_key(first: u8) -> Option<KeyEvent> {
        let plain = |code| KeyEvent {
            code,
            ctrl: false,
            alt: false,
            shift: false,
        };

        match first {
            b'\r' | b'\n' => Some(plain(KeyCode::Enter)),
            b'\t' => Some(plain(KeyCode::Tab)),
            0x7F | 0x08 => Some(plain(KeyCode::Backspace)),
            0x1B => decode_escape_sequence(),
            1..=26 => Some(KeyEvent {
                code: KeyCode::Char(char::from(first - 1 + b'a')),
                ctrl: true,
                alt: false,
                shift: false,
            }),
            0x20..=0x7E => Some(plain(KeyCode::Char(char::from(first)))),
            lead => {
                // Multi-byte UTF-8 sequence.
                let needed = if (lead & 0xE0) == 0xC0 {
                    2
                } else if (lead & 0xF0) == 0xE0 {
                    3
                } else if (lead & 0xF8) == 0xF0 {
                    4
                } else {
                    return None;
                };
                let mut buf = [0u8; 4];
                buf[0] = lead;
                for slot in buf.iter_mut().take(needed).skip(1) {
                    *slot = read_byte(10)?;
                }
                let s = std::str::from_utf8(&buf[..needed]).ok()?;
                let ch = s.chars().next()?;
                Some(plain(KeyCode::Char(ch)))
            }
        }
    }

    fn decode_escape_sequence() -> Option<KeyEvent> {
        let plain = |code| KeyEvent {
            code,
            ctrl: false,
            alt: false,
            shift: false,
        };

        let Some(second) = read_byte(15) else {
            return Some(plain(KeyCode::Esc));
        };

        match second {
            b'[' => decode_csi(),
            b'O' => match read_byte(15) {
                Some(b'P') => Some(plain(KeyCode::F(1))),
                Some(b'Q') => Some(plain(KeyCode::F(2))),
                Some(b'R') => Some(plain(KeyCode::F(3))),
                Some(b'S') => Some(plain(KeyCode::F(4))),
                Some(b'H') => Some(plain(KeyCode::Home)),
                Some(b'F') => Some(plain(KeyCode::End)),
                _ => None,
            },
            0x20..=0x7E => Some(KeyEvent {
                code: KeyCode::Char(char::from(second)),
                ctrl: false,
                alt: true,
                shift: false,
            }),
            _ => None,
        }
    }

    fn decode_csi() -> Option<KeyEvent> {
        let mut params = [0u8; 16];
        let mut len = 0usize;
        let final_byte = loop {
            let b = read_byte(15)?;
            if (0x40..=0x7E).contains(&b) {
                break b;
            }
            if len < params.len() {
                params[len] = b;
                len += 1;
            }
        };

        let param_str = std::str::from_utf8(&params[..len]).unwrap_or("");
        let mut parts = param_str.split(';');
        let first_num = parts.next().and_then(|s| s.parse::<u16>().ok());
        let modifier = parts.next().and_then(|s| s.parse::<u8>().ok()).unwrap_or(1);
        let mod_bits = modifier.saturating_sub(1);
        let shift = (mod_bits & 1) != 0;
        let alt = (mod_bits & 2) != 0;
        let ctrl = (mod_bits & 4) != 0;

        let code = match final_byte {
            b'A' => KeyCode::Up,
            b'B' => KeyCode::Down,
            b'C' => KeyCode::Right,
            b'D' => KeyCode::Left,
            b'H' => KeyCode::Home,
            b'F' => KeyCode::End,
            b'Z' => KeyCode::BackTab,
            b'P' => KeyCode::F(1),
            b'Q' => KeyCode::F(2),
            b'R' => KeyCode::F(3),
            b'S' => KeyCode::F(4),
            b'~' => match first_num {
                Some(1 | 7) => KeyCode::Home,
                Some(3) => KeyCode::Delete,
                Some(4 | 8) => KeyCode::End,
                Some(5) => KeyCode::PageUp,
                Some(6) => KeyCode::PageDown,
                Some(11) => KeyCode::F(1),
                Some(12) => KeyCode::F(2),
                Some(13) => KeyCode::F(3),
                Some(14) => KeyCode::F(4),
                Some(15) => KeyCode::F(5),
                Some(17) => KeyCode::F(6),
                Some(18) => KeyCode::F(7),
                Some(19) => KeyCode::F(8),
                _ => return None,
            },
            _ => return None,
        };

        Some(KeyEvent {
            code,
            ctrl,
            alt,
            shift,
        })
    }

    pub fn process_thread_count() -> Option<usize> {
        #[cfg(target_os = "linux")]
        {
            let status = std::fs::read_to_string("/proc/self/status").ok()?;
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Threads:") {
                    return rest.trim().parse::<usize>().ok();
                }
            }
            None
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}
