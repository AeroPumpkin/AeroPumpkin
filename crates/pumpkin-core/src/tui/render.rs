use std::fmt::Write as _;

use pumpkin_data::packet::CURRENT_MC_VERSION;
use tracing::Level;

use crate::tui::app::{LogFilter, SidebarTab, TuiUiState};
use crate::tui::metrics::{MetricsSnapshot, ServerState};

// ANSI palette (256-color + bold/reset)
const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[38;5;244m";
const BORDER: &str = "\x1b[38;5;240m";
const BRAND: &str = "\x1b[1;38;5;214m";
const ACCENT: &str = "\x1b[1;38;5;81m";
const HEADER_BG: &str = "\x1b[48;5;235m";
const TAB_ACTIVE: &str = "\x1b[1;38;5;232;48;5;81m";
const GREEN: &str = "\x1b[38;5;78m";
const YELLOW: &str = "\x1b[38;5;220m";
const RED: &str = "\x1b[38;5;203m";
const CYAN: &str = "\x1b[38;5;81m";
const MAGENTA: &str = "\x1b[38;5;177m";
const WHITE: &str = "\x1b[38;5;254m";
const CURSOR_STYLE: &str = "\x1b[7m";

const SPARK_CHARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// A single captured tracing log entry displayed in the TUI log viewport.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub level: Level,
    pub timestamp: String,
    pub thread: Option<String>,
    pub target: Option<String>,
    pub message: String,
}

/// Renders a complete terminal frame into an ANSI string ready for atomic output.
#[must_use]
pub fn render_frame(
    ui: &TuiUiState,
    metrics: &MetricsSnapshot,
    logs: &[LogEntry],
    width: u16,
    height: u16,
) -> String {
    let w = usize::from(width.max(40));
    let h = usize::from(height.max(12));

    let mut out = String::with_capacity(w * h * 2);
    // Clear cursor and position top-left.
    out.push_str("\x1b[?25l\x1b[H");

    let mut row = 1usize;

    // 1. Header bar (1 row)
    render_header(&mut out, row, w, metrics);
    row += 1;

    // 2. Top metrics section
    let wide = w >= 96;
    let tall = h >= 18;
    if wide && tall {
        render_wide_metrics(&mut out, &mut row, w, metrics);
    } else {
        render_compact_metrics(&mut out, &mut row, w, metrics);
    }

    // Reserve 3 rows at bottom: top border + input line + bottom border/help.
    let footer_rows = 3usize;
    let body_rows = h.saturating_sub(row - 1 + footer_rows).max(4);

    // 3. Main body: Logs + Sidebar (wide) or Logs only (narrow)
    if wide {
        let left_w = (w * 60) / 100;
        let right_w = w.saturating_sub(left_w);
        render_split_body(&mut out, row, left_w, right_w, body_rows, ui, metrics, logs);
    } else {
        render_single_body(&mut out, row, w, body_rows, ui, metrics, logs);
    }
    row += body_rows;

    // 4. Command input + help bar (3 rows)
    render_command_footer(&mut out, row, w, ui);

    // Clear any trailing lines if terminal grew/shrank
    let last_rendered = row + 2;
    for r in (last_rendered + 1)..=h {
        let _ = write!(out, "\x1b[{r};1H\x1b[2K");
    }

    out.push_str(RESET);
    out
}

fn move_to(out: &mut String, row: usize, col: usize) {
    let _ = write!(out, "\x1b[{row};{col}H");
}

