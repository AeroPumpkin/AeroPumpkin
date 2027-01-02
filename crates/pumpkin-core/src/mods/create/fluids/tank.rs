//! Create's fluid tank, creative fluid tank, multiblock connectivity, and
//! `BoilerData` steam boiler heat/water/efficiency calculation.
//!
//! Ported from `com.simibubi.create.content.fluids.tank`
//! (`FluidTankBlock`, `FluidTankBlockEntity`, `CreativeFluidTankBlockEntity`,
//! `BoilerData`, `BoilerHeaters`) (Create 6.0.10, MIT licensed).

use std::any::Any;
use std::collections::{BinaryHeap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::mods::{self, HeatLevel};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    FluidHandler, FluidStack, FluidTank, canonical_fluid, fill_item_with_fluid, fluid_from_item,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::{BlockActionResult, BlockRegistry};
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, OnNeighborUpdateArgs, PlacedArgs,
    UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::decoration::{bool_str, is_replaceable, set_props};
use crate::mods::create::kinetics::machines::burner;
use crate::mods::create::logistics::inventory;
use crate::mods::create::wrench;
use crate::world::World;

/// `AllBlocks.FLUID_TANK` / `AllBlockEntityTypes.FLUID_TANK`.
pub const FLUID_TANK: &str = "create:fluid_tank";
/// `AllBlocks.CREATIVE_FLUID_TANK` / `AllBlockEntityTypes.CREATIVE_FLUID_TANK`.
pub const CREATIVE_FLUID_TANK: &str = "create:creative_fluid_tank";

/// `CFluids.fluidTankCapacity` default: 8 buckets = 8000 mB per block.
pub const CAPACITY_PER_BLOCK: i32 = 8000;
/// `FluidTankBlockEntity.MAX_SIZE`.
const MAX_WIDTH: i32 = 3;
/// `CFluids.fluidTankMaxHeight` default.
const MAX_HEIGHT: i32 = 32;
/// `BoilerData.SAMPLE_RATE` (ticks per water supply sample).
const SAMPLE_RATE: i32 = 5;

/// `BoilerData`: tracks steam engines, whistles, Aeronautics steam vents,
/// active/passive heat and sliding-window water supply on a fluid tank controller.
#[derive(Debug, Clone)]
pub struct BoilerData {
    pub water_supply: f32,
    pub active_heat: i32,
    pub passive_heat: bool,
    pub attached_engines: i32,
    pub attached_whistles: i32,
    pub attached_vents: i32,
    pub needs_heat_update: bool,
    gathered_supply: f32,
    supply_over_time: [f32; 10],
    supply_index: usize,
    sample_ticks: i32,
}

impl Default for BoilerData {
    fn default() -> Self {
        Self {
            water_supply: 0.0,
            active_heat: 0,
            passive_heat: false,
            attached_engines: 0,
            attached_whistles: 0,
            attached_vents: 0,
            needs_heat_update: true,
            gathered_supply: 0.0,
            supply_over_time: [0.0; 10],
            supply_index: 0,
            sample_ticks: 0,
        }
    }
}

impl BoilerData {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.attached_engines > 0 || self.attached_whistles > 0 || self.attached_vents > 0
    }

    #[must_use]
    pub fn max_heat_for_size(boiler_size: i32) -> i32 {
        (boiler_size / 4).min(18)
    }

    #[must_use]
    pub fn max_heat_for_water(&self) -> i32 {
        ((self.water_supply.ceil() as i32) / 10).min(18)
    }

    #[must_use]
    pub fn actual_heat(&self, boiler_size: i32) -> i32 {
        self.active_heat
            .min(Self::max_heat_for_size(boiler_size))
            .min(self.max_heat_for_water())
    }

    #[must_use]
    pub fn is_passive(&self, boiler_size: i32) -> bool {
        self.passive_heat
            && Self::max_heat_for_size(boiler_size) > 0
            && self.max_heat_for_water() > 0
    }

    /// `BoilerData.getEngineEfficiency(boilerSize)` (with Aeronautics `BoilerDataMixin`
    /// counting attached `aeronautics:steam_vent` blocks alongside steam engines).
    #[must_use]
    pub fn engine_efficiency(&self, boiler_size: i32) -> f32 {
        let consumers = self.attached_engines + self.attached_vents;
        if consumers <= 0 {
            return 0.0;
        }
        if self.is_passive(boiler_size) {
            return (1.0 / 8.0) / consumers as f32;
        }
        if self.active_heat == 0 {
            return 0.0;
        }
        let actual = self.actual_heat(boiler_size);
        if consumers <= actual {
            1.0
        } else {
            actual as f32 / consumers as f32
        }
    }

    fn write_nbt(&self) -> NbtCompound {
        let mut c = NbtCompound::new();
        c.put_float("Supply", self.water_supply);
        c.put_int("ActiveHeat", self.active_heat);
        c.put_bool("PassiveHeat", self.passive_heat);
        c.put_int("Engines", self.attached_engines);
        c.put_int("Whistles", self.attached_whistles);
        c.put_int("SimVents", self.attached_vents);
        c.put_bool("Update", self.needs_heat_update);
        c
    }

    fn read_nbt(c: &NbtCompound) -> Self {
        let water_supply = c.get_float("Supply").unwrap_or(0.0);
        Self {
            water_supply,
            supply_over_time: [water_supply; 10],
            active_heat: c.get_int("ActiveHeat").unwrap_or(0),
            passive_heat: c.get_bool("PassiveHeat").unwrap_or(false),
            attached_engines: c.get_int("Engines").unwrap_or(0),
            attached_whistles: c.get_int("Whistles").unwrap_or(0),
            attached_vents: c.get_int("SimVents").unwrap_or(0),
            needs_heat_update: c.get_bool("Update").unwrap_or(true),
            ..Self::default()
        }
    }
}

