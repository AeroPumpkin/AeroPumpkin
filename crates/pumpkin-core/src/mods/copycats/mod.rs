//! Native server port of Create: Copycats+ (`copycats`).
//!
//! Implements single-material and multi-state copycat block entities,
//! placement/stacking for all 45 Copycats+ blocks (boards, bytes, byte panels,
//! slabs, stairs, layers, half layers, slices, slopes, beams, fences, walls,
//! panes, ladders, buttons, pressure plates, fence gates, trapdoors, doors,
//! sliding/folding doors, shafts, cogwheels, fluid pipes), material painting
//! and wrench clearing, and `copycat_box` / `copycat_catwalk` item placement.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::block_properties::Axis;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, HorizontalFacingExt, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, BrokenArgs, CanPlaceAtArgs, EmitsRedstonePowerArgs,
    GetRedstonePowerArgs, GetStateForNeighborUpdateArgs, NormalUseArgs, OnNeighborUpdateArgs,
    OnPlaceArgs, OnStateReplacedArgs, PlacedArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::contraption::axis_name;
use crate::mods::create::contraption::entity::{block_state_to_nbt, nbt_to_block_state};
use crate::mods::create::decoration::{
    bool_str, direction_name, facing_of, flag, set_flag, set_prop, set_props,
    set_sliding_door_open, sliding_door_hinge, sliding_door_partner,
};
use crate::mods::create::kinetics::{self, KineticCell, KineticData, KineticEntity};
use crate::mods::create::wrench;
use crate::world::World;

pub const MOD_ID: &str = "copycats";

pub const BE_COPYCAT: &str = "copycats:copycat";
pub const BE_MULTISTATE: &str = "copycats:multistate_copycat";
pub const BE_SLIDING_DOOR: &str = "copycats:copycat_sliding_door";
pub const BE_SHAFT: &str = "copycats:copycat_shaft";
pub const BE_COGWHEEL: &str = "copycats:copycat_cogwheel";
pub const BE_FLUID_PIPE: &str = "copycats:copycat_fluid_pipe";
pub const BE_GLASS_FLUID_PIPE: &str = "copycats:copycat_glass_fluid_pipe";

const COPYCAT_BASE: &str = "create:copycat_base";

const SINGLE_BLOCKS: &[&str] = &[
    "copycats:copycat_block",
    "copycats:copycat_beam",
    "copycats:copycat_wooden_button",
    "copycats:copycat_stone_button",
    "copycats:copycat_fence",
    "copycats:copycat_fence_gate",
    "copycats:copycat_ghost_block",
    "copycats:copycat_half_panel",
    "copycats:copycat_ladder",
    "copycats:copycat_layer",
    "copycats:copycat_wooden_pressure_plate",
    "copycats:copycat_stone_pressure_plate",
    "copycats:copycat_heavy_weighted_pressure_plate",
    "copycats:copycat_light_weighted_pressure_plate",
    "copycats:copycat_slice",
    "copycats:copycat_corner_slice",
    "copycats:copycat_stairs",
    "copycats:copycat_vertical_stairs",
    "copycats:copycat_trapdoor",
    "copycats:copycat_iron_trapdoor",
    "copycats:copycat_vertical_slice",
    "copycats:copycat_vertical_step",
    "copycats:copycat_wall",
    "copycats:copycat_slope",
    "copycats:copycat_vertical_slope",
    "copycats:copycat_slope_layer",
    "copycats:copycat_door",
    "copycats:copycat_iron_door",
    "copycats:copycat_pane",
    "copycats:copycat_flat_pane",
];

const MULTISTATE_BLOCKS: &[&str] = &[
    "copycats:copycat_board",
    "copycats:copycat_byte",
    "copycats:copycat_byte_panel",
    "copycats:copycat_half_layer",
    "copycats:copycat_vertical_half_layer",
    "copycats:copycat_stacked_half_layer",
    "copycats:copycat_slab",
];

const HINGED_DOOR_BLOCKS: &[&str] = &["copycats:copycat_door", "copycats:copycat_iron_door"];

const SLIDING_DOOR_BLOCKS: &[&str] = &[
    "copycats:copycat_sliding_door",
    "copycats:copycat_folding_door",
];

fn is_copycat_door_name(name: &str) -> bool {
    HINGED_DOOR_BLOCKS.contains(&name) || SLIDING_DOOR_BLOCKS.contains(&name)
}

const KINETIC_BLOCKS: &[&str] = &[
    "copycats:copycat_shaft",
    "copycats:copycat_cogwheel",
    "copycats:copycat_large_cogwheel",
];

const PIPE_BLOCKS: &[&str] = &[
    "copycats:copycat_fluid_pipe",
    "copycats:copycat_glass_fluid_pipe",
];

fn default_material() -> BlockStateId {
    Block::from_registry_key(COPYCAT_BASE)
        .map_or(Block::AIR.default_state.id, |b| b.default_state.id)
}

fn is_custom_material(state: BlockStateId) -> bool {
    let name = Block::from_state_id(state).name;
    name != COPYCAT_BASE
        && name != "copycats:copycat_base"
        && name != "air"
        && name != "minecraft:air"
}

fn is_paintable_material_for(block_name: &str, slot: Option<&str>, mat_block: &Block) -> bool {
    if mat_block.name.starts_with("create:copycat_")
        || mat_block.name.starts_with("copycats:")
        || mods::block_has_tag(mat_block, "create:copycat_deny")
    {
        return false;
    }
    // `CopycatShaftBlock` and `CopycatCogWheelBlock.getAcceptedBlockState`:
    // brackets are rejected; shafts paint shaft slots; non-copycat cogwheels
    // paint matching-size cogwheel slots.
    if KINETIC_BLOCKS.contains(&block_name) {
        if mat_block.name.ends_with("_bracket") {
            return false;
        }
        let is_shaft = matches!(
            mat_block.name,
            "create:shaft" | "create:powered_shaft" | "simulated:auger_shaft"
        );
        if is_shaft {
            return block_name == "copycats:copycat_shaft" || slot == Some("shaft");
        }
        let is_small_cog = matches!(mat_block.name, "create:cogwheel" | "simulated:auger_cog")
            || crate::mods::dndecor::is_small_cogwheel(mat_block.name);
        let is_large_cog = mat_block.name == "create:large_cogwheel"
            || crate::mods::dndecor::is_large_cogwheel(mat_block.name);
        if is_small_cog || is_large_cog {
            if block_name == "copycats:copycat_cogwheel" {
                return slot == Some("cogwheel") && is_small_cog;
            }
            if block_name == "copycats:copycat_large_cogwheel" {
                return slot == Some("cogwheel") && is_large_cog;
            }
            return false;
        }
    }
    if PIPE_BLOCKS.contains(&block_name) && mat_block.name.ends_with("_bracket") {
        return false;
    }
    if HINGED_DOOR_BLOCKS.contains(&block_name)
        && (mat_block.name.ends_with("_door") || mods::block_has_tag(mat_block, "minecraft:doors"))
    {
        return true;
    }
    mat_block.default_state.is_full_cube() || mat_block.default_state.is_solid()
}

// ---------------------------------------------------------------------------
// Single-material Copycat BlockEntity (`copycats:copycat`, doors, pipes).
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SingleMaterial {
    material: BlockStateId,
    consumed: ItemStack,
    enable_ct: bool,
}

impl Default for SingleMaterial {
    fn default() -> Self {
        Self {
            material: default_material(),
            consumed: ItemStack::EMPTY.clone(),
            enable_ct: true,
        }
    }
}

pub struct CopycatsBlockEntity {
    kind: &'static str,
    position: BlockPos,
    data: Mutex<SingleMaterial>,
    flow: Mutex<crate::mods::create::fluids::pipe::PipeFlowVisual>,
    has_visual: AtomicBool,
}

impl CopycatsBlockEntity {
    #[must_use]
    pub fn new(kind: &'static str, position: BlockPos) -> Self {
        Self {
            kind,
            position,
            data: Mutex::new(SingleMaterial::default()),
            flow: Mutex::new(crate::mods::create::fluids::pipe::PipeFlowVisual::default()),
            has_visual: AtomicBool::new(false),
        }
    }

    pub(in crate::mods) fn note_flow(
        &self,
        world: &Arc<World>,
        fluid: &crate::mods::create::fluids::FluidStack,
        inbound: Option<BlockDirection>,
        outbound: Option<BlockDirection>,
        pressure: f32,
    ) {
        if !matches!(self.kind, BE_FLUID_PIPE | BE_GLASS_FLUID_PIPE) {
            return;
        }
        self.has_visual.store(true, Ordering::Relaxed);
        let changed = self
            .flow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(fluid, inbound, outbound, pressure);
        if changed {
            self.sync(world);
        }
    }

    #[must_use]
    pub fn read(kind: &'static str, nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(kind, position);
        let mut d = be
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.enable_ct = nbt.get_bool("EnableCT").unwrap_or(true);
        if let Some(mat) = nbt.get_compound("Material")
            && let Some(state) = nbt_to_block_state(mat)
        {
            d.material = state;
            if let Some(item) = nbt.get_compound("Item")
                && let Some(stack) = ItemStack::read_item_stack(item)
            {
                d.consumed = stack;
            }
        }
        drop(d);
        be
    }

    fn has_custom_material(&self) -> bool {
        let d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        is_custom_material(d.material)
    }

    fn clear_material(&self, world: &Arc<World>) -> ItemStack {
        let mut d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = std::mem::replace(&mut d.consumed, ItemStack::EMPTY.clone());
        d.material = default_material();
        drop(d);
        self.sync(world);
        prev
    }

