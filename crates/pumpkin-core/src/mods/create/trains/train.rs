//! Create's trains, carriages, travelling points, `CarriageContraptionEntity`,
//! manual driving (`ControlsInputPacket`), HUD, honk, relocation, schedules,
//! and train persistence.
//!
//! Ported from `com.simibubi.create.content.trains.entity` and `schedule`
//! (`Train`, `Carriage`, `CarriageBogey`, `TravellingPoint`,
//! `CarriageContraptionEntity`, `CarriageSyncData`, `AddTrainPacket`,
//! `RemoveTrainPacket`, `ControlsInputPacket`, `TrainHUDUpdatePacket`,
//! `HonkPacket`, `TrainCollisionPacket`, `TrainRelocationPacket`,
//! `ScheduleEditPacket`) (Create 6.0.10, MIT licensed).

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use pumpkin_data::block_rotation::Rotation;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CSetEntityMetadata;
use pumpkin_protocol::ser::{NetworkReadExt, NetworkWriteExt};
use pumpkin_util::GameMode;
use pumpkin_util::math::get_section_cord;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::color::RGBColor;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::graph::{
    self, DimensionPalette, broadcast_custom, read_uuid_wire, send_custom_to_player,
    write_uuid_wire, write_vec3_wire,
};
use super::station::{self, StationBlockEntity};
use super::track;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::contraption::entity::{
    block_state_to_nbt, default_actor_nbt, has_client_interaction_behaviour,
    has_client_movement_behaviour, nbt_to_block_state,
};
use crate::mods::create::contraption::gather;
use crate::mods::create::logistics::filter::FilteringBehaviour;
use crate::mods::create::logistics::inventory;
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// Entity type & serializer IDs.
pub const CARRIAGE_CONTRAPTION_ENTITY: &str = "create:carriage_contraption";
pub const CARRIAGE_DATA_SERIALIZER: &str = "create:carriage_data";

/// S2C & C2S train packet channels (`AllPackets`).
pub const ADD_TRAIN: &str = "create:add_train";
pub const REMOVE_TRAIN: &str = "create:remove_train";
pub const CONTROLS_INPUT: &str = "create:controls_input";
pub const CONTROLS_ABORT: &str = "create:controls_abort";
pub const C_TRAIN_HUD: &str = "create:c_train_hud";
pub const S_TRAIN_HUD: &str = "create:s_train_hud";
pub const C_TRAIN_HONK: &str = "create:c_train_honk";
pub const S_TRAIN_HONK: &str = "create:s_train_honk";
pub const S_TRAIN_PROMPT: &str = "create:s_train_prompt";
pub const TRAIN_COLLISION: &str = "create:train_collision";
pub const RELOCATE_TRAIN: &str = "create:relocate_train";
pub const CONFIGURE_SCHEDULE: &str = "create:configure_schedule";
pub const TRAIN_MAP_REQUEST: &str = "create:train_map_request";

/// `CTrains` default top speed (28 b/s = 1.4 b/tick), turn speed (14 b/s = 0.7 b/tick),
/// manual speed modifier (0.75), and acceleration (3 b/s^2 = 0.0075 b/tick^2).
const MAX_TRAIN_SPEED: f64 = 28.0 / 20.0;
const MAX_TURN_SPEED: f64 = 14.0 / 20.0;
const MANUAL_SPEED_MODIFIER: f64 = 0.75;
const TRAIN_ACCEL: f64 = 3.0 / 400.0;
const WHEEL_POINT_SPACING: f64 = 2.0;
const CONTROLS_TIMEOUT: i32 = 30;
const HUD_SYNC_INTERVAL: i32 = 5;

/// `TravellingPoint.SteerDirection`: manual switch steering via A/D keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SteerDirection {
    #[default]
    None,
    Left,
    Right,
}

/// How a `TravellingPoint` chooses its next edge when crossing a junction node.
enum TrackSelector<'a> {
    Steer(SteerDirection),
    Follow { target_n1: i32, target_n2: i32 },
    Path(&'a [(i32, i32)]),
}

/// One wheel axle point moving along a `TrackGraph` edge.
#[derive(Debug, Clone)]
pub struct TravellingPoint {
    pub node1: i32,
    pub node2: i32,
    pub position: f64,
    pub world_pos: Vector3<f64>,
}

impl TravellingPoint {
    #[must_use]
    pub const fn new(node1: i32, node2: i32, position: f64, world_pos: Vector3<f64>) -> Self {
        Self {
            node1,
            node2,
            position,
            world_pos,
        }
    }

    /// Updates `world_pos` from the current `(node1, node2, position)` with
    /// Create's bogey vertical offset (`+1` upright, `-1` upside-down).
    fn refresh_world_pos(&mut self, graph: &graph::TrackGraph, upside_down: bool) {
        if let (Some(n1), Some(n2), Some(edge)) = (
            graph.nodes.get(&self.node1),
            graph.nodes.get(&self.node2),
            graph.edges.get(&(self.node1, self.node2)),
        ) {
            let len = edge.length(n1, n2).max(1e-6);
            let mut p = edge.position_at(n1, n2, (self.position / len).clamp(0.0, 1.0));
            p.y += if upside_down { -1.0 } else { 1.0 };
            self.world_pos = p;
        }
    }

    /// Advances this point by `distance` along `graph` edges using `selector`
    /// at junctions, respecting `TrackEdge.canTravelTo`. Returns the signed
    /// distance actually travelled.
    fn travel_with(
        &mut self,
        graph: &graph::TrackGraph,
        distance: f64,
        upside_down: bool,
        selector: &TrackSelector<'_>,
    ) -> f64 {
        let mut remaining = distance;
        for _ in 0..16 {
            if remaining.abs() < 1e-6 {
                break;
            }
            let (Some(n1), Some(n2), Some(edge)) = (
                graph.nodes.get(&self.node1),
                graph.nodes.get(&self.node2),
                graph.edges.get(&(self.node1, self.node2)),
            ) else {
                break;
            };
            let len = edge.length(n1, n2).max(1e-6);
            let next_pos = self.position + remaining;
            if next_pos >= 0.0 && next_pos <= len {
                self.position = next_pos;
                self.refresh_world_pos(graph, upside_down);
                return distance;
            }
            if next_pos > len {
                remaining = next_pos - len;
                let options = graph.valid_next_nodes(self.node1, self.node2);
                let next_node =
                    pick_outgoing_node(graph, self.node1, self.node2, &options, selector, true);
                if let Some(n3) = next_node {
                    self.node1 = self.node2;
                    self.node2 = n3;
                    self.position = 0.0;
                } else {
                    self.position = len;
                    self.refresh_world_pos(graph, upside_down);
                    return distance - remaining;
                }
            } else {
                remaining = next_pos;
                let options = graph.valid_prev_nodes(self.node1, self.node2);
                let prev_node =
                    pick_outgoing_node(graph, self.node2, self.node1, &options, selector, false);
                if let Some(n0) = prev_node {
                    let prev_len = graph
                        .edges
                        .get(&(n0, self.node1))
                        .and_then(|e| {
                            Some(e.length(graph.nodes.get(&n0)?, graph.nodes.get(&self.node1)?))
                        })
                        .unwrap_or(1.0);
                    self.node2 = self.node1;
                    self.node1 = n0;
                    self.position = prev_len;
                } else {
                    self.position = 0.0;
                    self.refresh_world_pos(graph, upside_down);
                    return distance - remaining;
                }
            }
        }
        self.refresh_world_pos(graph, upside_down);
        distance - remaining
    }

    /// Advances this point by `distance` along `graph` edges using straight steering.
    pub fn travel(&mut self, graph: &graph::TrackGraph, distance: f64) -> f64 {
        self.travel_with(
            graph,
            distance,
            false,
            &TrackSelector::Steer(SteerDirection::None),
        )
    }
}

/// Picks the outgoing node from `via` (arriving from `from`) among valid
/// `canTravelTo` candidates according to `selector`.
fn pick_outgoing_node(
    graph: &graph::TrackGraph,
    from: i32,
    via: i32,
    options: &[i32],
    selector: &TrackSelector<'_>,
    forward: bool,
) -> Option<i32> {
    if options.is_empty() {
        return None;
    }
    if options.len() == 1 {
        return Some(options[0]);
    }
    match selector {
        TrackSelector::Path(path) => {
            for &opt in options {
                let directed = (via, opt);
                if path.contains(&directed) {
                    return Some(opt);
                }
            }
        }
        TrackSelector::Follow {
            target_n1,
            target_n2,
        } => {
            let target_edge = if forward {
                (*target_n1, *target_n2)
            } else {
                (*target_n2, *target_n1)
            };
            if let Some(chosen) = find_branch_toward(graph, via, options, target_edge) {
                return Some(chosen);
            }
        }
        TrackSelector::Steer(steer) => {
            return pick_steered_node(graph, from, via, options, *steer);
        }
    }
    pick_steered_node(graph, from, via, options, SteerDirection::None)
}

/// Short BFS matching `TravellingPoint.follow`: checks which branch leaving `via`
/// reaches `target_edge` within 6 hops following `canTravelTo`.
fn find_branch_toward(
    graph: &graph::TrackGraph,
    via: i32,
    options: &[i32],
    target_edge: (i32, i32),
) -> Option<i32> {
    for &opt in options {
        if (via, opt) == target_edge {
            return Some(opt);
        }
    }
    let mut frontiers: Vec<(i32, Vec<(i32, i32)>, HashSet<(i32, i32)>)> = options
        .iter()
        .map(|&opt| {
            let mut visited = HashSet::new();
            visited.insert((via, opt));
            (opt, vec![(via, opt)], visited)
        })
        .collect();
    for _ in 0..6 {
        for (root, frontier, visited) in &mut frontiers {
            let mut next_frontier = Vec::new();
            for &(u, v) in frontier.iter() {
                for w in graph.valid_next_nodes(u, v) {
                    if !visited.insert((v, w)) {
                        continue;
                    }
                    if (v, w) == target_edge {
                        return Some(*root);
                    }
                    next_frontier.push((v, w));
                }
            }
            *frontier = next_frontier;
        }
    }
    None
}

/// `TravellingPoint.steer`: picks the straightest (`None`), leftmost (`Left`),
/// or rightmost (`Right`) outgoing edge relative to the incoming tangent.
fn pick_steered_node(
    graph: &graph::TrackGraph,
    from: i32,
    via: i32,
    options: &[i32],
    steer: SteerDirection,
) -> Option<i32> {
    let (Some(n_from), Some(n_via), Some(in_edge)) = (
        graph.nodes.get(&from),
        graph.nodes.get(&via),
        graph.edges.get(&(from, via)),
    ) else {
        return options.first().copied();
    };
    let in_dir = in_edge.direction(n_from, n_via, false);
    // Horizontal cross product (in_dir x out_dir).y: positive = turning left (CCW from above),
    // negative = turning right (CW from above) in Minecraft's +X east / +Z south coords.
    let mut best = options[0];
    let mut best_score = f64::NEG_INFINITY;
    for &opt in options {
        let (Some(n_opt), Some(out_edge)) = (graph.nodes.get(&opt), graph.edges.get(&(via, opt)))
        else {
            continue;
        };
        let out_dir = out_edge.direction(n_via, n_opt, true);
        let dot = in_dir.x * out_dir.x + in_dir.y * out_dir.y + in_dir.z * out_dir.z;
        // Cross product Y in right-handed coords (+X east, +Y up, +Z south):
        // out_dir to the left of in_dir has (in_dir.z * out_dir.x - in_dir.x * out_dir.z) > 0.
        let left_cross = in_dir.z * out_dir.x - in_dir.x * out_dir.z;
        let score = match steer {
            SteerDirection::None => dot,
            SteerDirection::Left => left_cross,
            SteerDirection::Right => -left_cross,
        };
        if score > best_score {
            best_score = score;
            best = opt;
        }
    }
    Some(best)
}

#[derive(Debug, Clone)]
pub struct CarriageBogey {
    pub block_id: u16,
    pub upside_down: bool,
    pub bogey_data: NbtCompound,
    pub leading: TravellingPoint,
    pub trailing: TravellingPoint,
}

#[derive(Debug, Clone)]
pub struct Carriage {
    pub bogeys: [Option<CarriageBogey>; 2],
    pub bogey_spacing: i32,
    pub blocks: Vec<(BlockPos, BlockStateId, Option<NbtCompound>)>,
    pub controls_locals: Vec<BlockPos>,
    pub seats: Vec<BlockPos>,
    pub assembly_direction: BlockDirection,
    pub orientation: BlockDirection,
    pub anchor: BlockPos,
    pub entity_id: Option<i32>,
    pub front_conductor: bool,
    pub back_conductor: bool,
    pub stalled: bool,
    pub passengers_nbt: Option<NbtCompound>,
    pub entity_positioning_nbt: Option<Vec<NbtTag>>,
}

impl Carriage {
    #[must_use]
    pub fn world_pos(&self) -> Vector3<f64> {
        if let Some(ref b1) = self.bogeys[0] {
            let p1 = (b1.leading.world_pos + b1.trailing.world_pos) * 0.5;
            if let Some(ref b2) = self.bogeys[1] {
                let p2 = (b2.leading.world_pos + b2.trailing.world_pos) * 0.5;
                return (p1 + p2) * 0.5;
            }
            return p1;
        }
        self.anchor.to_centered_f64()
    }

    /// Encodes `CarriageSyncData` for synched entity data slot 12 (`create:carriage_data`).
    #[must_use]
    pub fn encode_sync_data(
        &self,
        leading_carriage: bool,
        distance_to_destination: f32,
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64);
        let _ = buf.write_bool(leading_carriage);
        let Some(ref b1) = self.bogeys[0] else {
            // Fallback anchors.
            let _ = buf.write_bool(true);
            let p = self.world_pos();
            write_vec3_wire(&mut buf, p);
            write_vec3_wire(&mut buf, p);
            write_vec3_wire(&mut buf, p);
            return buf;
        };
        let _ = buf.write_bool(false); // isFallback = false
        let points: [Option<&TravellingPoint>; 4] = [
            Some(&b1.leading),
            Some(&b1.trailing),
            self.bogeys[1].as_ref().map(|b| &b.leading),
            self.bogeys[1].as_ref().map(|b| &b.trailing),
        ];
        for pt in points {
            if let Some(p) = pt {
                let _ = buf.write_bool(false); // isNull = false
                let _ = buf.write_i32_be(p.node1);
                let _ = buf.write_i32_be(p.node2);
                let _ = buf.write_f32_be(p.position as f32);
            } else {
                let _ = buf.write_bool(true); // terminator for single-bogey carriage
                break;
            }
        }
        let _ = buf.write_f32_be(distance_to_destination);
        buf
    }

    pub fn write_add_train_wire(&self, buf: &mut Vec<u8>) {
        if let Some(ref b1) = self.bogeys[0] {
            write_bogey_wire(buf, b1);
        } else {
            let fallback_id =
                Block::from_registry_key(station::SMALL_BOGEY).map_or(0, |b| b.id.as_u16());
            let _ = buf.write_var_int(&VarInt(i32::from(fallback_id)));
            let _ = buf.write_bool(false);
            let _ = buf.write_nbt(NbtTag::Compound(NbtCompound::new()));
        }
        if let Some(ref b2) = self.bogeys[1] {
            let _ = buf.write_bool(true);
            write_bogey_wire(buf, b2);
        } else {
            let _ = buf.write_bool(false);
        }
        let _ = buf.write_var_int(&VarInt(self.bogey_spacing));
    }
}

