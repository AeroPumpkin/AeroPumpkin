use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use pumpkin_util::GameMode;
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::SERVER_IS_STOPPING;
use crate::server::Server;
use crate::tui::terminal::process_thread_count;
use crate::world::sublevel::SubLevelStats;

const MSPT_HISTORY_LEN: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerState {
    Starting,
    Running,
    Frozen,
    Sprinting,
    Stopping,
}

impl ServerState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Starting => "STARTING",
            Self::Running => "RUNNING",
            Self::Frozen => "FROZEN",
            Self::Sprinting => "SPRINTING",
            Self::Stopping => "STOPPING",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub name: String,
    pub ping_ms: u32,
    pub gamemode: &'static str,
    pub dimension: String,
    pub pos: [i32; 3],
    pub riding_sublevel: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct SubLevelSnapshot {
    pub dimension: String,
    pub stats: SubLevelStats,
}

#[derive(Debug, Clone)]
pub struct WorldSnapshot {
    pub name: String,
    pub loaded_chunks: usize,
    pub entities: usize,
    pub players: usize,
    pub sublevels: usize,
    pub scheduled_tick_chunks: usize,
    pub time_of_day: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub uptime_secs: u64,
    pub state: ServerState,
    pub listen_addr: String,
    pub max_players: u32,
    pub plugin_count: usize,

    // Performance
    pub tps: f64,
    pub target_tps: f64,
    pub mspt_avg: f64,
    pub mspt_p95: f64,
    pub mspt_max: f64,
    pub tick_count: i32,
    pub mspt_history: Vec<f64>,

    // Memory & CPU
    pub process_ram_bytes: u64,
    pub peak_ram_bytes: u64,
    pub process_virt_bytes: u64,
    pub system_used_ram_bytes: u64,
    pub system_total_ram_bytes: u64,
    pub process_cpu_percent: f32,
    pub cpu_cores: usize,

    // Threads & runtimes
    pub os_threads: Option<usize>,
    pub tokio_workers: usize,
    pub tokio_alive_tasks: usize,
    pub tokio_global_queue: usize,
    pub rayon_threads: usize,
    pub total_chunk_threads: usize,
    pub total_chunk_tasks: usize,

    // World aggregates
    pub total_chunks: usize,
    pub total_entities: usize,
    pub total_sublevels: usize,
    pub active_sublevels: usize,
    pub locked_sublevels: usize,
    pub total_riders: usize,

    // Detailed lists
    pub players: Vec<PlayerSnapshot>,
    pub sublevels: Vec<SubLevelSnapshot>,
    pub worlds: Vec<WorldSnapshot>,
}

impl Default for MetricsSnapshot {
    fn default() -> Self {
        Self {
            uptime_secs: 0,
            state: ServerState::Starting,
            listen_addr: String::new(),
            max_players: 0,
            plugin_count: 0,
            tps: 0.0,
            target_tps: 20.0,
            mspt_avg: 0.0,
            mspt_p95: 0.0,
            mspt_max: 0.0,
            tick_count: 0,
            mspt_history: Vec::new(),
            process_ram_bytes: 0,
            peak_ram_bytes: 0,
            process_virt_bytes: 0,
            system_used_ram_bytes: 0,
            system_total_ram_bytes: 0,
            process_cpu_percent: 0.0,
            cpu_cores: std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
            os_threads: None,
            tokio_workers: 0,
            tokio_alive_tasks: 0,
            tokio_global_queue: 0,
            rayon_threads: rayon::current_num_threads(),
            total_chunk_threads: 0,
            total_chunk_tasks: 0,
            total_chunks: 0,
            total_entities: 0,
            total_sublevels: 0,
            active_sublevels: 0,
            locked_sublevels: 0,
            total_riders: 0,
            players: Vec::new(),
            sublevels: Vec::new(),
            worlds: Vec::new(),
        }
    }
}

pub struct MetricsCollector {
    started_at: Instant,
    sys: System,
    pid: Pid,
    peak_ram_bytes: u64,
    cpu_cores: usize,
    mspt_history: VecDeque<f64>,
    cached_sublevels: Vec<SubLevelSnapshot>,
}

impl MetricsCollector {
    #[must_use]
    pub fn new() -> Self {
        let mut sys = System::new();
        let pid = Pid::from_u32(std::process::id());
        if sysinfo::IS_SUPPORTED_SYSTEM {
            sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_memory().with_cpu(),
            );
        }