    fn set_material(&self, world: &Arc<World>, mat: BlockStateId, item: ItemStack) {
        let mut d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.material = mat;
        d.consumed = item;
        drop(d);
        self.sync(world);
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for CopycatsBlockEntity {
    fn resource_location(&self) -> &'static str {
        self.kind
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn needs_tick(&self) -> bool {
        self.has_visual.load(Ordering::Relaxed)
    }

    fn tick(&self, world: &Arc<World>) {
        if !matches!(self.kind, BE_FLUID_PIPE | BE_GLASS_FLUID_PIPE) {
            self.has_visual.store(false, Ordering::Relaxed);
            return;
        }
        let cleared = self
            .flow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tick();
        if cleared {
            self.has_visual.store(false, Ordering::Relaxed);
            self.sync(world);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut item = NbtCompound::new();
        if !d.consumed.is_empty() {
            d.consumed.write_item_stack(&mut item);
        }
        nbt.put_compound("Item", item);
        nbt.put_bool("EnableCT", d.enable_ct);
        if let NbtTag::Compound(mat) = block_state_to_nbt(d.material) {
            nbt.put_compound("Material", mat);
        }
        drop(d);
        if matches!(self.kind, BE_FLUID_PIPE | BE_GLASS_FLUID_PIPE) {
            self.flow
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .write_nbt(nbt);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(BE_COPYCAT, nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let consumed = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .consumed
            .clone();
        if !consumed.is_empty() {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), consumed);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Sliding/Folding Door Copycat BlockEntity (`copycats:copycat_sliding_door`).
// Mirrors `CopycatSlidingDoorBlockEntity extends SlidingDoorBlockEntity`.
// ---------------------------------------------------------------------------

pub struct CopycatSlidingDoorBlockEntity {
    position: BlockPos,
    data: Mutex<SingleMaterial>,
    animation: Mutex<f32>,
    initialized: AtomicBool,
    defer_update: AtomicBool,
}

impl CopycatSlidingDoorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::new(SingleMaterial::default()),
            animation: Mutex::new(0.0),
            initialized: AtomicBool::new(false),
            defer_update: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        let mut d = be
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.enable_ct = nbt.get_bool("EnableCT").unwrap_or(true);
        if let Some(mat) = nbt.get_compound("Material")
            && let Some(state) = nbt_to_block_state(mat)
        {
            d.material = state;
            if let Some(item) = nbt.get_compound("Item")
                && let Some(stack) = ItemStack::read_item_stack(item)
            {
                d.consumed = stack;
            }
        }
        drop(d);
        be
    }

    fn defer_update(&self) {
        self.defer_update.store(true, Ordering::Relaxed);
    }

    fn has_custom_material(&self) -> bool {
        is_custom_material(
            self.data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .material,
        )
    }

    fn clear_material(&self, world: &Arc<World>) -> ItemStack {
        let mut d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = std::mem::replace(&mut d.consumed, ItemStack::EMPTY.clone());
        d.material = default_material();
        drop(d);
        self.sync(world);
        prev
    }

    fn set_material(&self, world: &Arc<World>, mat: BlockStateId, item: ItemStack) {
        let mut d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.material = mat;
        d.consumed = item;
        drop(d);
        self.sync(world);
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for CopycatSlidingDoorBlockEntity {
    fn resource_location(&self) -> &'static str {
        BE_SLIDING_DOOR
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let state = world.get_block_state_id(&self.position);
        let block = Block::from_state_id(state);
        if !SLIDING_DOOR_BLOCKS.contains(&block.name) {
            return;
        }
        if self.defer_update.swap(false, Ordering::Relaxed) {
            update_copycat_sliding_door_redstone(world, &self.position, block);
        }
        let state = world.get_block_state_id(&self.position);
        let open = flag(state, "open");
        let target = if open { 1.0f32 } else { 0.0f32 };
        let mut anim = self
            .animation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.initialized.swap(true, Ordering::Relaxed) {
            *anim = target;
            if !open
                && !flag(state, "visible")
                && let Some(next) = set_flag(block, state, "visible", true)
            {
                drop(anim);
                world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
            }
            return;
        }
        if *anim < target {
            *anim = (*anim + 0.15).min(target);
        } else if *anim > target {
            *anim = (*anim - 0.15).max(target);
        }
        let settled = (*anim - target).abs() < 1e-4;
        drop(anim);
        if !open
            && settled
            && !flag(state, "visible")
            && let Some(next) = set_flag(block, state, "visible", true)
        {
            world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
            let shown = world.shown_position(&self.position);
            world.play_sound_fine(
                Sound::BlockIronDoorClose,
                SoundCategory::Blocks,
                &shown,
                0.5,
                1.0,
            );
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut item = NbtCompound::new();
        if !d.consumed.is_empty() {
            d.consumed.write_item_stack(&mut item);
        }
        nbt.put_compound("Item", item);
        nbt.put_bool("EnableCT", d.enable_ct);
        if let NbtTag::Compound(mat) = block_state_to_nbt(d.material) {
            nbt.put_compound("Material", mat);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let consumed = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .consumed
            .clone();
        if !consumed.is_empty() {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), consumed);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Kinetic Copycat BlockEntity (`copycats:copycat_shaft`).
// ---------------------------------------------------------------------------

pub struct CopycatKineticBlockEntity {
    kind: &'static str,
    position: BlockPos,
    kinetic: KineticCell,
    material: Mutex<SingleMaterial>,
}

impl CopycatKineticBlockEntity {
    #[must_use]
    pub fn new(kind: &'static str, position: BlockPos) -> Self {
        Self {
            kind,
            position,
            kinetic: Mutex::new(KineticData::default()),
            material: Mutex::new(SingleMaterial::default()),
        }
    }

    #[must_use]
    pub fn read(kind: &'static str, nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(kind, position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        let mut d = be
            .material
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.enable_ct = nbt.get_bool("EnableCT").unwrap_or(true);
        if let Some(mat) = nbt.get_compound("Material")
            && let Some(state) = nbt_to_block_state(mat)
        {
            d.material = state;
            if let Some(item) = nbt.get_compound("Item")
                && let Some(stack) = ItemStack::read_item_stack(item)
            {
                d.consumed = stack;
            }
        }
        drop(d);
        be
    }

    fn has_custom_material(&self) -> bool {
        is_custom_material(
            self.material
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .material,
        )
    }

    fn clear_material(&self, world: &Arc<World>) -> ItemStack {
        let mut d = self
            .material
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = std::mem::replace(&mut d.consumed, ItemStack::EMPTY.clone());
        d.material = default_material();
        drop(d);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
        prev
    }

    fn set_material(&self, world: &Arc<World>, mat: BlockStateId, item: ItemStack) {
        let mut d = self
            .material
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.material = mat;
        d.consumed = item;
        drop(d);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl KineticEntity for CopycatKineticBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }
}

impl BlockEntity for CopycatKineticBlockEntity {
    fn resource_location(&self) -> &'static str {
        self.kind
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let k = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&k, nbt);
        let d = self
            .material
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut item = NbtCompound::new();
        if !d.consumed.is_empty() {
            d.consumed.write_item_stack(&mut item);
        }
        nbt.put_compound("Item", item);
        nbt.put_bool("EnableCT", d.enable_ct);
        if let NbtTag::Compound(mat) = block_state_to_nbt(d.material) {
            nbt.put_compound("Material", mat);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(BE_SHAFT, nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
        let consumed = self
            .material
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .consumed
            .clone();
        if !consumed.is_empty() {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), consumed);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Multi-state Kinetic Copycat BlockEntity (`copycats:copycat_cogwheel`).
// Mirrors `CopycatCogWheelBlockEntity extends BracketedKineticBlockEntity
// implements IMultiStateCopycatBlockEntity` with `"cogwheel"` and `"shaft"` slots.
// ---------------------------------------------------------------------------

const COGWHEEL_SLOTS: [&str; 2] = ["cogwheel", "shaft"];

pub struct CopycatCogwheelBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    slots: Mutex<BTreeMap<String, SingleMaterial>>,
}

impl CopycatCogwheelBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        let mut slots = BTreeMap::new();
        for key in COGWHEEL_SLOTS {
            slots.insert(key.to_owned(), SingleMaterial::default());
        }
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            slots: Mutex::new(slots),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        let mut map = be
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mat_data) = nbt.get_compound("material_data") {
            for (key, tag) in &mat_data.child_tags {
                let Some(entry) = tag.extract_compound() else {
                    continue;
                };
                let mut sm = SingleMaterial {
                    enable_ct: entry.get_bool("enableCT").unwrap_or(true),
                    ..SingleMaterial::default()
                };
                if let Some(mat) = entry.get_compound("material")
                    && let Some(state) = nbt_to_block_state(mat)
                {
                    sm.material = state;
                }
                if let Some(item) = entry.get_compound("consumedItem")
                    && let Some(stack) = ItemStack::read_item_stack(item)
                {
                    sm.consumed = stack;
                }
                map.insert(key.to_string(), sm);
            }
        }
        drop(map);
        be
    }

    fn has_custom_material_in(&self, slot: &str) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
            .is_some_and(|sm| is_custom_material(sm.material))
    }

    /// Paints `slot` with `mat` if unpainted; returns `Some(true)` if an item
    /// should be consumed or `Some(false)` if another slot already holds the
    /// same consumed item (`IMultiStateCopycatBlock.useItemOn`).
    fn paint_slot(
        &self,
        world: &Arc<World>,
        slot: &str,
        mat: BlockStateId,
        consumed: ItemStack,
    ) -> Option<bool> {
        let mut map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(slot)
            .is_some_and(|existing| is_custom_material(existing.material))
        {
            return None;
        }
        let free_to_apply = !consumed.is_empty()
            && map
                .values()
                .any(|sm| !sm.consumed.is_empty() && sm.consumed.item.id == consumed.item.id);
        map.insert(
            slot.to_owned(),
            SingleMaterial {
                material: mat,
                consumed: if free_to_apply {
                    ItemStack::EMPTY.clone()
                } else {
                    consumed
                },
                enable_ct: true,
            },
        );
        drop(map);
        self.sync(world);
        Some(!free_to_apply)
    }

    /// Clears `slot` if it has a custom material, transferring its consumed
    /// item to another slot with the same material block if that slot was free.
    fn clear_slot(&self, world: &Arc<World>, slot: &str) -> Option<ItemStack> {
        let mut map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mat_block_id = {
            let entry = map.get(slot)?;
            if !is_custom_material(entry.material) {
                return None;
            }
            Block::from_state_id(entry.material).id
        };
        let mut prev = {
            let entry = map.get_mut(slot)?;
            entry.material = default_material();
            std::mem::replace(&mut entry.consumed, ItemStack::EMPTY.clone())
        };
        if !prev.is_empty() {
            for (key, other) in map.iter_mut() {
                if key != slot
                    && Block::from_state_id(other.material).id == mat_block_id
                    && other.consumed.is_empty()
                {
                    other.consumed = std::mem::replace(&mut prev, ItemStack::EMPTY.clone());
                    break;
                }
            }
        }
        drop(map);
        self.sync(world);
        Some(prev)
    }

    fn clear_all_materials(&self, world: &Arc<World>) -> Vec<ItemStack> {
        let mut map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut dropped = Vec::new();
        for sm in map.values_mut() {
            let prev = std::mem::replace(&mut sm.consumed, ItemStack::EMPTY.clone());
            if !prev.is_empty() {
                dropped.push(prev);
            }
            sm.material = default_material();
        }
        drop(map);
        self.sync(world);
        dropped
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl KineticEntity for CopycatCogwheelBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }
}

impl BlockEntity for CopycatCogwheelBlockEntity {
    fn resource_location(&self) -> &'static str {
        BE_COGWHEEL
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let k = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&k, nbt);
        let map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut mat_data = NbtCompound::new();
        for (key, sm) in map.iter() {
            let mut entry = NbtCompound::new();
            if let NbtTag::Compound(mat) = block_state_to_nbt(sm.material) {
                entry.put_compound("material", mat);
            }
            let mut item = NbtCompound::new();
            if !sm.consumed.is_empty() {
                sm.consumed.write_item_stack(&mut item);
            }
            entry.put_compound("consumedItem", item);
            entry.put_bool("enableCT", sm.enable_ct);
            mat_data.put_compound(key, entry);
        }
        nbt.put_compound("material_data", mat_data);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
        let items: Vec<ItemStack> = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|sm| !sm.consumed.is_empty())
            .map(|sm| sm.consumed.clone())
            .collect();
        let at = position.to_centered_f64();
        for stack in items {
            world.drop_stack_at(at, Vector3::default(), stack);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `CopycatCogWheelBlock.getPropertyFromInteraction` with `IMultiStateCopycatBlock`'s
/// `targetingSolid = true` inward nudge along the clicked face normal.
#[must_use]
pub(in crate::mods) fn cogwheel_slot_from_hit(
    state: BlockStateId,
    face: BlockDirection,
    cursor: Vector3<f32>,
) -> &'static str {
    let normal = face.to_offset();
    let axis = mods::state_prop(state, "axis").unwrap_or("y");
    let offset = match axis {
        "x" => f64::from(cursor.x) - 0.05 * f64::from(normal.x),
        "z" => f64::from(cursor.z) - 0.05 * f64::from(normal.z),
        _ => f64::from(cursor.y) - 0.05 * f64::from(normal.y),
    };
    if offset > 0.375 && offset < 0.625 {
        "cogwheel"
    } else {
        "shaft"
    }
}

/// Whether the copycat shaft at `pos` still holds the default unpainted
/// material (`CopycatShaftBlock.useItemOn` paints before `ShaftBlock` extends).
#[must_use]
pub(in crate::mods) fn is_unpainted_shaft(world: &World, pos: &BlockPos) -> bool {
    world
        .get_block_entity(pos)
        .and_then(|be| {
            be.as_any()
                .downcast_ref::<CopycatKineticBlockEntity>()
                .map(|shaft| !shaft.has_custom_material())
        })
        .unwrap_or(false)
}

/// Whether `slot` of the `CopycatCogwheelBlockEntity` at `pos` still holds the
/// default `create:copycat_base` material.
#[must_use]
pub(in crate::mods) fn is_unpainted_cogwheel_slot(
    world: &World,
    pos: &BlockPos,
    slot: &str,
) -> bool {
    world
        .get_block_entity(pos)
        .and_then(|be| {
            be.as_any()
                .downcast_ref::<CopycatCogwheelBlockEntity>()
                .map(|cog| !cog.has_custom_material_in(slot))
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Multi-state Copycat BlockEntity (`copycats:multistate_copycat`).
// ---------------------------------------------------------------------------

pub struct MultiStateCopycatBlockEntity {
    position: BlockPos,
    slots: Mutex<BTreeMap<String, SingleMaterial>>,
}

impl MultiStateCopycatBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            slots: Mutex::new(BTreeMap::new()),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        let mut map = be
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mat_data) = nbt.get_compound("material_data") {
            for (key, tag) in &mat_data.child_tags {
                let Some(entry) = tag.extract_compound() else {
                    continue;
                };
                let mut sm = SingleMaterial {
                    enable_ct: entry.get_bool("enableCT").unwrap_or(true),
                    ..SingleMaterial::default()
                };
                if let Some(mat) = entry.get_compound("material")
                    && let Some(state) = nbt_to_block_state(mat)
                {
                    sm.material = state;
                }
                if let Some(item) = entry.get_compound("consumedItem")
                    && let Some(stack) = ItemStack::read_item_stack(item)
                {
                    sm.consumed = stack;
                }
                map.insert(key.to_string(), sm);
            }
        }
        drop(map);
        be
    }

    fn has_any_custom_material(&self) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|sm| is_custom_material(sm.material))
    }

    fn paint_slot(
        &self,
        world: &Arc<World>,
        slot: &str,
        mat: BlockStateId,
        consumed: ItemStack,
    ) -> bool {
        let mut map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(slot)
            .is_some_and(|existing| is_custom_material(existing.material))
        {
            return false;
        }
        map.insert(
            slot.to_owned(),
            SingleMaterial {
                material: mat,
                consumed,
                enable_ct: true,
            },
        );
        drop(map);
        self.sync(world);
        true
    }

    fn clear_slot(&self, world: &Arc<World>, slot: &str) -> Option<ItemStack> {
        let mut map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.get_mut(slot)?;
        if !is_custom_material(entry.material) {
            return None;
        }
        let prev = std::mem::replace(&mut entry.consumed, ItemStack::EMPTY.clone());
        entry.material = default_material();
        drop(map);
        self.sync(world);
        Some(prev)
    }

    fn clear_first_custom(&self, world: &Arc<World>) -> Option<ItemStack> {
        let key = {
            let map = self
                .slots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.iter()
                .find(|(_, sm)| is_custom_material(sm.material))
                .map(|(k, _)| k.clone())
        }?;
        self.clear_slot(world, &key)
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for MultiStateCopycatBlockEntity {
    fn needs_tick(&self) -> bool {
        false
    }

    fn resource_location(&self) -> &'static str {
        BE_MULTISTATE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let map = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut mat_data = NbtCompound::new();
        for (key, sm) in map.iter() {
            let mut entry = NbtCompound::new();
            if let NbtTag::Compound(mat) = block_state_to_nbt(sm.material) {
                entry.put_compound("material", mat);
            }
            let mut item = NbtCompound::new();
            if !sm.consumed.is_empty() {
                sm.consumed.write_item_stack(&mut item);
            }
            entry.put_compound("consumedItem", item);
            entry.put_bool("enableCT", sm.enable_ct);
            mat_data.put_compound(key, entry);
        }
        nbt.put_compound("material_data", mat_data);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let items: Vec<ItemStack> = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|sm| !sm.consumed.is_empty())
            .map(|sm| sm.consumed.clone())
            .collect();
        let at = position.to_centered_f64();
        for stack in items {
            world.drop_stack_at(at, Vector3::default(), stack);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Multi-state slot helpers.
// ---------------------------------------------------------------------------

fn active_multistate_slots(block_name: &str, state: BlockStateId) -> Vec<&'static str> {
    match block_name {
        "copycats:copycat_slab" => match mods::state_prop(state, "type") {
            Some("top") => vec!["top"],
            Some("double") => vec!["bottom", "top"],
            _ => vec!["bottom"],
        },
        "copycats:copycat_board" => ["down", "up", "north", "south", "west", "east"]
            .into_iter()
            .filter(|k| flag(state, k))
            .collect(),
        "copycats:copycat_byte_panel" => ["top_left", "top_right", "bottom_left", "bottom_right"]
            .into_iter()
            .filter(|k| flag(state, k))
            .collect(),
        "copycats:copycat_byte" => [
            "bottom_northeast",
            "bottom_northwest",
            "bottom_southeast",
            "bottom_southwest",
            "top_northeast",
            "top_northwest",
            "top_southeast",
            "top_southwest",
        ]
        .into_iter()
        .filter(|k| flag(state, k))
        .collect(),
        "copycats:copycat_half_layer"
        | "copycats:copycat_vertical_half_layer"
        | "copycats:copycat_stacked_half_layer" => {
            let mut out = Vec::new();
            if mods::state_prop(state, "negative_layers").is_some_and(|v| v != "0") {
                out.push("negative_layers");
            }
            if mods::state_prop(state, "positive_layers").is_some_and(|v| v != "0") {
                out.push("positive_layers");
            }
            out
        }
        _ => Vec::new(),
    }
}

fn byte_octant(cursor: Vector3<f32>) -> &'static str {
    let top = cursor.y >= 0.5;
    let south = cursor.z >= 0.5;
    let east = cursor.x >= 0.5;
    match (top, south, east) {
        (true, false, true) => "top_northeast",
        (true, false, false) => "top_northwest",
        (true, true, true) => "top_southeast",
        (true, true, false) => "top_southwest",
        (false, false, true) => "bottom_northeast",
        (false, false, false) => "bottom_northwest",
        (false, true, true) => "bottom_southeast",
        (false, true, false) => "bottom_southwest",
    }
}

fn byte_panel_quadrant(facing: BlockDirection, cursor: Vector3<f32>) -> &'static str {
    let (u, v) = match facing {
        BlockDirection::North => (1.0 - cursor.x, cursor.y),
        BlockDirection::South => (cursor.x, cursor.y),
        BlockDirection::West => (cursor.z, cursor.y),
        BlockDirection::East => (1.0 - cursor.z, cursor.y),
        BlockDirection::Up => (cursor.x, 1.0 - cursor.z),
        BlockDirection::Down => (cursor.x, cursor.z),
    };
    match (v >= 0.5, u >= 0.5) {
        (true, false) => "top_left",
        (true, true) => "top_right",
        (false, false) => "bottom_left",
        (false, true) => "bottom_right",
    }
}

fn half_layer_slot(block_name: &str, state: BlockStateId, cursor: Vector3<f32>) -> &'static str {
    match block_name {
        "copycats:copycat_half_layer" => {
            let axis = mods::state_prop(state, "axis").unwrap_or("x");
            let coord = if axis == "x" { cursor.z } else { cursor.x };
            if coord >= 0.5 {
                "positive_layers"
            } else {
                "negative_layers"
            }
        }
        "copycats:copycat_stacked_half_layer" => {
            if cursor.y >= 0.5 {
                "positive_layers"
            } else {
                "negative_layers"
            }
        }
        _ => {
            let facing = facing_of(state).unwrap_or(BlockDirection::North);
            let coord = match facing {
                BlockDirection::North | BlockDirection::South => cursor.x,
                _ => cursor.z,
            };
            if coord >= 0.5 {
                "positive_layers"
            } else {
                "negative_layers"
            }
        }
    }
}