fn write_bogey_wire(buf: &mut Vec<u8>, b: &CarriageBogey) {
    let _ = buf.write_var_int(&VarInt(i32::from(b.block_id)));
    let _ = buf.write_bool(b.upside_down);
    let _ = buf.write_nbt(NbtTag::Compound(b.bogey_data.clone()));
}

/// Active station-approach navigation state (`Navigation`).
#[derive(Debug, Clone, Default)]
pub struct TrainNavigation {
    pub destination: Option<Uuid>,
    pub destination_name: String,
    pub destination_behind: bool,
    pub distance_to_destination: f64,
    pub distance_started_at: f64,
    pub path: Vec<(i32, i32)>,
}

impl TrainNavigation {
    pub fn cancel(&mut self) {
        self.destination = None;
        self.destination_name.clear();
        self.destination_behind = false;
        self.distance_to_destination = 0.0;
        self.distance_started_at = 0.0;
        self.path.clear();
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.destination.is_some()
    }
}

#[derive(Debug, Clone)]
pub struct Train {
    pub id: Uuid,
    pub owner: Option<Uuid>,
    pub graph_id: Uuid,
    pub carriages: Vec<Carriage>,
    pub carriage_spacing: Vec<i32>,
    pub double_ended: bool,
    pub speed: f64,
    pub target_speed: f64,
    pub throttle: f64,
    pub fuel: i32,
    pub name: String,
    pub icon: String,
    pub map_color: i32,
    pub station_id: Option<Uuid>,
    pub backwards: bool,
    pub derailed: bool,
    pub update_signals: bool,
    pub speed_before_stall: Option<f64>,
    pub runtime_nbt: Option<NbtCompound>,
    pub navigation_nbt: Option<NbtCompound>,
    pub signal_blocks_nbt: Option<Vec<NbtTag>>,
    pub reserved_signal_blocks_nbt: Option<Vec<NbtTag>>,
    pub occupied_observers_nbt: Option<Vec<NbtTag>>,
    pub migrating_points_nbt: Option<Vec<NbtTag>>,
    pub schedule: Option<NbtCompound>,
    pub navigation: TrainNavigation,
    pub manual_steer: SteerDirection,
    pub sync_dirty: bool,
    pub sync_ticks: i32,
}

impl Train {
    /// Encodes `AddTrainPacket` (`create:add_train`) matching Create 6.0.10 wire layout.
    #[must_use]
    pub fn encode_add_packet(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        write_uuid_wire(&mut buf, self.id);
        if let Some(owner) = self.owner {
            let _ = buf.write_bool(true);
            write_uuid_wire(&mut buf, owner);
        } else {
            let _ = buf.write_bool(false);
        }
        let _ = buf.write_var_int(&VarInt(self.carriages.len() as i32));
        for c in &self.carriages {
            c.write_add_train_wire(&mut buf);
        }
        let _ = buf.write_var_int(&VarInt(self.carriage_spacing.len() as i32));
        for &sp in &self.carriage_spacing {
            let _ = buf.write_var_int(&VarInt(sp));
        }
        let _ = buf.write_bool(self.double_ended);
        let _ = buf.write_nbt(NbtTag::String(self.name.as_str().into()));
        let _ = buf.write_string(&self.icon);
        let _ = buf.write_i32_be(self.map_color);
        buf
    }

    #[must_use]
    pub fn encode_remove_packet(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(16);
        write_uuid_wire(&mut buf, self.id);
        buf
    }
}

struct ActiveControl {
    player_id: Uuid,
    controls_pos: BlockPos,
    keys: HashSet<i32>,
    timeout: i32,
    hud_cooldown: i32,
    station_message: bool,
}

#[derive(Default)]
struct TrainStore {
    trains: HashMap<Uuid, Train>,
    entities: HashMap<i32, Weak<CarriageContraptionEntity>>,
    controls: HashMap<i32, ActiveControl>,
}

static TRAINS: OnceLock<Mutex<TrainStore>> = OnceLock::new();

fn store() -> &'static Mutex<TrainStore> {
    TRAINS.get_or_init(|| Mutex::new(TrainStore::default()))
}

// ---------------------------------------------------------------------------
// `CarriageContraptionEntity` (`create:carriage_contraption`)
// ---------------------------------------------------------------------------

/// Create's `CarriageContraptionEntity` (`create:carriage_contraption`).
pub struct CarriageContraptionEntity {
    pub entity: Entity,
    pub train_id: Uuid,
    pub carriage_index: i32,
    pub graph_id: Uuid,
    pub orientation: BlockDirection,
    pub controls_locals: Vec<BlockPos>,
    pub controls_facings: HashMap<BlockPos, BlockDirection>,
    pub spawn_nbt: NbtCompound,
    controlled_by: Mutex<Option<Uuid>>,
    stalled: AtomicBool,
    sync_data: Mutex<Vec<u8>>,
}

impl CarriageContraptionEntity {
    #[must_use]
    pub fn from_entity(entity: Entity) -> Arc<Self> {
        Arc::new(Self {
            entity,
            train_id: Uuid::nil(),
            carriage_index: 0,
            graph_id: Uuid::nil(),
            orientation: BlockDirection::North,
            controls_locals: Vec::new(),
            controls_facings: HashMap::new(),
            spawn_nbt: NbtCompound::new(),
            controlled_by: Mutex::new(None),
            stalled: AtomicBool::new(false),
            sync_data: Mutex::new(Vec::new()),
        })
    }

    /// `CarriageContraptionEntity.control`: whether the controls block at
    /// `local_pos` faces opposite `initialOrientation.getCounterClockWise()`.
    #[must_use]
    pub fn is_controls_inverted(&self, local_pos: BlockPos) -> bool {
        let initial_dir = self.orientation.rotate_counter_clockwise();
        self.controls_facings
            .get(&local_pos)
            .is_some_and(|&facing| facing != initial_dir)
    }

    /// Builds metadata packet covering slots 8..14, including `NeoForge` modded slot 12.
    ///
    /// Slot 13 (`TRACK_GRAPH`) is emitted before slot 12 (`CARRIAGE_DATA`) so
    /// client `onSyncedDataUpdated` binds `carriage.train.graph` before
    /// `CarriageSyncData.apply` resolves node IDs against that graph.
    #[must_use]
    pub fn build_metadata_packet(&self) -> CSetEntityMetadata {
        let mut buf = Vec::with_capacity(96);
        // Slot 8: STALLED (BOOLEAN = 8)
        let _ = buf.write_u8(8);
        let _ = buf.write_var_int(&VarInt(8));
        let _ = buf.write_bool(self.stalled.load(Ordering::Relaxed));

        // Slot 9: CONTROLLED_BY (OPTIONAL_UUID = 13)
        let ctrl = *self
            .controlled_by
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = buf.write_u8(9);
        let _ = buf.write_var_int(&VarInt(13));
        if let Some(uid) = ctrl {
            let _ = buf.write_bool(true);
            write_uuid_wire(&mut buf, uid);
        } else {
            let _ = buf.write_bool(false);
        }

        // Slot 11: INITIAL_ORIENTATION (DIRECTION = 12)
        let _ = buf.write_u8(11);
        let _ = buf.write_var_int(&VarInt(12));
        let _ = buf.write_var_int(&VarInt(crate::mods::create::contraption::direction_3d(
            self.orientation,
        )));

        // Slot 13: TRACK_GRAPH (OPTIONAL_UUID = 13) — before slot 12!
        let _ = buf.write_u8(13);
        let _ = buf.write_var_int(&VarInt(13));
        if self.graph_id.is_nil() {
            let _ = buf.write_bool(false);
        } else {
            let _ = buf.write_bool(true);
            write_uuid_wire(&mut buf, self.graph_id);
        }

        // Slot 12: CARRIAGE_DATA (NeoForge modded serializer 256 + id("create:carriage_data"))
        if let Some(ser_id) = mods::entity_data_serializer_wire_id(CARRIAGE_DATA_SERIALIZER) {
            let sync = self
                .sync_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if !sync.is_empty() {
                let _ = buf.write_u8(12);
                let _ = buf.write_var_int(&VarInt(ser_id));
                buf.extend_from_slice(&sync);
            }
        }

        // Slot 14: SCHEDULED (BOOLEAN = 8)
        let _ = buf.write_u8(14);
        let _ = buf.write_var_int(&VarInt(8));
        let _ = buf.write_bool(false);

        let _ = buf.write_u8(0xFF);
        CSetEntityMetadata::new(VarInt(self.entity.entity_id), buf.into_boxed_slice())
    }

    /// Builds a compact metadata packet carrying only slot 12 (`CARRIAGE_DATA`)
    /// for periodic movement updates without re-sending `TRACK_GRAPH` or
    /// `INITIAL_ORIENTATION`.
    #[must_use]
    pub fn build_carriage_data_packet(&self) -> Option<CSetEntityMetadata> {
        let ser_id = mods::entity_data_serializer_wire_id(CARRIAGE_DATA_SERIALIZER)?;
        let sync = self
            .sync_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if sync.is_empty() {
            return None;
        }
        let mut buf = Vec::with_capacity(sync.len() + 8);
        let _ = buf.write_u8(12);
        let _ = buf.write_var_int(&VarInt(ser_id));
        buf.extend_from_slice(&sync);
        let _ = buf.write_u8(0xFF);
        Some(CSetEntityMetadata::new(
            VarInt(self.entity.entity_id),
            buf.into_boxed_slice(),
        ))
    }

    pub fn broadcast_metadata(&self, world: &World) {
        let pkt = self.build_metadata_packet();
        if let Some(tracked) = world
            .entity_tracker
            .get_tracked_entity(self.entity.entity_id)
        {
            tracked.send_to_tracking_players(&pkt, world);
            return;
        }
        for player in world.players.load().iter() {
            if let ClientPlatform::Java(client) = &*player.client
                && let Ok(bytes) = client.serialize_packet(&pkt)
            {
                client.try_enqueue_packet(bytes);
            }
        }
    }

    pub fn send_carriage_data(&self, world: &World) {
        let Some(pkt) = self.build_carriage_data_packet() else {
            return;
        };
        if let Some(tracked) = world
            .entity_tracker
            .get_tracked_entity(self.entity.entity_id)
        {
            tracked.send_to_tracking_players(&pkt, world);
        }
    }

    pub fn update_sync_data(&self, bytes: Vec<u8>) {
        *self
            .sync_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = bytes;
    }

    pub fn set_controlled_by(&self, world: &World, uid: Option<Uuid>) {
        *self
            .controlled_by
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = uid;
        self.broadcast_metadata(world);
    }
}

impl EntityBase for CarriageContraptionEntity {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_uuid("TrainId", self.train_id);
        nbt.put_int("CarriageIndex", self.carriage_index);
    }

    fn read_custom_nbt(&self, _nbt: &NbtCompound) {
        // Matching Create's `CarriageContraptionEntity.shouldBeSaved() == false`:
        // trains live in `data/create_tracks.dat` and spawn their carriage
        // entities dynamically with full `spawn_nbt`, so any stale carriage
        // deserialized from `entities/*.mca` must be discarded immediately.
        self.entity.remove();
    }

    fn is_pushable(&self) -> bool {
        false
    }

    fn is_pushed_by_fluids(&self) -> bool {
        false
    }

    fn is_immune_to_explosion(&self) -> bool {
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        _damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) -> bool {
        false
    }

    fn interact(
        &self,
        _player: &Arc<Player>,
        _item_stack: &mut pumpkin_data::item_stack::ItemStack,
    ) -> bool {
        false
    }

    fn neoforge_spawn_data(&self) -> Option<Vec<u8>> {
        self.spawn_nbt.get_uuid("TrainId")?;
        let mut payload = Vec::new();
        payload
            .write_compound_nbt_with_version(
                Some(&self.spawn_nbt),
                &pumpkin_util::version::JavaMinecraftVersion::V_1_21,
            )
            .ok()?;
        let mut out = Vec::with_capacity(payload.len() + 10);
        out.write_var_int(&VarInt(self.entity.entity_id)).ok()?;
        out.write_var_int(&VarInt(i32::try_from(payload.len()).ok()?))
            .ok()?;
        out.extend_from_slice(&payload);
        Some(out)
    }

    fn send_java_spawn_packet(&self, client: &crate::net::java::JavaClient) {
        let mut packets = Vec::with_capacity(4);
        let spawn_packet = self.entity.create_spawn_packet();
        if let Ok(data) = client.serialize_packet(&spawn_packet) {
            packets.push(data);
        }
        if let Some(data) = self.neoforge_spawn_packet(client) {
            packets.push(data);
        }
        let meta_packet = self.build_metadata_packet();
        if let Ok(meta_data) = client.serialize_packet(&meta_packet) {
            packets.push(meta_data);
        }
        client.enqueue_entity_spawn(&self.entity, packets);
    }
}