fn render_header(out: &mut String, row: usize, w: usize, m: &MetricsSnapshot) {
    move_to(out, row, 1);
    out.push_str(HEADER_BG);

    let state_color = match m.state {
        ServerState::Running => GREEN,
        ServerState::Starting | ServerState::Sprinting => CYAN,
        ServerState::Frozen => YELLOW,
        ServerState::Stopping => RED,
    };
    let tps_color = tps_color(m.tps, m.target_tps);

    let left_plain = format!(
        " AeroPumpkin {} (MC {})",
        env!("CARGO_PKG_VERSION"),
        CURRENT_MC_VERSION.protocol_version()
    );
    let addr_part = if m.listen_addr.is_empty() {
        String::new()
    } else {
        format!(" · {}", m.listen_addr)
    };
    let right_plain = format!(
        "[{}]  Up {}  TPS {:.1} ({:.1}ms) ",
        m.state.label(),
        format_uptime(m.uptime_secs),
        m.tps,
        m.mspt_avg
    );

    let left_len = left_plain.chars().count() + addr_part.chars().count();
    let right_len = right_plain.chars().count();

    if left_len + right_len < w {
        let pad = w - left_len - right_len;
        let _ = write!(
            out,
            "{BRAND} AeroPumpkin {WHITE}{} {DIM}(MC {}){WHITE}{addr_part}",
            env!("CARGO_PKG_VERSION"),
            CURRENT_MC_VERSION.protocol_version()
        );
        push_spaces(out, pad);
        let _ = write!(
            out,
            "{state_color}[{}]{DIM}  Up {WHITE}{}  {tps_color}TPS {:.1} {DIM}({:.1}ms) ",
            m.state.label(),
            format_uptime(m.uptime_secs),
            m.tps,
            m.mspt_avg
        );
    } else {
        let compact = format!(
            " AeroPumpkin | {} | TPS {:.1} ({:.1}ms)",
            m.state.label(),
            m.tps,
            m.mspt_avg
        );
        let truncated = truncate_plain(&compact, w);
        let pad = w.saturating_sub(truncated.chars().count());
        let _ = write!(out, "{BRAND}{truncated}");
        push_spaces(out, pad);
    }
    out.push_str(RESET);
}