fn clicked_multistate_slot(
    block_name: &str,
    state: BlockStateId,
    face: BlockDirection,
    cursor: Vector3<f32>,
) -> &'static str {
    match block_name {
        "copycats:copycat_slab" => {
            let axis = mods::state_prop(state, "axis").unwrap_or("y");
            let coord = match axis {
                "x" => cursor.x,
                "z" => cursor.z,
                _ => cursor.y,
            };
            let preferred = if coord >= 0.5 { "top" } else { "bottom" };
            match mods::state_prop(state, "type") {
                Some("double") => preferred,
                Some("top") => "top",
                _ => "bottom",
            }
        }
        "copycats:copycat_board" => {
            let face_key = direction_name(face);
            if flag(state, face_key) {
                face_key
            } else {
                active_multistate_slots(block_name, state)
                    .into_iter()
                    .next()
                    .unwrap_or(face_key)
            }
        }
        "copycats:copycat_byte" => {
            let key = byte_octant(cursor);
            if flag(state, key) {
                key
            } else {
                active_multistate_slots(block_name, state)
                    .into_iter()
                    .next()
                    .unwrap_or(key)
            }
        }
        "copycats:copycat_byte_panel" => {
            let facing = facing_of(state).unwrap_or(BlockDirection::North);
            let key = byte_panel_quadrant(facing, cursor);
            if flag(state, key) {
                key
            } else {
                active_multistate_slots(block_name, state)
                    .into_iter()
                    .next()
                    .unwrap_or(key)
            }
        }
        "copycats:copycat_half_layer"
        | "copycats:copycat_vertical_half_layer"
        | "copycats:copycat_stacked_half_layer" => {
            let key = half_layer_slot(block_name, state, cursor);
            if mods::state_prop(state, key).is_some_and(|v| v != "0") {
                key
            } else {
                active_multistate_slots(block_name, state)
                    .into_iter()
                    .next()
                    .unwrap_or(key)
            }
        }
        _ => "bottom",
    }
}

