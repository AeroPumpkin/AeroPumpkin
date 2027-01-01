//! Optional interactive terminal UI (TUI) replacing simple console logging.
//!
//! Displays live server metrics (TPS, MSPT sparkline, RAM, CPU, OS/Tokio/Rayon threads),
//! scrollable ANSI-colored logs, tabbed Players / Sublevels / Worlds / System panels,
//! and an interactive command input bar with history and tab completion.

mod app;
mod metrics;
mod render;
mod terminal;

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use pumpkin_config::AdvancedConfiguration;
use time::{OffsetDateTime, UtcOffset};
use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;

use crate::server::Server;
use crate::tui::render::LogEntry;

pub use terminal::restore_terminal;

const MAX_LOG_ENTRIES: usize = 2000;

struct TuiRuntime {
    server_slot: Arc<Mutex<Option<Arc<Server>>>>,
    stop_flag: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

static TUI_RUNTIME: OnceLock<TuiRuntime> = OnceLock::new();
static TUI_STOPPED: AtomicBool = AtomicBool::new(false);

/// Thread-safe ring buffer of recent log entries shared between `TuiLogLayer` and the TUI loop.
pub struct TuiLogBuffer {
    entries: Mutex<VecDeque<LogEntry>>,
    seq: AtomicU64,
}

impl TuiLogBuffer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::with_capacity(256)),
            seq: AtomicU64::new(0),
        }
    }

    pub fn push(&self, entry: LogEntry) {
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= MAX_LOG_ENTRIES {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
        self.seq.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<LogEntry> {
        self.entries
            .lock()
            .map_or_else(|_| Vec::new(), |guard| guard.iter().cloned().collect())
    }
}

impl Default for TuiLogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Tracing subscriber layer that formats log events into `TuiLogBuffer`.
pub struct TuiLogLayer {
    buffer: Arc<TuiLogBuffer>,
    show_timestamp: bool,
    timestamp_format: Vec<time::format_description::FormatItem<'static>>,
    utc_offset: UtcOffset,
    show_threads: bool,
    show_thread_ids: bool,
    show_target: bool,
}

impl TuiLogLayer {
    #[must_use]
    pub fn new(buffer: Arc<TuiLogBuffer>, config: &AdvancedConfiguration) -> Self {
        let utc_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
        let format_str: &'static str =
            Box::leak(config.logging.timestamp_format.clone().into_boxed_str());
        let timestamp_format = time::format_description::parse(format_str).unwrap_or_else(|_| {
            time::macros::format_description!("[hour]:[minute]:[second]").to_vec()
        });

        Self {
            buffer,
            show_timestamp: config.logging.timestamp,
            timestamp_format,
            utc_offset,
            show_threads: config.logging.threads,
            show_thread_ids: config.logging.thread_ids,
            show_target: config.logging.target,
        }
    }
}

impl<S> Layer<S> for TuiLogLayer
where
    S: Subscriber,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let metadata = event.metadata();
        let mut visitor = EventMessageVisitor::default();
        event.record(&mut visitor);

        let message = visitor.into_message();
        let timestamp = if self.show_timestamp {
            OffsetDateTime::now_utc()
                .to_offset(self.utc_offset)
                .format(&self.timestamp_format)
                .unwrap_or_default()
        } else {
            String::new()
        };

        let thread = if self.show_threads || self.show_thread_ids {
            let current = std::thread::current();
            let mut label = String::new();
            if self.show_threads
                && let Some(name) = current.name()
            {
                label.push_str(name);
            }
            if self.show_thread_ids {
                if !label.is_empty() {
                    label.push(' ');
                }
                let _ = fmt::Write::write_fmt(&mut label, format_args!("{:?}", current.id()));
            }
            (!label.is_empty()).then_some(label)
        } else {
            None
        };

        let target = self.show_target.then(|| metadata.target().to_string());

        if TUI_STOPPED.load(Ordering::Relaxed) {
            use std::io::Write;
            let mut stderr = std::io::stderr().lock();
            if timestamp.is_empty() {
                let _ = writeln!(stderr, "[{}] {message}", metadata.level());
            } else {
                let _ = writeln!(stderr, "{timestamp} {} {message}", metadata.level());
            }
            return;
        }

        self.buffer.push(LogEntry {
            level: *metadata.level(),
            timestamp,
            thread,
            target,
            message,
        });
    }
}

