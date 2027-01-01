use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::Level;

use crate::command::CommandSender;
use crate::command::string_reader::StringReader;
use crate::plugin::server::server_command::ServerCommandEvent;
use crate::server::Server;
use crate::tui::TuiLogBuffer;
use crate::tui::metrics::{MetricsCollector, MetricsSnapshot};
use crate::tui::render::render_frame;
use crate::tui::terminal::{
    KeyCode, KeyEvent, TermEvent, TerminalGuard, poll_event, terminal_size, write_frame,
};
use crate::{SHOULD_STOP, stop_or_exit_server, stop_server};

const MAX_HISTORY: usize = 200;
const METRICS_INTERVAL: Duration = Duration::from_millis(250);
const POLL_TIMEOUT_MS: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarTab {
    Players,
    Sublevels,
    Worlds,
    Threads,
}

impl SidebarTab {
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Players => Self::Sublevels,
            Self::Sublevels => Self::Worlds,
            Self::Worlds => Self::Threads,
            Self::Threads => Self::Players,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    Info,
    Warn,
    Error,
}

impl LogFilter {
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Info,
            Self::Info => Self::Warn,
            Self::Warn => Self::Error,
            Self::Error => Self::All,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Info => "INFO+",
            Self::Warn => "WARN+",
            Self::Error => "ERROR",
        }
    }

    #[must_use]
    pub const fn allows(self, level: Level) -> bool {
        match self {
            Self::All => true,
            Self::Info => matches!(level, Level::INFO | Level::WARN | Level::ERROR),
            Self::Warn => matches!(level, Level::WARN | Level::ERROR),
            Self::Error => matches!(level, Level::ERROR),
        }
    }
}

/// Interactive UI state (tabs, scrolling, input line, history, tab completion).
pub struct TuiUiState {
    pub active_tab: SidebarTab,
    pub narrow_show_sidebar: bool,
    pub log_filter: LogFilter,
    pub log_scroll: usize,
    pub sidebar_scroll: usize,

    pub input: String,
    /// Cursor position in UTF-8 byte index within `input`.
    cursor_byte: usize,
    history: VecDeque<String>,
    history_index: Option<usize>,
    draft_before_history: String,

    completion_start: usize,
    completion_candidates: Vec<String>,
    completion_idx: usize,
    hint: String,
}

impl Default for TuiUiState {
    fn default() -> Self {
        Self::new()
    }
}