// ---------------------------------------------------------------------------
// Shared painting & wrench clearing for any Copycats+ block.
// ---------------------------------------------------------------------------

fn handle_copycat_paint_or_wrench(args: &mut UseWithItemArgs<'_>) -> Option<BlockActionResult> {
    let world = args.world;
    let pos = args.position;
    let state = world.get_block_state_id(pos);
    let block_name = args.block.name;

    if wrench::is_wrench(args.item_stack) {
        if let Some(be) = world.get_block_entity(pos) {
            if let Some(single) = be.as_any().downcast_ref::<CopycatsBlockEntity>()
                && single.has_custom_material()
            {
                let consumed = single.clear_material(world);
                if args.player.gamemode.load() != GameMode::Creative && !consumed.is_empty() {
                    offer_or_drop_stack(args.player.as_ref(), consumed);
                }
                if args.player.get_entity().is_sneaking() {
                    return Some(wrench::use_on(args));
                }
                return Some(BlockActionResult::SuccessServer);
            }
            if let Some(door) = be.as_any().downcast_ref::<CopycatSlidingDoorBlockEntity>()
                && door.has_custom_material()
            {
                let consumed = door.clear_material(world);
                if args.player.gamemode.load() != GameMode::Creative && !consumed.is_empty() {
                    offer_or_drop_stack(args.player.as_ref(), consumed);
                }
                if args.player.get_entity().is_sneaking() {
                    return Some(wrench::use_on(args));
                }
                return Some(BlockActionResult::SuccessServer);
            }
            if let Some(kin) = be.as_any().downcast_ref::<CopycatKineticBlockEntity>()
                && kin.has_custom_material()
            {
                let consumed = kin.clear_material(world);
                if args.player.gamemode.load() != GameMode::Creative && !consumed.is_empty() {
                    offer_or_drop_stack(args.player.as_ref(), consumed);
                }
                if args.player.get_entity().is_sneaking() {
                    return Some(wrench::use_on(args));
                }
                return Some(BlockActionResult::SuccessServer);
            }
            if let Some(cog) = be.as_any().downcast_ref::<CopycatCogwheelBlockEntity>() {
                if args.player.get_entity().is_sneaking() {
                    let consumed = cog.clear_all_materials(world);
                    if args.player.gamemode.load() != GameMode::Creative {
                        for stack in consumed {
                            offer_or_drop_stack(args.player.as_ref(), stack);
                        }
                    }
                    return Some(wrench::use_on(args));
                }
                let slot = cogwheel_slot_from_hit(state, *args.hit.face, *args.hit.cursor_pos);
                if let Some(consumed) = cog.clear_slot(world, slot) {
                    if args.player.gamemode.load() != GameMode::Creative && !consumed.is_empty() {
                        offer_or_drop_stack(args.player.as_ref(), consumed);
                    }
                    return Some(BlockActionResult::SuccessServer);
                }
            }
            if let Some(multi) = be.as_any().downcast_ref::<MultiStateCopycatBlockEntity>()
                && multi.has_any_custom_material()
            {
                let slot = clicked_multistate_slot(
                    block_name,
                    state,
                    *args.hit.face,
                    *args.hit.cursor_pos,
                );
                let cleared = multi
                    .clear_slot(world, slot)
                    .or_else(|| multi.clear_first_custom(world));
                if let Some(consumed) = cleared {
                    if args.player.gamemode.load() != GameMode::Creative && !consumed.is_empty() {
                        offer_or_drop_stack(args.player.as_ref(), consumed);
                    }
                    if args.player.get_entity().is_sneaking() {
                        return Some(wrench::use_on(args));
                    }
                    return Some(BlockActionResult::SuccessServer);
                }
            }
        }
        // `FluidPipeBlockMixin.onWrenched` & `CopycatGlassFluidPipeBlock.toRegularPipe`:
        // wrenching an unpainted straight copycat pipe toggles to/from copycat glass pipe.
        if !args.player.get_entity().is_sneaking() {
            if block_name == "copycats:copycat_fluid_pipe" {
                if let Some(axis) = crate::mods::create::fluids::pipe::straight_pipe_axis(state)
                    && let Some(glass) =
                        Block::from_registry_key("copycats:copycat_glass_fluid_pipe")
                {
                    let next = set_props(
                        glass,
                        glass.default_state.id,
                        &[
                            ("axis", axis_name(axis)),
                            ("waterlogged", bool_str(flag(state, "waterlogged"))),
                        ],
                    );
                    world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
                    world.add_block_entity(Arc::new(CopycatsBlockEntity::new(
                        BE_GLASS_FLUID_PIPE,
                        *pos,
                    )));
                    return Some(BlockActionResult::Success);
                }
                return Some(BlockActionResult::Pass);
            }
            if block_name == "copycats:copycat_glass_fluid_pipe" {
                if let Some(pipe) = Block::from_registry_key("copycats:copycat_fluid_pipe") {
                    let next = crate::mods::create::fluids::pipe::glass_to_regular_pipe_state(
                        world, pos, pipe, state,
                    );
                    world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
                    world.add_block_entity(Arc::new(CopycatsBlockEntity::new(BE_FLUID_PIPE, *pos)));
                    return Some(BlockActionResult::Success);
                }
                return Some(BlockActionResult::Pass);
            }
        }
        return Some(wrench::use_on(args));
    }

    if !args.player.may_build() || args.item_stack.is_empty() {
        return None;
    }

    // Same-block stacking for layers / slices / slabs / boards / bytes / byte panels.
    if let Some(res) = try_stack_same_copycat(args, state) {
        return Some(res);
    }

    let mat_block = Block::from_item_id(args.item_stack.item.id)?;
    let be = world.get_block_entity(pos)?;
    let cogwheel_slot = be
        .as_any()
        .is::<CopycatCogwheelBlockEntity>()
        .then(|| cogwheel_slot_from_hit(state, *args.hit.face, *args.hit.cursor_pos));
    if !is_paintable_material_for(block_name, cogwheel_slot, mat_block) {
        return None;
    }
    let mat_state = mat_block.default_state.id;
    let one = args.item_stack.copy_with_count(1);

    let (painted, consume_item) = if let Some(single) =
        be.as_any().downcast_ref::<CopycatsBlockEntity>()
    {
        if single.has_custom_material() {
            (false, false)
        } else {
            single.set_material(world, mat_state, one);
            (true, true)
        }
    } else if let Some(door) = be.as_any().downcast_ref::<CopycatSlidingDoorBlockEntity>() {
        if door.has_custom_material() {
            (false, false)
        } else {
            door.set_material(world, mat_state, one);
            (true, true)
        }
    } else if let Some(kin) = be.as_any().downcast_ref::<CopycatKineticBlockEntity>() {
        if kin.has_custom_material() {
            (false, false)
        } else {
            kin.set_material(world, mat_state, one);
            (true, true)
        }
    } else if let Some(cog) = be.as_any().downcast_ref::<CopycatCogwheelBlockEntity>() {
        let slot = cogwheel_slot.unwrap_or("cogwheel");
        match cog.paint_slot(world, slot, mat_state, one) {
            Some(should_consume) => (true, should_consume),
            None => (false, false),
        }
    } else if let Some(multi) = be.as_any().downcast_ref::<MultiStateCopycatBlockEntity>() {
        let slot = clicked_multistate_slot(block_name, state, *args.hit.face, *args.hit.cursor_pos);
        let ok = if multi.paint_slot(world, slot, mat_state, one.clone()) {
            true
        } else {
            active_multistate_slots(block_name, state)
                .into_iter()
                .any(|s| multi.paint_slot(world, s, mat_state, one.clone()))
        };
        (ok, ok)
    } else {
        (false, false)
    };

    if !painted {
        return None;
    }
    if consume_item && args.player.gamemode.load() != GameMode::Creative {
        args.item_stack.decrement(1);
    }
    let shown = world.shown_position(pos);
    world.play_sound_fine(
        Sound::BlockStonePlace,
        SoundCategory::Blocks,
        &shown,
        1.0,
        0.75,
    );
    Some(BlockActionResult::SuccessServer)
}