/// Serializes multiblock connectivity updates across parallel chunk ticks so
/// neighbouring tank blocks cannot race inside `form_multiblock` / `split_multiblock`.
static TANK_CONNECTIVITY_LOCK: Mutex<()> = Mutex::new(());

struct TankState {
    controller: Option<BlockPos>,
    last_known_pos: Option<BlockPos>,
    width: i32,
    height: i32,
    window: bool,
    update_connectivity: bool,
    boiler: BoilerData,
    sync_countdown: i32,
}

impl Default for TankState {
    fn default() -> Self {
        Self {
            controller: None,
            last_known_pos: None,
            width: 1,
            height: 1,
            window: true,
            update_connectivity: true,
            boiler: BoilerData::default(),
            sync_countdown: 0,
        }
    }
}

/// Create's `FluidTankBlockEntity` & `CreativeFluidTankBlockEntity`.
pub struct FluidTankBlockEntity {
    position: BlockPos,
    creative: bool,
    tank: FluidTank,
    state: Mutex<TankState>,
    active_tick: std::sync::atomic::AtomicBool,
}

impl FluidTankBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos, creative: bool) -> Self {
        Self {
            position,
            creative,
            tank: FluidTank::new(CAPACITY_PER_BLOCK),
            state: Mutex::new(TankState::default()),
            active_tick: std::sync::atomic::AtomicBool::new(true),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos, creative: bool) -> Self {
        let be = Self::new(position, creative);
        let mut s = be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.controller = inventory::read_block_pos(nbt, "Controller");
        s.last_known_pos = inventory::read_block_pos(nbt, "LastKnownPos");
        s.update_connectivity = nbt.get_bool("Uninitialized").unwrap_or(false);
        if s.controller.is_none() {
            s.width = nbt.get_int("Size").unwrap_or(1).clamp(1, MAX_WIDTH);
            s.height = nbt.get_int("Height").unwrap_or(1).clamp(1, MAX_HEIGHT);
            s.window = nbt.get_bool("Window").unwrap_or(true);
            let cap = s.width * s.width * s.height * CAPACITY_PER_BLOCK;
            be.tank.set_capacity(cap);
            if let Some(content) = nbt.get_compound("TankContent") {
                be.tank.read_nbt(content);
            }
        }
        if let Some(boiler) = nbt.get_compound("Boiler") {
            s.boiler = BoilerData::read_nbt(boiler);
        }
        drop(s);
        be
    }

    #[must_use]
    pub const fn is_creative(&self) -> bool {
        self.creative
    }

    #[must_use]
    pub fn controller_pos(&self) -> BlockPos {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .controller
            .unwrap_or(self.position)
    }

    #[must_use]
    pub fn is_controller(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .controller
            .is_none()
    }

    #[must_use]
    pub fn boiler_size(&self) -> i32 {
        let s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.width * s.width * s.height
    }

