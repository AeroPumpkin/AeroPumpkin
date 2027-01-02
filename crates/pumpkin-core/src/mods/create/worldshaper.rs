//! Create's Handheld Worldshaper (`create:handheld_worldshaper`): creative
//! terrain brushing tool with 5 brush shapes, 6 placement patterns, 6 terrain
//! tools, block picking on left-click, and laser beam S2C feedback.
//!
//! Ported from `com.simibubi.create.content.equipment.zapper` (Create 6.0.10,
//! MIT licensed).

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{Block, BlockDirection, BlockStateId, mods};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::modded_component::{ModdedComponentCodec, register_modded_component};
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_protocol::ser::{NetworkReadExt, NetworkWriteExt};
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::color::NamedColor;
use pumpkin_world::world::BlockFlags;

use super::potato_cannon::gun_barrel_vec;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// Create's `AllItems.WORLDSHAPER`.
pub const HANDHELD_WORLDSHAPER: &str = "create:handheld_worldshaper";
/// Create's Worldshaper data component IDs (`AllDataComponents`).
pub const PLACEMENT_PATTERN: &str = "create:placement_pattern";
pub const SHAPER_BRUSH: &str = "create:shaper_brush";
pub const SHAPER_BRUSH_PARAMS: &str = "create:shaper_brush_params";
pub const SHAPER_PLACEMENT_OPTIONS: &str = "create:shaper_placement_options";
pub const SHAPER_TOOL: &str = "create:shaper_tool";
pub const SHAPER_BLOCK_USED: &str = "create:shaper_block_used";
pub const SHAPER_SWAP: &str = "create:shaper_swap";
pub const SHAPER_BLOCK_DATA: &str = "create:shaper_block_data";

/// C2S `AllPackets.CONFIGURE_WORLDSHAPER`.
pub const CONFIGURE_WORLDSHAPER: &str = "create:configure_worldshaper";
/// C2S `AllPackets.LEFT_CLICK`.
pub const LEFT_CLICK: &str = "create:left_click";
/// S2C `AllPackets.BEAM_EFFECT` (`ZapperBeamPacket`).
pub const BEAM_EFFECT: &str = "create:beam_effect";

/// `WorldshaperItem.getZappingRange` (128 blocks).
const ZAPPING_RANGE: f64 = 128.0;
/// `WorldshaperItem.getCooldownDelay` (2 ticks).
const ZAP_COOLDOWN_TICKS: i32 = 2;
/// `ZapperItem` GUI cooldown on sneak-right-click (10 ticks).
const GUI_COOLDOWN_TICKS: i32 = 10;
/// Safety cap on blocks modified by a single brush stroke.
const MAX_BRUSH_BLOCKS: usize = 32_768;