fn try_stack_same_copycat(
    args: &mut UseWithItemArgs<'_>,
    state: BlockStateId,
) -> Option<BlockActionResult> {
    let held_block = Block::from_item_id(args.item_stack.item.id)?;
    if held_block.id != args.block.id {
        return None;
    }
    let next = match args.block.name {
        "copycats:copycat_slab" => {
            let cur = mods::state_prop(state, "type").unwrap_or("bottom");
            if cur == "double" {
                return None;
            }
            let axis = mods::state_prop(state, "axis").unwrap_or("y");
            let can_merge = matches!(
                (axis, cur, *args.hit.face),
                ("y", "bottom", BlockDirection::Up)
                    | ("y", "top", BlockDirection::Down)
                    | ("x", "bottom", BlockDirection::East)
                    | ("x", "top", BlockDirection::West)
                    | ("z", "bottom", BlockDirection::South)
                    | ("z", "top", BlockDirection::North)
            );
            if !can_merge {
                return None;
            }
            set_prop(args.block, state, "type", "double")?
        }
        "copycats:copycat_layer"
        | "copycats:copycat_slice"
        | "copycats:copycat_corner_slice"
        | "copycats:copycat_vertical_slice"
        | "copycats:copycat_slope_layer" => {
            let cur: u8 = mods::state_prop(state, "layers")?.parse().ok()?;
            if cur >= 8 {
                return None;
            }
            let next_str = (cur + 1).to_string();
            set_prop(args.block, state, "layers", &next_str)?
        }
        "copycats:copycat_half_layer"
        | "copycats:copycat_vertical_half_layer"
        | "copycats:copycat_stacked_half_layer" => {
            let slot = half_layer_slot(args.block.name, state, *args.hit.cursor_pos);
            let cur: u8 = mods::state_prop(state, slot)?.parse().ok()?;
            if cur >= 8 {
                return None;
            }
            let next_str = (cur + 1).to_string();
            set_prop(args.block, state, slot, &next_str)?
        }
        "copycats:copycat_board" => {
            let face_key = direction_name(args.hit.face.opposite());
            if flag(state, face_key) {
                return None;
            }
            set_flag(args.block, state, face_key, true)?
        }
        "copycats:copycat_byte" => {
            let key = byte_octant(*args.hit.cursor_pos);
            if flag(state, key) {
                return None;
            }
            set_flag(args.block, state, key, true)?
        }
        "copycats:copycat_byte_panel" => {
            let facing = facing_of(state).unwrap_or(BlockDirection::North);
            let key = byte_panel_quadrant(facing, *args.hit.cursor_pos);
            if flag(state, key) {
                return None;
            }
            set_flag(args.block, state, key, true)?
        }
        _ => return None,
    };

    args.world
        .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
    if args.player.gamemode.load() != GameMode::Creative {
        args.item_stack.decrement(1);
    }
    let shown = args.world.shown_position(args.position);
    args.world.play_sound_fine(
        Sound::BlockStonePlace,
        SoundCategory::Blocks,
        &shown,
        1.0,
        1.0,
    );
    Some(BlockActionResult::SuccessServer)
}

// ---------------------------------------------------------------------------
// Placement & interactive behaviour for Copycats+ blocks.
// ---------------------------------------------------------------------------

fn be_kind_for(block_name: &str) -> &'static str {
    if MULTISTATE_BLOCKS.contains(&block_name) {
        BE_MULTISTATE
    } else if matches!(
        block_name,
        "copycats:copycat_sliding_door" | "copycats:copycat_folding_door"
    ) {
        BE_SLIDING_DOOR
    } else if block_name == "copycats:copycat_shaft" {
        BE_SHAFT
    } else if matches!(
        block_name,
        "copycats:copycat_cogwheel" | "copycats:copycat_large_cogwheel"
    ) {
        BE_COGWHEEL
    } else if block_name == "copycats:copycat_fluid_pipe" {
        BE_FLUID_PIPE
    } else if block_name == "copycats:copycat_glass_fluid_pipe" {
        BE_GLASS_FLUID_PIPE
    } else {
        BE_COPYCAT
    }
}

fn ensure_block_entity(world: &Arc<World>, pos: &BlockPos, block_name: &str) {
    if world.get_block_entity(pos).is_some() {
        return;
    }
    if let Some(be) = create_block_entity(be_kind_for(block_name), *pos) {
        world.add_block_entity(be);
    }
}