    /// `FluidTankBlockEntity.getWidth`: the tanks along a side of the
    /// multiblock this tank is part of.
    #[must_use]
    pub fn width(&self) -> i32 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .width
    }

    /// `FluidTankBlockEntity.getHeight`.
    #[must_use]
    pub fn height(&self) -> i32 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .height
    }

    /// Reads `(is_active, is_heated, engine_efficiency)` from this tank's controller.
    #[must_use]
    pub fn boiler_status(&self, world: &World) -> (bool, bool, f32) {
        let ctrl_pos = self.controller_pos();
        let Some(ctrl) = tank_at(world, &ctrl_pos) else {
            return (false, false, 0.0);
        };
        let s = ctrl
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let size = s.width * s.width * s.height;
        let active = s.boiler.is_active();
        let heated = active && (s.boiler.is_passive(size) || s.boiler.actual_heat(size) > 0);
        let eff = s.boiler.engine_efficiency(size);
        (active, heated, eff)
    }

    /// Forces boiler re-evaluation on the controller (called when engines,
    /// whistles, or heat sources below change).
    pub fn notify_boiler_changed(&self, world: &World) {
        let ctrl_pos = self.controller_pos();
        if let Some(ctrl) = tank_at(world, &ctrl_pos) {
            ctrl.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .boiler
                .needs_heat_update = true;
        }
    }

    /// Direct fluid access (used by mounted fluid storage and tests).
    #[must_use]
    pub fn stored_fluid(&self) -> FluidStack {
        self.tank.fluid()
    }

    /// `FluidTankBlockEntity.getTankInventory().getCapacity()`.
    #[must_use]
    pub fn tank_capacity(&self) -> i32 {
        self.tank.capacity()
    }

    /// `FluidTankMountedStorage.unmount`: the fluid a contraption carried
    /// the tank's, written straight into its tank as it comes back.
    pub fn restore_fluid(&self, fluid: &FluidStack) {
        self.tank.set_fluid(fluid);
    }

    pub fn set_stored_fluid(&self, world: &Arc<World>, fluid: &FluidStack) {
        let ctrl_pos = self.controller_pos();
        if let Some(ctrl) = tank_at(world, &ctrl_pos) {
            ctrl.tank.set_fluid(fluid);
            ctrl.sync(world);
        }
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    /// Returns a `FluidHandler` delegating to the multiblock controller (or its
    /// `BoilerFluidHandler` when operating as a steam boiler).
    #[must_use]
    pub fn fluid_handler(self: &Arc<Self>, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        let ctrl_pos = self.controller_pos();
        let ctrl = tank_at(world, &ctrl_pos).unwrap_or_else(|| Arc::clone(self));
        Arc::new(TankFluidHandler {
            controller: ctrl,
            world: Arc::clone(world),
        })
    }

    fn comparator_level(&self, world: &World) -> u8 {
        let ctrl_pos = self.controller_pos();
        let Some(ctrl) = tank_at(world, &ctrl_pos) else {
            return 0;
        };
        let fluid = ctrl.tank.fluid();
        if fluid.is_empty() {
            return 0;
        }
        let cap = ctrl.tank.capacity().max(1);
        let frac = (fluid.amount as f32 / cap as f32).clamp(0.0, 1.0);
        (1.0 + frac * 14.0).floor().clamp(0.0, 15.0) as u8
    }

    /// Scans multiblock bounds for attached engines, whistles, and heat below.
    fn evaluate_boiler(&self, world: &Arc<World>) {
        if !self.is_controller() {
            return;
        }
        let (w, h, was_active) = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.width, s.height, s.boiler.is_active())
        };
        let mut engines = 0i32;
        let mut whistles = 0i32;
        let mut vents = 0i32;
        for dx in 0..w {
            for dz in 0..w {
                for dy in 0..h {
                    let p = BlockPos::new(
                        self.position.0.x + dx,
                        self.position.0.y + dy,
                        self.position.0.z + dz,
                    );
                    for dir in BlockDirection::all() {
                        let adj = p.offset(dir.to_offset());
                        let (b, st) = world.get_block_and_state(&adj);
                        if b.name == super::steam::STEAM_ENGINE
                            && super::steam::engine_attached_dir(st.id) == dir.opposite()
                        {
                            engines += 1;
                        } else if b.name == super::steam::STEAM_WHISTLE
                            && super::steam::whistle_attached_dir(st.id) == dir.opposite()
                        {
                            whistles += 1;
                        } else if dir == BlockDirection::Up
                            && b.name == crate::mods::aeronautics::heater::VENT
                        {
                            vents += 1;
                        }
                    }
                }
            }
        }
        let mut active_heat = 0i32;
        let mut passive_heat = false;
        for dx in 0..w {
            for dz in 0..w {
                let below = BlockPos::new(
                    self.position.0.x + dx,
                    self.position.0.y - 1,
                    self.position.0.z + dz,
                );
                match boiler_heat_at(world, &below) {
                    Some(0) => passive_heat = true,
                    Some(v) if v > 0 => active_heat += v,
                    _ => {}
                }
            }
        }
        if active_heat > 0 {
            passive_heat = false;
        }
        let now_active = engines > 0 || whistles > 0 || vents > 0;
        let boiler_changed = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prev = (
                s.boiler.attached_engines,
                s.boiler.attached_whistles,
                s.boiler.attached_vents,
                s.boiler.active_heat,
                s.boiler.passive_heat,
            );
            s.boiler.attached_engines = engines;
            s.boiler.attached_whistles = whistles;
            s.boiler.attached_vents = vents;
            s.boiler.active_heat = active_heat;
            s.boiler.passive_heat = passive_heat;
            s.boiler.needs_heat_update = false;
            if now_active {
                s.window = false;
            }
            prev != (engines, whistles, vents, active_heat, passive_heat)
        };
        if now_active != was_active {
            apply_multiblock_shapes(world, self.position, w, h, !now_active);
            self.sync(world);
        } else if boiler_changed {
            self.sync(world);
        }
    }

    /// Notifies comparators adjacent to every block in this tank multiblock.
    fn notify_comparators(&self, world: &Arc<World>) {
        let (w, h) = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.width.max(1), s.height.max(1))
        };
        for dx in 0..w {
            for dz in 0..w {
                for dy in 0..h {
                    let p = BlockPos::new(
                        self.position.0.x + dx,
                        self.position.0.y + dy,
                        self.position.0.z + dz,
                    );
                    world.update_neighbors(&p, None);
                }
            }
        }
    }

    fn tick_boiler(&self, world: &Arc<World>) {
        if !self.is_controller() {
            return;
        }
        let needs_eval = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .boiler
            .needs_heat_update;
        if needs_eval {
            self.evaluate_boiler(world);
        }
        let mut changed = false;
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.boiler.is_active() {
            if self.creative {
                s.boiler.water_supply = 200.0;
            } else {
                s.boiler.sample_ticks += 1;
                if s.boiler.sample_ticks >= SAMPLE_RATE {
                    s.boiler.sample_ticks = 0;
                    let sample = s.boiler.gathered_supply / SAMPLE_RATE as f32;
                    s.boiler.gathered_supply = 0.0;
                    let idx = s.boiler.supply_index;
                    s.boiler.supply_over_time[idx] = sample;
                    s.boiler.supply_index = (idx + 1) % 10;
                    let prev = s.boiler.water_supply;
                    if s.boiler.supply_index == 0 {
                        s.boiler.water_supply = s
                            .boiler
                            .supply_over_time
                            .iter()
                            .copied()
                            .fold(0.0f32, f32::max);
                    } else {
                        s.boiler.water_supply = s.boiler.water_supply.max(sample);
                    }
                    if (s.boiler.water_supply - prev).abs() > 0.01 {
                        changed = true;
                    }
                }
            }
        }
        drop(s);
        if changed {
            self.sync(world);
        }
    }

    /// `ConnectivityHandler.formMulti`: searches for the largest vertical
    /// multiblocks (`1x1`, `2x2`, or `3x3` by height up to 32) reachable from
    /// this tank block.
    #[expect(clippy::too_many_lines)]
    fn form_multiblock(&self, world: &Arc<World>) {
        let _guard = TANK_CONNECTIVITY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_name = if self.creative {
            CREATIVE_FLUID_TANK
        } else {
            FLUID_TANK
        };
        let min_x = self.position.0.x - MAX_WIDTH;
        let min_z = self.position.0.z - MAX_WIDTH;
        let bottom_y = world.get_bottom_y();
        let mut frontier = VecDeque::new();
        frontier.push_back(self.position);
        let mut visited = HashSet::new();
        let mut creation_queue: BinaryHeap<(i32, i32, i32, i32)> = BinaryHeap::new();

        while let Some(part_pos) = frontier.pop_front() {
            if !visited.insert(part_pos) {
                continue;
            }
            if let Some(part) = tank_at(world, &part_pos)
                && part.creative == self.creative
                && part.is_controller()
            {
                let mut best_amount = -1;
                for w in 1..=MAX_WIDTH {
                    if let Some(h) =
                        measure_valid_multiblock(world, part_pos, w, block_name, self.creative)
                    {
                        let amount = w * w * h;
                        if amount >= best_amount {
                            best_amount = amount;
                        }
                    }
                }
                if best_amount > 1 {
                    creation_queue.push((best_amount, part_pos.0.x, part_pos.0.y, part_pos.0.z));
                }
            }
            for delta in [(-1, 0, 0), (0, -1, 0), (0, 0, -1)] {
                let next = BlockPos::new(
                    part_pos.0.x + delta.0,
                    part_pos.0.y + delta.1,
                    part_pos.0.z + delta.2,
                );
                if next.0.x <= min_x
                    || next.0.z <= min_z
                    || next.0.y < bottom_y
                    || visited.contains(&next)
                {
                    continue;
                }
                if world.get_block(&next).name == block_name {
                    frontier.push_back(next);
                }
            }
        }

        visited.clear();
        while let Some((_, ox, oy, oz)) = creation_queue.pop() {
            let origin = BlockPos::new(ox, oy, oz);
            if !visited.insert(origin) {
                continue;
            }
            let Some(ctrl) = tank_at(world, &origin) else {
                continue;
            };
            if ctrl.creative != self.creative || !ctrl.is_controller() {
                continue;
            }
            let mut best_w = 1;
            let mut best_h = 0;
            let mut best_amount = -1;
            for w in 1..=MAX_WIDTH {
                if let Some(h) =
                    measure_valid_multiblock(world, origin, w, block_name, self.creative)
                {
                    let amount = w * w * h;
                    if amount >= best_amount {
                        best_w = w;
                        best_h = h;
                        best_amount = amount;
                    }
                }
            }
            if best_amount <= 0 {
                continue;
            }
            let already_formed = {
                let s = ctrl
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                s.width == best_w && s.height == best_h
            };
            if already_formed {
                continue;
            }

            // Gather existing fluid and window flag from every controller being merged.
            let mut total_fluid = FluidStack::EMPTY;
            let mut window = true;
            for dx in 0..best_w {
                for dz in 0..best_w {
                    for dy in 0..best_h {
                        let p = BlockPos::new(origin.0.x + dx, origin.0.y + dy, origin.0.z + dz);
                        let Some(part) = tank_at(world, &p) else {
                            continue;
                        };
                        if !part.is_controller() {
                            continue;
                        }
                        let f = part.tank.fluid();
                        if !f.is_empty() {
                            if total_fluid.is_empty() {
                                total_fluid = f;
                            } else if total_fluid.same_fluid(&f) {
                                total_fluid.amount = total_fluid.amount.saturating_add(f.amount);
                            }
                        }
                        window &= part
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .window;
                    }
                }
            }

            // Apply controller & part states, then blockstate shapes.
            let cap = best_w * best_w * best_h * CAPACITY_PER_BLOCK;
            for dx in 0..best_w {
                for dz in 0..best_w {
                    for dy in 0..best_h {
                        let p = BlockPos::new(origin.0.x + dx, origin.0.y + dy, origin.0.z + dz);
                        if let Some(part) = tank_at(world, &p) {
                            let mut s = part
                                .state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            s.update_connectivity = false;
                            s.last_known_pos = Some(p);
                            if p == origin {
                                s.controller = None;
                                s.width = best_w;
                                s.height = best_h;
                                s.window = window;
                                s.boiler.needs_heat_update = true;
                                drop(s);
                                part.active_tick
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                                part.tank.set_capacity(cap);
                                part.tank.set_fluid(&total_fluid);
                            } else {
                                s.controller = Some(origin);
                                s.width = 1;
                                s.height = 1;
                                drop(s);
                                part.active_tick
                                    .store(false, std::sync::atomic::Ordering::Relaxed);
                                part.tank.set_capacity(CAPACITY_PER_BLOCK);
                                part.tank.set_fluid(&FluidStack::EMPTY);
                            }
                            part.sync(world);
                        }
                    }
                }
            }
            apply_multiblock_shapes(world, origin, best_w, best_h, window);
        }
    }

    /// `ConnectivityHandler.splitMulti`: resets every remaining part of this
    /// multiblock to 1x1x1 (including its blockstate shape), distributes
    /// stored fluid, and schedules re-formation on the next tick.
    fn split_multiblock(&self, world: &Arc<World>) {
        let _guard = TANK_CONNECTIVITY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctrl_pos = self.controller_pos();
        let (w, h, window, mut remaining_fluid) = if ctrl_pos == self.position {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.width, s.height, s.window, self.tank.fluid())
        } else if let Some(ctrl) = tank_at(world, &ctrl_pos) {
            let s = ctrl
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.width, s.height, s.window, ctrl.tank.fluid())
        } else {
            return;
        };
        if w <= 1 && h <= 1 {
            return;
        }
        for dx in 0..w {
            for dz in 0..w {
                for dy in 0..h {
                    let p = BlockPos::new(ctrl_pos.0.x + dx, ctrl_pos.0.y + dy, ctrl_pos.0.z + dz);
                    if p == self.position {
                        continue;
                    }
                    if let Some(part) = tank_at(world, &p) {
                        let mut s = part
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        s.controller = None;
                        s.width = 1;
                        s.height = 1;
                        s.window = window;
                        s.update_connectivity = true;
                        s.boiler = BoilerData::default();
                        drop(s);
                        part.active_tick
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        part.tank.set_capacity(CAPACITY_PER_BLOCK);
                        if self.creative {
                            part.tank.set_fluid(&remaining_fluid);
                        } else if !remaining_fluid.is_empty() {
                            let give = remaining_fluid.amount.min(CAPACITY_PER_BLOCK);
                            part.tank
                                .set_fluid(&FluidStack::new(&remaining_fluid.id, give));
                            remaining_fluid.amount -= give;
                            if remaining_fluid.amount <= 0 {
                                remaining_fluid = FluidStack::EMPTY;
                            }
                        } else {
                            part.tank.set_fluid(&FluidStack::EMPTY);
                        }
                        apply_multiblock_shapes(world, p, 1, 1, window);
                        part.sync(world);
                    }
                }
            }
        }
    }
}