#[derive(Default)]
struct EventMessageVisitor {
    message: Option<String>,
    fields: Vec<(String, String)>,
}

impl EventMessageVisitor {
    fn into_message(self) -> String {
        let mut out = self.message.unwrap_or_default();
        for (k, v) in self.fields {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&k);
            out.push('=');
            out.push_str(&v);
        }
        out
    }
}

impl Visit for EventMessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields
                .push((field.name().to_string(), value.to_string()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let formatted = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(formatted);
        } else {
            self.fields.push((field.name().to_string(), formatted));
        }
    }
}

/// Starts the TUI background thread and returns the tracing layer that feeds its log panel.
#[must_use]
pub fn start(config: &AdvancedConfiguration) -> Option<TuiLogLayer> {
    let buffer = Arc::new(TuiLogBuffer::new());
    let layer = TuiLogLayer::new(Arc::clone(&buffer), config);

    let server_slot = Arc::new(Mutex::new(None));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let allow_commands = config.commands.use_console;

    let slot_clone = Arc::clone(&server_slot);
    let stop_clone = Arc::clone(&stop_flag);

    let handle = std::thread::Builder::new()
        .name("AeroPumpkin-TUI".into())
        .spawn(move || {
            app::run_tui_loop(&buffer, &slot_clone, &stop_clone, allow_commands);
        })
        .ok()?;

    let runtime = TuiRuntime {
        server_slot,
        stop_flag,
        handle: Mutex::new(Some(handle)),
    };

    if TUI_RUNTIME.set(runtime).is_err() {
        return None;
    }

    Some(layer)
}

/// Returns `true` if the interactive TUI is currently active.
#[must_use]
pub fn is_active() -> bool {
    TUI_RUNTIME.get().is_some()
}

/// Attaches the initialized `Server` instance so live metrics and command dispatch start working.
pub fn attach_server(server: Arc<Server>) {
    if let Some(rt) = TUI_RUNTIME.get()
        && let Ok(mut guard) = rt.server_slot.lock()
    {
        *guard = Some(server);
    }
}

/// Gracefully stops the TUI thread and restores the terminal to its normal state.
pub fn shutdown() {
    if let Some(rt) = TUI_RUNTIME.get() {
        rt.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = rt.handle.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
        TUI_STOPPED.store(true, Ordering::SeqCst);
    }
    restore_terminal();
}

#[cfg(test)]
mod tests {
    use super::app::{KeyAction, LogFilter, SidebarTab, TuiUiState};
    use super::metrics::{
        MetricsSnapshot, PlayerSnapshot, ServerState, SubLevelSnapshot, WorldSnapshot,
    };
    use super::render::{
        LogEntry, format_bytes, format_uptime, render_frame, visible_len, wrap_ansi_line,
    };
    use super::terminal::{KeyCode, KeyEvent};
    use crate::world::sublevel::SubLevelStats;
    use tracing::Level;

    #[test]
    fn ansi_visible_len_and_wrapping_preserve_sgr() {
        let styled = "\x1b[33mHello \x1b[1;32mWorld12345\x1b[0m";
        assert_eq!(visible_len(styled), 16);

        let wrapped = wrap_ansi_line(styled, 8);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(visible_len(&wrapped[0]), 8);
        assert_eq!(visible_len(&wrapped[1]), 8);
        assert!(wrapped[1].contains("\x1b[1;32m"));
    }