fn place_copycat_state(args: &OnPlaceArgs<'_>) -> BlockStateId {
    let block = args.block;
    let base = block.default_state.id;
    let clicked_face = args.direction.opposite();
    let horiz = args
        .player
        .get_entity()
        .get_horizontal_facing()
        .to_block_direction();
    let wl = bool_str(args.replacing.water_source());
    let cursor = args.use_item_on.cursor_pos;
    let half = match clicked_face {
        BlockDirection::Up => "bottom",
        BlockDirection::Down => "top",
        _ => {
            if cursor.y < 0.5 {
                "bottom"
            } else {
                "top"
            }
        }
    };

    match block.name {
        "copycats:copycat_board" => {
            let face_key = direction_name(args.direction);
            set_props(block, base, &[(face_key, "true"), ("waterlogged", wl)])
        }
        "copycats:copycat_byte" => {
            let key = byte_octant(cursor);
            set_props(block, base, &[(key, "true"), ("waterlogged", wl)])
        }
        "copycats:copycat_byte_panel" => {
            let facing = if args.player.get_entity().is_sneaking() {
                clicked_face
            } else {
                args.direction
            };
            let quad = byte_panel_quadrant(facing, cursor);
            set_props(
                block,
                base,
                &[
                    ("facing", direction_name(facing)),
                    (quad, "true"),
                    ("waterlogged", wl),
                ],
            )
        }
        "copycats:copycat_slab" => {
            let (axis, slab_type) = match clicked_face {
                BlockDirection::Up => ("y", "bottom"),
                BlockDirection::Down => ("y", "top"),
                BlockDirection::East => (
                    "x",
                    if args.player.get_entity().is_sneaking() {
                        "bottom"
                    } else {
                        half
                    },
                ),
                BlockDirection::West => (
                    "x",
                    if args.player.get_entity().is_sneaking() {
                        "top"
                    } else {
                        half
                    },
                ),
                BlockDirection::South => (
                    "z",
                    if args.player.get_entity().is_sneaking() {
                        "bottom"
                    } else {
                        half
                    },
                ),
                BlockDirection::North => (
                    "z",
                    if args.player.get_entity().is_sneaking() {
                        "top"
                    } else {
                        half
                    },
                ),
            };
            let final_axis = if args.player.get_entity().is_sneaking() {
                axis
            } else {
                "y"
            };
            set_props(
                block,
                base,
                &[
                    ("axis", final_axis),
                    ("type", slab_type),
                    ("waterlogged", wl),
                ],
            )
        }
        "copycats:copycat_half_layer" => {
            let axis = axis_name(horiz.to_axis());
            let slot = if (axis == "x" && cursor.z >= 0.5) || (axis != "x" && cursor.x >= 0.5) {
                "positive_layers"
            } else {
                "negative_layers"
            };
            set_props(
                block,
                base,
                &[
                    ("axis", axis),
                    ("half", half),
                    (slot, "1"),
                    ("waterlogged", wl),
                ],
            )
        }
        "copycats:copycat_vertical_half_layer" | "copycats:copycat_stacked_half_layer" => {
            let facing = horiz.opposite();
            let slot = if block.name == "copycats:copycat_stacked_half_layer" {
                if cursor.y >= 0.5 {
                    "positive_layers"
                } else {
                    "negative_layers"
                }
            } else {
                let c = match facing {
                    BlockDirection::North | BlockDirection::South => cursor.x,
                    _ => cursor.z,
                };
                if c >= 0.5 {
                    "positive_layers"
                } else {
                    "negative_layers"
                }
            };
            set_props(
                block,
                base,
                &[
                    ("facing", direction_name(facing)),
                    (slot, "1"),
                    ("waterlogged", wl),
                ],
            )
        }
        "copycats:copycat_layer" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(clicked_face)),
                ("layers", "1"),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_slice"
        | "copycats:copycat_corner_slice"
        | "copycats:copycat_slope_layer" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(horiz)),
                ("half", half),
                ("layers", "1"),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_vertical_slice" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(horiz)),
                ("layers", "1"),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_stairs" | "copycats:copycat_slope" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(horiz)),
                ("half", half),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_vertical_stairs" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(horiz)),
                ("side", if cursor.x < 0.5 { "left" } else { "right" }),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_vertical_slope"
        | "copycats:copycat_vertical_step"
        | "copycats:copycat_ladder" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(horiz.opposite())),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_half_panel" => set_props(
            block,
            base,
            &[
                ("facing", direction_name(args.direction)),
                ("offset", direction_name(horiz)),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_beam"
        | "copycats:copycat_flat_pane"
        | "copycats:copycat_glass_fluid_pipe" => set_props(
            block,
            base,
            &[
                ("axis", axis_name(clicked_face.to_axis())),
                ("waterlogged", wl),
            ],
        ),
        "copycats:copycat_shaft" => {
            let state = kinetics::blocks::shaft_on(args);
            set_prop(block, state, "waterlogged", wl).unwrap_or(state)
        }
        "copycats:copycat_cogwheel" | "copycats:copycat_large_cogwheel" => {
            let state = kinetics::blocks::cog_on(args);
            set_prop(block, state, "waterlogged", wl).unwrap_or(state)
        }
        "copycats:copycat_trapdoor" | "copycats:copycat_iron_trapdoor" => {
            let facing = clicked_face
                .to_horizontal_facing()
                .map_or_else(|| horiz.opposite(), |f| f.to_block_direction());
            let powered = block_receives_redstone_power(args.world, args.position);
            set_props(
                block,
                base,
                &[
                    ("facing", direction_name(facing)),
                    ("half", half),
                    ("open", bool_str(powered)),
                    ("powered", bool_str(powered)),
                    ("waterlogged", wl),
                ],
            )
        }
        "copycats:copycat_fence_gate" => {
            let powered = block_receives_redstone_power(args.world, args.position);
            set_props(
                block,
                base,
                &[
                    ("facing", direction_name(horiz)),
                    ("open", bool_str(powered)),
                    ("powered", bool_str(powered)),
                ],
            )
        }
        "copycats:copycat_wooden_button" | "copycats:copycat_stone_button" => {
            let (face_str, facing) = match clicked_face {
                BlockDirection::Up => ("floor", horiz),
                BlockDirection::Down => ("ceiling", horiz),
                side => ("wall", side),
            };
            set_props(
                block,
                base,
                &[
                    ("face", face_str),
                    ("facing", direction_name(facing)),
                    ("powered", "false"),
                ],
            )
        }
        "copycats:copycat_fluid_pipe" => crate::mods::create::fluids::pipe::pipe_on_place(args),
        "copycats:copycat_fence" | "copycats:copycat_pane" | "copycats:copycat_wall" => {
            set_props(block, base, &[("waterlogged", wl)])
        }
        _ => base,
    }
}

/// General Copycats+ block behaviour for all non-door Copycats+ blocks.
pub struct CopycatsBlock;

impl BlockMetadata for CopycatsBlock {
    fn ids() -> Box<[BlockId]> {
        let mut names = Vec::with_capacity(
            SINGLE_BLOCKS.len()
                + MULTISTATE_BLOCKS.len()
                + KINETIC_BLOCKS.len()
                + PIPE_BLOCKS.len(),
        );
        for &n in SINGLE_BLOCKS {
            if !is_copycat_door_name(n) {
                names.push(n);
            }
        }
        names.extend_from_slice(MULTISTATE_BLOCKS);
        names.extend_from_slice(KINETIC_BLOCKS);
        names.extend_from_slice(PIPE_BLOCKS);
        crate::mods::ported_blocks(MOD_ID, &names)
    }
}