fn measure_valid_multiblock(
    world: &World,
    origin: BlockPos,
    w: i32,
    block_name: &str,
    creative: bool,
) -> Option<i32> {
    let mut fluid_kind: Option<String> = None;
    let mut h = 0i32;
    while h < MAX_HEIGHT {
        let y = origin.0.y + h;
        if y > world.get_top_y() {
            break;
        }
        let mut layer_ok = true;
        for dx in 0..w {
            for dz in 0..w {
                let p = BlockPos::new(origin.0.x + dx, y, origin.0.z + dz);
                if world.get_block(&p).name != block_name {
                    layer_ok = false;
                    break;
                }
                let Some(part) = tank_at(world, &p) else {
                    layer_ok = false;
                    break;
                };
                if part.creative != creative {
                    layer_ok = false;
                    break;
                }
                let ctrl_pos = part.controller_pos();
                if let Some(ctrl) = tank_at(world, &ctrl_pos) {
                    let (other_w, other_h) = {
                        let s = ctrl
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        (s.width, s.height)
                    };
                    if other_w > w || (other_w == w && other_h == MAX_HEIGHT) {
                        layer_ok = false;
                        break;
                    }
                    if ctrl_pos != origin
                        && (ctrl_pos.0.x < origin.0.x
                            || ctrl_pos.0.z < origin.0.z
                            || ctrl_pos.0.x + other_w > origin.0.x + w
                            || ctrl_pos.0.z + other_w > origin.0.z + w)
                    {
                        layer_ok = false;
                        break;
                    }
                    let f = ctrl.tank.fluid();
                    if !f.is_empty() {
                        if let Some(ref existing) = fluid_kind {
                            if canonical_fluid(existing) != canonical_fluid(&f.id) {
                                layer_ok = false;
                                break;
                            }
                        } else {
                            fluid_kind = Some(f.id);
                        }
                    }
                }
            }
            if !layer_ok {
                break;
            }
        }
        if !layer_ok {
            break;
        }
        h += 1;
    }
    (h > 0).then_some(h)
}