    #[test]
    fn render_frame_handles_wide_and_tiny_terminals() {
        let mut ui = TuiUiState::new();
        ui.input = "tick query".to_string();

        let metrics = MetricsSnapshot {
            uptime_secs: 3661,
            state: ServerState::Running,
            listen_addr: "0.0.0.0:25565".to_string(),
            max_players: 20,
            plugin_count: 2,
            tps: 20.0,
            target_tps: 20.0,
            mspt_avg: 12.4,
            mspt_p95: 18.2,
            mspt_max: 24.0,
            tick_count: 500,
            mspt_history: vec![8.0, 12.0, 15.0, 10.0, 12.4],
            process_ram_bytes: 512 * 1024 * 1024,
            peak_ram_bytes: 600 * 1024 * 1024,
            process_virt_bytes: 1024 * 1024 * 1024,
            system_used_ram_bytes: 8 * 1024 * 1024 * 1024,
            system_total_ram_bytes: 32 * 1024 * 1024 * 1024,
            process_cpu_percent: 14.5,
            cpu_cores: 16,
            os_threads: Some(28),
            tokio_workers: 16,
            tokio_alive_tasks: 42,
            tokio_global_queue: 0,
            rayon_threads: 16,
            total_chunk_threads: 4,
            total_chunk_tasks: 0,
            total_chunks: 1200,
            total_entities: 310,
            total_sublevels: 1,
            active_sublevels: 1,
            locked_sublevels: 0,
            total_riders: 1,
            players: vec![PlayerSnapshot {
                name: "Steve".to_string(),
                ping_ms: 14,
                gamemode: "CREA",
                dimension: "overworld".to_string(),
                pos: [10, 80, -4],
                riding_sublevel: Some(1),
            }],
            sublevels: vec![SubLevelSnapshot {
                dimension: "overworld".to_string(),
                stats: SubLevelStats {
                    id: 1,
                    position: [10.0, 80.0, -4.0],
                    speed: 4.5,
                    dimensions: [9, 5, 11],
                    chunks: 1,
                    tracking_players: 1,
                    riders: 1,
                    carried_entities: 0,
                    ready: true,
                    locked: false,
                    disassembling: false,
                    forceloaded: true,
                },
            }],
            worlds: vec![WorldSnapshot {
                name: "overworld".to_string(),
                loaded_chunks: 1200,
                entities: 310,
                players: 1,
                sublevels: 1,
                scheduled_tick_chunks: 12,
                time_of_day: Some(24_500),
            }],
        };

        let logs = vec![LogEntry {
            level: Level::INFO,
            timestamp: "20:13:29".to_string(),
            thread: None,
            target: None,
            message: "\x1b[33mStarted server\x1b[0m".to_string(),
        }];

        for tab in [
            SidebarTab::Players,
            SidebarTab::Sublevels,
            SidebarTab::Worlds,
            SidebarTab::Threads,
        ] {
            ui.active_tab = tab;
            let wide = render_frame(&ui, &metrics, &logs, 120, 32);
            assert!(wide.contains("AeroPumpkin"));
            assert!(wide.contains("Started server"));

            let tiny = render_frame(&ui, &metrics, &logs, 40, 12);
            assert!(tiny.contains("AeroPumpkin"));
        }
    }

    #[test]
    fn input_editor_history_and_filters_work() {
        let mut ui = TuiUiState::new();
        let plain = |code| KeyEvent {
            code,
            ctrl: false,
            alt: false,
            shift: false,
        };

        for ch in "help".chars() {
            ui.handle_key(plain(KeyCode::Char(ch)), None, 5, false);
        }
        assert_eq!(ui.input, "help");
        assert_eq!(
            ui.handle_key(plain(KeyCode::Enter), None, 5, false),
            KeyAction::RunCommand("help".to_string())
        );
        assert!(ui.input.is_empty());

        ui.handle_key(plain(KeyCode::Up), None, 5, false);
        assert_eq!(ui.input, "help");

        ui.handle_key(plain(KeyCode::F(5)), None, 5, false);
        assert_eq!(ui.log_filter, LogFilter::Info);
        assert!(!ui.log_filter.allows(Level::DEBUG));
        assert!(ui.log_filter.allows(Level::INFO));

        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MiB");
        assert_eq!(format_uptime(3661), "01:01:01");
    }
}