impl BlockBehaviour for CopycatsBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        if matches!(
            args.block.name,
            "copycats:copycat_cogwheel" | "copycats:copycat_large_cogwheel"
        ) {
            return kinetics::blocks::cogs_survive(&args);
        }
        true
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        place_copycat_state(&args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        ensure_block_entity(args.world, args.position, args.block.name);
        if KINETIC_BLOCKS.contains(&args.block.name) {
            kinetics::reset(args.world, args.position);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state = args.world.get_block_state_id(args.position);
        match args.block.name {
            "copycats:copycat_trapdoor" | "copycats:copycat_fence_gate" => {
                let open = !flag(state, "open");
                if let Some(next) = set_flag(args.block, state, "open", open) {
                    args.world
                        .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                    let sound = if args.block.name == "copycats:copycat_fence_gate" {
                        if open {
                            Sound::BlockFenceGateOpen
                        } else {
                            Sound::BlockFenceGateClose
                        }
                    } else if open {
                        Sound::BlockWoodenTrapdoorOpen
                    } else {
                        Sound::BlockWoodenTrapdoorClose
                    };
                    let shown = args.world.shown_position(args.position);
                    args.world
                        .play_sound_fine(sound, SoundCategory::Blocks, &shown, 1.0, 1.0);
                    return BlockActionResult::Success;
                }
            }
            "copycats:copycat_wooden_button" | "copycats:copycat_stone_button" => {
                if !flag(state, "powered")
                    && let Some(next) = set_flag(args.block, state, "powered", true)
                {
                    args.world
                        .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                    let delay = if args.block.name == "copycats:copycat_wooden_button" {
                        30
                    } else {
                        20
                    };
                    args.world.schedule_block_tick(
                        args.block,
                        *args.position,
                        delay,
                        pumpkin_world::tick::TickPriority::Normal,
                    );
                    return BlockActionResult::Success;
                }
            }
            _ => {}
        }
        BlockActionResult::Pass
    }

    fn on_scheduled_tick(&self, args: crate::block::OnScheduledTickArgs<'_>) {
        if matches!(
            args.block.name,
            "copycats:copycat_wooden_button" | "copycats:copycat_stone_button"
        ) {
            let state = args.world.get_block_state_id(args.position);
            if flag(state, "powered")
                && let Some(next) = set_flag(args.block, state, "powered", false)
            {
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            }
        }
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        if let Some(res) = handle_copycat_paint_or_wrench(&mut args) {
            return res;
        }
        if matches!(
            args.block.name,
            "copycats:copycat_trapdoor"
                | "copycats:copycat_fence_gate"
                | "copycats:copycat_wooden_button"
                | "copycats:copycat_stone_button"
        ) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        BlockActionResult::Pass
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        match args.block.name {
            "copycats:copycat_fluid_pipe" => {
                crate::mods::create::fluids::pipe::pipe_neighbor_update(&args)
            }
            "copycats:copycat_glass_fluid_pipe" => {
                crate::mods::create::fluids::pipe::glass_pipe_neighbor_update(&args)
            }
            _ => args.state_id,
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if !matches!(
            args.block.name,
            "copycats:copycat_trapdoor"
                | "copycats:copycat_iron_trapdoor"
                | "copycats:copycat_fence_gate"
        ) {
            return;
        }
        let state = args.world.get_block_state_id(args.position);
        let powered = block_receives_redstone_power(args.world, args.position);
        if powered == flag(state, "powered") {
            return;
        }
        let next = set_props(
            args.block,
            state,
            &[("powered", bool_str(powered)), ("open", bool_str(powered))],
        );
        args.world
            .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
    }

    fn emits_redstone_power(&self, args: EmitsRedstonePowerArgs<'_>) -> bool {
        matches!(
            args.block.name,
            "copycats:copycat_wooden_button" | "copycats:copycat_stone_button"
        )
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if matches!(
            args.block.name,
            "copycats:copycat_wooden_button" | "copycats:copycat_stone_button"
        ) && flag(args.state.id, "powered")
        {
            15
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Copycat doors (`copycat_door`, `copycat_iron_door`) and
// Copycat sliding/folding doors (`copycat_sliding_door`, `copycat_folding_door`).
// ---------------------------------------------------------------------------

fn toggle_door_ct(world: &Arc<World>, pos: &BlockPos, block: &Block, state: BlockStateId) -> bool {
    let next_ct = !flag(state, "ct");
    let Some(next) = set_flag(block, state, "ct", next_ct) else {
        return false;
    };
    world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
    if let Some(be) = world.get_block_entity(pos) {
        world.update_block_entity(&be);
    }
    true
}

fn set_hinged_door_open(
    world: &Arc<World>,
    lower_pos: &BlockPos,
    block: &Block,
    open: bool,
    powered: Option<bool>,
) {
    let lower_state = world.get_block_state_id(lower_pos);
    let mut props: Vec<(&str, &str)> = vec![("open", bool_str(open))];
    if let Some(p) = powered {
        props.push(("powered", bool_str(p)));
    }
    let next_lower = set_props(block, lower_state, &props);
    world.set_block_state(lower_pos, next_lower, BlockFlags::NOTIFY_LISTENERS);
    let upper_pos = lower_pos.up();
    if world.get_block(&upper_pos).id == block.id {
        let upper_state = world.get_block_state_id(&upper_pos);
        let next_upper = set_props(block, upper_state, &props);
        world.set_block_state(&upper_pos, next_upper, BlockFlags::NOTIFY_LISTENERS);
    }
}

fn mirror_door_half(
    block: &Block,
    own_state: BlockStateId,
    neighbor_state: BlockStateId,
    is_lower: bool,
) -> BlockStateId {
    let own_half = if is_lower { "lower" } else { "upper" };
    let own_ct = bool_str(flag(own_state, "ct"));
    set_props(block, neighbor_state, &[("half", own_half), ("ct", own_ct)])
}

pub struct CopycatDoorBlock;

impl BlockMetadata for CopycatDoorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, HINGED_DOOR_BLOCKS)
    }
}

impl BlockBehaviour for CopycatDoorBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let above = args.position.up();
        args.block_accessor.get_block_state(&above).replaceable()
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .to_block_direction();
        let hinge = sliding_door_hinge(
            args.world,
            args.position,
            facing,
            args.use_item_on.cursor_pos,
        );
        let powered = block_receives_redstone_power(args.world, args.position)
            || block_receives_redstone_power(args.world, &args.position.up());
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("half", "lower"),
                ("hinge", hinge),
                ("open", bool_str(powered)),
                ("powered", bool_str(powered)),
                ("ct", "true"),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        ensure_block_entity(args.world, args.position, args.block.name);
        if mods::state_prop(args.state_id, "half") == Some("lower") {
            let upper_pos = args.position.up();
            if args.world.get_block_state(&upper_pos).replaceable() {
                let upper = set_prop(args.block, args.state_id, "half", "upper")
                    .unwrap_or(args.block.default_state.id);
                args.world.set_block_state(
                    &upper_pos,
                    upper,
                    BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
                );
                ensure_block_entity(args.world, &upper_pos, args.block.name);
            }
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state = args.world.get_block_state_id(args.position);
        if args.player.get_entity().is_sneaking()
            && toggle_door_ct(args.world, args.position, args.block, state)
        {
            return BlockActionResult::Success;
        }
        if args.block.name == "copycats:copycat_iron_door" {
            return BlockActionResult::Pass;
        }
        let lower_pos = if mods::state_prop(state, "half") == Some("upper") {
            args.position.down()
        } else {
            *args.position
        };
        if args.world.get_block(&lower_pos).id != args.block.id {
            return BlockActionResult::Pass;
        }
        let lower_state = args.world.get_block_state_id(&lower_pos);
        let open = !flag(lower_state, "open");
        set_hinged_door_open(args.world, &lower_pos, args.block, open, None);
        let shown = args.world.shown_position(&lower_pos);
        args.world.play_sound_fine(
            if open {
                Sound::BlockWoodenDoorOpen
            } else {
                Sound::BlockWoodenDoorClose
            },
            SoundCategory::Blocks,
            &shown,
            1.0,
            1.0,
        );
        BlockActionResult::Success
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        if let Some(res) = handle_copycat_paint_or_wrench(&mut args) {
            return res;
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state = args.world.get_block_state_id(args.position);
        let lower_pos = if mods::state_prop(state, "half") == Some("upper") {
            args.position.down()
        } else {
            *args.position
        };
        if args.world.get_block(&lower_pos).id != args.block.id {
            return;
        }
        let powered = block_receives_redstone_power(args.world, &lower_pos)
            || block_receives_redstone_power(args.world, &lower_pos.up());
        let lower_state = args.world.get_block_state_id(&lower_pos);
        if powered == flag(lower_state, "powered") {
            return;
        }
        set_hinged_door_open(args.world, &lower_pos, args.block, powered, Some(powered));
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let is_lower = mods::state_prop(args.state_id, "half") == Some("lower");
        if args.direction.to_axis() == Axis::Y && is_lower == (args.direction == BlockDirection::Up)
        {
            if Block::from_state_id(args.neighbor_state_id).id != args.block.id
                || mods::state_prop(args.neighbor_state_id, "half")
                    == mods::state_prop(args.state_id, "half")
            {
                return Block::AIR.default_state.id;
            }
            return mirror_door_half(args.block, args.state_id, args.neighbor_state_id, is_lower);
        }
        args.state_id
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        let other_pos = if mods::state_prop(args.state.id, "half") == Some("upper") {
            args.position.down()
        } else {
            args.position.up()
        };
        if args.world.get_block(&other_pos).id == args.block.id {
            args.world.break_block(
                &other_pos,
                Some(args.player),
                BlockFlags::SKIP_DROPS | BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved {
            return;
        }
        let other_pos = if mods::state_prop(args.old_state_id, "half") == Some("upper") {
            args.position.down()
        } else {
            args.position.up()
        };
        if args.world.get_block(&other_pos).id == args.block.id {
            args.world.break_block(
                &other_pos,
                None,
                BlockFlags::SKIP_DROPS | BlockFlags::NOTIFY_ALL,
            );
        }
    }
}

fn update_copycat_sliding_door_redstone(world: &Arc<World>, pos: &BlockPos, block: &Block) {
    let state = world.get_block_state_id(pos);
    if Block::from_state_id(state).id != block.id {
        return;
    }
    let lower_pos = if mods::state_prop(state, "half") == Some("upper") {
        pos.down()
    } else {
        *pos
    };
    if let Some(be) = world.get_block_entity(&lower_pos)
        && let Some(door_be) = be.as_any().downcast_ref::<CopycatSlidingDoorBlockEntity>()
        && door_be.defer_update.load(Ordering::Relaxed)
    {
        return;
    }
    let upper_pos = lower_pos.up();
    let mut powered = block_receives_redstone_power(world, &lower_pos)
        || block_receives_redstone_power(world, &upper_pos);
    let lower_state = world.get_block_state_id(&lower_pos);
    let partner = sliding_door_partner(world, &lower_pos, block, lower_state);
    if let Some((other_lower, _)) = partner {
        powered |= block_receives_redstone_power(world, &other_lower)
            || block_receives_redstone_power(world, &other_lower.up());
    }
    if powered == flag(lower_state, "powered") {
        return;
    }
    let sound = powered != flag(lower_state, "open");
    set_sliding_door_open(world, &lower_pos, block, powered, Some(powered), sound);
    if let Some((other_lower, _)) = partner {
        set_sliding_door_open(world, &other_lower, block, powered, Some(powered), false);
    }
}

/// Copycats+'s `CopycatSlidingDoorBlock` (`copycat_sliding_door` and `copycat_folding_door`).
pub struct CopycatSlidingDoorBlock;

impl BlockMetadata for CopycatSlidingDoorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, SLIDING_DOOR_BLOCKS)
    }
}