#[expect(clippy::too_many_lines)]
fn build_carriage_spawn_nbt(
    train_id: Uuid,
    carriage_index: i32,
    carriage: &Carriage,
) -> NbtCompound {
    let mut palette_map: HashMap<BlockStateId, i32> = HashMap::new();
    let mut palette: Vec<NbtTag> = Vec::new();
    let mut block_list: Vec<NbtTag> = Vec::new();
    let mut min = [0i32; 3];
    let mut max = [1i32; 3];

    for (local, state, be_nbt) in &carriage.blocks {
        min[0] = min[0].min(local.0.x);
        min[1] = min[1].min(local.0.y);
        min[2] = min[2].min(local.0.z);
        max[0] = max[0].max(local.0.x + 1);
        max[1] = max[1].max(local.0.y + 1);
        max[2] = max[2].max(local.0.z + 1);

        let idx = *palette_map.entry(*state).or_insert_with(|| {
            let i = palette.len() as i32;
            palette.push(block_state_to_nbt(*state));
            i
        });
        let mut entry = NbtCompound::new();
        entry.put_long("Pos", local.as_long());
        entry.put_int("State", idx);
        if let Some(data) = be_nbt {
            entry.put_compound("Data", data.clone());
        }
        block_list.push(NbtTag::Compound(entry));
    }

    let mut blocks_comp = NbtCompound::new();
    blocks_comp.put("Palette", NbtTag::List(palette));
    blocks_comp.put("BlockList", NbtTag::List(block_list));

    let mut actors: Vec<NbtTag> = Vec::new();
    let mut interactors: Vec<NbtTag> = Vec::new();
    for (local, state, _) in &carriage.blocks {
        let block = Block::from_state_id(*state);
        if has_client_movement_behaviour(block) {
            actors.push(default_actor_nbt(*local));
        }
        if has_client_interaction_behaviour(block) {
            let mut c = NbtCompound::new();
            inventory::write_block_pos(&mut c, "Pos", *local);
            interactors.push(NbtTag::Compound(c));
        }
    }
    let seats: Vec<NbtTag> = carriage
        .seats
        .iter()
        .map(|&p| {
            let mut c = NbtCompound::new();
            inventory::write_block_pos(&mut c, "Pos", p);
            NbtTag::Compound(c)
        })
        .collect();

    let mut front_controls = false;
    let mut back_controls = false;
    for (_, state, _) in &carriage.blocks {
        if Block::from_state_id(*state).name == station::CONTROLS
            && let Some(facing) = mods::state_prop(*state, "facing").and_then(parse_direction_enum)
        {
            if facing == carriage.assembly_direction {
                front_controls = true;
            } else if facing == carriage.assembly_direction.opposite() {
                back_controls = true;
            }
        }
    }
    if !front_controls && !back_controls && !carriage.controls_locals.is_empty() {
        front_controls = true;
    }

    let mut contraption = NbtCompound::new();
    contraption.put_string("Type", "create:carriage".to_owned());
    contraption.put_string(
        "AssemblyDirection",
        crate::mods::create::contraption::elevator::enum_name(carriage.assembly_direction)
            .to_owned(),
    );
    contraption.put_bool("FrontControls", front_controls);
    contraption.put_bool("BackControls", back_controls);
    contraption.put_bool("FrontBlazeConductor", false);
    contraption.put_bool("BackBlazeConductor", false);
    contraption.put("ConductorSeats", NbtTag::List(Vec::new()));
    let mut sq = NbtCompound::new();
    sq.put_int("Offset", 0);
    sq.put("Sources", NbtTag::List(Vec::new()));
    contraption.put_compound("SoundQueue", sq);
    contraption.put_compound("Blocks", blocks_comp);
    contraption.put("Actors", NbtTag::List(actors));
    contraption.put("CapturedMultiblocks", NbtTag::List(Vec::new()));
    contraption.put("DisabledActors", NbtTag::List(Vec::new()));
    contraption.put("Interactors", NbtTag::List(interactors));
    contraption.put("Superglue", NbtTag::List(Vec::new()));
    contraption.put("Seats", NbtTag::List(seats));
    contraption.put("Passengers", NbtTag::List(Vec::new()));
    contraption.put("SubContraptions", NbtTag::List(Vec::new()));
    inventory::write_block_pos(&mut contraption, "Anchor", carriage.anchor);
    contraption.put_bool("Stalled", false);
    contraption.put_bool("BottomlessSupply", false);
    contraption.put(
        "BoundsFront",
        NbtTag::List(vec![
            NbtTag::Float(min[0] as f32),
            NbtTag::Float(min[1] as f32),
            NbtTag::Float(min[2] as f32),
            NbtTag::Float(max[0] as f32),
            NbtTag::Float(max[1] as f32),
            NbtTag::Float(max[2] as f32),
        ]),
    );

    let mut root = NbtCompound::new();
    root.put_compound("Contraption", contraption);
    root.put_bool("Stalled", false);
    root.put_bool("Initialized", true);
    root.put(
        "CachedMotion",
        NbtTag::List(vec![
            NbtTag::Double(0.0),
            NbtTag::Double(0.0),
            NbtTag::Double(0.0),
        ]),
    );
    root.put_string(
        "InitialOrientation",
        crate::mods::create::contraption::elevator::enum_name(carriage.orientation).to_owned(),
    );
    root.put_bool("Placed", false);
    root.put_float("Yaw", 0.0);
    root.put_float("Pitch", 0.0);
    root.put_uuid("TrainId", train_id);
    root.put_int("CarriageIndex", carriage_index);
    root
}

// ---------------------------------------------------------------------------
// Train Assembly, Disassembly, Queries & Ticking
// ---------------------------------------------------------------------------

/// Assembles a train (1..N carriages, 1 or 2 bogeys each) from the bogeys
/// standing along the track line in either direction from `station`.
#[expect(clippy::too_many_lines)]
pub fn assemble_from_station(
    world: &Arc<World>,
    station: &StationBlockEntity,
    owner: Uuid,
) -> Result<Uuid, String> {
    let track_pos = station.target_track_pos();
    let track_state = world.get_block_state_id(&track_pos);
    if !track::is_orthogonal_shape(track_state) {
        return Err("Station track must be straight".to_owned());
    }
    let pos_dir = match mods::state_prop(track_state, "shape") {
        Some("xo") => BlockDirection::East,
        _ => BlockDirection::South,
    };
    let preferred = if station.target_direction() {
        pos_dir
    } else {
        pos_dir.opposite()
    };

    // Scan up to 128 blocks in preferred direction first, falling back to opposite.
    let mut scan_dir = preferred;
    let mut bogey_positions: Vec<BlockPos> = Vec::new();
    for candidate in [preferred, preferred.opposite()] {
        let mut found = Vec::new();
        for step in 0..128 {
            let p = BlockPos::new(
                track_pos.0.x + candidate.to_offset().x * step,
                track_pos.0.y,
                track_pos.0.z + candidate.to_offset().z * step,
            );
            if world.get_block(&p).name != track::TRACK {
                break;
            }
            let above = p.up();
            let b = world.get_block(&above);
            if matches!(b.name, station::SMALL_BOGEY | station::LARGE_BOGEY) {
                found.push(above);
            }
        }
        if !found.is_empty() {
            scan_dir = candidate;
            bogey_positions = found;
            break;
        }
    }
    if bogey_positions.is_empty() {
        return Err("No bogeys found on station track".to_owned());
    }
    let dir = scan_dir;

    graph::propagate_rail_added(world, track_pos);
    let (graph_id, node1, node2) = {
        let mgr = graph::railways()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((gid, e0, e1)) = mgr.find_edge_at(world, track_pos) else {
            return Err("Station track is not connected to a track graph".to_owned());
        };
        let g = mgr.graphs.get(&gid).ok_or("Missing track graph")?;
        let n1 = *g.nodes_by_loc.get(&e0).ok_or("Missing start node")?;
        let n2 = *g.nodes_by_loc.get(&e1).ok_or("Missing end node")?;
        (gid, n1, n2)
    };

    let make_bogey = |bogey_pos: BlockPos| -> CarriageBogey {
        let b_block = world.get_block(&bogey_pos);
        let bogey_data = world
            .get_block_entity(&bogey_pos)
            .and_then(|be| {
                be.as_any()
                    .downcast_ref::<station::StandardBogeyBlockEntity>()
                    .map(station::StandardBogeyBlockEntity::bogey_data)
            })
            .unwrap_or_default();
        let wp = bogey_pos.to_centered_f64();
        let mut lead = TravellingPoint::new(node1, node2, 0.5, wp);
        let mut trail = TravellingPoint::new(node1, node2, 0.5, wp);
        let mgr = graph::railways()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(g) = mgr.graphs.get(&graph_id) {
            let step_dist = f64::from(
                (bogey_pos.0.x - track_pos.0.x).abs() + (bogey_pos.0.z - track_pos.0.z).abs(),
            );
            let sign = if dir == pos_dir { 1.0 } else { -1.0 };
            let half = WHEEL_POINT_SPACING * 0.5;
            if step_dist > 0.0 {
                lead.travel(g, step_dist * sign);
                trail.travel(g, step_dist * sign);
            }
            lead.travel(g, half);
            trail.travel(g, -half);
        }
        CarriageBogey {
            block_id: b_block.id.as_u16(),
            upside_down: false,
            bogey_data,
            leading: lead,
            trailing: trail,
        }
    };

    let orientation = dir.rotate_clockwise();
    let mut visited_bogeys: HashSet<BlockPos> = HashSet::new();
    let mut carriages: Vec<Carriage> = Vec::new();
    let mut carriage_spacing: Vec<i32> = Vec::new();
    let mut prev_trailing_bogey: Option<BlockPos> = None;
    let mut all_to_clear: Vec<BlockPos> = Vec::new();
    let mut total_controls = 0usize;

    for &anchor in &bogey_positions {
        if visited_bogeys.contains(&anchor) {
            continue;
        }
        let gathered = gather::search(world, anchor.0, track_pos.0)
            .map_err(|e| format!("Could not gather train blocks: {e}"))?
            .ok_or_else(|| "No train blocks found on bogey".to_owned())?;

        let gathered_set: HashSet<BlockPos> =
            gathered.blocks.iter().map(|&v| BlockPos(v)).collect();
        // Check if this carriage spans a second bogey along the track.
        let second_bogey = bogey_positions.iter().copied().find(|&bp| {
            bp != anchor && !visited_bogeys.contains(&bp) && gathered_set.contains(&bp)
        });

        visited_bogeys.insert(anchor);
        if let Some(sb) = second_bogey {
            visited_bogeys.insert(sb);
        }

        let mut blocks = Vec::new();
        let mut controls_locals = Vec::new();
        let mut seats = Vec::new();
        for &world_vec in &gathered.blocks {
            let world_pos = BlockPos(world_vec);
            let state = world.get_block_state_id(&world_pos);
            let block = Block::from_state_id(state);
            if block.name == track::TRACK {
                continue;
            }
            let local = BlockPos(world_pos.0 - anchor.0);
            if block.name == station::CONTROLS {
                controls_locals.push(local);
                total_controls += 1;
            } else if block.name.ends_with("_seat") {
                seats.push(local);
            }
            let be_nbt = world.get_block_entity(&world_pos).map(|be| {
                let mut n = NbtCompound::new();
                n.put_string("id", be.resource_location().to_owned());
                be.write_nbt(&mut n);
                n
            });
            blocks.push((local, state, be_nbt));
            all_to_clear.push(world_pos);
        }

        let bogey1 = make_bogey(anchor);
        let (bogey2, bogey_spacing, trailing_pos) = second_bogey.map_or((None, 0, anchor), |sb| {
            let spacing = (sb.0.x - anchor.0.x).abs() + (sb.0.z - anchor.0.z).abs();
            (Some(make_bogey(sb)), spacing, sb)
        });

        if let Some(prev_end) = prev_trailing_bogey {
            let gap = (anchor.0.x - prev_end.0.x).abs() + (anchor.0.z - prev_end.0.z).abs();
            carriage_spacing.push(gap.max(1));
        }
        prev_trailing_bogey = Some(trailing_pos);

        carriages.push(Carriage {
            bogeys: [Some(bogey1), bogey2],
            bogey_spacing,
            blocks,
            controls_locals,
            seats,
            assembly_direction: dir,
            orientation,
            anchor,
            entity_id: None,
            front_conductor: false,
            back_conductor: false,
            stalled: false,
            passengers_nbt: None,
            entity_positioning_nbt: None,
        });
    }

    if total_controls == 0 {
        return Err("Train needs at least one Train Controls block".to_owned());
    }

    // Clear gathered blocks from the world (leaves tracks intact).
    for p in &all_to_clear {
        world.remove_block_entity(p);
        world.set_block_state(p, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    }

    let train_id = Uuid::new_v4();
    let mut train = Train {
        id: train_id,
        owner: Some(owner),
        graph_id,
        carriages,
        carriage_spacing,
        double_ended: total_controls >= 2,
        speed: 0.0,
        target_speed: 0.0,
        throttle: 1.0,
        fuel: 0,
        name: "Train".to_owned(),
        icon: "create:traditional".to_owned(),
        map_color: 0,
        station_id: Some(station.station_id()),
        backwards: false,
        derailed: false,
        update_signals: false,
        speed_before_stall: None,
        runtime_nbt: None,
        navigation_nbt: None,
        signal_blocks_nbt: None,
        reserved_signal_blocks_nbt: None,
        occupied_observers_nbt: None,
        migrating_points_nbt: None,
        schedule: None,
        navigation: TrainNavigation::default(),
        manual_steer: SteerDirection::None,
        sync_dirty: false,
        sync_ticks: 0,
    };

    let add_payload = train.encode_add_packet();
    broadcast_custom(world, ADD_TRAIN, &add_payload);

    let mut spawned = Vec::new();
    if let Some(etype) = EntityType::from_name(CARRIAGE_CONTRAPTION_ENTITY) {
        for (idx, carriage) in train.carriages.iter_mut().enumerate() {
            let spawn_nbt = build_carriage_spawn_nbt(train_id, idx as i32, carriage);
            let sync_bytes = carriage.encode_sync_data(idx == 0, 0.0);
            let base_entity = Entity::new(world.clone(), carriage.world_pos(), etype);
            let eid = base_entity.entity_id;
            let controls_facings = extract_controls_facings(&carriage.blocks);
            let cce = Arc::new(CarriageContraptionEntity {
                entity: base_entity,
                train_id,
                carriage_index: idx as i32,
                graph_id,
                orientation,
                controls_locals: carriage.controls_locals.clone(),
                controls_facings,
                spawn_nbt,
                controlled_by: Mutex::new(None),
                stalled: AtomicBool::new(false),
                sync_data: Mutex::new(sync_bytes),
            });
            carriage.entity_id = Some(eid);
            world.spawn_entity(Arc::clone(&cce) as Arc<dyn EntityBase>);
            cce.broadcast_metadata(world);
            spawned.push((eid, Arc::downgrade(&cce)));
        }
    }

    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (eid, weak) in spawned {
        st.entities.insert(eid, weak);
    }
    st.trains.insert(train_id, train);
    drop(st);

    graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .dirty = true;
    Ok(train_id)
}

const fn rotate_local_offset(local: BlockPos, rot: Rotation) -> BlockPos {
    match rot {
        Rotation::None => local,
        Rotation::Clockwise90 => BlockPos::new(-local.0.z, local.0.y, local.0.x),
        Rotation::Rotate180 => BlockPos::new(-local.0.x, local.0.y, -local.0.z),
        Rotation::CounterClockwise90 => BlockPos::new(local.0.z, local.0.y, -local.0.x),
    }
}

fn carriage_disassembly_rotation(carriage: &Carriage) -> Rotation {
    let Some(ref b1) = carriage.bogeys[0] else {
        return Rotation::None;
    };
    let delta = b1.leading.world_pos - b1.trailing.world_pos;
    if delta.x.abs() < 1e-4 && delta.z.abs() < 1e-4 {
        return Rotation::None;
    }
    let cur_dir = if delta.x.abs() >= delta.z.abs() {
        if delta.x >= 0.0 {
            BlockDirection::East
        } else {
            BlockDirection::West
        }
    } else if delta.z >= 0.0 {
        BlockDirection::South
    } else {
        BlockDirection::North
    };
    let to_steps = |d: BlockDirection| -> i32 {
        match d {
            BlockDirection::East => 1,
            BlockDirection::South => 2,
            BlockDirection::West => 3,
            _ => 0,
        }
    };
    match (to_steps(cur_dir) - to_steps(carriage.assembly_direction)).rem_euclid(4) {
        1 => Rotation::Clockwise90,
        2 => Rotation::Rotate180,
        3 => Rotation::CounterClockwise90,
        _ => Rotation::None,
    }
}

/// Disassembles `train_id`, placing its carriage blocks back into the world
/// (with snapped 90-degree rotation and restored block entity NBT) and removing the train.
pub fn disassemble_train(world: &Arc<World>, train_id: Uuid) {
    let removed = {
        let mut st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let t = st.trains.remove(&train_id);
        if let Some(ref tr) = t {
            for c in &tr.carriages {
                if let Some(eid) = c.entity_id {
                    st.controls.remove(&eid);
                    if let Some(weak) = st.entities.remove(&eid)
                        && let Some(ent) = weak.upgrade()
                    {
                        world.remove_entity(ent.as_ref());
                    }
                }
            }
        }
        t
    };
    let Some(train) = removed else {
        return;
    };
    for carriage in &train.carriages {
        let origin_f = carriage.world_pos();
        let origin = BlockPos::new(
            origin_f.x.floor() as i32,
            origin_f.y.floor() as i32,
            origin_f.z.floor() as i32,
        );
        let rot = carriage_disassembly_rotation(carriage);
        for (local, state, be_nbt) in &carriage.blocks {
            let rotated_local = rotate_local_offset(*local, rot);
            let target = BlockPos(origin.0 + rotated_local.0);
            if !world.is_in_build_limit(target) {
                continue;
            }
            let rotated_state = state.rotate(rot).id;
            world.set_block_state(&target, rotated_state, BlockFlags::NOTIFY_ALL);
            if let Some(raw) = be_nbt {
                let mut positioned = raw.clone();
                positioned.put_int("x", target.0.x);
                positioned.put_int("y", target.0.y);
                positioned.put_int("z", target.0.z);
                if let Some(be) = crate::block::entities::block_entity_from_nbt(&positioned) {
                    world.add_block_entity(be);
                }
            }
        }
    }
    let payload = train.encode_remove_packet();
    broadcast_custom(world, REMOVE_TRAIN, &payload);
    graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .dirty = true;
}

/// Returns whether `train_id` currently carries a schedule.
#[must_use]
pub fn train_has_schedule(train_id: Uuid) -> bool {
    store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .trains
        .get(&train_id)
        .is_some_and(|t| t.schedule.is_some())
}

/// Pops `train_id`'s schedule (if any) and drops a `create:schedule` item at `drop_pos`.
pub fn drop_train_schedule(world: &Arc<World>, train_id: Uuid, drop_pos: BlockPos) {
    let sched = {
        let mut st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.trains.get_mut(&train_id).and_then(|t| t.schedule.take())
    };
    let Some(sched) = sched else {
        return;
    };
    if let Some(item) = Item::from_registry_key("create:schedule") {
        let mut stack = ItemStack::new(1, item);
        if let Some(comp_id) = mods::data_component_type_id(super::TRAIN_SCHEDULE) {
            stack.set_modded_component(comp_id, NbtTag::Compound(sched));
        }
        world.drop_stack_at(drop_pos.to_centered_f64(), Vector3::default(), stack);
    }
}

/// Returns the train currently stopped at `station_id`, if any.
#[must_use]
pub fn train_at_station(station_id: Uuid) -> Option<Uuid> {
    let st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.trains
        .values()
        .find(|t| t.station_id == Some(station_id))
        .map(|t| t.id)
}

/// Returns whether any live train carriage is within `radius` blocks of `track_pos`.
#[must_use]
pub fn any_train_within_radius(_world: &World, track_pos: BlockPos, radius: f64) -> bool {
    let target = track_pos.to_centered_f64();
    let r_sq = radius * radius;
    let st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.trains.values().any(|t| {
        t.carriages
            .iter()
            .any(|c| c.world_pos().squared_distance_to_vec(&target) <= r_sq)
    })
}

/// Returns whether any live train carriage is within 2 blocks of `track_pos` (for `TrackObserver`).
#[must_use]
pub fn any_train_near(world: &World, track_pos: BlockPos) -> bool {
    any_train_within_radius(world, track_pos, 2.0)
}

/// Filtered version of `any_train_near`: when `filter` is set, only matches
/// trains carrying a matching item in one of their carriages' stored containers.
#[must_use]
pub fn any_train_near_filtered(
    _world: &World,
    track_pos: BlockPos,
    filter: &FilteringBehaviour,
) -> bool {
    let target = track_pos.to_centered_f64();
    let has_filter = !filter.filter().is_empty();
    let st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.trains.values().any(|t| {
        let near = t
            .carriages
            .iter()
            .any(|c| c.world_pos().squared_distance_to_vec(&target) <= 4.0);
        if !near {
            return false;
        }
        if !has_filter {
            return true;
        }
        t.carriages.iter().any(|c| {
            c.blocks.iter().any(|(_, _, be_nbt)| {
                let Some(nbt) = be_nbt else {
                    return false;
                };
                inventory::read_stacks(nbt)
                    .into_iter()
                    .flatten()
                    .any(|s| !s.is_empty() && filter.test(&s))
            })
        })
    })
}

/// Updates a train's name/icon/color (`TrainEditPacket`) and broadcasts `TrainEditReturnPacket`.
pub fn update_train_metadata(
    world: &World,
    train_id: Uuid,
    name: &str,
    icon: &str,
    map_color: i32,
) {
    let found = {
        let mut st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(t) = st.trains.get_mut(&train_id) {
            name.clone_into(&mut t.name);
            icon.clone_into(&mut t.icon);
            t.map_color = map_color;
            true
        } else {
            false
        }
    };
    if found {
        let mut buf = Vec::with_capacity(64);
        write_uuid_wire(&mut buf, train_id);
        let _ = buf.write_string(name);
        let _ = buf.write_string(icon);
        let _ = buf.write_i32_be(map_color);
        broadcast_custom(world, station::S_CONFIGURE_TRAIN, &buf);
        graph::railways()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dirty = true;
    }
}

/// Sends `AddTrainPacket` for every existing train to a joining player.
pub fn sync_all_trains_to_player(player: &Player) {
    let packets: Vec<Vec<u8>> = {
        let st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.trains.values().map(Train::encode_add_packet).collect()
    };
    for payload in packets {
        send_custom_to_player(player, ADD_TRAIN, &payload);
    }
}

/// Called from `contraption::entity::handle_interact` if `entity_id` is a `CarriageContraptionEntity`.
pub fn try_handle_carriage_interact(player: &Player, entity_id: i32, local_pos: BlockPos) -> bool {
    let entity = {
        let st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.entities.get(&entity_id).and_then(Weak::upgrade)
    };
    let Some(cce) = entity else {
        return false;
    };
    if player.gamemode.load() == GameMode::Spectator {
        return true;
    }
    let world = player.world();
    // Non-controls interactions on a carriage: seats and doors.
    if !cce.controls_locals.contains(&local_pos) {
        let is_seat = {
            let st = store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.trains
                .get(&cce.train_id)
                .and_then(|t| t.carriages.get(cce.carriage_index as usize))
                .is_some_and(|c| c.seats.contains(&local_pos))
        };
        if is_seat && let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id) {
            cce.entity.add_passenger(
                Arc::clone(&cce) as Arc<dyn EntityBase>,
                player_arc as Arc<dyn EntityBase>,
            );
        }
        return true;
    }
    // Applying a held `create:schedule` to train controls attaches it to the train.
    let held = player.inventory.held_item();
    if held.item.registry_key == "create:schedule"
        && let Some(comp_id) = mods::data_component_type_id(super::TRAIN_SCHEDULE)
        && let Some(NbtTag::Compound(sched)) = held.get_modded_component(comp_id).cloned()
    {
        let mut st = store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(train) = st.trains.get_mut(&cce.train_id) {
            train.schedule = Some(sched);
        }
        drop(st);
        if player.gamemode.load() != GameMode::Creative {
            let slot = player.inventory.get_selected_slot() as usize;
            let mut next = held;
            next.decrement(1);
            player.inventory.set_stack(slot, next.clone());
            player.sync_hand_slot(slot, next);
        }
        return true;
    }
    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = st.controls.get(&entity_id)
        && existing.player_id == player.gameprofile.id
    {
        st.controls.remove(&entity_id);
        drop(st);
        cce.set_controlled_by(&world, None);
        send_custom_to_player(player, CONTROLS_ABORT, &[]);
        return true;
    }
    st.controls.insert(
        entity_id,
        ActiveControl {
            player_id: player.gameprofile.id,
            controls_pos: local_pos,
            keys: HashSet::new(),
            timeout: CONTROLS_TIMEOUT,
            hud_cooldown: 0,
            station_message: false,
        },
    );
    drop(st);
    cce.set_controlled_by(&world, Some(player.gameprofile.id));
    true
}