fn apply_multiblock_shapes(world: &Arc<World>, origin: BlockPos, w: i32, h: i32, window: bool) {
    for dx in 0..w {
        for dz in 0..w {
            let shape = if !window {
                "plain"
            } else if w == 1 {
                "window"
            } else if w == 2 {
                match (dx, dz) {
                    (0, 0) => "window_nw",
                    (0, 1) => "window_sw",
                    (1, 0) => "window_ne",
                    _ => "window_se",
                }
            } else if (dx - dz).abs() == 1 {
                "window"
            } else {
                "plain"
            };
            for dy in 0..h {
                let p = BlockPos::new(origin.0.x + dx, origin.0.y + dy, origin.0.z + dz);
                let (block, state) = world.get_block_and_state(&p);
                if !matches!(block.name, FLUID_TANK | CREATIVE_FLUID_TANK) {
                    continue;
                }
                let next = set_props(
                    block,
                    state.id,
                    &[
                        ("bottom", bool_str(dy == 0)),
                        ("top", bool_str(dy == h - 1)),
                        ("shape", shape),
                    ],
                );
                if next != state.id {
                    world.set_block_state(&p, next, BlockFlags::NOTIFY_ALL);
                }
            }
        }
    }
}

/// `BoilerHeaters`: returns `Some(2)` for seething burner, `Some(1)` for
/// kindled/fading burner, `Some(0)` for passive heaters, `None` for unheated.
fn boiler_heat_at(world: &World, pos: &BlockPos) -> Option<i32> {
    let (block, state) = world.get_block_and_state(pos);
    if block.name == burner::BLAZE_BURNER
        || block.name == crate::mods::createaddition::LIQUID_BLAZE_BURNER
    {
        return match burner::heat_level(state.id) {
            Some(HeatLevel::Seething) => Some(2),
            Some(HeatLevel::Kindled | HeatLevel::Fading) => Some(1),
            Some(HeatLevel::Smouldering) => Some(0),
            _ => None,
        };
    }
    if block.name == burner::LIT_BLAZE_BURNER
        || block.id == Block::MAGMA_BLOCK.id
        || block.id == Block::LAVA.id
        || block.id == Block::FIRE.id
        || block.id == Block::SOUL_FIRE.id
        || (matches!(block.id, id if id == Block::CAMPFIRE.id || id == Block::SOUL_CAMPFIRE.id)
            && block
                .properties(state.id)
                .is_some_and(|p| p.to_props().contains(&pumpkin_data::Property::Lit(true))))
        || mods::block_has_tag(block, "create:passive_boiler_heaters")
    {
        return Some(0);
    }
    None
}