impl BlockBehaviour for CopycatSlidingDoorBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let above = args.position.up();
        args.block_accessor.get_block_state(&above).replaceable()
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .to_block_direction();
        let hinge = sliding_door_hinge(
            args.world,
            args.position,
            facing,
            args.use_item_on.cursor_pos,
        );
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("half", "lower"),
                ("hinge", hinge),
                ("open", "false"),
                ("powered", "false"),
                ("visible", "true"),
                ("ct", "true"),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        ensure_block_entity(args.world, args.position, args.block.name);
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(door_be) = be.as_any().downcast_ref::<CopycatSlidingDoorBlockEntity>()
        {
            door_be.defer_update();
        }
        if mods::state_prop(args.state_id, "half") == Some("lower") {
            let upper_pos = args.position.up();
            if args.world.get_block_state(&upper_pos).replaceable() {
                let upper = set_prop(args.block, args.state_id, "half", "upper")
                    .unwrap_or(args.block.default_state.id);
                args.world.set_block_state(
                    &upper_pos,
                    upper,
                    BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
                );
                ensure_block_entity(args.world, &upper_pos, args.block.name);
            }
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state = args.world.get_block_state_id(args.position);
        if args.player.get_entity().is_sneaking()
            && toggle_door_ct(args.world, args.position, args.block, state)
        {
            return BlockActionResult::Success;
        }
        let new_open = !flag(state, "open");
        let partner = sliding_door_partner(args.world, args.position, args.block, state);
        set_sliding_door_open(
            args.world,
            args.position,
            args.block,
            new_open,
            None,
            new_open,
        );
        if let Some((other_pos, other_state)) = partner
            && flag(other_state, "open") != new_open
        {
            set_sliding_door_open(args.world, &other_pos, args.block, new_open, None, false);
        }
        BlockActionResult::Success
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        if let Some(res) = handle_copycat_paint_or_wrench(&mut args) {
            return res;
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        update_copycat_sliding_door_redstone(args.world, args.position, args.block);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let is_lower = mods::state_prop(args.state_id, "half") == Some("lower");
        if args.direction.to_axis() == Axis::Y && is_lower == (args.direction == BlockDirection::Up)
        {
            if Block::from_state_id(args.neighbor_state_id).id != args.block.id
                || mods::state_prop(args.neighbor_state_id, "half")
                    == mods::state_prop(args.state_id, "half")
            {
                return Block::AIR.default_state.id;
            }
            return mirror_door_half(args.block, args.state_id, args.neighbor_state_id, is_lower);
        }
        args.state_id
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        let other_pos = if mods::state_prop(args.state.id, "half") == Some("upper") {
            args.position.down()
        } else {
            args.position.up()
        };
        if args.world.get_block(&other_pos).id == args.block.id {
            args.world.break_block(
                &other_pos,
                Some(args.player),
                BlockFlags::SKIP_DROPS | BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved {
            return;
        }
        let other_pos = if mods::state_prop(args.old_state_id, "half") == Some("upper") {
            args.position.down()
        } else {
            args.position.up()
        };
        if args.world.get_block(&other_pos).id == args.block.id {
            args.world.break_block(
                &other_pos,
                None,
                BlockFlags::SKIP_DROPS | BlockFlags::NOTIFY_ALL,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Special items: `copycats:copycat_box` (all 6 board faces) & `copycats:copycat_catwalk` (down).
// ---------------------------------------------------------------------------

pub struct CopycatBoardVariantItem<const BOX: bool>;

impl<const BOX: bool> ItemMetadata for CopycatBoardVariantItem<BOX> {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(
            MOD_ID,
            &[if BOX {
                "copycats:copycat_box"
            } else {
                "copycats:copycat_catwalk"
            }],
        )
    }
}

impl<const BOX: bool> ItemBehaviour for CopycatBoardVariantItem<BOX> {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &crate::server::Server,
    ) -> BlockActionResult {
        let world = player.world();
        if !player.may_build() {
            return BlockActionResult::Fail;
        }
        let target = if world.get_block_state(&location).replaceable() {
            location
        } else {
            location.offset(face.to_offset())
        };
        if !world.get_block_state(&target).replaceable()
            || world.is_in_spawn_protection(player, &target)
        {
            return BlockActionResult::Fail;
        }
        let Some(board) = Block::from_registry_key("copycats:copycat_board") else {
            return BlockActionResult::Pass;
        };
        let state = if BOX {
            set_props(
                board,
                board.default_state.id,
                &[
                    ("down", "true"),
                    ("up", "true"),
                    ("north", "true"),
                    ("south", "true"),
                    ("west", "true"),
                    ("east", "true"),
                ],
            )
        } else {
            set_props(board, board.default_state.id, &[("down", "true")])
        };
        world.set_block_state(&target, state, BlockFlags::NOTIFY_ALL);
        ensure_block_entity(&world, &target, "copycats:copycat_board");
        if player.gamemode.load() != GameMode::Creative {
            item.decrement(1);
        }
        let shown = world.shown_position(&target);
        world.play_sound_fine(
            Sound::BlockMetalPlace,
            SoundCategory::Blocks,
            &shown,
            1.0,
            1.0,
        );
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Registration & BlockEntity factories.
// ---------------------------------------------------------------------------

pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    if !crate::mods::active(MOD_ID) {
        return;
    }
    blocks.register(CopycatsBlock);
    blocks.register(CopycatDoorBlock);
    blocks.register(CopycatSlidingDoorBlock);
}

pub fn register_items(items: &mut crate::item::registry::ItemRegistry) {
    if !crate::mods::active(MOD_ID) {
        return;
    }
    items.register(CopycatBoardVariantItem::<true>);
    items.register(CopycatBoardVariantItem::<false>);
}

#[must_use]
pub(crate) fn create_block_entity(kind: &str, position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        BE_COPYCAT => Some(Arc::new(CopycatsBlockEntity::new(BE_COPYCAT, position))),
        BE_SLIDING_DOOR => Some(Arc::new(CopycatSlidingDoorBlockEntity::new(position))),
        BE_FLUID_PIPE => Some(Arc::new(CopycatsBlockEntity::new(BE_FLUID_PIPE, position))),
        BE_GLASS_FLUID_PIPE => Some(Arc::new(CopycatsBlockEntity::new(
            BE_GLASS_FLUID_PIPE,
            position,
        ))),
        BE_SHAFT => Some(Arc::new(CopycatKineticBlockEntity::new(BE_SHAFT, position))),
        BE_COGWHEEL => Some(Arc::new(CopycatCogwheelBlockEntity::new(position))),
        BE_MULTISTATE => Some(Arc::new(MultiStateCopycatBlockEntity::new(position))),
        _ => None,
    }
}

#[must_use]
pub(crate) fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        BE_COPYCAT => Some(Arc::new(CopycatsBlockEntity::read(
            BE_COPYCAT, nbt, position,
        ))),
        BE_SLIDING_DOOR => Some(Arc::new(CopycatSlidingDoorBlockEntity::read(nbt, position))),
        BE_FLUID_PIPE => Some(Arc::new(CopycatsBlockEntity::read(
            BE_FLUID_PIPE,
            nbt,
            position,
        ))),
        BE_GLASS_FLUID_PIPE => Some(Arc::new(CopycatsBlockEntity::read(
            BE_GLASS_FLUID_PIPE,
            nbt,
            position,
        ))),
        BE_SHAFT => Some(Arc::new(CopycatKineticBlockEntity::read(
            BE_SHAFT, nbt, position,
        ))),
        BE_COGWHEEL => Some(Arc::new(CopycatCogwheelBlockEntity::read(nbt, position))),
        BE_MULTISTATE => Some(Arc::new(MultiStateCopycatBlockEntity::read(nbt, position))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinetic_copycat_block_entities_register_with_kinetics_of() {
        let pos = BlockPos::new(1, 2, 3);
        let shaft: Arc<dyn BlockEntity> = Arc::new(CopycatKineticBlockEntity::new(BE_SHAFT, pos));
        let cog: Arc<dyn BlockEntity> = Arc::new(CopycatCogwheelBlockEntity::new(pos));

        assert!(kinetics::of(&shaft).is_some());
        assert!(kinetics::of(&cog).is_some());
        assert_eq!(cog.resource_location(), BE_COGWHEEL);
        assert_eq!(shaft.resource_location(), BE_SHAFT);
    }

    #[test]
    fn copycat_cogwheel_nbt_roundtrip_preserves_kinetics_and_slots() {
        let pos = BlockPos::new(4, 5, 6);
        let be = CopycatCogwheelBlockEntity::new(pos);
        {
            let mut k = be.kinetic.lock().unwrap();
            k.speed = 32.0;
            k.network = Some(99);
            k.source = Some(BlockPos::new(4, 4, 6));
        }
        {
            let mut slots = be.slots.lock().unwrap();
            slots.insert(
                "cogwheel".to_owned(),
                SingleMaterial {
                    material: Block::STONE.default_state.id,
                    consumed: ItemStack::EMPTY.clone(),
                    enable_ct: false,
                },
            );
            slots.insert(
                "shaft".to_owned(),
                SingleMaterial {
                    material: Block::OAK_PLANKS.default_state.id,
                    consumed: ItemStack::EMPTY.clone(),
                    enable_ct: true,
                },
            );
        }

        let mut nbt = NbtCompound::new();
        be.write_nbt(&mut nbt);
        let mat_data = nbt
            .get_compound("material_data")
            .expect("multistate cogwheel writes material_data");
        assert!(mat_data.get_compound("cogwheel").is_some());
        assert!(mat_data.get_compound("shaft").is_some());

        let reloaded = CopycatCogwheelBlockEntity::read(&nbt, pos);
        let k = *reloaded.kinetic.lock().unwrap();
        assert_eq!(k.speed, 32.0);
        assert_eq!(k.network, Some(99));
        assert_eq!(k.source, Some(BlockPos::new(4, 4, 6)));

        let slots = reloaded.slots.lock().unwrap();
        assert_eq!(slots["cogwheel"].material, Block::STONE.default_state.id);
        assert!(!slots["cogwheel"].enable_ct);
        assert_eq!(slots["shaft"].material, Block::OAK_PLANKS.default_state.id);
        assert!(slots["shaft"].enable_ct);
    }

    #[test]
    fn cogwheel_slot_from_hit_nudges_inward_on_disk_faces() {
        // Default axis fallback is "y" for a state without an "axis" property.
        let state = Block::AIR.default_state.id;
        assert_eq!(
            cogwheel_slot_from_hit(state, BlockDirection::Up, Vector3::new(0.25, 0.625, 0.5)),
            "cogwheel"
        );
        assert_eq!(
            cogwheel_slot_from_hit(state, BlockDirection::Down, Vector3::new(0.25, 0.375, 0.5)),
            "cogwheel"
        );
        assert_eq!(
            cogwheel_slot_from_hit(state, BlockDirection::Up, Vector3::new(0.5, 1.0, 0.5)),
            "shaft"
        );
        assert_eq!(
            cogwheel_slot_from_hit(state, BlockDirection::North, Vector3::new(0.5, 0.8, 0.3125)),
            "shaft"
        );
    }

    #[test]
    fn copycat_pipe_block_entity_writes_flow_nbt_alongside_material() {
        let pos = BlockPos::new(2, 3, 4);
        let be = CopycatsBlockEntity::new(BE_GLASS_FLUID_PIPE, pos);
        be.flow.lock().unwrap().note(
            &crate::mods::create::fluids::FluidStack::new("minecraft:water", 250),
            Some(BlockDirection::North),
            Some(BlockDirection::South),
            32.0,
        );
        let mut nbt = NbtCompound::new();
        be.write_nbt(&mut nbt);
        assert!(nbt.get_compound("Material").is_some());
        assert!(nbt.get_compound("north").is_some());
        assert!(nbt.get_compound("south").is_some());
    }
}