        Self {
            started_at: Instant::now(),
            sys,
            pid,
            peak_ram_bytes: 0,
            cpu_cores: std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
            mspt_history: VecDeque::with_capacity(MSPT_HISTORY_LEN),
            cached_sublevels: Vec::new(),
        }
    }

    #[expect(clippy::too_many_lines)]
    pub fn collect(&mut self, server: Option<&Arc<Server>>) -> MetricsSnapshot {
        let (process_ram, process_virt, process_cpu, sys_used, sys_total) =
            if sysinfo::IS_SUPPORTED_SYSTEM {
                self.sys
                    .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
                self.sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[self.pid]),
                    true,
                    ProcessRefreshKind::nothing().with_memory().with_cpu(),
                );
                let (p_ram, p_virt, p_cpu) = self.sys.process(self.pid).map_or((0, 0, 0.0), |p| {
                    // sysinfo reports sum across cores (e.g. 200% on 2 cores); normalize to 0..100%.
                    let normalized = p.cpu_usage() / (self.cpu_cores.max(1) as f32);
                    (p.memory(), p.virtual_memory(), normalized)
                });
                (
                    p_ram,
                    p_virt,
                    p_cpu,
                    self.sys.used_memory(),
                    self.sys.total_memory(),
                )
            } else {
                (0, 0, 0.0, 0, 0)
            };

        if process_ram > self.peak_ram_bytes {
            self.peak_ram_bytes = process_ram;
        }

        let os_threads = process_thread_count();
        let rayon_threads = rayon::current_num_threads();

        let mut snap = MetricsSnapshot {
            uptime_secs: self.started_at.elapsed().as_secs(),
            process_ram_bytes: process_ram,
            peak_ram_bytes: self.peak_ram_bytes,
            process_virt_bytes: process_virt,
            system_used_ram_bytes: sys_used,
            system_total_ram_bytes: sys_total,
            process_cpu_percent: process_cpu,
            cpu_cores: self.cpu_cores,
            os_threads,
            rayon_threads,
            ..MetricsSnapshot::default()
        };

        let Some(server) = server else {
            snap.state = if SERVER_IS_STOPPING.load(Ordering::Relaxed) {
                ServerState::Stopping
            } else {
                ServerState::Starting
            };
            return snap;
        };

        snap.state = if SERVER_IS_STOPPING.load(Ordering::Relaxed) {
            ServerState::Stopping
        } else if server.tick_rate_manager.is_sprinting() {
            ServerState::Sprinting
        } else if server.tick_rate_manager.is_frozen() {
            ServerState::Frozen
        } else {
            ServerState::Running
        };

        snap.listen_addr = if server.advanced_config.networking.java.enabled {
            server.advanced_config.networking.java.address.to_string()
        } else {
            "disabled".to_string()
        };
        snap.max_players = server.max_players();
        snap.plugin_count = server.plugin_manager.active_plugins().len();

        let target_tps = f64::from(server.tick_rate_manager.tickrate()).max(1.0);
        snap.target_tps = target_tps;
        snap.tick_count = server.tick_count.load(Ordering::Relaxed);
        snap.mspt_avg = server.get_mspt();
        snap.tps = if snap.mspt_avg <= 0.0 {
            if snap.tick_count > 0 { target_tps } else { 0.0 }
        } else {
            (1000.0 / snap.mspt_avg).min(target_tps)
        };

        let (p95, max_ms) = compute_tick_percentiles(server);
        snap.mspt_p95 = p95;
        snap.mspt_max = max_ms;

        if self.mspt_history.len() >= MSPT_HISTORY_LEN {
            self.mspt_history.pop_front();
        }
        self.mspt_history.push_back(snap.mspt_avg);
        snap.mspt_history = self.mspt_history.iter().copied().collect();

        // Tokio runtime metrics
        let rt_metrics = server.runtime.metrics();
        snap.tokio_workers = rt_metrics.num_workers();
        snap.tokio_alive_tasks = rt_metrics.num_alive_tasks();
        snap.tokio_global_queue = rt_metrics.global_queue_depth();

        // Worlds, players, sub-levels (never block the tick thread on locked mutexes).
        let worlds = server.worlds.load();
        let mut all_players = Vec::new();
        let mut fresh_sublevels = Vec::new();
        let mut all_sublevels_fresh = true;

        for world in worlds.iter() {
            let dim_name = short_dimension_name(world.dimension.minecraft_name);
            let loaded_chunks = world.level.loaded_chunks.len();
            let entities = world.entities.load().len();
            let world_players = world.players.load();
            let scheduled_tick_chunks = world.level.chunks_with_scheduled_ticks.len();
            let chunk_tasks = world.level.chunk_system_tasks.len();
            let chunk_threads = world
                .level
                .thread_tracker
                .try_lock()
                .map_or(0, |guard| guard.len());

            let time_of_day = world.level_time.try_lock().ok().map(|t| t.time_of_day);

            let mut rider_lookup: Vec<(uuid::Uuid, u32)> = Vec::new();
            let world_sublevel_count = if let Ok(sl) = world.sublevels.try_lock() {
                let stats = sl.stats();
                let count = stats.len();
                for p in world_players.iter() {
                    if let Some(sl_id) = sl.rider_sublevel(&p.gameprofile.id) {
                        rider_lookup.push((p.gameprofile.id, sl_id));
                    }
                }
                for s in stats {
                    fresh_sublevels.push(SubLevelSnapshot {
                        dimension: dim_name.clone(),
                        stats: s,
                    });
                }
                count
            } else {
                all_sublevels_fresh = false;
                self.cached_sublevels
                    .iter()
                    .filter(|s| s.dimension == dim_name)
                    .count()
            };

            for player in world_players.iter() {
                let pos = player.position();
                let riding = rider_lookup
                    .iter()
                    .find(|(id, _)| *id == player.gameprofile.id)
                    .map(|(_, sl_id)| *sl_id);
                all_players.push(PlayerSnapshot {
                    name: player.gameprofile.name.clone(),
                    ping_ms: player.ping.load(Ordering::Relaxed),
                    gamemode: short_gamemode(player.gamemode.load()),
                    dimension: dim_name.clone(),
                    pos: [
                        pos.x.floor() as i32,
                        pos.y.floor() as i32,
                        pos.z.floor() as i32,
                    ],
                    riding_sublevel: riding,
                });
            }

            snap.total_chunks += loaded_chunks;
            snap.total_entities += entities;
            snap.total_chunk_threads += chunk_threads;
            snap.total_chunk_tasks += chunk_tasks;

            snap.worlds.push(WorldSnapshot {
                name: dim_name,
                loaded_chunks,
                entities,
                players: world_players.len(),
                sublevels: world_sublevel_count,
                scheduled_tick_chunks,
                time_of_day,
            });
        }

        if all_sublevels_fresh {
            self.cached_sublevels.clone_from(&fresh_sublevels);
        }

        let sublevels = if all_sublevels_fresh {
            fresh_sublevels
        } else {
            self.cached_sublevels.clone()
        };

        snap.total_sublevels = sublevels.len();
        snap.active_sublevels = sublevels
            .iter()
            .filter(|s| s.stats.ready && !s.stats.locked)
            .count();
        snap.locked_sublevels = sublevels.iter().filter(|s| s.stats.locked).count();
        snap.total_riders = sublevels.iter().map(|s| s.stats.riders).sum();

        all_players.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        snap.players = all_players;
        snap.sublevels = sublevels;

        snap
    }
}

fn compute_tick_percentiles(server: &Server) -> (f64, f64) {
    let sample_count = (server.tick_count.load(Ordering::Relaxed).max(0) as usize).min(100);
    if sample_count == 0 {
        return (0.0, 0.0);
    }
    let raw = server.get_tick_times_nanos_copy();
    let mut samples: Vec<i64> = raw
        .into_iter()
        .take(sample_count)
        .filter(|&n| n > 0)
        .collect();
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    samples.sort_unstable();
    let p95_idx = ((samples.len() - 1) * 95) / 100;
    let p95 = samples[p95_idx] as f64 / 1_000_000.0;
    let max_ms = *samples.last().unwrap_or(&0) as f64 / 1_000_000.0;
    (p95, max_ms)
}

fn short_dimension_name(raw: &str) -> String {
    raw.strip_prefix("minecraft:").unwrap_or(raw).to_string()
}

const fn short_gamemode(gm: GameMode) -> &'static str {
    match gm {
        GameMode::Survival => "SURV",
        GameMode::Creative => "CREA",
        GameMode::Adventure => "ADV",
        GameMode::Spectator => "SPEC",
    }
}
