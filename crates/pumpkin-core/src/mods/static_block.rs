//! Declarative JSON-driven behaviours for static modded blocks.
//!
//! Any block declared in a per-mod JSON (`mods/<mod_id>.json`) can attach a
//! `"behaviour"` object describing placement orientation, neighbor connections
//! (stairs, slabs, fences/walls/panes, sofas/benches, pillars, 2-block-tall
//! blocks), same-block extension on right-click, sitting, toggling, cycling,
//! bounce/fall damping, and redstone conduction without writing Rust or WASM.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data::armor_stand;
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId, FacingExt, HorizontalFacingExt, mods,
};
use pumpkin_protocol::java::client::play::Metadata;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::{BlockAccessor, BlockFlags};
use rand::RngExt;
use serde::Deserialize;

use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BonemealArgs, BrokenArgs, CanPlaceAtArgs, CanUpdateAtArgs,
    GetStateForNeighborUpdateArgs, NormalUseArgs, OnLandedUponArgs, OnNeighborUpdateArgs,
    OnPlaceArgs, PathComputationType, PlacedArgs, RandomTickArgs,
    UpdateEntityMovementAfterFallOnArgs, UseWithItemArgs, bounce_entity_after_fall, drop_loot,
    stop_vertical_movement_after_fall,
};
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::server::Server;
use crate::world::World;

/// Declarative behaviour metadata attached to a static block in a mod JSON.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StaticBlockBehaviourSpec {
    /// How `facing` is chosen on placement.
    pub facing: Option<FacingMode>,
    /// How `axis` is chosen on placement.
    pub axis: Option<AxisMode>,
    /// Choose `half` (`top`/`bottom`) from clicked face / cursor Y.
    pub half: bool,
    /// Waterlog on placement / fluid updates when the block has `waterlogged`.
    pub waterlogged: bool,
    /// Override `should_check_weak_power` (strong redstone conduction).
    pub redstone_conductor: Option<bool>,
    /// Structural shape / neighbor connection rule.
    pub shape: Option<ShapeMode>,
    /// Neighbour matchers for `horizontal_connect` / `six_way_connect`:
    /// `"same"`, `"solid"`, `"tag:<ns:path>"`, or `"<ns:block>"`.
    pub connect_to: Vec<String>,
    /// Property name for `row_connect` (default `"shape"`).
    pub row_property: Option<String>,
    /// Values `[single, left, right, middle]` for `row_connect`.
    pub row_values: Option<[String; 4]>,
    /// Property name for `vertical_connect` (default `"part"`).
    pub vertical_property: Option<String>,
    /// Values `[single, bottom, middle, top]` for `vertical_connect`.
    pub vertical_values: Option<[String; 4]>,
    /// Right-clicking with the same block extends along a direction.
    pub extend: Option<ExtendSpec>,
    /// Right-clicking seats the player on this block.
    pub sittable: Option<SittableSpec>,
    /// Right-clicking (and optionally redstone) toggles a boolean property.
    pub toggle: Option<ToggleSpec>,
    /// Right-clicking cycles through values of a property.
    pub cycle: Option<CycleSpec>,
    /// Vertical bounce multiplier on landing (like beds/cushions).
    pub bounce: Option<f64>,
    /// Fall damage multiplier on landing (`0.0` = no fall damage).
    pub fall_damage_multiplier: Option<f32>,
    /// Vanilla-like crop growth, farmland survival, and bonemeal rules.
    pub crop: Option<CropSpec>,
    /// Vanilla-like bush/garden soil survival rules.
    pub plant: Option<PlantSpec>,
}

impl StaticBlockBehaviourSpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facing.is_none()
            && self.axis.is_none()
            && !self.half
            && !self.waterlogged
            && self.redstone_conductor.is_none()
            && self.shape.is_none()
            && self.extend.is_none()
            && self.sittable.is_none()
            && self.toggle.is_none()
            && self.cycle.is_none()
            && self.bounce.is_none()
            && self.fall_damage_multiplier.is_none()
            && self.crop.is_none()
            && self.plant.is_none()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CropSpec {
    pub age_property: String,
    pub max_age: u8,
    pub soil: SoilKind,
    pub bonemeal_min: u8,
    pub bonemeal_max: u8,
    pub right_click_harvest: bool,
}