struct TankFluidHandler {
    controller: Arc<FluidTankBlockEntity>,
    world: Arc<World>,
}

impl FluidHandler for TankFluidHandler {
    fn tanks(&self) -> usize {
        1
    }

    fn fluid_in_tank(&self, tank: usize) -> FluidStack {
        if tank != 0 {
            return FluidStack::EMPTY;
        }
        let boiler_active = self
            .controller
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .boiler
            .is_active();
        if boiler_active {
            return FluidStack::EMPTY;
        }
        let f = self.controller.tank.fluid();
        if self.controller.creative && !f.is_empty() {
            return FluidStack::new(&f.id, self.controller.tank.capacity());
        }
        f
    }

    fn tank_capacity(&self, tank: usize) -> i32 {
        if tank != 0 {
            0
        } else {
            self.controller.tank.capacity()
        }
    }

    fn fill(&self, resource: &FluidStack, simulate: bool) -> i32 {
        if resource.is_empty() {
            return 0;
        }
        // Boiler mode: accepts water directly into `gathered_supply`.
        let boiler_active = self
            .controller
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .boiler
            .is_active();
        if boiler_active {
            if canonical_fluid(&resource.id) != "minecraft:water" {
                return 0;
            }
            let accepted = resource.amount.min(10000);
            if !simulate && accepted > 0 {
                self.controller
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .boiler
                    .gathered_supply += accepted as f32;
            }
            return accepted;
        }
        if self.controller.creative {
            return resource.amount;
        }
        let filled = self.controller.tank.fill(resource, simulate);
        if !simulate && filled > 0 {
            self.controller.sync(&self.world);
            self.controller.notify_comparators(&self.world);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let boiler_active = self
            .controller
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .boiler
            .is_active();
        if boiler_active {
            return FluidStack::EMPTY;
        }
        if self.controller.creative {
            return self.controller.tank.drain(max_drain, true);
        }
        let drained = self.controller.tank.drain(max_drain, simulate);
        if !simulate && !drained.is_empty() {
            self.controller.sync(&self.world);
            self.controller.notify_comparators(&self.world);
        }
        drained
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        if resource.is_empty() {
            return FluidStack::EMPTY;
        }
        let matches = self.controller.tank.fluid().same_fluid(resource);
        if !matches {
            return FluidStack::EMPTY;
        }
        self.drain(resource.amount, simulate)
    }
}

impl BlockEntity for FluidTankBlockEntity {
    fn resource_location(&self) -> &'static str {
        if self.creative {
            CREATIVE_FLUID_TANK
        } else {
            FLUID_TANK
        }
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn needs_tick(&self) -> bool {
        self.active_tick.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn tick(&self, world: &Arc<World>) {
        let (position_changed, is_controller) = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = match s.last_known_pos {
                None => {
                    s.last_known_pos = Some(self.position);
                    false
                }
                Some(prev) if prev != self.position => {
                    s.controller = None;
                    s.width = 1;
                    s.height = 1;
                    s.update_connectivity = true;
                    s.boiler = BoilerData::default();
                    s.last_known_pos = Some(self.position);
                    true
                }
                Some(_) => false,
            };
            (changed, s.controller.is_none())
        };
        if position_changed {
            self.sync(world);
            return;
        }
        let needs_form = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let f = s.update_connectivity;
            s.update_connectivity = false;
            f
        };
        if needs_form {
            self.form_multiblock(world);
        }
        if !is_controller && !needs_form && !self.is_controller() {
            self.active_tick
                .store(false, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        self.tick_boiler(world);
        if self.tank.take_dirty() {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.sync_countdown += 1;
            if s.sync_countdown >= 8 {
                s.sync_countdown = 0;
                drop(s);
                self.sync(world);
            }
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.update_connectivity {
            nbt.put_bool("Uninitialized", true);
        }
        nbt.put_compound("Boiler", s.boiler.write_nbt());
        if let Some(pos) = s.last_known_pos {
            inventory::write_block_pos(nbt, "LastKnownPos", pos);
        }
        if let Some(ctrl) = s.controller {
            inventory::write_block_pos(nbt, "Controller", ctrl);
        } else {
            nbt.put_bool("Window", s.window);
            nbt.put_compound("TankContent", self.tank.write_nbt());
            nbt.put_int("Size", s.width);
            nbt.put_int("Height", s.height);
        }
        let fluid = self.tank.fluid();
        let luminosity = if !fluid.is_empty() && canonical_fluid(&fluid.id) == "minecraft:lava" {
            12
        } else {
            0
        };
        nbt.put_int("Luminosity", luminosity);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position, false)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        self.split_multiblock(world);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Create's `FluidTankItem`: clicking top or bottom of a `width > 1` tank
/// places the whole `width x width` layer at once (`tryMultiPlace`).
pub struct FluidTankItem;

impl ItemMetadata for FluidTankItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[FLUID_TANK, CREATIVE_FLUID_TANK])
    }
}

impl ItemBehaviour for FluidTankItem {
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
        if !player.may_build() || player.get_entity().is_sneaking() {
            return BlockActionResult::Pass;
        }
        if !matches!(face, BlockDirection::Up | BlockDirection::Down) {
            return BlockActionResult::Pass;
        }
        let Some(tank_block) = Block::from_item_id(item.item.id) else {
            return BlockActionResult::Pass;
        };
        let creative_tank = tank_block.name == CREATIVE_FLUID_TANK;
        let world = player.world();
        if world.get_block(&location).name != tank_block.name {
            return BlockActionResult::Pass;
        }
        let Some(tank) = tank_at(&world, &location) else {
            return BlockActionResult::Pass;
        };
        if tank.creative != creative_tank {
            return BlockActionResult::Pass;
        }
        let ctrl_pos = tank.controller_pos();
        let Some(ctrl) = tank_at(&world, &ctrl_pos) else {
            return BlockActionResult::Pass;
        };
        let (width, height) = {
            let s = ctrl
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.width, s.height)
        };
        if width <= 1 {
            return BlockActionResult::Pass;
        }
        let clicked_pos = location.offset(face.to_offset());
        let start_pos = if face == BlockDirection::Down {
            BlockPos::new(ctrl_pos.0.x, ctrl_pos.0.y - 1, ctrl_pos.0.z)
        } else {
            BlockPos::new(ctrl_pos.0.x, ctrl_pos.0.y + height, ctrl_pos.0.z)
        };
        if start_pos.0.y != clicked_pos.0.y {
            return BlockActionResult::Pass;
        }