#[expect(clippy::too_many_lines)]
fn render_wide_metrics(out: &mut String, row: &mut usize, w: usize, m: &MetricsSnapshot) {
    let left_w = w / 2;
    let right_w = w - left_w;

    // Top border
    move_to(out, *row, 1);
    draw_dual_border_top(
        out,
        left_w,
        right_w,
        "Performance & Memory",
        "Threads & Runtime",
    );
    *row += 1;

    let left_inner = left_w.saturating_sub(2);
    let right_inner = right_w.saturating_sub(2);

    // Prepare 4 content lines for left card and 4 for right card
    let tps_ratio = if m.target_tps > 0.0 {
        (m.tps / m.target_tps).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_w = left_inner.saturating_sub(26).clamp(6, 20);
    let tps_bar = format_gauge(tps_ratio, bar_w, tps_color(m.tps, m.target_tps));
    let l1 = format!(
        " {DIM}TPS  {}{:5.2}{DIM}/{:<4.1} {} {:3.0}%",
        tps_color(m.tps, m.target_tps),
        m.tps,
        m.target_tps,
        tps_bar,
        tps_ratio * 100.0
    );

    let spark_w = left_inner.saturating_sub(28).clamp(6, 28);
    let spark = format_sparkline(&m.mspt_history, spark_w, 50.0);
    let mspt_col = mspt_color(m.mspt_avg);
    let l2 = format!(
        " {DIM}MSPT {mspt_col}{:5.1}ms {DIM}(p95 {:4.1}ms) {CYAN}{spark}",
        m.mspt_avg, m.mspt_p95
    );

    let ram_ratio = if m.system_total_ram_bytes > 0 {
        (m.process_ram_bytes as f64 / m.system_total_ram_bytes as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ram_bar_w = left_inner.saturating_sub(36).clamp(6, 16);
    let ram_bar = format_gauge(ram_ratio, ram_bar_w, ram_color(ram_ratio));
    let l3 = format!(
        " {DIM}RAM  {WHITE}{} {DIM}(pk {}) / {} {}",
        format_bytes(m.process_ram_bytes),
        format_bytes(m.peak_ram_bytes),
        format_bytes(m.system_total_ram_bytes),
        ram_bar
    );

    let l4 = format!(
        " {DIM}Wrld {WHITE}{} dims {DIM}· {WHITE}{} chks {DIM}· {WHITE}{} ents {DIM}· {WHITE}{} slvl",
        m.worlds.len(),
        m.total_chunks,
        m.total_entities,
        m.total_sublevels
    );

    let threads_str = m
        .os_threads
        .map_or_else(|| "n/a".to_string(), |n| n.to_string());
    let cpu_col = if m.process_cpu_percent >= 80.0 {
        RED
    } else if m.process_cpu_percent >= 45.0 {
        YELLOW
    } else {
        GREEN
    };
    let r1 = format!(
        " {DIM}OS Threads: {WHITE}{:<4} {DIM}CPU: {cpu_col}{:5.1}% {DIM}({} cores)",
        threads_str, m.process_cpu_percent, m.cpu_cores
    );
    let r2 = format!(
        " {DIM}Tokio: {WHITE}{}w {DIM}· {WHITE}{} tasks {DIM}· q={WHITE}{}  {DIM}Rayon: {WHITE}{}w",
        m.tokio_workers, m.tokio_alive_tasks, m.tokio_global_queue, m.rayon_threads
    );
    let r3 = format!(
        " {DIM}Ticker: {WHITE}{} {DIM}(#{})  ChunkIO: {WHITE}{}t/{}q",
        m.state.label(),
        m.tick_count,
        m.total_chunk_threads,
        m.total_chunk_tasks
    );
    let r4 = format!(
        " {DIM}Players: {GREEN}{}{DIM}/{}  Sublvls: {CYAN}{} sim {DIM}/ {YELLOW}{} lock {DIM}({} rid)",
        m.players.len(),
        m.max_players,
        m.active_sublevels,
        m.locked_sublevels,
        m.total_riders
    );

    let left_lines = [l1, l2, l3, l4];
    let right_lines = [r1, r2, r3, r4];

    for i in 0..4 {
        move_to(out, *row, 1);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        write_ansi_clipped(out, &left_lines[i], left_inner);
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        write_ansi_clipped(out, &right_lines[i], right_inner.saturating_sub(1));
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        *row += 1;
    }
}

fn render_compact_metrics(out: &mut String, row: &mut usize, w: usize, m: &MetricsSnapshot) {
    move_to(out, *row, 1);
    let threads = m
        .os_threads
        .map_or_else(|| "?".to_string(), |n| n.to_string());
    let line = format!(
        " {DIM}RAM {WHITE}{} {DIM}| Thr {WHITE}{} {DIM}(T{} R{}) | CPU {WHITE}{:.0}% {DIM}| Ply {GREEN}{}{DIM}/{} | SL {CYAN}{} {DIM}| Chk {WHITE}{}",
        format_bytes(m.process_ram_bytes),
        threads,
        m.tokio_workers,
        m.rayon_threads,
        m.process_cpu_percent,
        m.players.len(),
        m.max_players,
        m.total_sublevels,
        m.total_chunks
    );
    write_ansi_clipped(out, &line, w);
    out.push_str(RESET);
    *row += 1;
}

#[expect(clippy::too_many_arguments)]
fn render_split_body(
    out: &mut String,
    start_row: usize,
    left_w: usize,
    right_w: usize,
    rows: usize,
    ui: &TuiUiState,
    metrics: &MetricsSnapshot,
    logs: &[LogEntry],
) {
    // Header separator row for split panels
    move_to(out, start_row, 1);
    let log_title = format_log_title(ui);
    let right_title = format_sidebar_tabs(ui.active_tab, metrics);
    draw_split_header(out, left_w, right_w, &log_title, &right_title);

    let content_rows = rows.saturating_sub(1);
    let left_inner = left_w.saturating_sub(2);
    let right_inner = right_w.saturating_sub(2);

    let log_lines =
        build_visible_log_lines(logs, ui.log_filter, left_inner, content_rows, ui.log_scroll);
    let side_lines = build_sidebar_lines(
        ui.active_tab,
        ui.sidebar_scroll,
        right_inner,
        content_rows,
        metrics,
    );

    for i in 0..content_rows {
        move_to(out, start_row + 1 + i, 1);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        if let Some(line) = log_lines.get(i) {
            write_ansi_clipped(out, line, left_inner);
        } else {
            push_spaces(out, left_inner);
        }
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        if let Some(line) = side_lines.get(i) {
            write_ansi_clipped(out, line, right_inner.saturating_sub(1));
        } else {
            push_spaces(out, right_inner.saturating_sub(1));
        }
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
    }
}

fn render_single_body(
    out: &mut String,
    start_row: usize,
    w: usize,
    rows: usize,
    ui: &TuiUiState,
    metrics: &MetricsSnapshot,
    logs: &[LogEntry],
) {
    move_to(out, start_row, 1);
    let title = if ui.narrow_show_sidebar {
        format_sidebar_tabs(ui.active_tab, metrics)
    } else {
        format_log_title(ui)
    };
    draw_single_border_top(out, w, &title);

    let content_rows = rows.saturating_sub(1);
    let inner = w.saturating_sub(2);
    let lines = if ui.narrow_show_sidebar {
        build_sidebar_lines(
            ui.active_tab,
            ui.sidebar_scroll,
            inner,
            content_rows,
            metrics,
        )
    } else {
        build_visible_log_lines(logs, ui.log_filter, inner, content_rows, ui.log_scroll)
    };

    for i in 0..content_rows {
        move_to(out, start_row + 1 + i, 1);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
        if let Some(line) = lines.get(i) {
            write_ansi_clipped(out, line, inner);
        } else {
            push_spaces(out, inner);
        }
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push('│');
        out.push_str(RESET);
    }
}

fn render_command_footer(out: &mut String, start_row: usize, w: usize, ui: &TuiUiState) {
    let inner = w.saturating_sub(2);

    // Top separator of command box
    move_to(out, start_row, 1);
    let title = ui.completion_preview().map_or_else(
        || "Command".to_string(),
        |hint_candidates| format!("Command  {DIM}completions: {hint_candidates}{RESET}"),
    );
    draw_mid_separator(out, w, &title);

    // Input row
    move_to(out, start_row + 1, 1);
    out.push_str(BORDER);
    out.push('│');
    out.push_str(RESET);

    let prompt = format!(" {ACCENT}>{RESET} ");
    let prompt_visible = 3usize;
    let avail = inner.saturating_sub(prompt_visible);

    out.push_str(&prompt);
    render_input_line(out, ui, avail);
    out.push_str(RESET);
    out.push_str(BORDER);
    out.push('│');
    out.push_str(RESET);

    // Bottom border with keybind legend
    move_to(out, start_row + 2, 1);
    let help = " F1-F4:Panel  F5:Filter  PgUp/Dn:Log  Alt+↑↓:List  Tab:Complete  Ctrl+C:Stop ";
    draw_bottom_border_with_help(out, w, help);
}

fn render_input_line(out: &mut String, ui: &TuiUiState, avail: usize) {
    if avail == 0 {
        return;
    }

    let chars: Vec<char> = ui.input.chars().collect();
    let cursor = ui.cursor_chars().min(chars.len());
    let hint = ui.inline_hint();

    // Horizontal viewport scroll if command is wider than available width
    let scroll = if cursor + 1 >= avail {
        (cursor + 1).saturating_sub(avail)
    } else {
        0
    };

    let mut written = 0usize;
    out.push_str(WHITE);
    for (idx, &ch) in chars.iter().enumerate().skip(scroll) {
        if written >= avail {
            break;
        }
        if idx == cursor {
            out.push_str(CURSOR_STYLE);
            out.push(ch);
            out.push_str(RESET);
            out.push_str(WHITE);
        } else {
            out.push(ch);
        }
        written += 1;
    }

    // Cursor at end of input
    if cursor == chars.len() && written < avail {
        let mut hint_chars = hint.chars();
        out.push_str(CURSOR_STYLE);
        if let Some(first_hint) = hint_chars.next() {
            out.push(first_hint);
            out.push_str(RESET);
            written += 1;
            out.push_str(DIM);
            for ch in hint_chars {
                if written >= avail {
                    break;
                }
                out.push(ch);
                written += 1;
            }
        } else {
            out.push(' ');
            out.push_str(RESET);
            written += 1;
        }
    }

    out.push_str(RESET);
    push_spaces(out, avail.saturating_sub(written));
}

fn format_log_title(ui: &TuiUiState) -> String {
    let scroll_badge = if ui.log_scroll == 0 {
        format!("{GREEN}live{RESET}")
    } else {
        format!("{YELLOW}+{} below{RESET}", ui.log_scroll)
    };
    format!(
        "Logs [{ACCENT}{}{RESET}] ({scroll_badge})",
        ui.log_filter.label()
    )
}

fn format_sidebar_tabs(active: SidebarTab, m: &MetricsSnapshot) -> String {
    let tabs = [
        (SidebarTab::Players, format!("F1:Ply({})", m.players.len())),
        (
            SidebarTab::Sublevels,
            format!("F2:Sub({})", m.total_sublevels),
        ),
        (SidebarTab::Worlds, format!("F3:Wld({})", m.worlds.len())),
        (SidebarTab::Threads, "F4:Sys".to_string()),
    ];
    let mut s = String::new();
    for (i, (tab, label)) in tabs.into_iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        if tab == active {
            let _ = write!(s, "{TAB_ACTIVE} {label} {RESET}");
        } else {
            let _ = write!(s, "{DIM}{label}{RESET}");
        }
    }
    s
}

fn build_visible_log_lines(
    logs: &[LogEntry],
    filter: LogFilter,
    width: usize,
    max_rows: usize,
    scroll_up: usize,
) -> Vec<String> {
    if width == 0 || max_rows == 0 {
        return Vec::new();
    }

    let mut wrapped_lines: Vec<String> = Vec::new();
    // Iterate only recent matching entries (at most enough to cover scroll + viewport).
    let needed = scroll_up + max_rows + 32;
    let mut matched: Vec<&LogEntry> = logs
        .iter()
        .rev()
        .filter(|entry| filter.allows(entry.level))
        .take(needed)
        .collect();
    matched.reverse();

    for entry in matched {
        let formatted = format_log_entry(entry);
        let parts = wrap_ansi_line(&formatted, width.saturating_sub(1));
        for part in parts {
            wrapped_lines.push(format!(" {part}"));
        }
    }

    let total = wrapped_lines.len();
    let end = total.saturating_sub(scroll_up);
    let start = end.saturating_sub(max_rows);
    wrapped_lines[start..end].to_vec()
}

fn format_log_entry(entry: &LogEntry) -> String {
    let (lvl_color, lvl_str) = match entry.level {
        Level::ERROR => (RED, "ERROR"),
        Level::WARN => (YELLOW, "WARN "),
        Level::INFO => (GREEN, "INFO "),
        Level::DEBUG => (CYAN, "DEBUG"),
        Level::TRACE => (DIM, "TRACE"),
    };

    let mut s = String::with_capacity(entry.message.len() + 48);
    if !entry.timestamp.is_empty() {
        let _ = write!(s, "{DIM}{} ", entry.timestamp);
    }
    let _ = write!(s, "{lvl_color}{lvl_str}{RESET} ");
    if let Some(ref thread) = entry.thread {
        let _ = write!(s, "{DIM}[{thread}]{RESET} ");
    }
    if let Some(ref target) = entry.target {
        let _ = write!(s, "{DIM}{target}:{RESET} ");
    }
    s.push_str(WHITE);
    s.push_str(&entry.message);
    s.push_str(RESET);
    s
}

#[expect(clippy::too_many_lines)]
fn build_sidebar_lines(
    tab: SidebarTab,
    scroll: usize,
    width: usize,
    max_rows: usize,
    m: &MetricsSnapshot,
) -> Vec<String> {
    let mut all = Vec::new();
    match tab {
        SidebarTab::Players => {
            all.push(format!(
                " {DIM}Online: {GREEN}{}{DIM}/{} players",
                m.players.len(),
                m.max_players
            ));
            if m.players.is_empty() {
                all.push(format!(" {DIM}(no players connected)"));
            } else {
                for p in &m.players {
                    let ping_col = if p.ping_ms >= 200 {
                        RED
                    } else if p.ping_ms >= 100 {
                        YELLOW
                    } else {
                        GREEN
                    };
                    let loc = p.riding_sublevel.map_or_else(
                        || format!("({}, {}, {})", p.pos[0], p.pos[1], p.pos[2]),
                        |sl_id| format!("{CYAN}[SL #{sl_id}]{DIM}"),
                    );
                    all.push(format!(
                        " {WHITE}{:<14} {ping_col}{:>3}ms {DIM}{} {} {}",
                        truncate_plain(&p.name, 14),
                        p.ping_ms.min(999),
                        p.gamemode,
                        truncate_plain(&p.dimension, 10),
                        loc
                    ));
                }
            }
        }
        SidebarTab::Sublevels => {
            all.push(format!(
                " {DIM}Total:{WHITE}{} {DIM}Sim:{CYAN}{} {DIM}Lock:{YELLOW}{} {DIM}Riders:{GREEN}{}",
                m.total_sublevels, m.active_sublevels, m.locked_sublevels, m.total_riders
            ));
            if m.sublevels.is_empty() {
                all.push(format!(" {DIM}(no active sublevels)"));
            } else {
                for item in &m.sublevels {
                    let s = &item.stats;
                    let (badge_col, badge) = if s.disassembling {
                        (MAGENTA, "DISM")
                    } else if !s.ready {
                        (DIM, "INIT")
                    } else if s.locked {
                        (YELLOW, "LOCK")
                    } else {
                        (CYAN, "SIM ")
                    };
                    let speed_col = if s.speed > 0.5 { GREEN } else { DIM };
                    all.push(format!(
                        " {WHITE}#{:<3} {badge_col}{badge} {DIM}({:>5.0},{:>4.0},{:>5.0}) {speed_col}{:>4.1}b/s {DIM}{}x{}x{} r:{} t:{}",
                        s.id,
                        s.position[0],
                        s.position[1],
                        s.position[2],
                        s.speed.min(99.9),
                        s.dimensions[0],
                        s.dimensions[1],
                        s.dimensions[2],
                        s.riders,
                        s.tracking_players
                    ));
                }
            }
        }
        SidebarTab::Worlds => {
            all.push(format!(
                " {DIM}Dimensions: {WHITE}{}  {DIM}Chunks: {WHITE}{}  {DIM}Entities: {WHITE}{}",
                m.worlds.len(),
                m.total_chunks,
                m.total_entities
            ));
            for w in &m.worlds {
                let day_str = w
                    .time_of_day
                    .map_or_else(|| "-".to_string(), |t| format!("day {}", t / 24_000));
                all.push(format!(
                    " {ACCENT}{} {DIM}({day_str})",
                    truncate_plain(&w.name, width.saturating_sub(14))
                ));
                all.push(format!(
                    "   {DIM}Chunks:{WHITE}{} {DIM}Ents:{WHITE}{} {DIM}Ply:{GREEN}{} {DIM}SL:{CYAN}{} {DIM}Sched:{WHITE}{}",
                    w.loaded_chunks,
                    w.entities,
                    w.players,
                    w.sublevels,
                    w.scheduled_tick_chunks
                ));
            }
        }
        SidebarTab::Threads => {
            let os_thr = m
                .os_threads
                .map_or_else(|| "n/a".to_string(), |n| n.to_string());
            all.push(format!(" {ACCENT}Process & Memory"));
            all.push(format!(
                "   {DIM}RSS:     {WHITE}{} {DIM}(peak {})",
                format_bytes(m.process_ram_bytes),
                format_bytes(m.peak_ram_bytes)
            ));
            all.push(format!(
                "   {DIM}Virtual: {WHITE}{}",
                format_bytes(m.process_virt_bytes)
            ));
            all.push(format!(
                "   {DIM}System:  {WHITE}{} {DIM}/ {}",
                format_bytes(m.system_used_ram_bytes),
                format_bytes(m.system_total_ram_bytes)
            ));
            all.push(format!(
                "   {DIM}CPU:     {WHITE}{:.1}% {DIM}({} logical cores)",
                m.process_cpu_percent, m.cpu_cores
            ));
            all.push(format!(" {ACCENT}Thread Pools"));
            all.push(format!("   {DIM}OS Threads:    {WHITE}{os_thr}"));
            all.push(format!(
                "   {DIM}Tokio Runtime: {WHITE}{} workers, {} alive tasks, q={}",
                m.tokio_workers, m.tokio_alive_tasks, m.tokio_global_queue
            ));
            all.push(format!(
                "   {DIM}Rayon Pool:    {WHITE}{} workers",
                m.rayon_threads
            ));
            all.push(format!(
                "   {DIM}Chunk System:  {WHITE}{} threads, {} active tasks",
                m.total_chunk_threads, m.total_chunk_tasks
            ));
            all.push(format!(" {ACCENT}Tick & Server"));
            all.push(format!(
                "   {DIM}MSPT: {WHITE}{:.2}ms avg  {:.2}ms p95  {:.2}ms max",
                m.mspt_avg, m.mspt_p95, m.mspt_max
            ));
            all.push(format!(
                "   {DIM}Plugins: {WHITE}{}  {DIM}Build: {WHITE}{}",
                m.plugin_count,
                if cfg!(debug_assertions) {
                    "Debug"
                } else {
                    "Release"
                }
            ));
        }
    }

    if all.len() <= max_rows {
        return all;
    }

    let max_scroll = all.len().saturating_sub(max_rows);
    let offset = scroll.min(max_scroll);
    all[offset..(offset + max_rows).min(all.len())].to_vec()
}

// ---------------------------------------------------------------------------
// Box drawing helpers
// ---------------------------------------------------------------------------

fn draw_dual_border_top(out: &mut String, left_w: usize, right_w: usize, lt: &str, rt: &str) {
    out.push_str(BORDER);
    out.push('╭');
    write_titled_bar(out, left_w.saturating_sub(2), lt);
    out.push_str(BORDER);
    out.push('┬');
    write_titled_bar(out, right_w.saturating_sub(2), rt);
    out.push_str(BORDER);
    out.push('╮');
    out.push_str(RESET);
}

fn draw_split_header(out: &mut String, left_w: usize, right_w: usize, lt: &str, rt: &str) {
    out.push_str(BORDER);
    out.push('├');
    write_titled_bar(out, left_w.saturating_sub(2), lt);
    out.push_str(BORDER);
    out.push('┼');
    write_titled_bar(out, right_w.saturating_sub(2), rt);
    out.push_str(BORDER);
    out.push('┤');
    out.push_str(RESET);
}

fn draw_single_border_top(out: &mut String, w: usize, title: &str) {
    out.push_str(BORDER);
    out.push('╭');
    write_titled_bar(out, w.saturating_sub(2), title);
    out.push_str(BORDER);
    out.push('╮');
    out.push_str(RESET);
}

fn draw_mid_separator(out: &mut String, w: usize, title: &str) {
    out.push_str(BORDER);
    out.push('├');
    write_titled_bar(out, w.saturating_sub(2), title);
    out.push_str(BORDER);
    out.push('┤');
    out.push_str(RESET);
}

fn draw_bottom_border_with_help(out: &mut String, w: usize, help: &str) {
    let inner = w.saturating_sub(2);
    out.push_str(BORDER);
    out.push('╰');
    let clipped = truncate_plain(help, inner.saturating_sub(2));
    let help_len = clipped.chars().count();
    if help_len > 0 && inner >= help_len + 2 {
        out.push('─');
        out.push_str(DIM);
        out.push_str(&clipped);
        out.push_str(BORDER);
        for _ in 0..(inner - help_len - 1) {
            out.push('─');
        }
    } else {
        for _ in 0..inner {
            out.push('─');
        }
    }
    out.push('╯');
    out.push_str(RESET);
}

fn write_titled_bar(out: &mut String, width: usize, title: &str) {
    if width == 0 {
        return;
    }
    let vis = visible_len(title);
    if width >= vis + 3 {
        out.push('─');
        out.push(' ');
        out.push_str(BOLD);
        out.push_str(WHITE);
        out.push_str(title);
        out.push_str(RESET);
        out.push_str(BORDER);
        out.push(' ');
        for _ in 0..(width - vis - 3) {
            out.push('─');
        }
    } else {
        write_ansi_clipped(out, title, width);
        out.push_str(RESET);
        out.push_str(BORDER);
    }
}

// ---------------------------------------------------------------------------
// ANSI-aware width / clipping / wrapping helpers
// ---------------------------------------------------------------------------

/// Counts visible characters in `s`, skipping ANSI CSI escape sequences.
#[must_use]
pub fn visible_len(s: &str) -> usize {
    let mut count = 0usize;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.next(), Some('[')) {
                for seq in chars.by_ref() {
                    if ('@'..='~').contains(&seq) {
                        break;
                    }
                }
            }
        } else if !c.is_control() {
            count += 1;
        }
    }
    count
}