impl Default for CropSpec {
    fn default() -> Self {
        Self {
            age_property: "age".to_owned(),
            max_age: 7,
            soil: SoilKind::Farmland,
            bonemeal_min: 2,
            bonemeal_max: 5,
            right_click_harvest: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlantSpec {
    pub soil: SoilKind,
}

impl Default for PlantSpec {
    fn default() -> Self {
        Self {
            soil: SoilKind::Bush,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoilKind {
    #[default]
    Farmland,
    Dirt,
    Bush,
    SoulSand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FacingMode {
    /// Horizontal direction facing towards the player (furnaces, chairs).
    Horizontal,
    /// Horizontal direction facing away from the player (stairs, doors).
    HorizontalAway,
    /// Horizontal face the player clicked (wall-mounted blocks).
    HorizontalClicked,
    /// 6-way direction facing towards the player.
    All,
    /// 6-way direction facing away from the player.
    AllAway,
    /// 6-way clicked face (end rods, amethyst clusters).
    ClickedFace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisMode {
    /// Axis of the clicked block face (logs, pillars, chains).
    ClickedFace,
    /// Horizontal axis aligned with player facing (`x` or `z`).
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeMode {
    /// Vanilla stair `shape` (`straight`, `inner_left`, `inner_right`, `outer_left`, `outer_right`).
    Stairs,
    /// Vanilla slab `type` (`bottom`, `top`, `double`) with same-block merging.
    Slab,
    /// 4-way horizontal boolean properties (`north`, `south`, `east`, `west`).
    HorizontalConnect,
    /// 6-way boolean properties (`up`, `down`, `north`, `south`, `east`, `west`).
    SixWayConnect,
    /// Sofa/bench/counter row connection (`single`, `left`, `right`, `middle`) perpendicular to `facing`.
    RowConnect,
    /// Pillar/column vertical connection (`single`, `bottom`, `middle`, `top`).
    VerticalConnect,
    /// 2-block-tall block with `half=lower` and `half=upper`.
    Tall,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtendSpec {
    #[serde(default = "default_extend_direction")]
    pub direction: ExtendDirection,
    #[serde(default = "default_extend_max")]
    pub max_distance: u32,
}

const fn default_extend_direction() -> ExtendDirection {
    ExtendDirection::Down
}

const fn default_extend_max() -> u32 {
    16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtendDirection {
    Down,
    Up,
    Facing,
    OppositeFacing,
    Axis,
    Plane,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SittableSpec {
    #[serde(default = "default_seat_y")]
    pub y: f64,
    #[serde(default = "default_true")]
    pub rotate_with_facing: bool,
}

const fn default_seat_y() -> f64 {
    0.45
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleSpec {
    #[serde(default = "default_toggle_prop")]
    pub property: String,
    #[serde(default)]
    pub redstone: bool,
    pub open_sound: Option<String>,
    pub close_sound: Option<String>,
}

fn default_toggle_prop() -> String {
    "open".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CycleSpec {
    pub property: String,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub sneak_only: bool,
}

// ---------------------------------------------------------------------------
// Generic invisible marker seat entity (works on any client, no Create needed)
// ---------------------------------------------------------------------------

/// Invisible, zero-gravity marker armor stand that acts as a seat for any
/// JSON `sittable` block or WASM `seat-player` call.
pub struct StaticSeatEntity {
    entity: Entity,
    seat_pos: BlockPos,
    expected_block: BlockId,
}

impl StaticSeatEntity {
    fn riders(&self) -> Vec<Arc<dyn EntityBase>> {
        self.entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl EntityBase for StaticSeatEntity {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn init_data_tracker(&self) {
        self.entity.set_invisible(true);
        // Marker (16) | HideBasePlate (8) -> zero hitbox, invisible stand.
        self.entity
            .send_meta_data(&[Metadata::new(armor_stand::ARMOR_STAND_FLAGS, 24u8)], None);
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let world = self.entity.world.load();
        let still_there = world.get_block(&self.seat_pos).id == self.expected_block;
        if !still_there && let Some(seat) = world.get_entity_by_id(self.entity.entity_id) {
            self.entity.eject_passengers(&seat);
        }
        for passenger in self.riders() {
            if passenger.get_entity().is_removed() {
                self.entity
                    .remove_passenger_sync(passenger.get_entity().entity_id);
            }
        }
        if !still_there || self.riders().is_empty() {
            self.entity.remove();
        }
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

    fn get_gravity(&self) -> f64 {
        0.0
    }
}

/// Seats `player` on the block at `pos` at height `pos.y + y_offset` using a
/// generic invisible marker seat entity. Returns `false` if already occupied.
pub fn sit_player_on_block(
    world: &Arc<World>,
    pos: BlockPos,
    player: &Arc<Player>,
    y_offset: f64,
    yaw: Option<f32>,
) -> bool {
    // Reject if a seat already occupies this block.
    let occupied = world.entities.load().iter().any(|entity| {
        entity
            .cast_any()
            .downcast_ref::<StaticSeatEntity>()
            .is_some_and(|seat| seat.seat_pos == pos && !seat.riders().is_empty())
    });
    if occupied {
        return false;
    }

    let expected_block = world.get_block(&pos).id;
    let position = Vector3::new(
        f64::from(pos.0.x) + 0.5,
        f64::from(pos.0.y) + y_offset,
        f64::from(pos.0.z) + 0.5,
    );
    let entity = Entity::new(Arc::clone(world), position, &EntityType::ARMOR_STAND);
    entity.no_physics.store(true, Ordering::Relaxed);
    if let Some(yaw) = yaw {
        entity.set_rotation(yaw, 0.0);
    }
    let seat = Arc::new(StaticSeatEntity {
        entity,
        seat_pos: pos,
        expected_block,
    });
    world.spawn_entity(seat.clone());
    seat.get_entity()
        .add_passenger(seat.clone(), player.clone() as Arc<dyn EntityBase>);
    true
}

// ---------------------------------------------------------------------------
// Declarative BlockBehaviour runtime
// ---------------------------------------------------------------------------

/// `BlockBehaviour` driven entirely by a `StaticBlockBehaviourSpec` from JSON.
pub struct StaticBlockBehaviour {
    pub block: &'static Block,
    pub spec: StaticBlockBehaviourSpec,
}

impl StaticBlockBehaviour {
    #[must_use]
    pub const fn new(block: &'static Block, spec: StaticBlockBehaviourSpec) -> Self {
        Self { block, spec }
    }

    fn set_prop(block: &Block, state_id: BlockStateId, key: &str, value: &str) -> BlockStateId {
        let current = mods::state_props(state_id);
        if current.is_empty() || !current.iter().any(|(k, _)| *k == key) {
            return state_id;
        }
        let next: Vec<(&str, &str)> = current
            .iter()
            .map(|&(k, v)| if k == key { (k, value) } else { (k, v) })
            .collect();
        mods::state_with(block, &next).map_or(state_id, |s| s.id)
    }

    fn dir_name(dir: BlockDirection) -> &'static str {
        match dir {
            BlockDirection::Down => "down",
            BlockDirection::Up => "up",
            BlockDirection::North => "north",
            BlockDirection::South => "south",
            BlockDirection::West => "west",
            BlockDirection::East => "east",
        }
    }

    fn parse_dir(name: &str) -> Option<BlockDirection> {
        match name {
            "down" => Some(BlockDirection::Down),
            "up" => Some(BlockDirection::Up),
            "north" => Some(BlockDirection::North),
            "south" => Some(BlockDirection::South),
            "west" => Some(BlockDirection::West),
            "east" => Some(BlockDirection::East),
            _ => None,
        }
    }

    fn dir_to_yaw(dir: BlockDirection) -> f32 {
        match dir {
            BlockDirection::South => 0.0,
            BlockDirection::West => 90.0,
            BlockDirection::North => 180.0,
            BlockDirection::East => 270.0,
            _ => 0.0,
        }
    }

    fn rotate_cw(dir: BlockDirection) -> BlockDirection {
        match dir {
            BlockDirection::North => BlockDirection::East,
            BlockDirection::East => BlockDirection::South,
            BlockDirection::South => BlockDirection::West,
            BlockDirection::West => BlockDirection::North,
            other => other,
        }
    }

    fn rotate_ccw(dir: BlockDirection) -> BlockDirection {
        match dir {
            BlockDirection::North => BlockDirection::West,
            BlockDirection::West => BlockDirection::South,
            BlockDirection::South => BlockDirection::East,
            BlockDirection::East => BlockDirection::North,
            other => other,
        }
    }

    fn is_connectable(&self, world: &World, pos: BlockPos, dir: BlockDirection) -> bool {
        let neighbor_pos = pos.offset(dir.to_offset());
        let (neighbor_block, neighbor_state) = world.get_block_and_state(&neighbor_pos);
        if self.spec.connect_to.is_empty() {
            return neighbor_block.id == self.block.id
                || neighbor_state.is_side_solid(dir.opposite());
        }
        self.spec.connect_to.iter().any(|rule| match rule.as_str() {
            "same" => neighbor_block.id == self.block.id,
            "solid" => neighbor_state.is_side_solid(dir.opposite()),
            tag if tag.starts_with("tag:") => {
                let tag_name = &tag[4..];
                mods::block_has_tag(neighbor_block, tag_name)
            }
            exact => neighbor_block.name == exact,
        })
    }

    fn apply_connections(
        &self,
        world: &World,
        pos: BlockPos,
        mut state_id: BlockStateId,
    ) -> BlockStateId {
        match self.spec.shape {
            Some(ShapeMode::Stairs) => {
                let shape = compute_stair_shape(self.block, world, pos, state_id);
                state_id = Self::set_prop(self.block, state_id, "shape", shape);
            }
            Some(ShapeMode::HorizontalConnect) => {
                for dir in [
                    BlockDirection::North,
                    BlockDirection::South,
                    BlockDirection::East,
                    BlockDirection::West,
                ] {
                    let connected = self.is_connectable(world, pos, dir);
                    state_id = Self::set_prop(
                        self.block,
                        state_id,
                        Self::dir_name(dir),
                        if connected { "true" } else { "false" },
                    );
                }
            }
            Some(ShapeMode::SixWayConnect) => {
                for dir in [
                    BlockDirection::Up,
                    BlockDirection::Down,
                    BlockDirection::North,
                    BlockDirection::South,
                    BlockDirection::East,
                    BlockDirection::West,
                ] {
                    let connected = self.is_connectable(world, pos, dir);
                    state_id = Self::set_prop(
                        self.block,
                        state_id,
                        Self::dir_name(dir),
                        if connected { "true" } else { "false" },
                    );
                }
            }
            Some(ShapeMode::RowConnect) => {
                let facing = mods::state_prop(state_id, "facing")
                    .and_then(Self::parse_dir)
                    .unwrap_or(BlockDirection::North);
                let left_dir = Self::rotate_ccw(facing);
                let right_dir = Self::rotate_cw(facing);
                let matches = |dir: BlockDirection| {
                    let npos = pos.offset(dir.to_offset());
                    let (nb, ns) = world.get_block_and_state(&npos);
                    if nb.id != self.block.id {
                        return false;
                    }
                    match mods::state_prop(state_id, "facing") {
                        Some(f) => mods::state_prop(ns.id, "facing") == Some(f),
                        None => true,
                    }
                };
                let left = matches(left_dir);
                let right = matches(right_dir);
                let prop = self.spec.row_property.as_deref().unwrap_or("shape");
                let defaults = ["single", "left", "right", "middle"];
                let val = match (left, right) {
                    (false, false) => self
                        .spec
                        .row_values
                        .as_ref()
                        .map_or(defaults[0], |v| v[0].as_str()),
                    (false, true) => self
                        .spec
                        .row_values
                        .as_ref()
                        .map_or(defaults[1], |v| v[1].as_str()),
                    (true, false) => self
                        .spec
                        .row_values
                        .as_ref()
                        .map_or(defaults[2], |v| v[2].as_str()),
                    (true, true) => self
                        .spec
                        .row_values
                        .as_ref()
                        .map_or(defaults[3], |v| v[3].as_str()),
                };
                state_id = Self::set_prop(self.block, state_id, prop, val);
            }
            Some(ShapeMode::VerticalConnect) => {
                let below = world.get_block(&pos.down()).id == self.block.id;
                let above = world.get_block(&pos.up()).id == self.block.id;
                let prop = self.spec.vertical_property.as_deref().unwrap_or("part");
                let defaults = ["single", "bottom", "middle", "top"];
                let val = match (below, above) {
                    (false, false) => self
                        .spec
                        .vertical_values
                        .as_ref()
                        .map_or(defaults[0], |v| v[0].as_str()),
                    (false, true) => self
                        .spec
                        .vertical_values
                        .as_ref()
                        .map_or(defaults[1], |v| v[1].as_str()),
                    (true, true) => self
                        .spec
                        .vertical_values
                        .as_ref()
                        .map_or(defaults[2], |v| v[2].as_str()),
                    (true, false) => self
                        .spec
                        .vertical_values
                        .as_ref()
                        .map_or(defaults[3], |v| v[3].as_str()),
                };
                state_id = Self::set_prop(self.block, state_id, prop, val);
            }
            Some(ShapeMode::Slab | ShapeMode::Tall) | None => {}
        }
        state_id
    }

    fn try_extend(&self, args: &mut UseWithItemArgs<'_>) -> Option<BlockActionResult> {
        let extend = self.spec.extend.as_ref()?;
        if args.item_stack.item.id != self.block.item_id {
            return None;
        }
        let current = args.world.get_block_state(args.position);
        let dir = match extend.direction {
            ExtendDirection::Down => BlockDirection::Down,
            ExtendDirection::Up => BlockDirection::Up,
            ExtendDirection::Facing => mods::state_prop(current.id, "facing")
                .and_then(Self::parse_dir)
                .unwrap_or(BlockDirection::Up),
            ExtendDirection::OppositeFacing => mods::state_prop(current.id, "facing")
                .and_then(Self::parse_dir)
                .map_or(BlockDirection::Down, |dir| dir.opposite()),
            ExtendDirection::Axis => match mods::state_prop(current.id, "axis") {
                Some("x") => {
                    if args.hit.cursor_pos.x < 0.5 {
                        BlockDirection::West
                    } else {
                        BlockDirection::East
                    }
                }
                Some("z") => {
                    if args.hit.cursor_pos.z < 0.5 {
                        BlockDirection::North
                    } else {
                        BlockDirection::South
                    }
                }
                _ => {
                    if args.hit.cursor_pos.y < 0.5 {
                        BlockDirection::Down
                    } else {
                        BlockDirection::Up
                    }
                }
            },
            ExtendDirection::Plane => *args.hit.face,
        };

        let offset = dir.to_offset();
        let mut cursor = *args.position;
        for _ in 0..extend.max_distance {
            cursor = cursor.offset(offset);
            let (blk, st) = args.world.get_block_and_state(&cursor);
            if blk.id == self.block.id {
                continue;
            }
            if st.is_air() || st.replaceable() {
                let mut placed_state = current.id;
                if self.spec.waterlogged {
                    let in_water = blk.id == Block::WATER.id;
                    placed_state = Self::set_prop(
                        self.block,
                        placed_state,
                        "waterlogged",
                        if in_water { "true" } else { "false" },
                    );
                }
                placed_state = self.apply_connections(args.world, cursor, placed_state);
                args.world
                    .set_block_state(&cursor, placed_state, BlockFlags::NOTIFY_ALL);
                if args.player.gamemode.load() != GameMode::Creative {
                    args.item_stack.decrement(1);
                }
                return Some(BlockActionResult::Success);
            }
            break;
        }
        None
    }

    fn try_toggle(&self, world: &Arc<World>, pos: BlockPos) -> Option<BlockActionResult> {
        let toggle = self.spec.toggle.as_ref()?;
        let state = world.get_block_state(&pos);
        let cur = mods::state_prop(state.id, &toggle.property)?;
        let next_open = cur != "true";
        let next_val = if next_open { "true" } else { "false" };
        let next = Self::set_prop(self.block, state.id, &toggle.property, next_val);
        if next == state.id {
            return None;
        }
        world.set_block_state(&pos, next, BlockFlags::NOTIFY_ALL);
        if self.spec.shape == Some(ShapeMode::Tall) {
            let other_pos = match mods::state_prop(state.id, "half") {
                Some("lower") => Some(pos.up()),
                Some("upper") => Some(pos.down()),
                _ => None,
            };
            if let Some(other_pos) = other_pos {
                let (other_blk, other_st) = world.get_block_and_state(&other_pos);
                if other_blk.id == self.block.id {
                    let other_next =
                        Self::set_prop(self.block, other_st.id, &toggle.property, next_val);
                    world.set_block_state(&other_pos, other_next, BlockFlags::NOTIFY_ALL);
                }
            }
        }
        let sound_name = if next_open {
            toggle.open_sound.as_deref()
        } else {
            toggle.close_sound.as_deref()
        };
        let sound = sound_name
            .and_then(|s| Sound::from_name(s.strip_prefix("minecraft:").unwrap_or(s)))
            .unwrap_or(if next_open {
                Sound::BlockWoodenDoorOpen
            } else {
                Sound::BlockWoodenDoorClose
            });
        world.play_sound(sound, SoundCategory::Blocks, &pos.to_f64());
        Some(BlockActionResult::Success)
    }

    fn try_cycle(
        &self,
        world: &Arc<World>,
        pos: BlockPos,
        sneaking: bool,
    ) -> Option<BlockActionResult> {
        let cycle = self.spec.cycle.as_ref()?;
        if cycle.sneak_only && !sneaking {
            return None;
        }
        let state = world.get_block_state(&pos);
        let cur = mods::state_prop(state.id, &cycle.property)?;
        let values: Vec<&str> = if cycle.values.is_empty() {
            let mut seen = Vec::new();
            for st in self.block.states {
                if let Some(v) = mods::state_prop(st.id, &cycle.property)
                    && !seen.contains(&v)
                {
                    seen.push(v);
                }
            }
            seen
        } else {
            cycle.values.iter().map(String::as_str).collect()
        };
        if values.len() < 2 {
            return None;
        }
        let idx = values.iter().position(|&v| v == cur)?;
        let next_val = values[(idx + 1) % values.len()];
        let next = Self::set_prop(self.block, state.id, &cycle.property, next_val);
        if next == state.id {
            return None;
        }
        world.set_block_state(&pos, next, BlockFlags::NOTIFY_ALL);
        Some(BlockActionResult::Success)
    }

    fn soil_kind(&self) -> Option<SoilKind> {
        if let Some(crop) = &self.spec.crop {
            Some(crop.soil)
        } else {
            self.spec.plant.as_ref().map(|plant| plant.soil)
        }
    }

    fn can_survive_on_soil(&self, accessor: &dyn BlockAccessor, pos: &BlockPos) -> bool {
        let Some(soil) = self.soil_kind() else {
            return true;
        };
        let below = accessor.get_block(&pos.down());
        match soil {
            SoilKind::Farmland => below == &Block::FARMLAND,
            SoilKind::Dirt => {
                below == &Block::FARMLAND || below.has_tag(&tag::Block::MINECRAFT_DIRT)
            }
            SoilKind::Bush => {
                below == &Block::FARMLAND
                    || below.has_tag(&tag::Block::MINECRAFT_DIRT)
                    || below.has_tag(&tag::Block::MINECRAFT_SAND)
            }
            SoilKind::SoulSand => below == &Block::SOUL_SAND,
        }
    }

    fn crop_age(crop: &CropSpec, state_id: BlockStateId) -> Option<u8> {
        mods::state_prop(state_id, &crop.age_property)?
            .parse::<u8>()
            .ok()
    }

    fn set_crop_age(&self, crop: &CropSpec, state_id: BlockStateId, age: u8) -> BlockStateId {
        let val = age.min(crop.max_age).to_string();
        Self::set_prop(self.block, state_id, &crop.age_property, &val)
    }
}

fn compute_stair_shape(
    block: &Block,
    world: &World,
    pos: BlockPos,
    state_id: BlockStateId,
) -> &'static str {
    let Some(facing) =
        mods::state_prop(state_id, "facing").and_then(StaticBlockBehaviour::parse_dir)
    else {
        return "straight";
    };
    let half = mods::state_prop(state_id, "half").unwrap_or("bottom");
    let same_half_stair = |neighbor_pos: BlockPos| -> Option<BlockDirection> {
        let (nb, ns) = world.get_block_and_state(&neighbor_pos);
        if nb.id != block.id {
            return None;
        }
        if mods::state_prop(ns.id, "half") != Some(half) {
            return None;
        }
        mods::state_prop(ns.id, "facing").and_then(StaticBlockBehaviour::parse_dir)
    };
    let different_orientation = |offset: BlockDirection| -> bool {
        let (nb, ns) = world.get_block_and_state(&pos.offset(offset.to_offset()));
        nb.id != block.id
            || mods::state_prop(ns.id, "facing") != Some(StaticBlockBehaviour::dir_name(facing))
            || mods::state_prop(ns.id, "half") != Some(half)
    };

    if let Some(front_facing) = same_half_stair(pos.offset(facing.to_offset()))
        && front_facing.to_axis() != facing.to_axis()
        && different_orientation(front_facing.opposite())
    {
        return if front_facing == StaticBlockBehaviour::rotate_ccw(facing) {
            "outer_left"
        } else {
            "outer_right"
        };
    }
    if let Some(back_facing) = same_half_stair(pos.offset(facing.opposite().to_offset()))
        && back_facing.to_axis() != facing.to_axis()
        && different_orientation(back_facing)
    {
        return if back_facing == StaticBlockBehaviour::rotate_ccw(facing) {
            "inner_left"
        } else {
            "inner_right"
        };
    }
    "straight"
}

impl BlockBehaviour for StaticBlockBehaviour {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        if !self.can_survive_on_soil(args.block_accessor, args.position) {
            return false;
        }
        if self.spec.shape == Some(ShapeMode::Tall) {
            let above = args.block_accessor.get_block_state(&args.position.up());
            return above.is_air() || above.replaceable();
        }
        true
    }

    fn is_valid_bonemeal_target(&self, args: BonemealArgs<'_>) -> bool {
        let Some(crop) = &self.spec.crop else {
            return false;
        };
        let state_id = args.world.get_block_state_id(args.position);
        Self::crop_age(crop, state_id).is_some_and(|age| age < crop.max_age)
    }

    fn perform_bonemeal(&self, args: BonemealArgs<'_>) {
        let Some(crop) = &self.spec.crop else {
            return;
        };
        let state_id = args.world.get_block_state_id(args.position);
        let Some(age) = Self::crop_age(crop, state_id) else {
            return;
        };
        if age >= crop.max_age {
            return;
        }
        let low = crop.bonemeal_min.min(crop.bonemeal_max);
        let high = crop.bonemeal_min.max(crop.bonemeal_max);
        let delta = rand::rng().random_range(low..=high);
        let next = self.set_crop_age(crop, state_id, age.saturating_add(delta));
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_LISTENERS);
        }
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let Some(crop) = &self.spec.crop else {
            return;
        };
        let (block, state_id) = args.world.get_block_and_state_id(args.position);
        let Some(age) = Self::crop_age(crop, state_id) else {
            return;
        };
        if age >= crop.max_age {
            return;
        }
        let moisture = crate::block::blocks::plant::crop::get_available_moisture(
            args.world,
            args.position,
            block,
        );
        if rand::rng().random_range(0..=(25.0 / moisture).floor() as i64) == 0 {
            let new_state_id = self.set_crop_age(crop, state_id, age + 1);
            if let Some(server) = args.world.server.upgrade() {
                let mut event = crate::plugin::api::events::block::block_grow::BlockGrowEvent::new(
                    args.world.clone(),
                    block,
                    state_id,
                    block,
                    new_state_id,
                    *args.position,
                );
                server.plugin_manager.fire_blocking(&server, &mut event);
                if event.cancelled {
                    return;
                }
                args.world.set_block_state(
                    args.position,
                    event.new_state_id,
                    BlockFlags::NOTIFY_LISTENERS,
                );
            } else {
                args.world.set_block_state(
                    args.position,
                    new_state_id,
                    BlockFlags::NOTIFY_LISTENERS,
                );
            }
        }
    }

    fn can_update_at(&self, args: CanUpdateAtArgs<'_>) -> bool {
        if self.spec.shape != Some(ShapeMode::Slab) {
            return false;
        }
        let slab_type = mods::state_prop(args.state_id, "type");
        match slab_type {
            Some("bottom") => {
                args.direction == BlockDirection::Up
                    || (args.direction != BlockDirection::Down
                        && args.use_item_on.cursor_pos.y > 0.5)
            }
            Some("top") => {
                args.direction == BlockDirection::Down
                    || (args.direction != BlockDirection::Up
                        && args.use_item_on.cursor_pos.y <= 0.5)
            }
            _ => false,
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut state_id = args.block.default_state.id;

        if self.spec.shape == Some(ShapeMode::Slab) {
            let (existing_blk, existing_st) = args.world.get_block_and_state(args.position);
            if existing_blk.id == self.block.id
                && mods::state_prop(existing_st.id, "type") != Some("double")
            {
                state_id = Self::set_prop(self.block, existing_st.id, "type", "double");
                state_id = Self::set_prop(self.block, state_id, "waterlogged", "false");
                return state_id;
            }
            let top = args.direction == BlockDirection::Down
                || (args.direction != BlockDirection::Up && args.use_item_on.cursor_pos.y > 0.5);
            state_id = Self::set_prop(
                self.block,
                state_id,
                "type",
                if top { "top" } else { "bottom" },
            );
        }

        if let Some(facing_mode) = self.spec.facing {
            let player_horiz = args.player.living_entity.entity.get_horizontal_facing();
            let player_full = args.player.living_entity.entity.get_facing();
            let dir = match facing_mode {
                FacingMode::Horizontal => player_horiz.to_block_direction().opposite(),
                FacingMode::HorizontalAway => player_horiz.to_block_direction(),
                FacingMode::HorizontalClicked => {
                    if args.direction.is_horizontal() {
                        args.direction
                    } else {
                        player_horiz.to_block_direction().opposite()
                    }
                }
                FacingMode::All => player_full.to_block_direction().opposite(),
                FacingMode::AllAway => player_full.to_block_direction(),
                FacingMode::ClickedFace => args.direction,
            };
            state_id = Self::set_prop(self.block, state_id, "facing", Self::dir_name(dir));
        }

        if let Some(axis_mode) = self.spec.axis {
            let axis = match axis_mode {
                AxisMode::ClickedFace => match args.direction.to_axis() {
                    pumpkin_data::block_properties::Axis::X => "x",
                    pumpkin_data::block_properties::Axis::Y => "y",
                    pumpkin_data::block_properties::Axis::Z => "z",
                },
                AxisMode::Horizontal => match args
                    .player
                    .living_entity
                    .entity
                    .get_horizontal_facing()
                    .to_block_direction()
                    .to_axis()
                {
                    pumpkin_data::block_properties::Axis::X => "x",
                    _ => "z",
                },
            };
            state_id = Self::set_prop(self.block, state_id, "axis", axis);
        }

        if self.spec.half {
            let top = args.direction == BlockDirection::Down
                || (args.direction != BlockDirection::Up && args.use_item_on.cursor_pos.y > 0.5);
            state_id = Self::set_prop(
                self.block,
                state_id,
                "half",
                if top { "top" } else { "bottom" },
            );
        }

        if self.spec.shape == Some(ShapeMode::Tall) {
            state_id = Self::set_prop(self.block, state_id, "half", "lower");
        }

        if self.spec.waterlogged {
            let in_water = args.replacing.water_source();
            state_id = Self::set_prop(
                self.block,
                state_id,
                "waterlogged",
                if in_water { "true" } else { "false" },
            );
        }

        self.apply_connections(args.world, *args.position, state_id)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if self.spec.shape == Some(ShapeMode::Tall)
            && mods::state_prop(args.state_id, "half") == Some("lower")
        {
            let upper = Self::set_prop(self.block, args.state_id, "half", "upper");
            args.world
                .set_block_state(&args.position.up(), upper, BlockFlags::NOTIFY_ALL);
        }
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        if self.spec.shape == Some(ShapeMode::Tall) {
            let other = match mods::state_prop(args.state.id, "half") {
                Some("lower") => Some(args.position.up()),
                Some("upper") => Some(args.position.down()),
                _ => None,
            };
            if let Some(other_pos) = other
                && args.world.get_block(&other_pos).id == self.block.id
            {
                args.world.set_block_state(
                    &other_pos,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if self.soil_kind().is_some() && !self.can_survive_on_soil(args.world, args.position) {
            return Block::AIR.default_state.id;
        }
        if self.spec.shape == Some(ShapeMode::Tall) {
            let expected_other = match mods::state_prop(args.state_id, "half") {
                Some("lower") if args.direction == BlockDirection::Up => Some(args.position.up()),
                Some("upper") if args.direction == BlockDirection::Down => {
                    Some(args.position.down())
                }
                _ => None,
            };
            if let Some(other_pos) = expected_other
                && args.world.get_block(&other_pos).id != self.block.id
            {
                return Block::AIR.default_state.id;
            }
        }
        self.apply_connections(args.world, *args.position, args.state_id)
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if let Some(toggle) = self.spec.toggle.as_ref()
            && toggle.redstone
        {
            let state = args.world.get_block_state(args.position);
            let powered = crate::block::blocks::redstone::block_receives_redstone_power(
                args.world,
                args.position,
            );
            let want = if powered { "true" } else { "false" };
            if mods::state_prop(state.id, &toggle.property) != Some(want) {
                let next = Self::set_prop(self.block, state.id, &toggle.property, want);
                if next != state.id {
                    args.world
                        .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                }
            }
        }
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        if let Some(result) = self.try_extend(&mut args) {
            return result;
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(crop) = &self.spec.crop
            && crop.right_click_harvest
        {
            let state = args.world.get_block_state(args.position);
            if Self::crop_age(crop, state.id) == Some(crop.max_age) {
                let params = crate::world::loot::LootContextParameters {
                    block_state: Some(state),
                    position: Some(args.position.to_f64()),
                    ..Default::default()
                };
                drop_loot(args.world, self.block, args.position, false, &params);
                let reset = self.set_crop_age(crop, state.id, 0);
                args.world
                    .set_block_state(args.position, reset, BlockFlags::NOTIFY_ALL);
                return BlockActionResult::Success;
            }
        }
        let sneaking = args.player.get_entity().sneaking.load(Ordering::Relaxed);
        if let Some(result) = self.try_cycle(args.world, *args.position, sneaking) {
            return result;
        }
        if !sneaking && let Some(result) = self.try_toggle(args.world, *args.position) {
            return result;
        }
        if !sneaking && let Some(seat) = self.spec.sittable.as_ref() {
            let state = args.world.get_block_state(args.position);
            let yaw = if seat.rotate_with_facing {
                mods::state_prop(state.id, "facing")
                    .and_then(Self::parse_dir)
                    .map(Self::dir_to_yaw)
            } else {
                None
            };
            if sit_player_on_block(args.world, *args.position, args.player, seat.y, yaw) {
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::Pass
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        let multiplier = self.spec.fall_damage_multiplier.unwrap_or(1.0);
        if let Some(living) = args.entity.get_living_entity() {
            living.handle_fall_damage(args.entity, args.fall_distance, multiplier);
        }
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        if let Some(bounce) = self.spec.bounce {
            bounce_entity_after_fall(args.entity, bounce);
        } else {
            stop_vertical_movement_after_fall(args.entity);
        }
    }

    fn should_check_weak_power(&self, state: &BlockState) -> bool {
        self.spec
            .redstone_conductor
            .unwrap_or_else(|| state.is_solid_block())
    }

    fn is_pathfindable(&self, state: &BlockState, computation_type: PathComputationType) -> bool {
        match computation_type {
            PathComputationType::Water => state.is_waterlogged(),
            PathComputationType::Land | PathComputationType::Air => !state.is_full_cube(),
        }
    }
}