        let mut positions = Vec::with_capacity((width * width) as usize);
        for dx in 0..width {
            for dz in 0..width {
                let offset_pos =
                    BlockPos::new(start_pos.0.x + dx, start_pos.0.y, start_pos.0.z + dz);
                if world.get_block(&offset_pos).name == tank_block.name {
                    continue;
                }
                if !world.is_in_build_limit(offset_pos)
                    || world.is_in_spawn_protection(player, &offset_pos)
                    || !is_replaceable(&world, &offset_pos)
                {
                    return BlockActionResult::Pass;
                }
                positions.push(offset_pos);
            }
        }
        if positions.is_empty() {
            return BlockActionResult::Pass;
        }
        let creative_player = player.gamemode.load() == GameMode::Creative;
        if !creative_player && usize::from(item.item_count) < positions.len() {
            return BlockActionResult::Pass;
        }
        let new_state_id = tank_block.default_state.id;
        let new_state = BlockState::from_id(new_state_id);
        for pos in &positions {
            for shape in new_state.get_block_collision_shapes_at(pos) {
                if BlockRegistry::has_blocking_entity_in_box(world.as_ref(), &shape.at_pos(*pos)) {
                    return BlockActionResult::Pass;
                }
            }
        }
        for pos in &positions {
            world.set_block_state(pos, new_state_id, BlockFlags::NOTIFY_ALL);
        }
        // `CBlockUpdate` packets for all newly placed tanks are queued; now
        // form the multiblock so `CBlockEntityData` arrives after them.
        if let Some(&last_pos) = positions.last()
            && let Some(placed) = tank_at(&world, &last_pos)
        {
            placed.form_multiblock(&world);
        }
        world.play_sound_fine(
            Sound::BlockCopperPlace,
            SoundCategory::Blocks,
            &clicked_pos.to_centered_f64(),
            1.0,
            0.8,
        );
        if !creative_player {
            item.decrement(positions.len() as u8);
        }
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[must_use]
pub fn tank_at(world: &World, pos: &BlockPos) -> Option<Arc<FluidTankBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// Create's `FluidTankBlock` (`create:fluid_tank` and `create:creative_fluid_tank`).
pub struct FluidTankBlock<const CREATIVE: bool>;

impl<const CREATIVE: bool> BlockMetadata for FluidTankBlock<CREATIVE> {
    fn ids() -> Box<[BlockId]> {
        let name = if CREATIVE {
            CREATIVE_FLUID_TANK
        } else {
            FLUID_TANK
        };
        crate::mods::ported_blocks("create", &[name])
    }
}

impl<const CREATIVE: bool> BlockBehaviour for FluidTankBlock<CREATIVE> {
    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FluidTankBlockEntity::new(
                    *args.position,
                    CREATIVE,
                )));
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if let Some(tank) = tank_at(args.world, args.position) {
            tank.notify_boiler_changed(args.world);
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return wrench::use_on(&args);
            }
            // Toggle window mode across the multiblock.
            if let Some(tank) = tank_at(args.world, args.position) {
                let ctrl_pos = tank.controller_pos();
                if let Some(ctrl) = tank_at(args.world, &ctrl_pos) {
                    let (w, h, next_window) = {
                        let mut s = ctrl
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if s.boiler.is_active() {
                            return BlockActionResult::Pass;
                        }
                        s.window = !s.window;
                        (s.width, s.height, s.window)
                    };
                    apply_multiblock_shapes(args.world, ctrl_pos, w, h, next_window);
                    ctrl.sync(args.world);
                    return BlockActionResult::Success;
                }
            }
            return BlockActionResult::Pass;
        }
        // Bucket / bottle interaction allowed in creative mode or on creative fluid tanks.
        let is_creative_player = args.player.gamemode.load() == GameMode::Creative;
        if !CREATIVE && !is_creative_player {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let Some(tank) = tank_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let ctrl_pos = tank.controller_pos();
        let Some(ctrl) = tank_at(args.world, &ctrl_pos) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if let Some((fluid, empty_container)) = fluid_from_item(args.item_stack) {
            if CREATIVE {
                ctrl.tank
                    .set_fluid(&FluidStack::new(&fluid.id, ctrl.tank.capacity()));
                ctrl.sync(args.world);
                ctrl.notify_comparators(args.world);
                return BlockActionResult::Success;
            }
            let filled = ctrl.tank.fill(&fluid, false);
            if filled > 0 {
                if !is_creative_player {
                    if args.item_stack.item_count == 1 {
                        *args.item_stack = empty_container;
                    } else {
                        args.item_stack.decrement(1);
                        pumpkin_inventory::screen_handler::offer_or_drop_stack(
                            args.player.as_ref(),
                            empty_container,
                        );
                    }
                }
                ctrl.sync(args.world);
                ctrl.notify_comparators(args.world);
                return BlockActionResult::Success;
            }
        } else {
            let stored = ctrl.tank.fluid();
            if CREATIVE
                && args.item_stack.item.id == pumpkin_data::item::Item::BUCKET.id
                && !stored.is_empty()
            {
                ctrl.tank.set_fluid(&FluidStack::EMPTY);
                ctrl.sync(args.world);
                ctrl.notify_comparators(args.world);
                return BlockActionResult::Success;
            }
            if let Some((filled_item, cost)) = fill_item_with_fluid(args.item_stack, &stored) {
                if !CREATIVE {
                    let _ = ctrl.tank.drain(cost, false);
                    ctrl.sync(args.world);
                    ctrl.notify_comparators(args.world);
                }
                if !is_creative_player {
                    if args.item_stack.item_count == 1 {
                        *args.item_stack = filled_item;
                    } else {
                        args.item_stack.decrement(1);
                        pumpkin_inventory::screen_handler::offer_or_drop_stack(
                            args.player.as_ref(),
                            filled_item,
                        );
                    }
                }
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(tank_at(args.world, args.position).map_or(0, |t| t.comparator_level(args.world)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boiler_efficiency_follows_create_formulas() {
        let mut b = BoilerData {
            attached_engines: 1,
            passive_heat: true,
            water_supply: 20.0,
            ..BoilerData::default()
        };
        // Passive 4-block boiler (size 4 -> maxHeatForSize=1, water=20 -> maxHeatForWater=2): eff = 1/8 = 0.125
        assert!((b.engine_efficiency(4) - 0.125).abs() < 1e-5);
        // Active lvl 4 boiler (16 blocks, 40 mB/t, 4 active heat) with 4 engines -> 1.0
        b.passive_heat = false;
        b.active_heat = 4;
        b.water_supply = 40.0;
        b.attached_engines = 4;
        assert!((b.engine_efficiency(16) - 1.0).abs() < 1e-5);
        // 8 engines on lvl 4 boiler -> 4/8 = 0.5
        b.attached_engines = 8;
        assert!((b.engine_efficiency(16) - 0.5).abs() < 1e-5);
    }
}