/// Writes `s` clipped to exactly `width` visible columns, preserving ANSI color codes
/// and padding the remainder with spaces.
pub fn write_ansi_clipped(out: &mut String, s: &str, width: usize) {
    let mut visible = 0usize;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::from('\x1b');
            if let Some(next) = chars.next() {
                seq.push(next);
                if next == '[' {
                    for sc in chars.by_ref() {
                        seq.push(sc);
                        if ('@'..='~').contains(&sc) {
                            break;
                        }
                    }
                }
            }
            if visible < width {
                out.push_str(&seq);
            }
        } else if !c.is_control() {
            if visible < width {
                out.push(c);
                visible += 1;
            } else {
                break;
            }
        }
    }
    out.push_str(RESET);
    push_spaces(out, width.saturating_sub(visible));
}

/// Wraps an ANSI-styled line into lines each at most `max_width` visible characters wide,
/// carrying forward the last active SGR style across wrapped lines.
#[must_use]
pub fn wrap_ansi_line(s: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cur_len = 0usize;
    let mut active_sgr = String::new();

    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::from('\x1b');
            if let Some(next) = chars.next() {
                seq.push(next);
                if next == '[' {
                    for sc in chars.by_ref() {
                        seq.push(sc);
                        if ('@'..='~').contains(&sc) {
                            break;
                        }
                    }
                }
            }
            if seq == RESET || seq == "\x1b[m" {
                active_sgr.clear();
            } else if seq.ends_with('m') {
                active_sgr.push_str(&seq);
            }
            current.push_str(&seq);
        } else if c == '\n' {
            current.push_str(RESET);
            lines.push(std::mem::take(&mut current));
            cur_len = 0;
            if !active_sgr.is_empty() {
                current.push_str(&active_sgr);
            }
        } else if !c.is_control() {
            if cur_len >= max_width {
                current.push_str(RESET);
                lines.push(std::mem::take(&mut current));
                cur_len = 0;
                if !active_sgr.is_empty() {
                    current.push_str(&active_sgr);
                }
            }
            current.push(c);
            cur_len += 1;
        }
    }

    if !current.is_empty() || lines.is_empty() {
        current.push_str(RESET);
        lines.push(current);
    }
    lines
}