/// Registers Worldshaper data component codecs.
pub fn register_components() {
    register_modded_component(PLACEMENT_PATTERN, ModdedComponentCodec::PlacementPattern);
    register_modded_component(SHAPER_BRUSH, ModdedComponentCodec::TerrainBrush);
    register_modded_component(SHAPER_BRUSH_PARAMS, ModdedComponentCodec::BlockPos);
    register_modded_component(
        SHAPER_PLACEMENT_OPTIONS,
        ModdedComponentCodec::PlacementOption,
    );
    register_modded_component(SHAPER_TOOL, ModdedComponentCodec::TerrainTool);
    register_modded_component(SHAPER_BLOCK_USED, ModdedComponentCodec::BlockStateId);
    register_modded_component(SHAPER_SWAP, ModdedComponentCodec::Bool);
    register_modded_component(SHAPER_BLOCK_DATA, ModdedComponentCodec::CompoundTag);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementPattern {
    Solid,
    Checkered,
    InverseCheckered,
    Chance25,
    Chance50,
    Chance75,
}

impl PlacementPattern {
    const fn from_ordinal(ord: i32) -> Self {
        match ord {
            1 => Self::Checkered,
            2 => Self::InverseCheckered,
            3 => Self::Chance25,
            4 => Self::Chance50,
            5 => Self::Chance75,
            _ => Self::Solid,
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "checkered" => Self::Checkered,
            "inversecheckered" | "inverse_checkered" => Self::InverseCheckered,
            "chance25" => Self::Chance25,
            "chance50" => Self::Chance50,
            "chance75" => Self::Chance75,
            _ => Self::Solid,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Checkered => "checkered",
            Self::InverseCheckered => "inversecheckered",
            Self::Chance25 => "chance25",
            Self::Chance50 => "chance50",
            Self::Chance75 => "chance75",
        }
    }

    fn apply(self, positions: &mut Vec<BlockPos>) {
        match self {
            Self::Solid => {}
            Self::Checkered => {
                positions.retain(|p| (p.0.x + p.0.y + p.0.z) % 2 != 0);
            }
            Self::InverseCheckered => {
                positions.retain(|p| (p.0.x + p.0.y + p.0.z) % 2 == 0);
            }
            Self::Chance25 => {
                positions.retain(|_| rand::random::<bool>() && rand::random::<bool>());
            }
            Self::Chance50 => {
                positions.retain(|_| rand::random::<bool>());
            }
            Self::Chance75 => {
                positions.retain(|_| rand::random::<bool>() || rand::random::<bool>());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerrainBrush {
    Cuboid,
    Sphere,
    Cylinder,
    Surface,
    Cluster,
}

impl TerrainBrush {
    const fn from_ordinal(ord: i32) -> Self {
        match ord {
            1 => Self::Sphere,
            2 => Self::Cylinder,
            3 => Self::Surface,
            4 => Self::Cluster,
            _ => Self::Cuboid,
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "sphere" => Self::Sphere,
            "cylinder" => Self::Cylinder,
            "surface" => Self::Surface,
            "cluster" => Self::Cluster,
            _ => Self::Cuboid,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Cuboid => "cuboid",
            Self::Sphere => "sphere",
            Self::Cylinder => "cylinder",
            Self::Surface => "surface",
            Self::Cluster => "cluster",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerrainTool {
    Fill,
    Place,
    Replace,
    Clear,
    Overlay,
    Flatten,
}

impl TerrainTool {
    const fn from_ordinal(ord: i32) -> Self {
        match ord {
            1 => Self::Place,
            2 => Self::Replace,
            3 => Self::Clear,
            4 => Self::Overlay,
            5 => Self::Flatten,
            _ => Self::Fill,
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "place" => Self::Place,
            "replace" => Self::Replace,
            "clear" => Self::Clear,
            "overlay" => Self::Overlay,
            "flatten" => Self::Flatten,
            _ => Self::Fill,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Place => "place",
            Self::Replace => "replace",
            Self::Clear => "clear",
            Self::Overlay => "overlay",
            Self::Flatten => "flatten",
        }
    }

    const fn requires_selected_block(self) -> bool {
        !matches!(self, Self::Clear | Self::Flatten)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementOption {
    Merged,
    Attached,
    Inserted,
}

impl PlacementOption {
    const fn from_ordinal(ord: i32) -> Self {
        match ord {
            1 => Self::Attached,
            2 => Self::Inserted,
            _ => Self::Merged,
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "attached" => Self::Attached,
            "inserted" => Self::Inserted,
            _ => Self::Merged,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Attached => "attached",
            Self::Inserted => "inserted",
        }
    }
}

fn is_negative_dir(dir: BlockDirection) -> bool {
    matches!(
        dir,
        BlockDirection::Down | BlockDirection::North | BlockDirection::West
    )
}

fn offset_along(dir: BlockDirection, amount: i32) -> BlockPos {
    let step = dir.to_offset();
    BlockPos::new(step.x * amount, step.y * amount, step.z * amount)
}

/// Computes the brush center offset matching `CuboidBrush`, `SphereBrush`, and
/// `CylinderBrush.getOffset`.
#[must_use]
pub fn brush_offset(
    brush: TerrainBrush,
    params: (i32, i32, i32),
    face: BlockDirection,
    option: PlacementOption,
) -> BlockPos {
    if option == PlacementOption::Merged {
        return BlockPos::new(0, 0, 0);
    }
    let sign = if option == PlacementOption::Attached {
        1
    } else {
        -1
    };
    match brush {
        TerrainBrush::Cuboid => {
            let p0 = params.0.clamp(1, 32);
            let p1 = params.1.clamp(1, 32);
            let p2 = params.2.clamp(1, 32);
            let f = if option == PlacementOption::Attached {
                if is_negative_dir(face) { 2 } else { 1 }
            } else {
                0
            };
            let ox = (p0 + f) / 2;
            let oy = (p1 + f) / 2;
            let oz = (p2 + f) / 2;
            let chosen = match face {
                BlockDirection::East | BlockDirection::West => ox,
                BlockDirection::Up | BlockDirection::Down => oy,
                BlockDirection::North | BlockDirection::South => oz,
            };
            offset_along(face, chosen * sign)
        }
        TerrainBrush::Sphere => {
            let r = params.0.clamp(0, 10);
            let f = if option == PlacementOption::Attached {
                0
            } else {
                -1
            };
            let d = r + 1 + f;
            offset_along(face, d * sign)
        }
        TerrainBrush::Cylinder => {
            let r = params.0.clamp(0, 8);
            let h = params.1.clamp(1, 8);
            let f = if option == PlacementOption::Attached {
                0
            } else {
                -1
            };
            let neg = is_negative_dir(face);
            let fy = if option == PlacementOption::Attached {
                if neg { 1 } else { 2 }
            } else if neg {
                0
            } else {
                -1
            };
            let horiz = r + 1 + f;
            let vert = (h + fy) / 2;
            let chosen = if matches!(face, BlockDirection::Up | BlockDirection::Down) {
                vert
            } else {
                horiz
            };
            offset_along(face, chosen * sign)
        }
        TerrainBrush::Surface | TerrainBrush::Cluster => BlockPos::new(0, 0, 0),
    }
}

/// Generates local or global block positions for a static or dynamic brush.
#[must_use]
pub fn collect_brush_positions(
    world: &World,
    brush: TerrainBrush,
    params: (i32, i32, i32),
    center: BlockPos,
    face: BlockDirection,
    tool: TerrainTool,
) -> Vec<BlockPos> {
    let mut out = Vec::new();
    match brush {
        TerrainBrush::Cuboid => {
            let w = params.0.clamp(1, 32);
            let h = params.1.clamp(1, 32);
            let d = params.2.clamp(1, 32);
            let min_x = (w - 1) / -2;
            let min_y = (h - 1) / -2;
            let min_z = (d - 1) / -2;
            let max_x = w / 2;
            let max_y = h / 2;
            let max_z = d / 2;
            for x in min_x..=max_x {
                for y in min_y..=max_y {
                    for z in min_z..=max_z {
                        out.push(BlockPos::new(
                            center.0.x + x,
                            center.0.y + y,
                            center.0.z + z,
                        ));
                    }
                }
            }
        }
        TerrainBrush::Sphere => {
            let r = params.0.clamp(0, 10);
            let limit = f64::from(r) + 0.5;
            let limit_sq = limit * limit;
            for x in -(r + 1)..=(r + 1) {
                for y in -(r + 1)..=(r + 1) {
                    for z in -(r + 1)..=(r + 1) {
                        if f64::from(x * x + y * y + z * z) < limit_sq {
                            out.push(BlockPos::new(
                                center.0.x + x,
                                center.0.y + y,
                                center.0.z + z,
                            ));
                        }
                    }
                }
            }
        }
        TerrainBrush::Cylinder => {
            let r = params.0.clamp(0, 8);
            let h = params.1.clamp(1, 8);
            let limit = f64::from(r) + 0.42;
            let limit_sq = limit * limit;
            let mut disc = Vec::new();
            for x in -(r + 1)..=(r + 1) {
                for z in -(r + 1)..=(r + 1) {
                    if f64::from(x * x + z * z) < limit_sq {
                        disc.push((x, z));
                    }
                }
            }
            for layer in 0..h {
                let dy = layer - h / 2;
                for &(x, z) in &disc {
                    out.push(BlockPos::new(
                        center.0.x + x,
                        center.0.y + dy,
                        center.0.z + z,
                    ));
                }
            }
        }
        TerrainBrush::Surface | TerrainBrush::Cluster => {
            let surface = brush == TerrainBrush::Surface;
            let diagonals = params.1 == 0;
            let fuzzy = params.2 == 0;
            let replace_mode = tool != TerrainTool::Overlay;
            let range = params.0.clamp(1, 10);
            let range_sq = f64::from(range * range);
            let target_block_id = world.get_block(&center).id;

            let face_axis = face.to_axis();
            let mut offsets = Vec::new();
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let manhattan = i32::abs(dx) + i32::abs(dy) + i32::abs(dz);
                        if manhattan == 0 || (!diagonals && manhattan > 1) {
                            continue;
                        }
                        // `SurfaceBrush`: stays on the 2D plane perpendicular to `face`.
                        if surface {
                            let along_face = match face_axis {
                                pumpkin_data::block_properties::Axis::X => dx != 0,
                                pumpkin_data::block_properties::Axis::Y => dy != 0,
                                pumpkin_data::block_properties::Axis::Z => dz != 0,
                            };
                            if along_face {
                                continue;
                            }
                        }
                        offsets.push(Vector3::new(dx, dy, dz));
                    }
                }
            }

            let start = if replace_mode {
                center
            } else {
                center.offset(face.to_offset())
            };
            let mut visited = HashSet::new();
            let mut queue = VecDeque::new();
            queue.push_back(start);

            while let Some(pos) = queue.pop_front() {
                if out.len() >= MAX_BRUSH_BLOCKS || !visited.insert(pos) {
                    continue;
                }
                let d = pos.0 - start.0;
                if f64::from(d.x * d.x + d.y * d.y + d.z * d.z) > range_sq {
                    continue;
                }
                if replace_mode {
                    let (b, st) = world.get_block_and_state(&pos);
                    if st.replaceable() {
                        continue;
                    }
                    if !fuzzy && b.id != target_block_id {
                        continue;
                    }
                    if surface {
                        let above_face = pos.offset(face.to_offset());
                        if !world.get_block_state(&above_face).replaceable() {
                            continue;
                        }
                    }
                    out.push(pos);
                } else {
                    let (_, cur_st) = world.get_block_and_state(&pos);
                    let under_pos = pos.offset(face.opposite().to_offset());
                    let (under_b, under_st) = world.get_block_and_state(&under_pos);
                    if under_st.replaceable() || (!fuzzy && under_b.id != target_block_id) {
                        continue;
                    }
                    if !cur_st.replaceable() {
                        continue;
                    }
                    out.push(pos);
                }
                for &off in &offsets {
                    queue.push_back(pos.offset(off));
                }
            }
        }
    }
    out
}

/// 5x5 Gaussian smoothing kernel matching `FlattenTool.kernel`.
const FLATTEN_KERNEL: [[f32; 5]; 5] = [
    [0.003_765, 0.015_019, 0.023_792, 0.015_019, 0.003_765],
    [0.015_019, 0.059_912, 0.094_907, 0.059_912, 0.015_019],
    [0.023_792, 0.094_907, 0.150_342, 0.094_907, 0.023_792],
    [0.015_019, 0.059_912, 0.094_907, 0.059_912, 0.015_019],
    [0.003_765, 0.015_019, 0.023_792, 0.015_019, 0.003_765],
];

/// Applies Create's `FlattenTool` along `face` (Gaussian-smoothed heightmap).
fn apply_flatten(world: &Arc<World>, positions: &[BlockPos], face: BlockDirection) {
    if positions.is_empty() {
        return;
    }
    // Flatten only operates meaningfully along vertical or horizontal columns.
    let mut columns: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
    let mut min_a = i32::MAX;
    let mut max_a = i32::MIN;
    let mut min_b = i32::MAX;
    let mut max_b = i32::MIN;

    let project = |p: BlockPos| -> (i32, i32, i32) {
        match face {
            BlockDirection::Up | BlockDirection::Down => (p.0.x, p.0.z, p.0.y),
            BlockDirection::North | BlockDirection::South => (p.0.x, p.0.y, p.0.z),
            BlockDirection::East | BlockDirection::West => (p.0.z, p.0.y, p.0.x),
        }
    };
    let unproject = |a: i32, b: i32, c: i32| -> BlockPos {
        match face {
            BlockDirection::Up | BlockDirection::Down => BlockPos::new(a, c, b),
            BlockDirection::North | BlockDirection::South => BlockPos::new(a, b, c),
            BlockDirection::East | BlockDirection::West => BlockPos::new(c, b, a),
        }
    };

    for &p in positions {
        let (a, b, c) = project(p);
        min_a = min_a.min(a);
        max_a = max_a.max(a);
        min_b = min_b.min(b);
        max_b = max_b.max(b);
        columns
            .entry((a, b))
            .and_modify(|(lo, hi)| {
                *lo = (*lo).min(c);
                *hi = (*hi).max(c);
            })
            .or_insert((c, c));
    }

    let w = (max_a - min_a + 1) as usize;
    let h = (max_b - min_b + 1) as usize;
    if w == 0 || h == 0 || w * h > MAX_BRUSH_BLOCKS {
        return;
    }

    let positive = !is_negative_dir(face);
    let mut heights = vec![vec![i32::MIN; h]; w];
    let mut top_states: HashMap<(i32, i32), BlockStateId> = HashMap::new();

    for (&(a, b), &(lo, hi)) in &columns {
        let mut best: Option<(i32, BlockStateId)> = None;
        for c in lo..=hi {
            let pos = unproject(a, b, c);
            let st = world.get_block_state(&pos);
            if !st.replaceable() {
                let take = match best {
                    None => true,
                    Some((prev_c, _)) => {
                        if positive {
                            c > prev_c
                        } else {
                            c < prev_c
                        }
                    }
                };
                if take {
                    best = Some((c, st.id));
                }
            }
        }
        if let Some((surface_c, st_id)) = best {
            heights[(a - min_a) as usize][(b - min_b) as usize] = surface_c;
            top_states.insert((a, b), st_id);
        }
    }

    let mut smoothed = vec![vec![i32::MIN; h]; w];
    for i in 0..w {
        for j in 0..h {
            let center_h = heights[i][j];
            if center_h == i32::MIN {
                continue;
            }
            let mut sum = 0.0f32;
            for di in -2i32..=2 {
                for dj in -2i32..=2 {
                    let ni = i as i32 + di;
                    let nj = j as i32 + dj;
                    let val = if ni >= 0
                        && (ni as usize) < w
                        && nj >= 0
                        && (nj as usize) < h
                        && heights[ni as usize][nj as usize] != i32::MIN
                    {
                        heights[ni as usize][nj as usize]
                    } else {
                        center_h
                    };
                    sum += FLATTEN_KERNEL[(di + 2) as usize][(dj + 2) as usize] * (val as f32);
                }
            }
            smoothed[i][j] = (sum + 0.5).floor() as i32;
        }
    }

    for (&(a, b), &(lo, hi)) in &columns {
        let i = (a - min_a) as usize;
        let j = (b - min_b) as usize;
        let old_h = heights[i][j];
        let new_h = smoothed[i][j];
        if old_h == i32::MIN || new_h == i32::MIN || old_h == new_h {
            continue;
        }
        let fill_state = top_states
            .get(&(a, b))
            .copied()
            .unwrap_or(Block::STONE.default_state.id);
        if positive {
            if new_h > old_h {
                for c in (old_h + 1)..=new_h.min(hi) {
                    let p = unproject(a, b, c);
                    world.set_block_state(&p, fill_state, BlockFlags::NOTIFY_ALL);
                }
            } else {
                for c in (new_h + 1).max(lo)..=old_h {
                    let p = unproject(a, b, c);
                    world.set_block_state(&p, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
                }
            }
        } else if new_h < old_h {
            for c in new_h.max(lo)..old_h {
                let p = unproject(a, b, c);
                world.set_block_state(&p, fill_state, BlockFlags::NOTIFY_ALL);
            }
        } else {
            for c in old_h..new_h.min(hi) {
                let p = unproject(a, b, c);
                world.set_block_state(&p, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
            }
        }
    }
}

fn run_terrain_tool(
    world: &Arc<World>,
    tool: TerrainTool,
    positions: &[BlockPos],
    face: BlockDirection,
    chosen_state: BlockStateId,
) {
    let can_modify = |pos: &BlockPos| {
        pos.0.y >= world.get_bottom_y()
            && pos.0.y <= world.get_top_y()
            && world.get_block(pos).hardness >= 0.0
    };
    match tool {
        TerrainTool::Clear => {
            for &pos in positions {
                if !can_modify(&pos) {
                    continue;
                }
                world.set_block_state(&pos, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
            }
        }
        TerrainTool::Fill => {
            for &pos in positions {
                if !can_modify(&pos) {
                    continue;
                }
                if world.get_block_state(&pos).replaceable() {
                    world.set_block_state(&pos, chosen_state, BlockFlags::NOTIFY_ALL);
                }
            }
        }
        TerrainTool::Place => {
            for &pos in positions {
                if !can_modify(&pos) {
                    continue;
                }
                world.set_block_state(&pos, chosen_state, BlockFlags::NOTIFY_ALL);
            }
        }
        TerrainTool::Replace => {
            for &pos in positions {
                if !can_modify(&pos) {
                    continue;
                }
                if !world.get_block_state(&pos).replaceable() {
                    world.set_block_state(&pos, chosen_state, BlockFlags::NOTIFY_ALL);
                }
            }
        }
        TerrainTool::Overlay => {
            for &pos in positions {
                let state = world.get_block_state(&pos);
                if state.replaceable() || state.id == chosen_state {
                    continue;
                }
                let above = pos.up();
                if !can_modify(&above) {
                    continue;
                }
                if world.get_block_state(&above).replaceable() {
                    world.set_block_state(&above, chosen_state, BlockFlags::NOTIFY_ALL);
                }
            }
        }
        TerrainTool::Flatten => {
            apply_flatten(world, positions, face);
        }
    }
}

/// Encodes S2C `ZapperBeamPacket` (`create:beam_effect`).
#[must_use]
pub fn encode_beam_packet(
    barrel: Vector3<f64>,
    main_hand: bool,
    self_shot: bool,
    target: Vector3<f64>,
) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(50);
    buf.write_f64_be(barrel.x).ok()?;
    buf.write_f64_be(barrel.y).ok()?;
    buf.write_f64_be(barrel.z).ok()?;
    buf.write_bool(main_hand).ok()?;
    buf.write_bool(self_shot).ok()?;
    buf.write_f64_be(target.x).ok()?;
    buf.write_f64_be(target.y).ok()?;
    buf.write_f64_be(target.z).ok()?;
    Some(buf)
}

fn broadcast_beam_packet(
    shooter: &Player,
    barrel: Vector3<f64>,
    main_hand: bool,
    target: Vector3<f64>,
) {
    let Some(self_bytes) = encode_beam_packet(barrel, main_hand, true, target) else {
        return;
    };
    let Some(other_bytes) = encode_beam_packet(barrel, main_hand, false, target) else {
        return;
    };
    let shooter_id = shooter.entity_id();
    let shooter_pos = shooter.get_entity().pos.load();
    let world = shooter.world();
    for player in world.players.load().iter() {
        let is_self = player.entity_id() == shooter_id;
        if !is_self
            && player
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&shooter_pos)
                > 128.0 * 128.0
        {
            continue;
        }
        let payload = if is_self { &self_bytes } else { &other_bytes };
        let packet = CCustomPayload::new(BEAM_EFFECT, payload);
        if let ClientPlatform::Java(client) = &*player.client
            && client.has_mod_channel(BEAM_EFFECT)
            && let Ok(encoded) = client.serialize_packet(&packet)
        {
            client.try_enqueue_packet(encoded);
        }
    }
}

/// Raycasts up to `ZAPPING_RANGE` (128 blocks) along the player's look vector.
fn raycast_zapper(
    player: &Player,
    yaw: f32,
    pitch: f32,
) -> Option<(BlockPos, BlockDirection, Vector3<f64>)> {
    let start = player.eye_position();
    let dir = Vector3::rotation_vector(f64::from(pitch), f64::from(yaw));
    let end = start.add(&(dir * ZAPPING_RANGE));
    let (hit_pos, hit_dir) = player.world().raycast(start, end, |pos, world| {
        let block = world.get_block(pos);
        block != &Block::AIR && block != &Block::WATER && block != &Block::LAVA
    })?;
    Some((hit_pos, hit_dir, hit_pos.to_centered_f64()))
}

/// `ZapperInteractionHandler.trySelect`: left-clicking a block (or air toward a
/// distant block via `create:left_click`) selects that block for the Worldshaper.
pub fn try_select(player: &Player) -> bool {
    if !player.may_build()
        || player.gamemode.load() != pumpkin_util::GameMode::Creative
        || player.get_entity().is_sneaking()
    {
        return false;
    }
    let mut stack = player.inventory.held_item();
    if stack.item.registry_key != HANDHELD_WORLDSHAPER {
        return false;
    }
    let (yaw, pitch) = player.rotation();
    let Some((pos, _, _)) = raycast_zapper(player, yaw, pitch) else {
        return false;
    };
    let world = player.world();
    let (block, state) = world.get_block_and_state(&pos);
    if state.is_air() || block.item_id == u16::MAX {
        return false;
    }
    let Some(used_id) = mods::data_component_type_id(SHAPER_BLOCK_USED) else {
        return false;
    };
    let state_id = state.id.as_u32() as i32;
    stack.set_modded_component(used_id, NbtTag::Int(state_id));
    if let Some(data_id) = mods::data_component_type_id(SHAPER_BLOCK_DATA) {
        stack.remove_modded_component(data_id);
    }
    let slot = player.inventory.get_selected_slot() as usize;
    player.inventory.set_held_item(stack.clone());
    player.sync_hand_slot(slot, stack);
    crate::mods::glue::play_named_sound(
        &world,
        "create:confirm",
        SoundCategory::Players,
        &player.get_entity().pos.load(),
        0.5,
        1.5,
        None,
    );
    true
}

/// C2S `create:left_click` (`LeftClickPacket` -> `CommonEvents.leftClickEmpty`).
pub fn handle_left_click(player: &Player) {
    let _ = try_select(player);
}

/// C2S `create:configure_worldshaper` (`ConfigureWorldshaperPacket`).
///
/// Wire layout:
/// - `CatnipStreamCodecs.HAND` (`bool`: `true` = main hand, `false` = offhand)
/// - `PlacementPatterns` (`VarInt`)
/// - `TerrainBrushes` (`VarInt`)
/// - `brushParamX`, `brushParamY`, `brushParamZ` (3 x `VarInt`)
/// - `TerrainTools` (`VarInt`)
/// - `PlacementOptions` (`VarInt`)
pub fn handle_configure_worldshaper(player: &Player, mut data: &[u8]) {
    let Ok(main_hand) = data.get_bool() else {
        return;
    };
    let Ok(pattern_ord) = data.get_var_int().map(|v| v.0) else {
        return;
    };
    let Ok(brush_ord) = data.get_var_int().map(|v| v.0) else {
        return;
    };
    let (Ok(px), Ok(py), Ok(pz)) = (
        data.get_var_int().map(|v| v.0),
        data.get_var_int().map(|v| v.0),
        data.get_var_int().map(|v| v.0),
    ) else {
        return;
    };
    let Ok(tool_ord) = data.get_var_int().map(|v| v.0) else {
        return;
    };
    let Ok(placement_ord) = data.get_var_int().map(|v| v.0) else {
        return;
    };

    let hand = if main_hand { Hand::Right } else { Hand::Left };
    let mut stack = player.inventory.get_stack_in_hand(hand);
    if stack.item.registry_key != HANDHELD_WORLDSHAPER {
        return;
    }

    if let Some(id) = mods::data_component_type_id(PLACEMENT_PATTERN) {
        stack.set_modded_component(
            id,
            NbtTag::String(PlacementPattern::from_ordinal(pattern_ord).as_str().into()),
        );
    }
    if let Some(id) = mods::data_component_type_id(SHAPER_BRUSH) {
        stack.set_modded_component(
            id,
            NbtTag::String(TerrainBrush::from_ordinal(brush_ord).as_str().into()),
        );
    }
    if let Some(id) = mods::data_component_type_id(SHAPER_BRUSH_PARAMS) {
        stack.set_modded_component(
            id,
            NbtTag::IntArray(vec![px.clamp(0, 32), py.clamp(0, 32), pz.clamp(0, 32)]),
        );
    }
    if let Some(id) = mods::data_component_type_id(SHAPER_TOOL) {
        stack.set_modded_component(
            id,
            NbtTag::String(TerrainTool::from_ordinal(tool_ord).as_str().into()),
        );
    }
    if let Some(id) = mods::data_component_type_id(SHAPER_PLACEMENT_OPTIONS) {
        stack.set_modded_component(
            id,
            NbtTag::String(PlacementOption::from_ordinal(placement_ord).as_str().into()),
        );
    }

    let slot_index = match hand {
        Hand::Right => player.inventory.get_selected_slot() as usize,
        Hand::Left => PlayerInventory::OFF_HAND_SLOT,
    };
    player.inventory.set_stack_in_hand(hand, stack.clone());
    player.sync_hand_slot(slot_index, stack);
}

/// Create's `WorldshaperItem` (`create:handheld_worldshaper`).
pub struct WorldshaperItem;

impl ItemMetadata for WorldshaperItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[HANDHELD_WORLDSHAPER])
    }
}

impl WorldshaperItem {
    fn activate(player: &Player, hand: Hand, yaw: f32, pitch: f32) -> bool {
        if !player.may_build()
            || player.gamemode.load() != pumpkin_util::GameMode::Creative
            || player.has_item_cooldown(HANDHELD_WORLDSHAPER)
        {
            return false;
        }
        let stack = player.inventory.get_stack_in_hand(hand);
        if stack.item.registry_key != HANDHELD_WORLDSHAPER {
            return false;
        }
        if player.get_entity().is_sneaking() {
            // Client opens WorldshaperScreen; match its 10-tick cooldown.
            player.set_item_cooldown(HANDHELD_WORLDSHAPER, GUI_COOLDOWN_TICKS);
            return true;
        }

        let brush_params = mods::data_component_type_id(SHAPER_BRUSH_PARAMS)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::IntArray(arr) if arr.len() == 3 => Some((arr[0], arr[1], arr[2])),
                _ => None,
            });
        let Some(params) = brush_params else {
            player.send_system_message_raw(
                &TextComponent::translate("create.terrainzapper.shiftRightClickToSet", [])
                    .color_named(NamedColor::Red),
                true,
            );
            crate::mods::glue::play_named_sound(
                &player.world(),
                "create:deny",
                SoundCategory::Players,
                &player.get_entity().pos.load(),
                0.5,
                1.0,
                None,
            );
            return false;
        };

        let tool = mods::data_component_type_id(SHAPER_TOOL)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::String(s) => Some(TerrainTool::from_name(s)),
                _ => None,
            })
            .unwrap_or(TerrainTool::Fill);

        let chosen_state_opt = mods::data_component_type_id(SHAPER_BLOCK_USED)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::Int(id) => u32::try_from(*id).ok().map(BlockStateId::new_or_air),
                _ => None,
            });
        if tool.requires_selected_block() && chosen_state_opt.is_none() {
            player.send_system_message_raw(
                &TextComponent::translate("create.terrainzapper.leftClickToSet", [])
                    .color_named(NamedColor::Red),
                true,
            );
            return false;
        }
        let chosen_state = chosen_state_opt.unwrap_or(BlockStateId::AIR);

        let Some((hit_pos, hit_face, hit_vec)) = raycast_zapper(player, yaw, pitch) else {
            player.set_item_cooldown(HANDHELD_WORLDSHAPER, ZAP_COOLDOWN_TICKS);
            return true;
        };

        let brush = mods::data_component_type_id(SHAPER_BRUSH)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::String(s) => Some(TerrainBrush::from_name(s)),
                _ => None,
            })
            .unwrap_or(TerrainBrush::Cuboid);

        let placement = mods::data_component_type_id(SHAPER_PLACEMENT_OPTIONS)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::String(s) => Some(PlacementOption::from_name(s)),
                _ => None,
            })
            .unwrap_or(PlacementOption::Merged);

        let pattern = mods::data_component_type_id(PLACEMENT_PATTERN)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::String(s) => Some(PlacementPattern::from_name(s)),
                _ => None,
            })
            .unwrap_or(PlacementPattern::Solid);

        let offset = brush_offset(brush, params, hit_face, placement);
        let center = hit_pos.offset(offset.0);
        let world = player.world();
        let mut positions = collect_brush_positions(&world, brush, params, center, hit_face, tool);
        pattern.apply(&mut positions);

        // DynamicBrush redirects Overlay -> Place (since it already collected air above surface).
        let effective_tool = if matches!(brush, TerrainBrush::Surface | TerrainBrush::Cluster)
            && tool == TerrainTool::Overlay
        {
            TerrainTool::Place
        } else {
            tool
        };
        run_terrain_tool(&world, effective_tool, &positions, hit_face, chosen_state);

        let main_hand = matches!(hand, Hand::Right);
        let barrel = gun_barrel_vec(player, main_hand, Vector3::new(0.35, -0.1, 1.0));
        broadcast_beam_packet(player, barrel, main_hand, hit_vec);
        player.set_item_cooldown(HANDHELD_WORLDSHAPER, ZAP_COOLDOWN_TICKS);
        true
    }
}