/// Outbound prompt/HUD actions queued while holding `TRAINS` and `RAILWAYS` locks.
enum DriverNotice {
    Prompt {
        player_id: Uuid,
        text: TextComponent,
        shadow: bool,
    },
    ClearPrompt {
        player_id: Uuid,
    },
    Hud {
        player_id: Uuid,
        train_id: Uuid,
        throttle: f64,
        speed: f64,
        fuel: i32,
    },
}

/// Result of `find_nearest_approachable`.
struct ApproachedStation {
    station_id: Uuid,
    name: String,
    distance: f64,
    behind: bool,
    path: Vec<(i32, i32)>,
}

/// Encodes and sends `TrainPromptPacket` (`create:s_train_prompt`).
fn send_train_prompt(player: &Player, text: &TextComponent, shadow: bool) {
    let encoded = text.encode();
    let mut buf = Vec::with_capacity(encoded.len() + 1);
    buf.extend_from_slice(&encoded);
    let _ = buf.write_bool(shadow);
    send_custom_to_player(player, S_TRAIN_PROMPT, &buf);
}

fn mix_rgb(a: u32, b: u32, t: f32) -> RGBColor {
    let t = t.clamp(0.0, 1.0);
    let ar = ((a >> 16) & 0xFF) as f32;
    let ag = ((a >> 8) & 0xFF) as f32;
    let ab = (a & 0xFF) as f32;
    let br = ((b >> 16) & 0xFF) as f32;
    let bg = ((b >> 8) & 0xFF) as f32;
    let bb = (b & 0xFF) as f32;
    RGBColor::new(
        (ar + (br - ar) * t).round() as u8,
        (ag + (bg - ag) * t).round() as u8,
        (ab + (bb - ab) * t).round() as u8,
    )
}

/// `CarriageContraptionEntity.control` station-approach progress bar.
fn build_approach_progress_prompt(distance_remaining: f64, distance_total: f64) -> TextComponent {
    let ratio = if distance_total > 1e-6 {
        distance_remaining / distance_total
    } else {
        0.0
    };
    let progress = ((1.0 - (1.0 - ratio) * (1.0 - ratio)).clamp(0.0, 1.0) * 30.0) as usize;
    let done_bars = "|".repeat(30 - progress);
    let rem_bars = "|".repeat(progress);
    let gold: u32 = 16_761_412; // 0xFFC044
    let green: u32 = 5_413_141; // 0x529955
    let dark: u32 = 5_524_805; // 0x544D45
    let done_color = mix_rgb(green, gold, progress as f32 / 30.0);
    let rem_color = if progress == 0 {
        RGBColor::new(
            ((green >> 16) & 0xFF) as u8,
            ((green >> 8) & 0xFF) as u8,
            (green & 0xFF) as u8,
        )
    } else {
        RGBColor::new(
            ((dark >> 16) & 0xFF) as u8,
            ((dark >> 8) & 0xFF) as u8,
            (dark & 0xFF) as u8,
        )
    };
    TextComponent::text(done_bars)
        .color_rgb(done_color)
        .add_child(TextComponent::text(rem_bars).color_rgb(rem_color))
}