fn truncate_plain(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars <= 1 {
        return s.chars().take(max_chars).collect();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn push_spaces(out: &mut String, n: usize) {
    for _ in 0..n {
        out.push(' ');
    }
}

// ---------------------------------------------------------------------------
// Formatting widgets
// ---------------------------------------------------------------------------

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.0} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub fn format_uptime(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_gauge(ratio: f64, width: usize, color: &str) -> String {
    let filled = ((ratio.clamp(0.0, 1.0)) * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    let mut s = String::with_capacity(width * 3 + 24);
    s.push_str(DIM);
    s.push('[');
    s.push_str(color);
    for _ in 0..filled {
        s.push('█');
    }
    s.push_str(DIM);
    for _ in 0..empty {
        s.push('░');
    }
    s.push(']');
    s.push_str(RESET);
    s
}

fn format_sparkline(values: &[f64], width: usize, scale_max: f64) -> String {
    if width == 0 {
        return String::new();
    }
    let slice = if values.len() > width {
        &values[values.len() - width..]
    } else {
        values
    };
    let peak = slice.iter().copied().fold(scale_max, f64::max).max(1.0);
    let mut s = String::with_capacity(width * 3);
    for _ in 0..width.saturating_sub(slice.len()) {
        s.push(' ');
    }
    for &v in slice {
        let norm = (v / peak).clamp(0.0, 1.0);
        let idx = ((norm * 7.0).round() as usize).min(7);
        s.push(SPARK_CHARS[idx]);
    }
    s
}

fn tps_color(tps: f64, target: f64) -> &'static str {
    if target <= 0.0 {
        return DIM;
    }
    let ratio = tps / target;
    if ratio >= 0.95 {
        GREEN
    } else if ratio >= 0.75 {
        YELLOW
    } else {
        RED
    }
}

fn mspt_color(mspt: f64) -> &'static str {
    if mspt <= 35.0 {
        GREEN
    } else if mspt <= 50.0 {
        YELLOW
    } else {
        RED
    }
}

fn ram_color(ratio: f64) -> &'static str {
    if ratio < 0.65 {
        GREEN
    } else if ratio < 0.85 {
        YELLOW
    } else {
        RED
    }
}