impl ItemBehaviour for WorldshaperItem {
    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) {
        Self::activate(player, hand, yaw, pitch);
    }

    fn use_on_block(
        &self,
        _item: &mut ItemStack,
        player: &Player,
        _location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let (yaw, pitch) = player.rotation();
        let hand = if player.inventory.held_item().item.registry_key == HANDHELD_WORLDSHAPER {
            Hand::Right
        } else {
            Hand::Left
        };
        if Self::activate(player, hand, yaw, pitch) {
            BlockActionResult::Success
        } else {
            BlockActionResult::Pass
        }
    }

    fn can_mine(&self, _player: &Player) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brush_offsets_match_create_placement_options() {
        // Merged always returns zero offset.
        assert_eq!(
            brush_offset(
                TerrainBrush::Cuboid,
                (5, 5, 5),
                BlockDirection::Up,
                PlacementOption::Merged
            ),
            BlockPos::new(0, 0, 0)
        );
        // Cuboid 5x5x5 Attached on UP (+Y): (5 + 1) / 2 = +3.
        assert_eq!(
            brush_offset(
                TerrainBrush::Cuboid,
                (5, 5, 5),
                BlockDirection::Up,
                PlacementOption::Attached
            ),
            BlockPos::new(0, 3, 0)
        );
        // Sphere r=3 Attached on NORTH (-Z): (3 + 1 + 0) * 1 along NORTH -> -4 Z.
        assert_eq!(
            brush_offset(
                TerrainBrush::Sphere,
                (3, 0, 0),
                BlockDirection::North,
                PlacementOption::Attached
            ),
            BlockPos::new(0, 0, -4)
        );
        // Sphere r=3 Inserted on UP (+Y): (3 + 1 - 1) * -1 along UP -> -3 Y.
        assert_eq!(
            brush_offset(
                TerrainBrush::Sphere,
                (3, 0, 0),
                BlockDirection::Up,
                PlacementOption::Inserted
            ),
            BlockPos::new(0, -3, 0)
        );
    }

    #[test]
    fn placement_patterns_filter_positions() {
        let mut checkered = vec![BlockPos::new(0, 0, 0), BlockPos::new(1, 0, 0)];
        PlacementPattern::Checkered.apply(&mut checkered);
        assert_eq!(checkered, vec![BlockPos::new(1, 0, 0)]);

        let mut inv = vec![BlockPos::new(0, 0, 0), BlockPos::new(1, 0, 0)];
        PlacementPattern::InverseCheckered.apply(&mut inv);
        assert_eq!(inv, vec![BlockPos::new(0, 0, 0)]);
    }

    #[test]
    fn beam_packet_encodes_exact_50_byte_layout() {
        let bytes = encode_beam_packet(
            Vector3::new(1.0, 2.0, 3.0),
            true,
            false,
            Vector3::new(10.0, 20.0, 30.0),
        )
        .expect("encode");
        assert_eq!(bytes.len(), 24 + 1 + 1 + 24);
        assert_eq!(bytes[24], 1); // MAIN_HAND
        assert_eq!(bytes[25], 0); // self = false
    }
}