fn station_name_in_graph(graph: &graph::TrackGraph, station_id: Uuid) -> String {
    graph
        .points
        .get(&station_id)
        .and_then(|pt| match &pt.data {
            graph::EdgePointData::Station { name, .. } => Some(name.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "Track Station".to_owned())
}

fn leading_point(train: &Train) -> Option<&TravellingPoint> {
    train.carriages.first()?.bogeys[0]
        .as_ref()
        .map(|b| &b.leading)
}

fn trailing_point(train: &Train) -> Option<&TravellingPoint> {
    let last = train.carriages.last()?;
    last.bogeys[1]
        .as_ref()
        .or(last.bogeys[0].as_ref())
        .map(|b| &b.trailing)
}

fn train_on_turn(graph: &graph::TrackGraph, train: &Train) -> bool {
    let lead_turn = leading_point(train)
        .and_then(|p| graph.edges.get(&(p.node1, p.node2)))
        .is_some_and(|e| e.turn.is_some());
    let trail_turn = trailing_point(train)
        .and_then(|p| graph.edges.get(&(p.node1, p.node2)))
        .is_some_and(|e| e.turn.is_some());
    lead_turn || trail_turn
}

/// `Navigation.findNearestApproachable`: Dijkstra search ahead of the train
/// along `graph` edges respecting `canTravelTo` and station primary direction.
fn find_nearest_approachable(
    graph: &graph::TrackGraph,
    train: &Train,
    occupied_stations: &HashMap<Uuid, Uuid>,
    forward: bool,
) -> Option<ApproachedStation> {
    let accel = TRAIN_ACCEL;
    let min_dist = 0.75 * train.speed * train.speed / (2.0 * accel);
    let max_dist = (1.5 * train.speed * train.speed / (2.0 * accel)).max(32.0);

    let (start_n1, start_n2, start_pos) = if forward {
        let pt = leading_point(train)?;
        (pt.node1, pt.node2, pt.position)
    } else {
        let pt = trailing_point(train)?;
        let n1 = graph.nodes.get(&pt.node1)?;
        let n2 = graph.nodes.get(&pt.node2)?;
        let len = graph.edges.get(&(pt.node1, pt.node2))?.length(n1, n2);
        (pt.node2, pt.node1, (len - pt.position).max(0.0))
    };

    let start_edge = graph.edges.get(&(start_n1, start_n2))?;
    let start_n1_ref = graph.nodes.get(&start_n1)?;
    let start_n2_ref = graph.nodes.get(&start_n2)?;
    let start_len = start_edge.length(start_n1_ref, start_n2_ref);

    // Check stations on the current edge ahead of `start_pos` first.
    let mut best: Option<ApproachedStation> = None;
    check_edge_stations(
        graph,
        train.id,
        occupied_stations,
        (start_n1, start_n2),
        -start_pos,
        min_dist,
        max_dist,
        !forward,
        &[(start_n1, start_n2)],
        &mut best,
    );

    // Best-first search over subsequent edges up to `max_dist`.
    let mut best_edge_dist: HashMap<(i32, i32), f64> = HashMap::new();
    let mut queue: VecDeque<((i32, i32), f64, Vec<(i32, i32)>)> = VecDeque::new();
    let rem_start = (start_len - start_pos).max(0.0);
    best_edge_dist.insert((start_n1, start_n2), 0.0);
    queue.push_back(((start_n1, start_n2), rem_start, vec![(start_n1, start_n2)]));

    let mut iterations = 0usize;
    while let Some(((u, v), dist_to_v, path)) = queue.pop_front() {
        iterations += 1;
        if iterations > 256 || dist_to_v > max_dist {
            continue;
        }
        if let Some(ref found) = best
            && dist_to_v >= found.distance
        {
            continue;
        }
        for w in graph.valid_next_nodes(u, v) {
            let Some(next_edge) = graph.edges.get(&(v, w)) else {
                continue;
            };
            let (Some(nv), Some(nw)) = (graph.nodes.get(&v), graph.nodes.get(&w)) else {
                continue;
            };
            let next_len = next_edge.length(nv, nw);
            if best_edge_dist
                .get(&(v, w))
                .is_some_and(|&prev| prev <= dist_to_v + 1e-4)
            {
                continue;
            }
            best_edge_dist.insert((v, w), dist_to_v);
            let mut next_path = path.clone();
            next_path.push((v, w));
            check_edge_stations(
                graph,
                train.id,
                occupied_stations,
                (v, w),
                dist_to_v,
                min_dist,
                max_dist,
                !forward,
                &next_path,
                &mut best,
            );
            if dist_to_v + next_len <= max_dist {
                queue.push_back(((v, w), dist_to_v + next_len, next_path));
            }
        }
    }
    best
}

#[expect(clippy::too_many_arguments)]
fn check_edge_stations(
    graph: &graph::TrackGraph,
    train_id: Uuid,
    occupied_stations: &HashMap<Uuid, Uuid>,
    edge_key: (i32, i32),
    base_dist: f64,
    min_dist: f64,
    max_dist: f64,
    behind: bool,
    path: &[(i32, i32)],
    best: &mut Option<ApproachedStation>,
) {
    let Some(edge) = graph.edges.get(&edge_key) else {
        return;
    };
    let (Some(n1), Some(n2)) = (graph.nodes.get(&edge_key.0), graph.nodes.get(&edge_key.1)) else {
        return;
    };
    for &pid in &edge.edge_points {
        let Some(pt) = graph.points.get(&pid) else {
            continue;
        };
        let graph::EdgePointData::Station {
            name, assembling, ..
        } = &pt.data
        else {
            continue;
        };
        if *assembling {
            continue;
        }
        // `GlobalStation.canApproachFrom`: only approachable from primary node `edge[0]`.
        if pt.edge[0] != n1.loc || pt.edge[1] != n2.loc {
            continue;
        }
        if occupied_stations
            .get(&pid)
            .is_some_and(|&other| other != train_id)
        {
            continue;
        }
        let dist = base_dist + pt.position;
        if dist < min_dist.max(0.25) || dist > max_dist {
            continue;
        }
        if best.as_ref().is_none_or(|cur| dist < cur.distance) {
            *best = Some(ApproachedStation {
                station_id: pid,
                name: name.clone(),
                distance: dist,
                behind,
                path: path.to_vec(),
            });
        }
    }
}

/// `Train.approachTargetSpeed(float accelerationMod)`.
fn approach_target_speed(train: &mut Train, accel_mod: f64) {
    let target = train.target_speed;
    if (target - train.speed).abs() < 1e-6 {
        return;
    }
    let step = TRAIN_ACCEL * accel_mod;
    if train.speed < target {
        train.speed = (train.speed + step).min(target);
    } else {
        train.speed = (train.speed - step).max(target);
    }
}

/// `Navigation.tick` speed profile for approaching a station cleanly.
fn tick_train_navigation(graph: &graph::TrackGraph, train: &mut Train) {
    if !train.navigation.is_active() {
        return;
    }
    let dist = train.navigation.distance_to_destination;
    let dir = if train.navigation.destination_behind {
        -1.0
    } else {
        1.0
    };
    let max_speed = if train_on_turn(graph, train) {
        MAX_TURN_SPEED
    } else {
        MAX_TRAIN_SPEED
    };
    if dist < 10.0 {
        let cap = max_speed * (dist / 10.0).max(0.0);
        let directed_speed = train.speed * dir;
        if directed_speed > cap {
            train.speed += (cap - train.speed.abs()) * 0.5 * dir;
            return;
        }
    }
    let braking = train.speed * train.speed / (2.0 * TRAIN_ACCEL);
    let throttled = max_speed * train.throttle.clamp(1.0 / 18.0, 1.0);
    train.target_speed = if dist > braking { throttled * dir } else { 0.0 };
    approach_target_speed(train, 1.0);
}

/// Advances every bogey of every carriage in front-to-back (or back-to-front)
/// order, keeping trailing wheel points on the exact branch taken by the point
/// ahead of them and maintaining bogey wheelbase spacing. Returns the actual
/// signed distance travelled by the lead wheel point.
fn travel_train(graph: &graph::TrackGraph, train: &mut Train, distance: f64) -> f64 {
    if distance.abs() < 1e-6 || train.carriages.is_empty() {
        return 0.0;
    }
    let forward = distance > 0.0;
    let lead_selector = if train.navigation.is_active() {
        TrackSelector::Path(&train.navigation.path)
    } else {
        TrackSelector::Steer(train.manual_steer)
    };

    // Probe the travelable distance so a dead end stops the whole train cleanly
    // without collapsing wheel spacing.
    let step = clamp_train_travel_with(graph, &train.carriages, distance, &lead_selector);
    if step.abs() < 1e-6 {
        return 0.0;
    }

    let mut prev_edge: Option<(i32, i32)> = None;
    let carriage_count = train.carriages.len();
    for ci in 0..carriage_count {
        let idx = if forward { ci } else { carriage_count - 1 - ci };
        let carriage = &mut train.carriages[idx];
        let two_bogeys = carriage.bogeys[1].is_some();
        let bogey_order: [usize; 2] = if forward { [0, 1] } else { [1, 0] };

        // Gentle wheelbase & bogey-spacing stress matching `Carriage.travel`.
        let bogey_stress = if two_bogeys
            && let (Some(b1), Some(b2)) = (&carriage.bogeys[0], &carriage.bogeys[1])
        {
            let p1 = (b1.leading.world_pos + b1.trailing.world_pos) * 0.5;
            let p2 = (b2.leading.world_pos + b2.trailing.world_pos) * 0.5;
            let actual =
                ((p1.x - p2.x).powi(2) + (p1.y - p2.y).powi(2) + (p1.z - p2.z).powi(2)).sqrt();
            (f64::from(carriage.bogey_spacing) - actual).clamp(-0.25, 0.25)
        } else {
            0.0
        };

        for bi in bogey_order {
            let Some(ref mut bogey) = carriage.bogeys[bi] else {
                continue;
            };
            let upside_down = bogey.upside_down;
            let bogey_adj = if two_bogeys {
                bogey_stress * if bi == 0 { 0.5 } else { -0.5 }
            } else {
                0.0
            };
            let wheel_dist = ((bogey.leading.world_pos.x - bogey.trailing.world_pos.x).powi(2)
                + (bogey.leading.world_pos.y - bogey.trailing.world_pos.y).powi(2)
                + (bogey.leading.world_pos.z - bogey.trailing.world_pos.z).powi(2))
            .sqrt();
            let wheel_stress = if wheel_dist > 0.1 {
                (WHEEL_POINT_SPACING - wheel_dist).clamp(-0.25, 0.25)
            } else {
                0.0
            };

            if forward {
                let sel_lead = match prev_edge {
                    Some((tn1, tn2)) => TrackSelector::Follow {
                        target_n1: tn1,
                        target_n2: tn2,
                    },
                    None => match lead_selector {
                        TrackSelector::Path(p) => TrackSelector::Path(p),
                        TrackSelector::Steer(s) => TrackSelector::Steer(s),
                        TrackSelector::Follow {
                            target_n1,
                            target_n2,
                        } => TrackSelector::Follow {
                            target_n1,
                            target_n2,
                        },
                    },
                };
                bogey.leading.travel_with(
                    graph,
                    step + bogey_adj + wheel_stress * 0.5,
                    upside_down,
                    &sel_lead,
                );
                let follow_lead = TrackSelector::Follow {
                    target_n1: bogey.leading.node1,
                    target_n2: bogey.leading.node2,
                };
                bogey.trailing.travel_with(
                    graph,
                    step + bogey_adj - wheel_stress * 0.5,
                    upside_down,
                    &follow_lead,
                );
                prev_edge = Some((bogey.trailing.node1, bogey.trailing.node2));
            } else {
                let sel_trail = match prev_edge {
                    Some((tn1, tn2)) => TrackSelector::Follow {
                        target_n1: tn1,
                        target_n2: tn2,
                    },
                    None => match lead_selector {
                        TrackSelector::Path(p) => TrackSelector::Path(p),
                        TrackSelector::Steer(s) => TrackSelector::Steer(s),
                        TrackSelector::Follow {
                            target_n1,
                            target_n2,
                        } => TrackSelector::Follow {
                            target_n1,
                            target_n2,
                        },
                    },
                };
                bogey.trailing.travel_with(
                    graph,
                    step + bogey_adj - wheel_stress * 0.5,
                    upside_down,
                    &sel_trail,
                );
                let follow_trail = TrackSelector::Follow {
                    target_n1: bogey.trailing.node1,
                    target_n2: bogey.trailing.node2,
                };
                bogey.leading.travel_with(
                    graph,
                    step + bogey_adj + wheel_stress * 0.5,
                    upside_down,
                    &follow_trail,
                );
                prev_edge = Some((bogey.leading.node1, bogey.leading.node2));
            }
        }
    }
    step
}

/// Per-server-tick train movement, manual control, station approach, and sync.
#[expect(clippy::too_many_lines)]
pub fn tick_all(server: &Server) {
    let worlds = server.worlds.load();
    let Some(overworld) = worlds.first() else {
        return;
    };

    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if st.trains.is_empty() && st.controls.is_empty() {
        return;
    }

    // Reap stale carriage entity references (e.g. after chunk unload) so
    // `Carriage.manageEntities` below respawns them cleanly instead of losing
    // the train permanently.
    let mut dead_eids: Vec<i32> = Vec::new();
    let mut entities_snapshot: HashMap<i32, Arc<CarriageContraptionEntity>> = HashMap::new();
    for (&eid, weak) in &st.entities {
        if let Some(cce) = weak.upgrade()
            && !cce.entity.is_removed()
            && overworld.entity_tracker.has_entity_with_id(eid)
        {
            entities_snapshot.insert(eid, cce);
        } else {
            dead_eids.push(eid);
        }
    }
    for eid in dead_eids {
        st.entities.remove(&eid);
        st.controls.remove(&eid);
    }
    for train in st.trains.values_mut() {
        for carriage in &mut train.carriages {
            if let Some(eid) = carriage.entity_id
                && !entities_snapshot.contains_key(&eid)
            {
                carriage.entity_id = None;
            }
        }
    }

    // Expire stale control sessions and snapshot active manual inputs.
    struct ManualInput {
        player_id: Uuid,
        entity_id: i32,
        accel_dir: i32,
        steer_dir: i32,
        inverted: bool,
        space: bool,
        send_hud: bool,
    }
    let mut expired: Vec<(i32, Uuid)> = Vec::new();
    let mut manual_inputs: HashMap<Uuid, ManualInput> = HashMap::new();

    for (&eid, ctrl) in &mut st.controls {
        ctrl.timeout -= 1;
        if ctrl.timeout <= 0 {
            expired.push((eid, ctrl.player_id));
            continue;
        }
        let Some(cce) = entities_snapshot.get(&eid) else {
            expired.push((eid, ctrl.player_id));
            continue;
        };
        let inverted = cce.is_controls_inverted(ctrl.controls_pos);
        let mut accel_dir = i32::from(ctrl.keys.contains(&0)) - i32::from(ctrl.keys.contains(&1));
        let mut steer_dir = i32::from(ctrl.keys.contains(&2)) - i32::from(ctrl.keys.contains(&3));
        if inverted {
            accel_dir = -accel_dir;
            steer_dir = -steer_dir;
        }
        ctrl.hud_cooldown -= 1;
        let send_hud = ctrl.hud_cooldown <= 0;
        if send_hud {
            ctrl.hud_cooldown = HUD_SYNC_INTERVAL;
        }
        manual_inputs.insert(
            cce.train_id,
            ManualInput {
                player_id: ctrl.player_id,
                entity_id: eid,
                accel_dir,
                steer_dir,
                inverted,
                space: ctrl.keys.contains(&4),
                send_hud,
            },
        );
    }
    for (eid, uid) in expired {
        st.controls.remove(&eid);
        if let Some(cce) = entities_snapshot.get(&eid) {
            cce.set_controlled_by(overworld, None);
        }
        if let Some(p) = overworld.get_player_by_uuid(uid) {
            send_custom_to_player(&p, CONTROLS_ABORT, &[]);
        }
    }

    let occupied_stations: HashMap<Uuid, Uuid> = st
        .trains
        .values()
        .filter_map(|t| Some((t.station_id?, t.id)))
        .collect();

    let mgr = graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut notices: Vec<DriverNotice> = Vec::new();
    let mut pos_updates: Vec<(Arc<CarriageContraptionEntity>, Vector3<f64>)> = Vec::new();
    let mut sync_updates: Vec<(Arc<CarriageContraptionEntity>, Vec<u8>)> = Vec::new();
    let mut to_spawn: Vec<(Uuid, usize, Arc<CarriageContraptionEntity>)> = Vec::new();
    let mut station_msg_updates: Vec<(i32, bool)> = Vec::new();
    let cce_type = EntityType::from_name(CARRIAGE_CONTRAPTION_ENTITY);

    // Take station_message state per controlled entity so we can update it cleanly.
    let mut station_msgs: HashMap<i32, bool> = st
        .controls
        .iter()
        .map(|(&eid, c)| (eid, c.station_message))
        .collect();

    for train in st.trains.values_mut() {
        // Lazily spawn carriage entities whenever their chunk is loaded.
        if let Some(etype) = cce_type {
            let carriage_count = train.carriages.len();
            let dist_dest = train.navigation.distance_to_destination as f32;
            for (idx, carriage) in train.carriages.iter_mut().enumerate() {
                if carriage.entity_id.is_some() || carriage.blocks.is_empty() {
                    continue;
                }
                let wp = carriage.world_pos();
                let bp = BlockPos::new(
                    wp.x.floor() as i32,
                    wp.y.floor() as i32,
                    wp.z.floor() as i32,
                );
                if overworld.get_block_state_id_if_loaded(&bp).is_none() {
                    continue;
                }
                let leading = (train.speed >= 0.0 && idx == 0)
                    || (train.speed < 0.0 && idx + 1 == carriage_count);
                let spawn_nbt = build_carriage_spawn_nbt(train.id, idx as i32, carriage);
                let sync_bytes = carriage.encode_sync_data(leading, dist_dest);
                let base_entity = Entity::new(overworld.clone(), wp, etype);
                let eid = base_entity.entity_id;
                let controls_facings = extract_controls_facings(&carriage.blocks);
                let cce = Arc::new(CarriageContraptionEntity {
                    entity: base_entity,
                    train_id: train.id,
                    carriage_index: idx as i32,
                    graph_id: train.graph_id,
                    orientation: carriage.orientation,
                    controls_locals: carriage.controls_locals.clone(),
                    controls_facings,
                    spawn_nbt,
                    controlled_by: Mutex::new(None),
                    stalled: AtomicBool::new(carriage.stalled),
                    sync_data: Mutex::new(sync_bytes),
                });
                carriage.entity_id = Some(eid);
                to_spawn.push((train.id, idx, cce));
            }
        }

        let graph_opt = mgr.graphs.get(&train.graph_id);
        let mut handled_by_navigation = false;

        if let Some(input) = manual_inputs.get(&train.id) {
            if input.send_hud {
                notices.push(DriverNotice::Hud {
                    player_id: input.player_id,
                    train_id: train.id,
                    throttle: train.throttle,
                    speed: train.speed,
                    fuel: train.fuel,
                });
            }
            let current_station = train.station_id;
            if let Some(sid) = current_station {
                let sname = graph_opt
                    .map(|g| station_name_in_graph(g, sid))
                    .unwrap_or_else(|| "Track Station".to_owned());
                if input.space {
                    notices.push(DriverNotice::Prompt {
                        player_id: input.player_id,
                        text: TextComponent::translate(
                            "create.train.arrived_at",
                            [
                                TextComponent::text(sname)
                                    .color_rgb(RGBColor::new(0x52, 0x99, 0x55)),
                            ],
                        ),
                        shadow: false,
                    });
                    handled_by_navigation = true;
                } else if input.accel_dir != 0 {
                    train.station_id = None;
                    station_msgs.insert(input.entity_id, false);
                    station_msg_updates.push((input.entity_id, false));
                    notices.push(DriverNotice::Prompt {
                        player_id: input.player_id,
                        text: TextComponent::translate(
                            "create.train.departing_from",
                            [
                                TextComponent::text(sname)
                                    .color_rgb(RGBColor::new(0xFF, 0xC0, 0x44)),
                            ],
                        ),
                        shadow: false,
                    });
                }
            }

            if !handled_by_navigation && train.station_id.is_none() {
                if train.navigation.is_active() {
                    if !input.space {
                        train.navigation.cancel();
                    } else {
                        notices.push(DriverNotice::Prompt {
                            player_id: input.player_id,
                            text: build_approach_progress_prompt(
                                train.navigation.distance_to_destination,
                                train.navigation.distance_started_at,
                            ),
                            shadow: true,
                        });
                        if let Some(g) = graph_opt {
                            tick_train_navigation(g, train);
                        }
                        handled_by_navigation = true;
                    }
                } else if let Some(g) = graph_opt {
                    let dir_probe = if input.accel_dir != 0 {
                        f64::from(input.accel_dir)
                    } else {
                        train.speed
                    };
                    let search_forward = !train.double_ended
                        || if dir_probe != 0.0 {
                            dir_probe > 0.0
                        } else {
                            !input.inverted
                        };
                    if let Some(found) =
                        find_nearest_approachable(g, train, &occupied_stations, search_forward)
                    {
                        if input.space {
                            train.navigation = TrainNavigation {
                                destination: Some(found.station_id),
                                destination_name: found.name,
                                destination_behind: found.behind,
                                distance_to_destination: found.distance,
                                distance_started_at: found.distance,
                                path: found.path,
                            };
                            notices.push(DriverNotice::Prompt {
                                player_id: input.player_id,
                                text: build_approach_progress_prompt(
                                    train.navigation.distance_to_destination,
                                    train.navigation.distance_started_at,
                                ),
                                shadow: true,
                            });
                            tick_train_navigation(g, train);
                            handled_by_navigation = true;
                        } else {
                            notices.push(DriverNotice::Prompt {
                                player_id: input.player_id,
                                text: TextComponent::translate(
                                    "create.contraption.controls.approach_station",
                                    [
                                        TextComponent::keybind("key.jump"),
                                        TextComponent::text(found.name),
                                    ],
                                ),
                                shadow: false,
                            });
                            station_msgs.insert(input.entity_id, true);
                            station_msg_updates.push((input.entity_id, true));
                        }
                    } else if station_msgs.get(&input.entity_id).copied().unwrap_or(false) {
                        station_msgs.insert(input.entity_id, false);
                        station_msg_updates.push((input.entity_id, false));
                        notices.push(DriverNotice::ClearPrompt {
                            player_id: input.player_id,
                        });
                    }
                }
            }

            if !handled_by_navigation {
                train.manual_steer = if input.steer_dir < 0 {
                    SteerDirection::Right
                } else if input.steer_dir > 0 {
                    SteerDirection::Left
                } else {
                    SteerDirection::None
                };
                let mut max_speed = MAX_TRAIN_SPEED * MANUAL_SPEED_MODIFIER;
                let throttled = max_speed * train.throttle.clamp(1.0 / 18.0, 1.0);
                if let Some(g) = graph_opt
                    && train_on_turn(g, train)
                {
                    max_speed = MAX_TURN_SPEED;
                }
                let moving_backwards_for_driver = input.inverted ^ (input.accel_dir < 0);
                if moving_backwards_for_driver {
                    max_speed /= 4.0;
                }
                train.target_speed = max_speed.min(throttled) * f64::from(input.accel_dir);
                let reversing = (f64::from(input.accel_dir).signum() - train.speed.signum()).abs()
                    > 1.5
                    && input.accel_dir != 0
                    && train.speed.abs() > 1e-5;
                approach_target_speed(train, if reversing { 2.0 } else { 1.0 });
            }
        } else {
            if train.navigation.is_active() {
                train.navigation.cancel();
            }
            train.manual_steer = SteerDirection::None;
            train.target_speed = 0.0;
            approach_target_speed(train, 1.0);
        }

        // Stop at a red signal directly ahead on the leading edge during navigation.
        if train.navigation.is_active()
            && train.speed.abs() > 1e-5
            && let Some(g) = graph_opt
            && let Some(lead) = leading_point(train)
            && let Some(edge) = g.edges.get(&(lead.node1, lead.node2))
        {
            let red_ahead = edge.edge_points.iter().any(|pid| {
                g.points.get(pid).is_some_and(|pt| {
                    pt.position > lead.position
                        && matches!(
                            pt.data,
                            graph::EdgePointData::Signal { states, .. }
                                if states[0] == graph::SignalState::Red
                        )
                })
            });
            if red_ahead {
                train.target_speed = 0.0;
                approach_target_speed(train, 2.0);
            }
        }

        // Advance along the track graph.
        if train.speed.abs() > 1e-5
            && let Some(g) = graph_opt
        {
            let mut desired = train.speed;
            if train.navigation.is_active() {
                let rem = train.navigation.distance_to_destination.max(0.0);
                if desired.abs() >= rem {
                    desired = rem * desired.signum();
                }
            }
            let moved = travel_train(g, train, desired);
            if moved.abs() > 1e-6 {
                train.sync_dirty = true;
                for carriage in &train.carriages {
                    if let Some(eid) = carriage.entity_id
                        && let Some(cce) = entities_snapshot.get(&eid)
                    {
                        pos_updates.push((Arc::clone(cce), carriage.world_pos()));
                    }
                }
            }
            if train.navigation.is_active() {
                train.navigation.distance_to_destination =
                    (train.navigation.distance_to_destination - moved.abs()).max(0.0);
                if train.navigation.distance_to_destination <= 0.1 || moved.abs() < 1e-6 {
                    let arrived_id = train.navigation.destination;
                    let arrived_name = train.navigation.destination_name.clone();
                    train.navigation.cancel();
                    train.speed = 0.0;
                    train.target_speed = 0.0;
                    train.station_id = arrived_id;
                    train.sync_dirty = true;
                    if let Some(input) = manual_inputs.get(&train.id) {
                        notices.push(DriverNotice::Prompt {
                            player_id: input.player_id,
                            text: TextComponent::translate(
                                "create.train.arrived_at",
                                [TextComponent::text(arrived_name)
                                    .color_rgb(RGBColor::new(0x52, 0x99, 0x55))],
                            ),
                            shadow: false,
                        });
                    }
                }
            } else if (moved - desired).abs() > 1e-4 {
                train.speed = 0.0;
            }
        }

        // Sync `CARRIAGE_DATA` every 3 ticks (`EntityType.updateInterval() == 3`)
        // only when wheel positions changed.
        train.sync_ticks += 1;
        if train.sync_ticks >= 3 {
            train.sync_ticks = 0;
            if train.sync_dirty {
                train.sync_dirty = false;
                let dist_dest = train.navigation.distance_to_destination as f32;
                for (idx, carriage) in train.carriages.iter().enumerate() {
                    if let Some(eid) = carriage.entity_id
                        && let Some(cce) = entities_snapshot.get(&eid)
                    {
                        let leading = (train.speed >= 0.0 && idx == 0)
                            || (train.speed < 0.0 && idx + 1 == train.carriages.len());
                        sync_updates.push((
                            Arc::clone(cce),
                            carriage.encode_sync_data(leading, dist_dest),
                        ));
                    }
                }
            }
        }
    }
    for (eid, flag) in station_msg_updates {
        if let Some(ctrl) = st.controls.get_mut(&eid) {
            ctrl.station_message = flag;
        }
    }
    for (_, _, cce) in &to_spawn {
        st.entities
            .insert(cce.entity.entity_id, Arc::downgrade(cce));
    }
    drop(mgr);
    drop(st);

    for (_, _, cce) in to_spawn {
        overworld.spawn_entity(Arc::clone(&cce) as Arc<dyn EntityBase>);
        cce.broadcast_metadata(overworld);
    }
    for (cce, pos) in pos_updates {
        let old_pos = cce.entity.pos.load();
        cce.entity.set_pos(pos);
        let old_sec = Vector3::new(
            get_section_cord(old_pos.x.floor() as i32),
            get_section_cord(old_pos.y.floor() as i32),
            get_section_cord(old_pos.z.floor() as i32),
        );
        let new_sec = Vector3::new(
            get_section_cord(pos.x.floor() as i32),
            get_section_cord(pos.y.floor() as i32),
            get_section_cord(pos.z.floor() as i32),
        );
        if old_sec != new_sec {
            overworld
                .entity_tracker
                .update_entity_position(cce.as_ref(), overworld);
        }
    }
    for (cce, sync_bytes) in sync_updates {
        cce.update_sync_data(sync_bytes);
        cce.send_carriage_data(overworld);
    }
    for notice in notices {
        match notice {
            DriverNotice::Prompt {
                player_id,
                text,
                shadow,
            } => {
                if let Some(player) = overworld.get_player_by_uuid(player_id) {
                    send_train_prompt(&player, &text, shadow);
                }
            }
            DriverNotice::ClearPrompt { player_id } => {
                if let Some(player) = overworld.get_player_by_uuid(player_id) {
                    player.send_system_message_raw(&TextComponent::text(""), true);
                }
            }
            DriverNotice::Hud {
                player_id,
                train_id,
                throttle,
                speed,
                fuel,
            } => {
                if let Some(player) = overworld.get_player_by_uuid(player_id) {
                    let mut buf = Vec::with_capacity(38);
                    write_uuid_wire(&mut buf, train_id);
                    let _ = buf.write_bool(true);
                    let _ = buf.write_f64_be(throttle);
                    let _ = buf.write_f64_be(speed);
                    let _ = buf.write_var_int(&VarInt(fuel));
                    send_custom_to_player(&player, S_TRAIN_HUD, &buf);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// C2S Train Packet Handlers
// ---------------------------------------------------------------------------

/// C2S `create:controls_input` (`ControlsInputPacket`).
pub fn handle_controls_input(player: &Player, mut data: &[u8]) {
    let Ok(count) = data.get_var_int().map(|v| v.0) else {
        return;
    };
    let Ok(len) = usize::try_from(count) else {
        return;
    };
    if len > 16 {
        return;
    }
    let mut keys = Vec::with_capacity(len);
    for _ in 0..len {
        let Ok(k) = data.get_var_int().map(|v| v.0) else {
            return;
        };
        keys.push(k);
    }
    let Ok(press) = data.get_bool() else {
        return;
    };
    let Ok(entity_id) = data.get_i32_be() else {
        return;
    };
    let Ok(controls_pos) = data.get_i64_be().map(BlockPos::from_i64) else {
        return;
    };
    let Ok(stop_controlling) = data.get_bool() else {
        return;
    };

    let world = player.world();
    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if stop_controlling || (press && keys.contains(&5)) {
        st.controls.remove(&entity_id);
        let cce = st.entities.get(&entity_id).and_then(Weak::upgrade);
        drop(st);
        if let Some(cce) = cce {
            cce.set_controlled_by(&world, None);
        }
        send_custom_to_player(player, CONTROLS_ABORT, &[]);
        return;
    }
    let entry = st
        .controls
        .entry(entity_id)
        .or_insert_with(|| ActiveControl {
            player_id: player.gameprofile.id,
            controls_pos,
            keys: HashSet::new(),
            timeout: CONTROLS_TIMEOUT,
            hud_cooldown: 0,
            station_message: false,
        });
    if entry.player_id != player.gameprofile.id {
        return;
    }
    entry.controls_pos = controls_pos;
    entry.timeout = CONTROLS_TIMEOUT;
    for k in keys {
        if press {
            entry.keys.insert(k);
        } else {
            entry.keys.remove(&k);
        }
    }
}

/// C2S `create:c_train_hud` (`TrainHUDUpdatePacket.Serverbound`).
pub fn handle_train_hud(player: &Player, mut data: &[u8]) {
    let Some(train_id) = read_uuid_wire(&mut data) else {
        return;
    };
    let throttle = if data.get_bool().unwrap_or(false) {
        data.get_f64_be().ok()
    } else {
        None
    };
    let Some(throttle) = throttle else {
        return;
    };
    let clamped = throttle.clamp(1.0 / 18.0, 1.0);
    let _ = player;
    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(t) = st.trains.get_mut(&train_id) {
        t.throttle = clamped;
    }
}

/// C2S `create:c_train_honk` (`HonkPacket.Serverbound`) -> broadcasts `create:s_train_honk`.
pub fn handle_train_honk(player: &Player, mut data: &[u8]) {
    let Some(train_id) = read_uuid_wire(&mut data) else {
        return;
    };
    let Ok(is_honk) = data.get_bool() else {
        return;
    };
    let mut buf = Vec::with_capacity(17);
    write_uuid_wire(&mut buf, train_id);
    let _ = buf.write_bool(is_honk);
    broadcast_custom(&player.world(), S_TRAIN_HONK, &buf);
}

/// C2S `create:train_collision` (`TrainCollisionPacket`).
pub fn handle_train_collision(_player: &Player, mut data: &[u8]) {
    let _ = data.get_i32_be();
    let _ = data.get_i32_be();
}

/// C2S `create:relocate_train` (`TrainRelocationPacket`).
pub fn handle_relocate_train(player: &Player, mut data: &[u8]) {
    let Some(train_id) = read_uuid_wire(&mut data) else {
        return;
    };
    let Ok(target_pos) = data.get_i64_be().map(BlockPos::from_i64) else {
        return;
    };
    let world = player.world();
    let edge = graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .find_edge_at(&world, target_pos);
    let Some((gid, e0, e1)) = edge else {
        return;
    };
    let (n1, n2, lead, trail) = {
        let mgr = graph::railways()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(g) = mgr.graphs.get(&gid) else {
            return;
        };
        let (Some(&a), Some(&b)) = (g.nodes_by_loc.get(&e0), g.nodes_by_loc.get(&e1)) else {
            return;
        };
        let wp = target_pos.up().to_centered_f64();
        let mut lead = TravellingPoint::new(a, b, 0.5, wp);
        let mut trail = TravellingPoint::new(a, b, 0.5, wp);
        let half = WHEEL_POINT_SPACING * 0.5;
        lead.travel(g, half);
        trail.travel(g, -half);
        (a, b, lead, trail)
    };
    let _ = (n1, n2);
    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(t) = st.trains.get_mut(&train_id) {
        t.graph_id = gid;
        t.derailed = false;
        t.navigation.cancel();
        t.speed = 0.0;
        t.target_speed = 0.0;
        t.sync_dirty = true;
        for c in &mut t.carriages {
            if let Some(ref mut b) = c.bogeys[0] {
                b.leading = lead.clone();
                b.trailing = trail.clone();
            }
        }
    }
}

/// C2S `create:configure_schedule` (`ScheduleEditPacket`).
pub fn handle_configure_schedule(player: &Player, mut data: &[u8]) {
    let slot = player.inventory.get_selected_slot() as usize;
    let held = player.inventory.get_stack(slot);
    if held.item.registry_key != "create:schedule" {
        return;
    }
    let Some(comp_id) = mods::data_component_type_id(super::TRAIN_SCHEDULE) else {
        return;
    };
    let sched = match data.get_nbt_with_version(&JavaMinecraftVersion::V_1_21) {
        Ok(Some(NbtTag::Compound(c))) => c,
        _ => {
            let mut fallback = NbtCompound::new();
            fallback.put_bool("Cyclic", !data.is_empty());
            fallback
        }
    };
    let mut updated = held;
    updated.set_modded_component(comp_id, NbtTag::Compound(sched));
    player.inventory.set_stack(slot, updated.clone());
    player.sync_hand_slot(slot, updated);
}

/// Create's `ScheduleItem` (`create:schedule`): configures train schedules and
/// assigns them to trains.
pub struct ScheduleItem;

impl ItemMetadata for ScheduleItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &["create:schedule"])
    }
}

impl ItemBehaviour for ScheduleItem {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Train Persistence (inside `data/create_tracks.dat`)
// ---------------------------------------------------------------------------

fn extract_controls_facings(
    blocks: &[(BlockPos, BlockStateId, Option<NbtCompound>)],
) -> HashMap<BlockPos, BlockDirection> {
    let mut map = HashMap::new();
    for &(local, state, _) in blocks {
        if Block::from_state_id(state).name == station::CONTROLS
            && let Some(facing) = mods::state_prop(state, "facing").and_then(parse_direction_enum)
        {
            map.insert(local, facing);
        }
    }
    map
}

/// Clamps `distance` to the shortest travelable step across every wheel point so
/// bogeys never collapse together at a dead-end track.
fn clamp_train_travel_with(
    graph: &graph::TrackGraph,
    carriages: &[Carriage],
    distance: f64,
    selector: &TrackSelector<'_>,
) -> f64 {
    let mut allowed = distance.abs();
    let sign = distance.signum();
    for carriage in carriages {
        for bogey in carriage.bogeys.iter().flatten() {
            for pt in [&bogey.leading, &bogey.trailing] {
                let mut probe = pt.clone();
                let moved = probe.travel_with(graph, distance, bogey.upside_down, selector);
                allowed = allowed.min(moved.abs());
            }
        }
    }
    allowed * sign
}

fn parse_direction_enum(name: &str) -> Option<BlockDirection> {
    match name.to_ascii_uppercase().as_str() {
        "DOWN" => Some(BlockDirection::Down),
        "UP" => Some(BlockDirection::Up),
        "NORTH" => Some(BlockDirection::North),
        "SOUTH" => Some(BlockDirection::South),
        "WEST" => Some(BlockDirection::West),
        "EAST" => Some(BlockDirection::East),
        _ => None,
    }
}

fn parse_train_name_nbt(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(trimmed)
        && map.len() == 1
        && let Some(serde_json::Value::String(text)) = map.get("text")
    {
        return text.clone();
    }
    raw.to_owned()
}

fn format_train_name_nbt(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.starts_with('{') && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
        return name.to_owned();
    }
    serde_json::json!({ "text": name }).to_string()
}

fn write_travelling_point_nbt(
    tp: &TravellingPoint,
    upside_down: bool,
    graph: Option<&graph::TrackGraph>,
    palette: &mut DimensionPalette,
) -> NbtCompound {
    let mut tag = NbtCompound::new();
    if let Some(g) = graph
        && let (Some(n1), Some(n2)) = (g.nodes.get(&tp.node1), g.nodes.get(&tp.node2))
    {
        palette.register(&n1.loc.dim);
        palette.register(&n2.loc.dim);
        tag.put(
            "Nodes",
            NbtTag::List(vec![
                NbtTag::Compound(n1.loc.write_nbt(palette)),
                NbtTag::Compound(n2.loc.write_nbt(palette)),
            ]),
        );
        tag.put_double("Position", tp.position);
        tag.put_bool("UpsideDown", upside_down);
    }
    tag
}

fn read_travelling_point_nbt(
    tag: &NbtCompound,
    graph: Option<&graph::TrackGraph>,
    palette: &DimensionPalette,
    default_upside_down: bool,
) -> TravellingPoint {
    let position = tag.get_double("Position").unwrap_or(0.0);
    let upside_down = tag.get_bool("UpsideDown").unwrap_or(default_upside_down);
    let y_off = if upside_down { -1.0 } else { 1.0 };
    if let Some(nodes_list) = tag.get_list("Nodes")
        && nodes_list.len() >= 2
        && let (Some(c0), Some(c1)) = (
            nodes_list[0].extract_compound(),
            nodes_list[1].extract_compound(),
        )
        && let (Some(loc0), Some(loc1)) = (
            graph::TrackNodeLocation::read_nbt(c0, palette),
            graph::TrackNodeLocation::read_nbt(c1, palette),
        )
    {
        if let Some(g) = graph
            && let (Some(&n1_id), Some(&n2_id)) =
                (g.nodes_by_loc.get(&loc0), g.nodes_by_loc.get(&loc1))
        {
            let world_pos = if let (Some(n1), Some(n2), Some(edge)) = (
                g.nodes.get(&n1_id),
                g.nodes.get(&n2_id),
                g.edges.get(&(n1_id, n2_id)),
            ) {
                let len = edge.length(n1, n2).max(1e-6);
                let mut p = edge.position_at(n1, n2, (position / len).clamp(0.0, 1.0));
                p.y += y_off;
                p
            } else {
                let mut p = loc0.to_world_pos();
                p.y += y_off;
                p
            };
            return TravellingPoint::new(n1_id, n2_id, position, world_pos);
        }
        let mut p = loc0.to_world_pos();
        p.y += y_off;
        return TravellingPoint::new(0, 0, position, p);
    }
    TravellingPoint::new(0, 0, position, Vector3::new(0.0, 0.0, 0.0))
}

fn write_bogey_nbt(
    b: &CarriageBogey,
    graph: Option<&graph::TrackGraph>,
    palette: &mut DimensionPalette,
) -> NbtCompound {
    let mut tag = NbtCompound::new();
    let type_name = BlockId::new(b.block_id)
        .map(|id| Block::from_id(id).name)
        .filter(|name| !name.is_empty())
        .unwrap_or(station::SMALL_BOGEY);
    let full_type = if type_name.contains(':') {
        type_name.to_owned()
    } else {
        format!("minecraft:{type_name}")
    };
    tag.put_string("Type", full_type);
    tag.put(
        "Points",
        NbtTag::List(vec![
            NbtTag::Compound(write_travelling_point_nbt(
                &b.leading,
                b.upside_down,
                graph,
                palette,
            )),
            NbtTag::Compound(write_travelling_point_nbt(
                &b.trailing,
                b.upside_down,
                graph,
                palette,
            )),
        ]),
    );
    tag.put_bool("UpsideDown", b.upside_down);
    let mut bogey_data = b.bogey_data.clone();
    bogey_data.put_bool("UpsideDown", b.upside_down);
    tag.put_compound("BogeyData", bogey_data);
    tag
}

fn read_bogey_nbt(
    tag: &NbtCompound,
    graph: Option<&graph::TrackGraph>,
    palette: &DimensionPalette,
) -> Option<CarriageBogey> {
    let type_name = tag.get_string("Type").unwrap_or(station::SMALL_BOGEY);
    let block_id = Block::from_registry_key(type_name)
        .or_else(|| Block::from_registry_key(station::SMALL_BOGEY))
        .map_or(0, |b| b.id.as_u16());
    let upside_down = tag.get_bool("UpsideDown").unwrap_or(false);
    let bogey_data = tag.get_compound("BogeyData").cloned().unwrap_or_default();
    let points = tag.get_list("Points").unwrap_or(&[]);
    let leading = points
        .first()
        .and_then(NbtTag::extract_compound)
        .map_or_else(
            || TravellingPoint::new(0, 0, 0.0, Vector3::new(0.0, 0.0, 0.0)),
            |c| read_travelling_point_nbt(c, graph, palette, upside_down),
        );
    let trailing = points
        .get(1)
        .and_then(NbtTag::extract_compound)
        .map_or_else(
            || leading.clone(),
            |c| read_travelling_point_nbt(c, graph, palette, upside_down),
        );
    Some(CarriageBogey {
        block_id,
        upside_down,
        bogey_data,
        leading,
        trailing,
    })
}

fn read_contraption_blocks(
    contraption: &NbtCompound,
    blocks: &mut Vec<(BlockPos, BlockStateId, Option<NbtCompound>)>,
    controls_locals: &mut Vec<BlockPos>,
    seats: &mut Vec<BlockPos>,
) {
    if let Some(blocks_comp) = contraption.get_compound("Blocks") {
        // Java Create 6.0.10 paletted format: `{ Palette: [...], BlockList: [...] }`.
        let palette: Vec<BlockStateId> = blocks_comp
            .get_list("Palette")
            .unwrap_or(&[])
            .iter()
            .map(|entry| {
                entry
                    .extract_compound()
                    .and_then(nbt_to_block_state)
                    .unwrap_or(Block::AIR.default_state.id)
            })
            .collect();
        for btag in blocks_comp.get_list("BlockList").unwrap_or(&[]) {
            let Some(bc) = btag.extract_compound() else {
                continue;
            };
            let Some(lp) = bc
                .get_long("Pos")
                .map(BlockPos::from_i64)
                .or_else(|| inventory::read_block_pos(bc, "Pos"))
            else {
                continue;
            };
            let Some(state_idx) = bc.get_int("State").and_then(|i| usize::try_from(i).ok()) else {
                continue;
            };
            let Some(&st_id) = palette.get(state_idx) else {
                continue;
            };
            let be_data = bc.get_compound("Data").cloned();
            let b = Block::from_state_id(st_id);
            if b.name == station::CONTROLS {
                controls_locals.push(lp);
            } else if b.name.ends_with("_seat") {
                seats.push(lp);
            }
            blocks.push((lp, st_id, be_data));
        }
    } else if let Some(blocks_list) = contraption.get_list("Blocks") {
        // Legacy Create unpaletted list format: `[{ Pos, Block, Data? }]`.
        for btag in blocks_list {
            let Some(bc) = btag.extract_compound() else {
                continue;
            };
            let Some(lp) = inventory::read_block_pos(bc, "Pos")
                .or_else(|| bc.get_long("Pos").map(BlockPos::from_i64))
            else {
                continue;
            };
            let Some(st_id) = bc
                .get_compound("Block")
                .or_else(|| bc.get_compound("State"))
                .and_then(nbt_to_block_state)
            else {
                continue;
            };
            let be_data = bc.get_compound("Data").cloned();
            let b = Block::from_state_id(st_id);
            if b.name == station::CONTROLS {
                controls_locals.push(lp);
            } else if b.name.ends_with("_seat") {
                seats.push(lp);
            }
            blocks.push((lp, st_id, be_data));
        }
    }
    if let Some(seat_list) = contraption.get_list("Seats") {
        for stag in seat_list {
            if let Some(sc) = stag.extract_compound()
                && let Some(sp) = inventory::read_block_pos(sc, "Pos")
                && !seats.contains(&sp)
            {
                seats.push(sp);
            }
        }
    }
}

#[expect(clippy::too_many_lines)]
pub(super) fn write_trains_nbt(palette: &mut DimensionPalette) -> Vec<NbtTag> {
    let st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mgr = graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.trains
        .values()
        .map(|t| {
            let graph = mgr.graphs.get(&t.graph_id);
            let mut c = NbtCompound::new();
            c.put_uuid("Id", t.id);
            if let Some(owner) = t.owner {
                c.put_uuid("Owner", owner);
            }
            if !t.graph_id.is_nil() {
                c.put_uuid("Graph", t.graph_id);
            }
            let carriages: Vec<NbtTag> = t
                .carriages
                .iter()
                .enumerate()
                .map(|(idx, car)| {
                    let mut cc = NbtCompound::new();
                    if let Some(ref b1) = car.bogeys[0] {
                        cc.put_compound("FirstBogey", write_bogey_nbt(b1, graph, palette));
                    }
                    if let Some(ref b2) = car.bogeys[1] {
                        cc.put_compound("SecondBogey", write_bogey_nbt(b2, graph, palette));
                    }
                    cc.put_int("Spacing", car.bogey_spacing);
                    cc.put_bool("FrontConductor", car.front_conductor);
                    cc.put_bool("BackConductor", car.back_conductor);
                    cc.put_bool("Stalled", car.stalled);

                    let mut entity_nbt = build_carriage_spawn_nbt(t.id, idx as i32, car);
                    entity_nbt.put_string("id", CARRIAGE_CONTRAPTION_ENTITY.to_owned());
                    let wp = car.world_pos();
                    entity_nbt.put(
                        "Pos",
                        NbtTag::List(vec![
                            NbtTag::Double(wp.x),
                            NbtTag::Double(wp.y),
                            NbtTag::Double(wp.z),
                        ]),
                    );
                    cc.put_compound("Entity", entity_nbt);
                    cc.put_compound("Passengers", car.passengers_nbt.clone().unwrap_or_default());
                    cc.put(
                        "EntityPositioning",
                        NbtTag::List(car.entity_positioning_nbt.clone().unwrap_or_default()),
                    );
                    NbtTag::Compound(cc)
                })
                .collect();
            c.put("Carriages", NbtTag::List(carriages));
            c.put(
                "CarriageSpacing",
                NbtTag::IntArray(t.carriage_spacing.clone()),
            );
            c.put_bool("DoubleEnded", t.double_ended);
            c.put_double("Speed", t.speed);
            c.put_double("Throttle", t.throttle);
            if let Some(sbs) = t.speed_before_stall {
                c.put_double("SpeedBeforeStall", sbs);
            }
            c.put_int("Fuel", t.fuel);
            c.put_double("TargetSpeed", t.target_speed);
            c.put_string("IconType", t.icon.clone());
            c.put_int("MapColorIndex", t.map_color);
            c.put_string("Name", format_train_name_nbt(&t.name));
            if let Some(sid) = t.station_id {
                c.put_uuid("Station", sid);
            }
            c.put_bool("Backwards", t.backwards);
            c.put_bool("Derailed", t.derailed);
            c.put_bool("UpdateSignals", t.update_signals);
            c.put(
                "SignalBlocks",
                NbtTag::List(t.signal_blocks_nbt.clone().unwrap_or_default()),
            );
            c.put(
                "ReservedSignalBlocks",
                NbtTag::List(t.reserved_signal_blocks_nbt.clone().unwrap_or_default()),
            );
            c.put(
                "OccupiedObservers",
                NbtTag::List(t.occupied_observers_nbt.clone().unwrap_or_default()),
            );
            c.put(
                "MigratingPoints",
                NbtTag::List(t.migrating_points_nbt.clone().unwrap_or_default()),
            );
            c.put_compound("Runtime", t.runtime_nbt.clone().unwrap_or_default());
            c.put_compound("Navigation", t.navigation_nbt.clone().unwrap_or_default());
            NbtTag::Compound(c)
        })
        .collect()
}

#[expect(clippy::too_many_lines)]
pub(super) fn load_trains_nbt(list: &[NbtTag], palette: &DimensionPalette) {
    let mgr = graph::railways()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut st = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.trains.clear();
    for tag in list {
        let Some(c) = tag.extract_compound() else {
            continue;
        };
        let Some(id) = c.get_uuid("Id") else {
            continue;
        };
        let graph_id = c.get_uuid("Graph").unwrap_or_else(Uuid::nil);
        let graph = mgr.graphs.get(&graph_id);
        let mut carriages = Vec::new();
        for ctag in c.get_list("Carriages").unwrap_or(&[]) {
            let Some(cc) = ctag.extract_compound() else {
                continue;
            };
            let bogey1 = cc
                .get_compound("FirstBogey")
                .and_then(|b| read_bogey_nbt(b, graph, palette));
            let bogey2 = cc
                .get_compound("SecondBogey")
                .and_then(|b| read_bogey_nbt(b, graph, palette));
            let mut blocks = Vec::new();
            let mut controls_locals = Vec::new();
            let mut seats = Vec::new();
            let mut anchor = BlockPos::new(0, 0, 0);
            let mut assembly_direction = BlockDirection::North;
            let mut orientation = BlockDirection::East;

            if let Some(entity_nbt) = cc.get_compound("Entity")
                && let Some(contraption) = entity_nbt.get_compound("Contraption")
            {
                if let Some(a) = inventory::read_block_pos(contraption, "Anchor") {
                    anchor = a;
                }
                if let Some(dir) = contraption
                    .get_string("AssemblyDirection")
                    .and_then(parse_direction_enum)
                {
                    assembly_direction = dir;
                    orientation = dir.rotate_clockwise();
                }
                if let Some(ori) = entity_nbt
                    .get_string("InitialOrientation")
                    .and_then(parse_direction_enum)
                {
                    orientation = ori;
                }
                read_contraption_blocks(contraption, &mut blocks, &mut controls_locals, &mut seats);
            } else {
                // Fallback for older Pumpkin-saved `create_tracks.dat`.
                anchor = inventory::read_block_pos(cc, "Anchor")
                    .unwrap_or_else(|| BlockPos::new(0, 0, 0));
                for btag in cc.get_list("Blocks").unwrap_or(&[]) {
                    if let Some(bc) = btag.extract_compound()
                        && let Some(lp) = inventory::read_block_pos(bc, "Pos")
                        && let Some(st_id) = bc.get_compound("State").and_then(nbt_to_block_state)
                    {
                        let b = Block::from_state_id(st_id);
                        if b.name == station::CONTROLS {
                            controls_locals.push(lp);
                        } else if b.name.ends_with("_seat") {
                            seats.push(lp);
                        }
                        blocks.push((lp, st_id, bc.get_compound("Data").cloned()));
                    }
                }
            }

            carriages.push(Carriage {
                bogeys: [bogey1, bogey2],
                bogey_spacing: cc.get_int("Spacing").unwrap_or(0),
                blocks,
                controls_locals,
                seats,
                assembly_direction,
                orientation,
                anchor,
                entity_id: None,
                front_conductor: cc.get_bool("FrontConductor").unwrap_or(false),
                back_conductor: cc.get_bool("BackConductor").unwrap_or(false),
                stalled: cc.get_bool("Stalled").unwrap_or(false),
                passengers_nbt: cc.get_compound("Passengers").cloned(),
                entity_positioning_nbt: cc.get_list("EntityPositioning").map(<[NbtTag]>::to_vec),
            });
        }
        let carriage_spacing = c
            .get_int_array("CarriageSpacing")
            .map_or_else(Vec::new, <[i32]>::to_vec);
        st.trains.insert(
            id,
            Train {
                id,
                owner: c.get_uuid("Owner"),
                graph_id,
                carriages,
                carriage_spacing,
                double_ended: c.get_bool("DoubleEnded").unwrap_or(false),
                speed: c.get_double("Speed").unwrap_or(0.0),
                target_speed: c.get_double("TargetSpeed").unwrap_or(0.0),
                throttle: c.get_double("Throttle").unwrap_or(1.0),
                fuel: c.get_int("Fuel").unwrap_or(0),
                name: parse_train_name_nbt(c.get_string("Name").unwrap_or("Train")),
                icon: c
                    .get_string("IconType")
                    .unwrap_or("create:traditional")
                    .to_owned(),
                map_color: c.get_int("MapColorIndex").unwrap_or(0),
                station_id: c.get_uuid("Station"),
                backwards: c.get_bool("Backwards").unwrap_or(false),
                derailed: c.get_bool("Derailed").unwrap_or(false),
                update_signals: c.get_bool("UpdateSignals").unwrap_or(false),
                speed_before_stall: c.get_double("SpeedBeforeStall"),
                runtime_nbt: c.get_compound("Runtime").cloned(),
                navigation_nbt: c.get_compound("Navigation").cloned(),
                signal_blocks_nbt: c.get_list("SignalBlocks").map(<[NbtTag]>::to_vec),
                reserved_signal_blocks_nbt: c
                    .get_list("ReservedSignalBlocks")
                    .map(<[NbtTag]>::to_vec),
                occupied_observers_nbt: c.get_list("OccupiedObservers").map(<[NbtTag]>::to_vec),
                migrating_points_nbt: c.get_list("MigratingPoints").map(<[NbtTag]>::to_vec),
                schedule: None,
                navigation: TrainNavigation::default(),
                manual_steer: SteerDirection::None,
                sync_dirty: false,
                sync_ticks: 0,
            },
        );
    }
}

/// Ensures `EntityType` import is used cleanly when referencing `CARRIAGE_CONTRAPTION_ENTITY`.
#[must_use]
pub fn is_carriage_contraption(entity_type: &EntityType) -> bool {
    entity_type.resource_name == CARRIAGE_CONTRAPTION_ENTITY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carriage_sync_data_encodes_single_bogey_with_fixed_i32_node_ids() {
        let p = TravellingPoint::new(10, 11, 2.5, Vector3::new(1.0, 64.0, 1.0));
        let bogey = CarriageBogey {
            block_id: 42,
            upside_down: false,
            bogey_data: NbtCompound::new(),
            leading: p.clone(),
            trailing: p,
        };
        let carriage = Carriage {
            bogeys: [Some(bogey), None],
            bogey_spacing: 0,
            blocks: Vec::new(),
            controls_locals: Vec::new(),
            seats: Vec::new(),
            assembly_direction: BlockDirection::North,
            orientation: BlockDirection::East,
            anchor: BlockPos::new(0, 64, 0),
            entity_id: None,
            front_conductor: false,
            back_conductor: false,
            stalled: false,
            passengers_nbt: None,
            entity_positioning_nbt: None,
        };
        let bytes = carriage.encode_sync_data(true, 0.0);
        // leading(1) + fallback(0) + 2*(isNull(0)+i32(10)+i32(11)+f32(2.5)) + isNull(1) + f32(0.0)
        // = 2 + 2*13 + 1 + 4 = 33 bytes
        assert_eq!(bytes.len(), 33);
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[1], 0);
        assert_eq!(bytes[2], 0);
        assert_eq!(&bytes[3..7], &10i32.to_be_bytes());
        assert_eq!(&bytes[7..11], &11i32.to_be_bytes());
        assert_eq!(bytes[28], 1);
    }

    #[test]
    fn java_train_nbt_round_trips_blocks_bogeys_and_carriage_spacing() {
        let mut palette = DimensionPalette::default();
        palette.register("minecraft:overworld");

        let mut g = graph::TrackGraph::new(1);
        let loc_a = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(10.5, -59.0, 20.5),
            "minecraft:overworld",
        );
        let loc_b = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(20.5, -59.0, 20.5),
            "minecraft:overworld",
        );
        let n1 = g.get_or_add_node(loc_a.clone(), Vector3::new(0.0, 1.0, 0.0));
        let n2 = g.get_or_add_node(loc_b.clone(), Vector3::new(0.0, 1.0, 0.0));
        g.connect(n1, n2, "create:andesite", None);
        let gid = g.id;
        graph::railways()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .graphs
            .insert(gid, g);

        let mut pt = NbtCompound::new();
        pt.put(
            "Nodes",
            NbtTag::List(vec![
                NbtTag::Compound(loc_a.write_nbt(&palette)),
                NbtTag::Compound(loc_b.write_nbt(&palette)),
            ]),
        );
        pt.put_double("Position", 3.0);
        pt.put_bool("UpsideDown", false);

        let mut bogey = NbtCompound::new();
        bogey.put_string("Type", "minecraft:stone".to_owned());
        bogey.put(
            "Points",
            NbtTag::List(vec![NbtTag::Compound(pt.clone()), NbtTag::Compound(pt)]),
        );
        bogey.put_bool("UpsideDown", false);
        bogey.put_compound("BogeyData", NbtCompound::new());

        let mut block_entry = NbtCompound::new();
        block_entry.put_long("Pos", BlockPos::new(1, 2, 3).as_long());
        block_entry.put_int("State", 0);

        let mut blocks_comp = NbtCompound::new();
        blocks_comp.put(
            "Palette",
            NbtTag::List(vec![block_state_to_nbt(Block::STONE.default_state.id)]),
        );
        blocks_comp.put(
            "BlockList",
            NbtTag::List(vec![NbtTag::Compound(block_entry)]),
        );

        let mut contraption = NbtCompound::new();
        contraption.put_string("AssemblyDirection", "EAST".to_owned());
        inventory::write_block_pos(&mut contraption, "Anchor", BlockPos::new(12, -58, 20));
        contraption.put_compound("Blocks", blocks_comp);

        let mut entity = NbtCompound::new();
        entity.put_compound("Contraption", contraption);
        entity.put_string("InitialOrientation", "SOUTH".to_owned());

        let mut carriage = NbtCompound::new();
        carriage.put_compound("FirstBogey", bogey);
        carriage.put_int("Spacing", 4);
        carriage.put_compound("Entity", entity);

        let train_id = Uuid::new_v4();
        let mut train_tag = NbtCompound::new();
        train_tag.put_uuid("Id", train_id);
        train_tag.put_uuid("Graph", gid);
        train_tag.put("Carriages", NbtTag::List(vec![NbtTag::Compound(carriage)]));
        train_tag.put("CarriageSpacing", NbtTag::IntArray(vec![6]));
        train_tag.put_string("Name", "{\"text\":\"Express\"}".to_owned());

        load_trains_nbt(&[NbtTag::Compound(train_tag)], &palette);

        let written = write_trains_nbt(&mut palette);
        assert_eq!(written.len(), 1);
        let out = written[0].extract_compound().expect("train compound");
        assert_eq!(out.get_int_array("CarriageSpacing"), Some([6].as_slice()));
        assert_eq!(out.get_string("Name"), Some("{\"text\":\"Express\"}"));
        let cars = out.get_list("Carriages").expect("carriages");
        let car0 = cars[0].extract_compound().expect("carriage 0");
        assert!(car0.get_compound("FirstBogey").is_some());
        let blks = car0
            .get_compound("Entity")
            .and_then(|e| e.get_compound("Contraption"))
            .and_then(|c| c.get_compound("Blocks"))
            .and_then(|b| b.get_list("BlockList"))
            .expect("BlockList");
        assert_eq!(blks.len(), 1);
    }

    #[test]
    fn travelling_point_rejects_sharp_crossings_and_finds_approachable_station() {
        let mut g = graph::TrackGraph::new(1);
        let a = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(0.5, 64.0, 0.5),
            "minecraft:overworld",
        );
        let b = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(10.5, 64.0, 0.5),
            "minecraft:overworld",
        );
        let c = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(25.5, 64.0, 0.5),
            "minecraft:overworld",
        );
        let perp = graph::TrackNodeLocation::from_world_pos(
            Vector3::new(10.5, 64.0, 10.5),
            "minecraft:overworld",
        );
        let na = g.get_or_add_node(a.clone(), Vector3::new(0.0, 1.0, 0.0));
        let nb = g.get_or_add_node(b.clone(), Vector3::new(0.0, 1.0, 0.0));
        let nc = g.get_or_add_node(c.clone(), Vector3::new(0.0, 1.0, 0.0));
        let np = g.get_or_add_node(perp, Vector3::new(0.0, 1.0, 0.0));
        g.connect(na, nb, "create:andesite", None);
        g.connect(nb, nc, "create:andesite", None);
        // 90-degree crossing at nb must NOT be travelled onto from (na -> nb).
        g.connect(nb, np, "create:andesite", None);

        assert_eq!(g.valid_next_nodes(na, nb), vec![nc]);

        // Station facing forward (nb -> nc) at offset 5.0 (total 12.0 ahead of lead pos 3.0).
        let fwd_station = Uuid::new_v4();
        g.add_point(graph::TrackEdgePoint {
            id: fwd_station,
            edge: [b.clone(), c.clone()],
            position: 5.0,
            data: graph::EdgePointData::Station {
                name: "Central".to_owned(),
                assembling: false,
                be_pos: BlockPos::new(15, 64, 2),
                be_dim: "minecraft:overworld".to_owned(),
                ports: HashMap::new(),
            },
        });
        // Reverse-facing station (nc -> nb) closer than Central must be ignored going forward.
        let rev_station = Uuid::new_v4();
        g.add_point(graph::TrackEdgePoint {
            id: rev_station,
            edge: [c, b],
            position: 2.0,
            data: graph::EdgePointData::Station {
                name: "WrongWay".to_owned(),
                assembling: false,
                be_pos: BlockPos::new(12, 64, -2),
                be_dim: "minecraft:overworld".to_owned(),
                ports: HashMap::new(),
            },
        });

        let bogey = CarriageBogey {
            block_id: 0,
            upside_down: false,
            bogey_data: NbtCompound::new(),
            leading: TravellingPoint::new(na, nb, 3.0, Vector3::new(3.5, 65.0, 0.5)),
            trailing: TravellingPoint::new(na, nb, 1.0, Vector3::new(1.5, 65.0, 0.5)),
        };
        let train = Train {
            id: Uuid::new_v4(),
            owner: None,
            graph_id: g.id,
            carriages: vec![Carriage {
                bogeys: [Some(bogey), None],
                bogey_spacing: 0,
                blocks: Vec::new(),
                controls_locals: Vec::new(),
                seats: Vec::new(),
                assembly_direction: BlockDirection::East,
                orientation: BlockDirection::South,
                anchor: BlockPos::new(2, 65, 0),
                entity_id: None,
                front_conductor: false,
                back_conductor: false,
                stalled: false,
                passengers_nbt: None,
                entity_positioning_nbt: None,
            }],
            carriage_spacing: Vec::new(),
            double_ended: false,
            speed: 0.0,
            target_speed: 0.0,
            throttle: 1.0,
            fuel: 0,
            name: "Test".to_owned(),
            icon: "create:traditional".to_owned(),
            map_color: 0,
            station_id: None,
            backwards: false,
            derailed: false,
            update_signals: false,
            speed_before_stall: None,
            runtime_nbt: None,
            navigation_nbt: None,
            signal_blocks_nbt: None,
            reserved_signal_blocks_nbt: None,
            occupied_observers_nbt: None,
            migrating_points_nbt: None,
            schedule: None,
            navigation: TrainNavigation::default(),
            manual_steer: SteerDirection::None,
            sync_dirty: false,
            sync_ticks: 0,
        };

        let found = find_nearest_approachable(&g, &train, &HashMap::new(), true)
            .expect("should find forward station");
        assert_eq!(found.station_id, fwd_station);
        assert_eq!(found.name, "Central");
        assert!((found.distance - 12.0).abs() < 1e-6);
    }

    #[test]
    fn bezier_quarter_circle_handle_matches_create() {
        // 90-degree turn of radius 10: handle = (4/3) * tan(pi/8) * 10 ~= 5.5228475.
        let bez = graph::BezierConnection {
            be_positions: [BlockPos::new(0, 64, 0), BlockPos::new(10, 64, 10)],
            starts: [Vector3::new(0.0, 64.0, 0.0), Vector3::new(10.0, 64.0, 10.0)],
            axes: [Vector3::new(1.0, 0.0, 0.0), Vector3::new(0.0, 0.0, -1.0)],
            normals: [Vector3::new(0.0, 1.0, 0.0), Vector3::new(0.0, 1.0, 0.0)],
            primary: true,
            has_girder: false,
            material: "create:andesite".to_owned(),
            smoothing: None,
        };
        let expected = (4.0 / 3.0) * (std::f64::consts::PI / 8.0).tan() * 10.0;
        assert!((bez.handle_length() - expected).abs() < 1e-4);
    }
}