impl TuiUiState {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_tab: SidebarTab::Players,
            narrow_show_sidebar: false,
            log_filter: LogFilter::All,
            log_scroll: 0,
            sidebar_scroll: 0,
            input: String::new(),
            cursor_byte: 0,
            history: VecDeque::new(),
            history_index: None,
            draft_before_history: String::new(),
            completion_start: 0,
            completion_candidates: Vec::new(),
            completion_idx: 0,
            hint: String::new(),
        }
    }

    #[must_use]
    pub fn cursor_chars(&self) -> usize {
        self.input[..self.cursor_byte].chars().count()
    }

    #[must_use]
    pub fn inline_hint(&self) -> &str {
        if self.cursor_byte == self.input.len() {
            &self.hint
        } else {
            ""
        }
    }

    #[must_use]
    pub fn completion_preview(&self) -> Option<String> {
        if self.completion_candidates.len() <= 1 {
            return None;
        }
        let mut preview = String::new();
        for (idx, item) in self.completion_candidates.iter().take(6).enumerate() {
            if idx > 0 {
                preview.push_str(", ");
            }
            preview.push_str(item);
        }
        if self.completion_candidates.len() > 6 {
            preview.push_str(", …");
        }
        Some(preview)
    }

    fn clear_completion(&mut self) {
        self.completion_candidates.clear();
        self.completion_idx = 0;
        self.hint.clear();
    }

    fn insert_char(&mut self, ch: char) {
        self.input.insert(self.cursor_byte, ch);
        self.cursor_byte += ch.len_utf8();
        self.history_index = None;
        self.clear_completion();
    }

    fn backspace(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.input, self.cursor_byte);
        self.input.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        self.history_index = None;
        self.clear_completion();
    }

    fn delete_char(&mut self) {
        if self.cursor_byte >= self.input.len() {
            return;
        }
        let next = next_char_boundary(&self.input, self.cursor_byte);
        self.input.drain(self.cursor_byte..next);
        self.history_index = None;
        self.clear_completion();
    }

    fn delete_word_backwards(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        let mut idx = self.cursor_byte;
        while idx > 0 {
            let prev = prev_char_boundary(&self.input, idx);
            if !self.input[prev..idx].chars().all(char::is_whitespace) {
                break;
            }
            idx = prev;
        }
        while idx > 0 {
            let prev = prev_char_boundary(&self.input, idx);
            if self.input[prev..idx].chars().all(char::is_whitespace) {
                break;
            }
            idx = prev;
        }
        self.input.drain(idx..self.cursor_byte);
        self.cursor_byte = idx;
        self.history_index = None;
        self.clear_completion();
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_idx = match self.history_index {
            None => {
                self.draft_before_history.clone_from(&self.input);
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(next_idx);
        self.input.clone_from(&self.history[next_idx]);
        self.cursor_byte = self.input.len();
        self.clear_completion();
    }

    fn history_down(&mut self) {
        let Some(idx) = self.history_index else {
            return;
        };
        if idx + 1 >= self.history.len() {
            self.history_index = None;
            self.input.clone_from(&self.draft_before_history);
        } else {
            let next_idx = idx + 1;
            self.history_index = Some(next_idx);
            self.input.clone_from(&self.history[next_idx]);
        }
        self.cursor_byte = self.input.len();
        self.clear_completion();
    }

    fn take_submitted(&mut self) -> Option<String> {
        let cmd = self.input.trim().to_string();
        self.input.clear();
        self.cursor_byte = 0;
        self.history_index = None;
        self.draft_before_history.clear();
        self.clear_completion();

        if cmd.is_empty() {
            return None;
        }
        if self.history.back().is_none_or(|last| last != &cmd) {
            if self.history.len() >= MAX_HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(cmd.clone());
        }
        Some(cmd)
    }

    fn update_hint(&mut self, server: Option<&Arc<Server>>) {
        self.hint.clear();
        if self.input.is_empty() || self.cursor_byte < self.input.len() {
            return;
        }
        let Some(server) = server else {
            return;
        };
        let (start, candidates) = compute_completions(server, &self.input, self.cursor_byte);
        if let Some(first) = candidates.first() {
            let prefix = &self.input[start.min(self.input.len())..];
            if first.starts_with('<') {
                if self.input.ends_with(' ') {
                    self.hint.clone_from(first);
                }
            } else if let Some(rest) = first.strip_prefix(prefix) {
                self.hint = rest.to_string();
            }
        }
    }

    fn apply_tab_completion(&mut self, server: Option<&Arc<Server>>, reverse: bool) {
        let Some(server) = server else {
            return;
        };

        if self.completion_candidates.is_empty() {
            let (start, candidates) = compute_completions(server, &self.input, self.cursor_byte);
            if candidates.is_empty() {
                return;
            }
            self.completion_start = start.min(self.cursor_byte);
            self.completion_candidates = candidates;
            self.completion_idx = 0;
        } else if reverse {
            self.completion_idx = if self.completion_idx == 0 {
                self.completion_candidates.len() - 1
            } else {
                self.completion_idx - 1
            };
        } else {
            self.completion_idx = (self.completion_idx + 1) % self.completion_candidates.len();
        }

        let choice = self.completion_candidates[self.completion_idx].clone();
        self.input
            .replace_range(self.completion_start..self.cursor_byte, &choice);
        self.cursor_byte = self.completion_start + choice.len();
        self.hint.clear();
    }

    /// Handles one key event. Returns `Some(command)` if the user pressed Enter on a non-empty line.
    #[expect(clippy::too_many_lines)]
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        server: Option<&Arc<Server>>,
        page_size: usize,
        narrow: bool,
    ) -> KeyAction {
        match (key.code, key.ctrl, key.alt) {
            (KeyCode::Char('c'), true, false) => return KeyAction::Interrupt,
            (KeyCode::Char('d'), true, false) if self.input.is_empty() => return KeyAction::Eof,
            (KeyCode::Char('l'), true, false) => return KeyAction::ForceRedraw,
            (KeyCode::Char('a'), true, false) | (KeyCode::Home, false, false) => {
                self.cursor_byte = 0;
                self.clear_completion();
            }
            (KeyCode::Char('e'), true, false) | (KeyCode::End, false, false) => {
                if self.cursor_byte == self.input.len() && self.log_scroll > 0 {
                    self.log_scroll = 0;
                } else {
                    self.cursor_byte = self.input.len();
                    self.update_hint(server);
                }
            }
            (KeyCode::Char('u'), true, false) => {
                self.input.drain(..self.cursor_byte);
                self.cursor_byte = 0;
                self.clear_completion();
            }
            (KeyCode::Char('k'), true, false) => {
                self.input.truncate(self.cursor_byte);
                self.clear_completion();
            }
            (KeyCode::Char('w'), true, false) => {
                self.delete_word_backwards();
                self.update_hint(server);
            }
            (KeyCode::Char('f'), true, false) | (KeyCode::F(5), false, false) => {
                self.log_filter = self.log_filter.next();
                self.log_scroll = 0;
            }
            (KeyCode::F(1), false, false) | (KeyCode::Char('1'), false, true) => {
                self.select_tab(SidebarTab::Players, narrow);
            }
            (KeyCode::F(2), false, false) | (KeyCode::Char('2'), false, true) => {
                self.select_tab(SidebarTab::Sublevels, narrow);
            }
            (KeyCode::F(3), false, false) | (KeyCode::Char('3'), false, true) => {
                self.select_tab(SidebarTab::Worlds, narrow);
            }
            (KeyCode::F(4), false, false) | (KeyCode::Char('4'), false, true) => {
                self.select_tab(SidebarTab::Threads, narrow);
            }
            (KeyCode::Esc, false, false) => {
                if self.narrow_show_sidebar {
                    self.narrow_show_sidebar = false;
                } else if !self.completion_candidates.is_empty() {
                    self.clear_completion();
                } else if self.log_scroll > 0 {
                    self.log_scroll = 0;
                }
            }
            (KeyCode::PageUp, false, false) => {
                if key.shift {
                    self.sidebar_scroll = self.sidebar_scroll.saturating_sub(page_size.max(1));
                } else {
                    self.log_scroll = self.log_scroll.saturating_add(page_size.max(1));
                }
            }
            (KeyCode::PageDown, false, false) => {
                if key.shift {
                    self.sidebar_scroll = self.sidebar_scroll.saturating_add(page_size.max(1));
                } else {
                    self.log_scroll = self.log_scroll.saturating_sub(page_size.max(1));
                }
            }
            (KeyCode::Up, false, true) => {
                self.sidebar_scroll = self.sidebar_scroll.saturating_sub(1);
            }
            (KeyCode::Down, false, true) => {
                self.sidebar_scroll = self.sidebar_scroll.saturating_add(1);
            }
            (KeyCode::Up, true, false) => {
                self.log_scroll = self.log_scroll.saturating_add(1);
            }
            (KeyCode::Down, true, false) => {
                self.log_scroll = self.log_scroll.saturating_sub(1);
            }
            (KeyCode::Up, false, false) => {
                self.history_up();
            }
            (KeyCode::Down, false, false) => {
                self.history_down();
            }
            (KeyCode::Left, false, false) => {
                if self.cursor_byte > 0 {
                    self.cursor_byte = prev_char_boundary(&self.input, self.cursor_byte);
                    self.clear_completion();
                }
            }
            (KeyCode::Right, false, false) => {
                if self.cursor_byte < self.input.len() {
                    self.cursor_byte = next_char_boundary(&self.input, self.cursor_byte);
                    self.clear_completion();
                } else if !self.hint.is_empty() {
                    let h = std::mem::take(&mut self.hint);
                    self.input.push_str(&h);
                    self.cursor_byte = self.input.len();
                }
            }
            (KeyCode::Tab, false, false) => {
                if self.input.is_empty() && server.is_none() {
                    self.active_tab = self.active_tab.next();
                    self.sidebar_scroll = 0;
                } else {
                    self.apply_tab_completion(server, false);
                }
            }
            (KeyCode::BackTab, false, false) => {
                self.apply_tab_completion(server, true);
            }
            (KeyCode::Backspace, false, false) => {
                self.backspace();
                self.update_hint(server);
            }
            (KeyCode::Delete, false, false) => {
                self.delete_char();
                self.update_hint(server);
            }
            (KeyCode::Enter, false, false) => {
                if let Some(cmd) = self.take_submitted() {
                    return KeyAction::RunCommand(cmd);
                }
            }
            (KeyCode::Char(ch), false, false) if !ch.is_control() => {
                self.insert_char(ch);
                self.update_hint(server);
            }
            _ => {}
        }

        KeyAction::Redraw
    }

    fn select_tab(&mut self, tab: SidebarTab, narrow: bool) {
        if narrow {
            if self.narrow_show_sidebar && self.active_tab == tab {
                self.narrow_show_sidebar = false;
            } else {
                self.active_tab = tab;
                self.narrow_show_sidebar = true;
            }
        } else {
            self.active_tab = tab;
        }
        self.sidebar_scroll = 0;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction {
    Redraw,
    ForceRedraw,
    RunCommand(String),
    Interrupt,
    Eof,
}

/// Runs the dedicated TUI thread until `stop_flag` is raised.
pub fn run_tui_loop(
    logs: &TuiLogBuffer,
    server_slot: &Mutex<Option<Arc<Server>>>,
    stop_flag: &AtomicBool,
    allow_console_commands: bool,
) {
    let Ok(_guard) = TerminalGuard::enter() else {
        return;
    };

    let mut ui = TuiUiState::new();
    let mut collector = MetricsCollector::new();
    let mut metrics = MetricsSnapshot::default();
    let mut last_metrics_refresh = Instant::now()
        .checked_sub(METRICS_INTERVAL)
        .unwrap_or_else(Instant::now);
    let mut last_log_seq = u64::MAX;
    let mut last_size = terminal_size();
    let mut dirty = true;

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        let current_size = terminal_size();
        if current_size != last_size {
            last_size = current_size;
            dirty = true;
        }

        let server = server_slot.lock().ok().and_then(|guard| guard.clone());

        if now.duration_since(last_metrics_refresh) >= METRICS_INTERVAL {
            metrics = collector.collect(server.as_ref());
            last_metrics_refresh = now;
            dirty = true;
        }

        let seq = logs.sequence();
        if seq != last_log_seq {
            last_log_seq = seq;
            dirty = true;
        }

        if dirty {
            let entries = logs.snapshot();
            let frame = render_frame(&ui, &metrics, &entries, last_size.0, last_size.1);
            let _ = write_frame(&frame);
            dirty = false;
        }

        if let Some(event) = poll_event(POLL_TIMEOUT_MS) {
            match event {
                TermEvent::Resize(cols, rows) => {
                    last_size = (cols, rows);
                    dirty = true;
                }
                TermEvent::Key(key) => {
                    let page = usize::from(last_size.1).saturating_sub(12).max(4) / 2;
                    let narrow = last_size.0 < 96;
                    match ui.handle_key(key, server.as_ref(), page, narrow) {
                        KeyAction::Redraw | KeyAction::ForceRedraw => {
                            dirty = true;
                        }
                        KeyAction::Interrupt => {
                            tracing::warn!("Received Ctrl+C; stopping server...");
                            stop_or_exit_server();
                            dirty = true;
                        }
                        KeyAction::Eof => {
                            tracing::info!("Received Ctrl+D; stopping server...");
                            stop_server();
                            dirty = true;
                        }
                        KeyAction::RunCommand(cmd) => {
                            dirty = true;
                            if !allow_console_commands {
                                tracing::warn!("Console commands are disabled in configuration.");
                                continue;
                            }
                            if let Some(ref srv) = server {
                                tracing::info!("> {cmd}");
                                dispatch_console_command(srv.clone(), cmd);
                            } else {
                                tracing::warn!(
                                    "Server is still starting up; command ignored: {cmd}"
                                );
                            }
                        }
                    }
                }
            }
        }

        if SHOULD_STOP.load(Ordering::Relaxed) && stop_flag.load(Ordering::Relaxed) {
            break;
        }
    }
}

fn dispatch_console_command(server: Arc<Server>, line: String) {
    server.clone().spawn_task(async move {
        let mut event = ServerCommandEvent::new(line.clone());
        server.plugin_manager.fire(&server, &mut event).await;
        if !event.cancelled {
            server
                .command_dispatcher
                .load()
                .handle_command(&CommandSender::Console.into_source(&server), &line);
        }
    });
}

fn compute_completions(server: &Arc<Server>, line: &str, pos: usize) -> (usize, Vec<String>) {
    let cmd_to_cursor = &line[..pos.min(line.len())];
    let has_slash = cmd_to_cursor.starts_with('/');
    let cmd = if has_slash {
        &cmd_to_cursor[1..]
    } else {
        cmd_to_cursor
    };

    let dispatcher = server.command_dispatcher.load();
    let source = CommandSender::Console.into_source(server);

    if cmd.trim().is_empty() {
        let mut suggestions: Vec<String> = dispatcher
            .get_all_commands()
            .keys()
            .map(ToString::to_string)
            .collect();
        suggestions.sort_unstable();
        return (pos, suggestions);
    }

    if let Some(cursor) = pos.checked_sub(usize::from(has_slash)) {
        let mut reader = StringReader::new(cmd);
        if reader.peek() == Some('/') {
            reader.skip();
        }
        let parsed = dispatcher.parse(&mut reader, &source);
        let suggestions = dispatcher.get_completion_suggestions(parsed, cursor);

        if !suggestions.is_empty() {
            let start = suggestions.range.start + usize::from(has_slash);
            let mut items: Vec<String> = suggestions
                .suggestions
                .into_iter()
                .map(|s| s.text.cached_text().clone())
                .collect();
            items.sort_unstable();
            items.dedup();
            return (start, items);
        }
    }

    (0, Vec::new())
}

const fn prev_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.saturating_sub(1);
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

const fn next_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.saturating_add(1);
    if idx > s.len() {
        idx = s.len();
    }
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
