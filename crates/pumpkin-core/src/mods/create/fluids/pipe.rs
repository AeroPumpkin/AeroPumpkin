//! Create's fluid pipes, encased/glass pipes, mechanical pump, smart fluid pipe,
//! and fluid valve.
//!
//! Ported from `com.simibubi.create.content.fluids.pipes` and `pump`
//! (`FluidPipeBlock`, `EncasedPipeBlock`, `GlassFluidPipeBlock`, `PumpBlock`,
//! `PumpBlockEntity`, `SmartFluidPipeBlock`, `FluidValveBlock`, `FluidNetwork`,
//! `OpenEndedPipe`, `VanillaFluidTargets`) (Create 6.0.10, MIT licensed).

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use pumpkin_data::block_properties::{Axis, BeeNestLikeProperties};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockStateId, FacingExt, HorizontalFacingExt, mods,
};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

use super::{
    FluidHandler, FluidStack, canonical_fluid, fluid_handler_at, has_fluid_handler_at,
    source_block_state_for, source_fluid_at,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetStateForNeighborUpdateArgs, OnNeighborUpdateArgs,
    OnPlaceArgs, OnShortInteractArgs, OnStateReplacedArgs, PlacedArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::mods::create::decoration::{bool_str, direction_name, flag, set_props};
use crate::mods::create::kinetics::{self, KineticCell, KineticData, KineticEntity};
use crate::mods::create::logistics::filter::FilteringBehaviour;
use crate::mods::create::logistics::inventory;
use crate::mods::create::wrench;
use crate::mods::is_item;
use crate::world::World;

/// Block / BE registry names.
pub const FLUID_PIPE: &str = "create:fluid_pipe";
pub const ENCASED_FLUID_PIPE: &str = "create:encased_fluid_pipe";
pub const GLASS_FLUID_PIPE: &str = "create:glass_fluid_pipe";
pub const MECHANICAL_PUMP: &str = "create:mechanical_pump";
pub const SMART_FLUID_PIPE: &str = "create:smart_fluid_pipe";
pub const FLUID_VALVE: &str = "create:fluid_valve";

/// `CStress` impact for `create:mechanical_pump`.
pub const PUMP_STRESS_IMPACT: f32 = 4.0;
/// `CFluids.mechanicalPumpRange` default (16 blocks).
const MAX_PUMP_RANGE: usize = 16;
/// Propagation pause after a non-pipe, non-liquid neighbor changes at a pump's open face:
/// `PumpBlock.neighborChanged` (1 tick) + `WAIT_FOR_PUMPS` (1) + `FLIP_FLOWS` (1)
/// + `FluidNetwork.pauseBeforePropagation` (2) = 5 ticks.
const PUMP_PROPAGATION_DELAY: i64 = 5;

/// Visual fluid flow stored on a pipe BE for client rendering (`FluidTransportBehaviour`).
#[derive(Default)]
pub(in crate::mods) struct PipeFlowVisual {
    fluid: FluidStack,
    inbound_dir: Option<BlockDirection>,
    outbound_dir: Option<BlockDirection>,
    pressure: f32,
    ttl: i32,
}

impl PipeFlowVisual {
    pub(in crate::mods) fn note(
        &mut self,
        fluid: &FluidStack,
        inbound: Option<BlockDirection>,
        outbound: Option<BlockDirection>,
        pressure: f32,
    ) -> bool {
        let changed = !self.fluid.same_fluid(fluid)
            || self.inbound_dir != inbound
            || self.outbound_dir != outbound
            || (self.pressure - pressure).abs() > 1.0;
        self.fluid = fluid.clone();
        self.inbound_dir = inbound;
        self.outbound_dir = outbound;
        self.pressure = pressure;
        self.ttl = 10;
        changed
    }

    pub(in crate::mods) fn tick(&mut self) -> bool {
        if self.ttl > 0 {
            self.ttl -= 1;
            if self.ttl == 0 {
                self.fluid = FluidStack::EMPTY;
                self.pressure = 0.0;
                return true;
            }
        }
        false
    }

    pub(in crate::mods) fn write_nbt(&self, nbt: &mut NbtCompound) {
        if self.fluid.is_empty() || self.pressure <= 0.0 {
            return;
        }
        for (dir, inbound) in [(self.inbound_dir, true), (self.outbound_dir, false)] {
            let Some(side) = dir else {
                continue;
            };
            let mut conn = NbtCompound::new();
            conn.put(
                "Pressure",
                NbtTag::List(vec![
                    NbtTag::Float(if inbound { self.pressure } else { 0.0 }),
                    NbtTag::Float(if inbound { 0.0 } else { self.pressure }),
                ]),
            );
            let mut flow = NbtCompound::new();
            flow.put_compound("Fluid", self.fluid.write_nbt());
            flow.put_bool("In", inbound);
            conn.put_compound("Flow", flow);
            nbt.put_compound(direction_name(side), conn);
        }
    }
}

/// Create's `FluidPipeBlockEntity` / `StraightPipeBlockEntity`.
pub struct FluidPipeBlockEntity {
    position: BlockPos,
    kind: &'static str,
    visual: Mutex<PipeFlowVisual>,
    has_visual: AtomicBool,
    bracket: Mutex<Option<BlockStateId>>,
    redraw_bracket: AtomicBool,
}

impl FluidPipeBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos, kind: &str) -> Self {
        Self {
            position,
            kind: static_pipe_kind(kind),
            visual: Mutex::new(PipeFlowVisual::default()),
            has_visual: AtomicBool::new(false),
            bracket: Mutex::new(None),
            redraw_bracket: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos, kind: &str) -> Self {
        let be = Self::new(position, kind);
        if be.kind == FLUID_PIPE
            && let Some(bracket) = nbt
                .get_compound("Bracket")
                .and_then(crate::mods::create::contraption::entity::nbt_to_block_state)
        {
            *be.bracket
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bracket);
        }
        be
    }

    #[must_use]
    pub(in crate::mods::create) fn bracket(&self) -> Option<BlockStateId> {
        *self
            .bracket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(in crate::mods::create) fn set_bracket(
        &self,
        world: &Arc<World>,
        entity: &Arc<dyn BlockEntity>,
        bracket: Option<BlockStateId>,
    ) -> Option<(bool, Option<BlockStateId>)> {
        if self.kind != FLUID_PIPE {
            return None;
        }
        let mut slot = self
            .bracket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *slot == bracket {
            return Some((false, None));
        }
        let previous = std::mem::replace(&mut *slot, bracket);
        drop(slot);
        self.redraw_bracket.store(true, Ordering::Relaxed);
        world.update_block_entity(entity);
        world.update_neighbors(&self.position, None);
        Some((true, previous))
    }

    fn write_data(&self, nbt: &mut NbtCompound, client_packet: bool) {
        self.visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write_nbt(nbt);
        if self.kind == FLUID_PIPE {
            if let Some(bracket) = self.bracket()
                && let NbtTag::Compound(comp) =
                    crate::mods::create::contraption::entity::block_state_to_nbt(bracket)
            {
                nbt.put_compound("Bracket", comp);
            }
            if client_packet && self.redraw_bracket.swap(false, Ordering::Relaxed) {
                nbt.put_bool("Redraw", true);
            }
        }
    }

    /// Returns the fluid currently flowing through this pipe, if active.
    #[must_use]
    pub fn flowing_fluid(&self) -> FluidStack {
        let v = self
            .visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if v.ttl > 0 && !v.fluid.is_empty() {
            v.fluid.clone()
        } else {
            FluidStack::EMPTY
        }
    }

    fn note_flow(
        &self,
        world: &Arc<World>,
        fluid: &FluidStack,
        inbound: Option<BlockDirection>,
        outbound: Option<BlockDirection>,
        pressure: f32,
    ) {
        self.has_visual.store(true, Ordering::Relaxed);
        let changed = self
            .visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(fluid, inbound, outbound, pressure);
        if changed && let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

fn static_pipe_kind(kind: &str) -> &'static str {
    match kind {
        ENCASED_FLUID_PIPE => ENCASED_FLUID_PIPE,
        GLASS_FLUID_PIPE => GLASS_FLUID_PIPE,
        _ => FLUID_PIPE,
    }
}

impl BlockEntity for FluidPipeBlockEntity {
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
        let (cleared, active) = {
            let mut v = self
                .visual
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cleared = v.tick();
            (cleared, v.ttl > 0)
        };
        if !active {
            self.has_visual.store(false, Ordering::Relaxed);
        }
        if cleared && let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_data(nbt, false);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position, FLUID_PIPE)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_data(&mut nbt, true);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        if let Some(bracket) = self
            .bracket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            && let Some(item) = Item::from_registry_key(Block::from_state_id(bracket).name)
        {
            world.drop_stack_at(
                position.to_centered_f64(),
                Vector3::default(),
                ItemStack::new(1, item),
            );
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Create's `SmartFluidPipeBlockEntity`: straight pipe with fluid filter.
pub struct SmartFluidPipeBlockEntity {
    position: BlockPos,
    filtering: FilteringBehaviour,
    visual: Mutex<PipeFlowVisual>,
    has_visual: AtomicBool,
}

impl SmartFluidPipeBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            filtering: FilteringBehaviour::new(),
            visual: Mutex::new(PipeFlowVisual::default()),
            has_visual: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.filtering.read_nbt(nbt);
        be
    }

    /// Tests whether `fluid` is permitted through this smart fluid pipe.
    #[must_use]
    pub fn allows_fluid(&self, fluid: &FluidStack) -> bool {
        let filter = self.filtering.filter();
        crate::mods::create::logistics::filter::test_fluid(&filter, fluid)
    }

    /// Returns the fluid currently flowing through this smart pipe, if active.
    #[must_use]
    pub fn flowing_fluid(&self) -> FluidStack {
        let v = self
            .visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if v.ttl > 0 && !v.fluid.is_empty() {
            v.fluid.clone()
        } else {
            FluidStack::EMPTY
        }
    }

    fn note_flow(
        &self,
        world: &Arc<World>,
        fluid: &FluidStack,
        inbound: Option<BlockDirection>,
        outbound: Option<BlockDirection>,
        pressure: f32,
    ) {
        self.has_visual.store(true, Ordering::Relaxed);
        let changed = self
            .visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(fluid, inbound, outbound, pressure);
        if changed {
            self.sync(world);
        }
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for SmartFluidPipeBlockEntity {
    fn resource_location(&self) -> &'static str {
        SMART_FLUID_PIPE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn needs_tick(&self) -> bool {
        self.has_visual.load(Ordering::Relaxed)
    }

    fn tick(&self, world: &Arc<World>) {
        let (cleared, active) = {
            let mut v = self
                .visual
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cleared = v.tick();
            (cleared, v.ttl > 0)
        };
        if !active {
            self.has_visual.store(false, Ordering::Relaxed);
        }
        if cleared {
            self.sync(world);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.filtering.write_nbt(nbt);
        self.visual
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write_nbt(nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let f = self.filtering.filter();
        if crate::mods::create::logistics::filter::is_filter_item(&f) {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), f);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct ValvePointer {
    value: f32,
    target: f32,
    speed: f32,
}

impl Default for ValvePointer {
    fn default() -> Self {
        Self {
            value: 0.0,
            target: 0.0,
            speed: 0.0,
        }
    }
}

/// Create's `FluidValveBlockEntity`: opens when speed > 0, closes when speed <= 0.
pub struct FluidValveBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    pointer: Mutex<ValvePointer>,
}

impl FluidValveBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            pointer: Mutex::new(ValvePointer::default()),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        if let Some(p) = nbt.get_compound("Pointer") {
            let val = p.get_float("Value").unwrap_or(0.0);
            *be.pointer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = ValvePointer {
                value: val,
                target: p.get_float("Target").unwrap_or(val),
                speed: p.get_float("Speed").unwrap_or(0.0),
            };
        }
        be
    }

    fn lock_kinetic(&self) -> MutexGuard<'_, KineticData> {
        self.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl KineticEntity for FluidValveBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        0.0
    }
}

impl BlockEntity for FluidValveBlockEntity {
    fn resource_location(&self) -> &'static str {
        FLUID_VALVE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(&mut self.lock_kinetic(), false) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let speed = self.lock_kinetic().effective_speed();
        let chase_speed = (speed.abs() / 16.0 / 20.0).clamp(0.0, 1.0);
        let desired_target = if speed > 0.0 { 1.0f32 } else { 0.0f32 };
        let (new_val, params_changed) = {
            let mut ptr = self
                .pointer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let params_changed = (ptr.target - desired_target).abs() > 1e-4
                || (ptr.speed - chase_speed).abs() > 1e-5;
            ptr.target = desired_target;
            ptr.speed = chase_speed;
            if ptr.speed > 0.0 && (ptr.value - ptr.target).abs() > 1e-4 {
                if ptr.value < ptr.target {
                    ptr.value = (ptr.value + ptr.speed).min(ptr.target);
                } else {
                    ptr.value = (ptr.value - ptr.speed).max(ptr.target);
                }
            }
            (ptr.value, params_changed)
        };
        let (block, state) = world.get_block_and_state(&self.position);
        let mut state_changed = false;
        if block.name == FLUID_VALVE {
            let state_open = flag(state.id, "enabled");
            if state_open && new_val <= 1e-4 {
                let next = set_props(block, state.id, &[("enabled", "false")]);
                kinetics::switch_to_block_state(world, &self.position, next);
                state_changed = true;
            } else if !state_open && new_val >= 1.0 - 1e-4 {
                let next = set_props(block, state.id, &[("enabled", "true")]);
                kinetics::switch_to_block_state(world, &self.position, next);
                state_changed = true;
            }
        }
        if params_changed || state_changed {
            self.sync(world);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self.lock_kinetic();
        kinetics::write_nbt(&data, nbt);
        let p = *self
            .pointer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ptr = NbtCompound::new();
        ptr.put_float("Value", p.value);
        ptr.put_float("Target", p.target);
        ptr.put_float("Speed", p.speed);
        nbt.put_compound("Pointer", ptr);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = self;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Cached pipe-network discovery for [`PumpBlockEntity`], invalidated
/// only when one of the visited pipe/endpoint blocks actually changes state.
struct CachedPumpTopology {
    facing: BlockDirection,
    chunk_versions: Vec<(Vector2<i32>, u64)>,
    watched: Vec<(BlockPos, BlockStateId)>,
    sources: Vec<Endpoint>,
    targets: Vec<Endpoint>,
    in_pipes: Vec<PipeTrace>,
    out_pipes: Vec<PipeTrace>,
}

/// Create's `PumpBlockEntity`: drives fluid flow through connected pipes at
/// `max(1, floor(|speed| / 2))` mB/tick up to `MAX_PUMP_RANGE` (16) blocks.
pub struct PumpBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    /// Per-open-end pull/push accumulation buffers (1000 mB each).
    open_end_buffers: Mutex<HashMap<BlockPos, FluidStack>>,
    /// Earliest `world_age` at which this pump may transfer fluid after a
    /// neighbor change triggered `FluidPropagator.propagateChangedPipe`.
    ready_tick: AtomicI64,
    /// Last seen `[front, back]` block IDs at this pump's open faces.
    end_blocks: Mutex<Option<[BlockId; 2]>>,
    /// Cached upstream/downstream pipe-network endpoints.
    topology: Mutex<Option<Arc<CachedPumpTopology>>>,
}

impl PumpBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            open_end_buffers: Mutex::new(HashMap::new()),
            ready_tick: AtomicI64::new(0),
            end_blocks: Mutex::new(None),
            topology: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be
    }

    fn lock_kinetic(&self) -> MutexGuard<'_, KineticData> {
        self.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `PumpBlock.neighborChanged` -> `FluidPropagator.validateNeighbourChange`:
    /// pauses fluid transfer when a non-pipe, non-liquid block changes on either
    /// open face (`facing` or `facing.opposite()`).
    fn on_neighbor_changed(&self, world: &World) {
        let state = world.get_block_state_id(&self.position);
        let Some(facing) = crate::mods::create::decoration::facing_of(state) else {
            return;
        };
        let front_pos = self.position.offset(facing.to_offset());
        let back_pos = self.position.offset(facing.opposite().to_offset());
        let (front_block, front_state) = world.get_block_and_state(&front_pos);
        let (back_block, back_state) = world.get_block_and_state(&back_pos);
        let current = [front_block.id, back_block.id];
        let mut guard = self
            .end_blocks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = guard.replace(current);
        drop(guard);

        let should_reset = match prev {
            Some(prev) => {
                (prev[0] != current[0] && !is_pipe_like(front_block) && !front_state.is_liquid())
                    || (prev[1] != current[1]
                        && !is_pipe_like(back_block)
                        && !back_state.is_liquid())
            }
            None => {
                (!is_pipe_like(front_block) && !front_state.is_liquid())
                    || (!is_pipe_like(back_block) && !back_state.is_liquid())
            }
        };
        if should_reset {
            self.ready_tick.store(
                world.get_world_age() + PUMP_PROPAGATION_DELAY,
                Ordering::Relaxed,
            );
        }
    }

    /// Runs Layer I–III fluid transfer along pipes attached to this pump's pull
    /// (`facing.opposite()`) and push (`facing`) sides.
    #[expect(clippy::too_many_lines)]
    fn tick_pump(&self, world: &Arc<World>) {
        let state = world.get_block_state_id(&self.position);
        let Some(facing) = crate::mods::create::decoration::facing_of(state) else {
            return;
        };
        {
            let mut guard = self
                .end_blocks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_none() {
                let front = world
                    .get_block(&self.position.offset(facing.to_offset()))
                    .id;
                let back = world
                    .get_block(&self.position.offset(facing.opposite().to_offset()))
                    .id;
                *guard = Some([front, back]);
            }
        }
        if world.get_world_age() < self.ready_tick.load(Ordering::Relaxed) {
            return;
        }
        let speed = self.lock_kinetic().effective_speed().abs();
        if speed <= 0.0 {
            return;
        }
        let flow_rate = ((speed / 2.0) as i32).max(1);

        // Reuse cached pipe-network endpoints. Fast path checks per-chunk block
        // versions in O(1); if an unrelated block in a touched chunk changed,
        // verify only the watched pipe/endpoint positions before re-running BFS.
        let cached = {
            let mut guard = self
                .topology
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.as_mut().and_then(|topo| {
                if topo.facing != facing {
                    return None;
                }
                if topo
                    .chunk_versions
                    .iter()
                    .all(|&(c, v)| world.chunk_block_version(c) == v)
                {
                    return Some(Arc::clone(topo));
                }
                if topo
                    .watched
                    .iter()
                    .all(|&(p, s)| world.get_block_state_id(&p) == s)
                {
                    let refreshed = Arc::new(CachedPumpTopology {
                        facing: topo.facing,
                        chunk_versions: topo
                            .chunk_versions
                            .iter()
                            .map(|&(c, _)| (c, world.chunk_block_version(c)))
                            .collect(),
                        watched: topo.watched.clone(),
                        sources: topo.sources.clone(),
                        targets: topo.targets.clone(),
                        in_pipes: topo.in_pipes.clone(),
                        out_pipes: topo.out_pipes.clone(),
                    });
                    *topo = Arc::clone(&refreshed);
                    return Some(refreshed);
                }
                None
            })
        };
        let topo = cached.unwrap_or_else(|| {
            let mut touched_chunks = Vec::with_capacity(4);
            let mut watched = Vec::with_capacity(16);
            let mut record_block = |pos: BlockPos, state: BlockStateId| {
                let c = pos.chunk_position();
                if !touched_chunks.contains(&c) {
                    touched_chunks.push(c);
                }
                watched.push((pos, state));
            };
            record_block(self.position, state);
            let (sources, in_pipes) = discover_endpoints(
                world,
                self.position,
                facing.opposite(),
                true,
                &mut record_block,
            );
            let (targets, out_pipes) =
                discover_endpoints(world, self.position, facing, false, &mut record_block);
            let chunk_versions: Vec<_> = touched_chunks
                .into_iter()
                .map(|c| (c, world.chunk_block_version(c)))
                .collect();
            let topo = Arc::new(CachedPumpTopology {
                facing,
                chunk_versions,
                watched,
                sources,
                targets,
                in_pipes,
                out_pipes,
            });
            *self
                .topology
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&topo));
            topo
        });
        let sources = &topo.sources;
        let targets = &topo.targets;
        let in_pipes = &topo.in_pipes;
        let out_pipes = &topo.out_pipes;
        if sources.is_empty() || targets.is_empty() {
            return;
        }

        // Try draining up to `flow_rate` from the first available upstream source.
        let mut drained = FluidStack::EMPTY;
        let mut used_source: Option<&Endpoint> = None;
        for src in sources {
            let preview = drain_endpoint(world, src, &self.open_end_buffers, flow_rate, true);
            if preview.is_empty() {
                continue;
            }
            if !pipes_allow_fluid(world, in_pipes, &preview)
                || !pipes_allow_fluid(world, out_pipes, &preview)
            {
                continue;
            }
            drained = preview;
            used_source = Some(src);
            break;
        }
        let Some(src) = used_source else {
            return;
        };

        // Check open-ended pipe spill collisions (`FluidReactions.handlePipeSpillCollision`):
        // pouring fluid onto a different fluid in world reacts immediately without
        // draining the upstream tank.
        for dst in targets {
            if let Endpoint::OpenEnd(pos) = dst {
                try_open_end_spill_collision(world, *pos, &drained);
            }
        }

        // Two-pass even distribution across downstream targets.
        let mut accepted_total = 0i32;
        let n = targets.len() as i32;
        let per = (drained.amount / n).max(1);
        let mut rem = drained.amount;
        for dst in targets {
            if rem <= 0 {
                break;
            }
            let offer = FluidStack::new(&drained.id, per.min(rem));
            let took = fill_endpoint(world, dst, &self.open_end_buffers, &offer, true);
            accepted_total += took;
            rem -= took;
        }
        if accepted_total <= 0 {
            return;
        }

        // Execute drain and fill.
        let actual = drain_endpoint(world, src, &self.open_end_buffers, accepted_total, false);
        if actual.is_empty() {
            return;
        }
        let mut to_give = actual.amount;
        let per_exec = (to_give / n).max(1);
        for dst in targets {
            if to_give <= 0 {
                break;
            }
            let offer = FluidStack::new(&actual.id, per_exec.min(to_give));
            let gave = fill_endpoint(world, dst, &self.open_end_buffers, &offer, false);
            to_give -= gave;
        }

        // Sync visual fluid flow on traversed pipes.
        for &(pipe_pos, in_dir, out_dir) in in_pipes.iter().chain(out_pipes.iter()) {
            if let Some(be) = world.get_block_entity(&pipe_pos) {
                if let Some(pipe_be) = be.as_any().downcast_ref::<FluidPipeBlockEntity>() {
                    pipe_be.note_flow(world, &actual, in_dir, out_dir, speed);
                } else if let Some(smart_be) =
                    be.as_any().downcast_ref::<SmartFluidPipeBlockEntity>()
                {
                    smart_be.note_flow(world, &actual, in_dir, out_dir, speed);
                } else if let Some(copycat_be) =
                    be.as_any()
                        .downcast_ref::<crate::mods::copycats::CopycatsBlockEntity>()
                {
                    copycat_be.note_flow(world, &actual, in_dir, out_dir, speed);
                }
            }
        }
    }
}

impl KineticEntity for PumpBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        PUMP_STRESS_IMPACT
    }
}

impl BlockEntity for PumpBlockEntity {
    fn resource_location(&self) -> &'static str {
        MECHANICAL_PUMP
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(&mut self.lock_kinetic(), false) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        self.tick_pump(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self.lock_kinetic();
        kinetics::write_nbt(&data, nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = self;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone)]
enum Endpoint {
    Handler(Arc<dyn FluidHandler>),
    OpenEnd(BlockPos),
}

type PipeTrace = (BlockPos, Option<BlockDirection>, Option<BlockDirection>);

/// `VanillaFluidTargets.canProvideFluidWithoutCapability`: cauldrons and
/// beehives/bee nests connect to pipes and act as open-ended fluid sources.
fn is_vanilla_fluid_target(block: &Block) -> bool {
    block.id == Block::CAULDRON.id
        || block.id == Block::WATER_CAULDRON.id
        || block.id == Block::LAVA_CAULDRON.id
        || block.id == Block::BEEHIVE.id
        || block.id == Block::BEE_NEST.id
}

/// BFS through connected open pipes from `pump_pos` along `start_dir` up to
/// `MAX_PUMP_RANGE`, returning discovered fluid endpoints and traversed pipes.
/// Respects one-way pump pressure direction so a pump never pulls backward
/// through another pump pushing out of a shared manifold.
fn discover_endpoints(
    world: &Arc<World>,
    pump_pos: BlockPos,
    start_dir: BlockDirection,
    pulling: bool,
    record_block: &mut impl FnMut(BlockPos, BlockStateId),
) -> (Vec<Endpoint>, Vec<PipeTrace>) {
    let mut endpoints = Vec::new();
    let mut pipes = Vec::new();
    let mut visited = HashSet::from([pump_pos]);
    let mut queue = VecDeque::new();
    let first = pump_pos.offset(start_dir.to_offset());
    queue.push_back((first, start_dir.opposite(), 1usize));

    while let Some((pos, entered_from, dist)) = queue.pop_front() {
        if dist > MAX_PUMP_RANGE {
            continue;
        }
        let (block, state) = world.get_block_and_state(&pos);
        record_block(pos, state.id);
        if let Some(handler) = fluid_handler_at(world, &pos, Some(entered_from)) {
            endpoints.push(Endpoint::Handler(handler));
            continue;
        }
        if is_pipe_like(block) {
            if !pipe_open_towards(block, state.id, entered_from) {
                continue;
            }
            if block.name == MECHANICAL_PUMP
                && let Some(other_facing) = crate::mods::create::decoration::facing_of(state.id)
            {
                let aligned = if pulling {
                    other_facing == entered_from
                } else {
                    other_facing == entered_from.opposite()
                };
                if !aligned {
                    continue;
                }
            }
            if !visited.insert(pos) {
                continue;
            }
            let mut out_dir = None;
            for side in BlockDirection::all() {
                if side == entered_from || !pipe_open_towards(block, state.id, side) {
                    continue;
                }
                out_dir = Some(side);
                let next = pos.offset(side.to_offset());
                if !visited.contains(&next) {
                    queue.push_back((next, side.opposite(), dist + 1));
                }
            }
            pipes.push((pos, Some(entered_from), out_dir));
            continue;
        }
        // Open end facing air, liquid, cauldron, or beehive!
        if state.replaceable()
            || source_fluid_at(world, &pos).is_some()
            || is_vanilla_fluid_target(block)
        {
            endpoints.push(Endpoint::OpenEnd(pos));
        }
    }
    (endpoints, pipes)
}

fn pipes_allow_fluid(world: &World, pipes: &[PipeTrace], fluid: &FluidStack) -> bool {
    for &(pos, _, _) in pipes {
        if let Some(be) = world.get_block_entity(&pos)
            && let Some(smart) = be.as_any().downcast_ref::<SmartFluidPipeBlockEntity>()
            && !smart.allows_fluid(fluid)
        {
            return false;
        }
    }
    true
}

fn drain_endpoint(
    world: &Arc<World>,
    endpoint: &Endpoint,
    buffers: &Mutex<HashMap<BlockPos, FluidStack>>,
    max_drain: i32,
    simulate: bool,
) -> FluidStack {
    match endpoint {
        Endpoint::Handler(h) => h.drain(max_drain, simulate),
        Endpoint::OpenEnd(pos) => drain_open_end(world, *pos, buffers, max_drain, simulate),
    }
}

fn fill_endpoint(
    world: &Arc<World>,
    endpoint: &Endpoint,
    buffers: &Mutex<HashMap<BlockPos, FluidStack>>,
    resource: &FluidStack,
    simulate: bool,
) -> i32 {
    match endpoint {
        Endpoint::Handler(h) => h.fill(resource, simulate),
        Endpoint::OpenEnd(pos) => fill_open_end(world, *pos, buffers, resource, simulate),
    }
}

/// `OpenEndedPipe.drain` + `VanillaFluidTargets.drainBlock`.
fn drain_open_end(
    world: &Arc<World>,
    pos: BlockPos,
    buffers: &Mutex<HashMap<BlockPos, FluidStack>>,
    max_drain: i32,
    simulate: bool,
) -> FluidStack {
    {
        let mut map = buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(buf) = map.get_mut(&pos)
            && !buf.is_empty()
        {
            let take = max_drain.min(buf.amount);
            let out = FluidStack::new(&buf.id, take);
            if !simulate {
                buf.amount -= take;
                if buf.amount <= 0 {
                    map.remove(&pos);
                }
            }
            return out;
        }
    }

    let (block, state) = world.get_block_and_state(&pos);
    let pulled = if (block.id == Block::BEEHIVE.id || block.id == Block::BEE_NEST.id)
        && BeeNestLikeProperties::from_state_id(state.id).honey_level >= 5
    {
        if !simulate {
            let mut props = BeeNestLikeProperties::from_state_id(state.id);
            props.honey_level = 0;
            world.set_block_state(&pos, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        }
        FluidStack::new("create:honey", 250)
    } else if block.id == Block::LAVA_CAULDRON.id {
        if !simulate {
            world.set_block_state(
                &pos,
                Block::CAULDRON.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
        FluidStack::new("minecraft:lava", 1000)
    } else if block.id == Block::WATER_CAULDRON.id
        && block
            .properties(state.id)
            .is_some_and(|p| p.to_props().contains(&pumpkin_data::Property::Level(3)))
    {
        if !simulate {
            world.set_block_state(
                &pos,
                Block::CAULDRON.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
        FluidStack::new("minecraft:water", 1000)
    } else if let Some(fluid_id) = source_fluid_at(world, &pos) {
        if !simulate {
            // Preserve infinite 2x2 water sources (2+ adjacent water source or waterlogged blocks).
            let infinite_water = fluid_id == "minecraft:water"
                && [
                    BlockDirection::North,
                    BlockDirection::South,
                    BlockDirection::East,
                    BlockDirection::West,
                ]
                .into_iter()
                .filter(|d| {
                    super::fluid_state_at(world, &pos.offset(d.to_offset()))
                        == Some(("minecraft:water", true))
                })
                .count()
                    >= 2;
            if !infinite_water {
                world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        }
        FluidStack::new(fluid_id, 1000)
    } else {
        return FluidStack::EMPTY;
    };

    let take = max_drain.min(pulled.amount);
    if !simulate && pulled.amount > take {
        buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos, FluidStack::new(&pulled.id, pulled.amount - take));
    }
    FluidStack::new(&pulled.id, take)
}

/// `FluidReactions.handlePipeSpillCollision`: pouring fluid from an open-ended
/// pipe onto a different world fluid forms the reaction block immediately
/// without draining 1000 mB from the upstream tank.
fn try_open_end_spill_collision(world: &Arc<World>, pos: BlockPos, resource: &FluidStack) -> bool {
    let (_, existing_state) = world.get_block_and_state(&pos);
    if !existing_state.replaceable() {
        return false;
    }
    let Some((existing_fluid, existing_is_source)) = super::fluid_state_at(world, &pos) else {
        return false;
    };
    if canonical_fluid(existing_fluid) == canonical_fluid(&resource.id) {
        return false;
    }
    let reaction = match (
        canonical_fluid(&resource.id),
        canonical_fluid(existing_fluid),
    ) {
        ("minecraft:water", "minecraft:lava") => Some(if existing_is_source {
            Block::OBSIDIAN.default_state.id
        } else {
            Block::COBBLESTONE.default_state.id
        }),
        ("minecraft:lava", "minecraft:water") => Some(if existing_is_source {
            Block::STONE.default_state.id
        } else {
            Block::COBBLESTONE.default_state.id
        }),
        ("minecraft:lava", "create:honey") | ("create:honey", "minecraft:lava") => {
            Block::from_registry_key("create:limestone").map(|b| b.default_state.id)
        }
        ("minecraft:lava", "create:chocolate") | ("create:chocolate", "minecraft:lava") => {
            Block::from_registry_key("create:scoria").map(|b| b.default_state.id)
        }
        _ => None,
    };
    if let Some(solid) = reaction {
        world.set_block_state(&pos, solid, BlockFlags::NOTIFY_ALL);
        return true;
    }
    false
}

/// `OpenEndedPipe.fill` + `FluidReactions.handlePipeSpillCollision`.
fn fill_open_end(
    world: &Arc<World>,
    pos: BlockPos,
    buffers: &Mutex<HashMap<BlockPos, FluidStack>>,
    resource: &FluidStack,
    simulate: bool,
) -> i32 {
    // CEI `ExperienceEffectHandler`: open-ended pipes dispense liquid experience as XP orbs.
    if canonical_fluid(&resource.id) == crate::mods::create_enchantment_industry::EXPERIENCE_FLUID {
        if resource.amount <= 0 {
            return 0;
        }
        if !simulate {
            crate::entity::experience_orb::ExperienceOrbEntity::spawn(
                world,
                pos.to_centered_f64(),
                resource.amount as u32,
            );
        }
        return resource.amount;
    }
    let Some(place_state) = source_block_state_for(&resource.id) else {
        return 0;
    };
    let (_, existing_state) = world.get_block_and_state(&pos);
    if !existing_state.replaceable() {
        return 0;
    }
    // Never void fluid into an existing fluid source block.
    if source_fluid_at(world, &pos).is_some() {
        return 0;
    }
    if let Some((existing_fluid, _)) = super::fluid_state_at(world, &pos)
        && canonical_fluid(existing_fluid) != canonical_fluid(&resource.id)
    {
        return 0;
    }
    if simulate {
        return resource.amount;
    }
    let ready = {
        let mut map = buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let buf = map.entry(pos).or_insert(FluidStack::EMPTY);
        if buf.is_empty() {
            *buf = resource.clone();
        } else if buf.same_fluid(resource) {
            buf.amount += resource.amount;
        } else {
            *buf = resource.clone();
        }
        let ready = buf.amount >= 1000;
        if ready {
            buf.amount -= 1000;
            if buf.amount <= 0 {
                map.remove(&pos);
            }
        }
        ready
    };
    if ready {
        world.set_block_state(&pos, place_state, BlockFlags::NOTIFY_ALL);
    }
    resource.amount
}

fn is_pipe_like(block: &Block) -> bool {
    matches!(
        block.name,
        FLUID_PIPE
            | ENCASED_FLUID_PIPE
            | GLASS_FLUID_PIPE
            | MECHANICAL_PUMP
            | SMART_FLUID_PIPE
            | FLUID_VALVE
            | "copycats:copycat_fluid_pipe"
            | "copycats:copycat_glass_fluid_pipe"
    )
}

/// Whether `block`/`state` has an open fluid pipe port toward `side`.
#[must_use]
pub fn pipe_open_towards(block: &Block, state: BlockStateId, side: BlockDirection) -> bool {
    match block.name {
        FLUID_PIPE | ENCASED_FLUID_PIPE | "copycats:copycat_fluid_pipe" => {
            flag(state, direction_name(side))
        }
        GLASS_FLUID_PIPE | "copycats:copycat_glass_fluid_pipe" => {
            mods::state_prop(state, "axis")
                == Some(crate::mods::create::contraption::axis_name(side.to_axis()))
        }
        MECHANICAL_PUMP => crate::mods::create::decoration::facing_of(state)
            .is_some_and(|f| f.to_axis() == side.to_axis()),
        SMART_FLUID_PIPE => smart_pipe_axis(state) == side.to_axis(),
        FLUID_VALVE => flag(state, "enabled") && valve_pipe_axis(state) == Some(side.to_axis()),
        _ => false,
    }
}

fn smart_pipe_axis(state: BlockStateId) -> Axis {
    if mods::state_prop(state, "face") == Some("wall") {
        Axis::Y
    } else {
        crate::mods::create::decoration::facing_of(state).map_or(Axis::Z, |f| f.to_axis())
    }
}

fn valve_pipe_axis(state: BlockStateId) -> Option<Axis> {
    let facing = crate::mods::create::decoration::facing_of(state)?;
    let along_first = flag(state, "axis_along_first");
    // Shaft axis uses `along_first`; pipe runs along the remaining perpendicular axis (`!along_first`).
    Some(kinetics::rotation::axis_across(facing, !along_first))
}

fn can_connect_pipe(world: &World, pos: &BlockPos, side: BlockDirection) -> bool {
    let neighbor = pos.offset(side.to_offset());
    let (block, state) = world.get_block_and_state(&neighbor);
    if is_pipe_like(block) {
        if matches!(block.name, FLUID_PIPE | "copycats:copycat_fluid_pipe") {
            if block.name == FLUID_PIPE
                && let Some(be) = world.get_block_entity(&neighbor)
                && kinetics::blocks::bracket_of(&be).is_some()
            {
                return straight_pipe_axis(state.id) == Some(side.to_axis());
            }
            return true;
        }
        return pipe_open_towards(block, state.id, side.opposite())
            || (block.name == FLUID_VALVE && valve_pipe_axis(state.id) == Some(side.to_axis()));
    }
    is_vanilla_fluid_target(block) || has_fluid_handler_at(world, &neighbor, side.opposite())
}

fn direction_index(direction: BlockDirection) -> usize {
    BlockDirection::all()
        .iter()
        .position(|d| *d == direction)
        .unwrap_or(0)
}

/// Create's `FluidPipeBlock.updateBlockState`: every side that is not
/// `ignore` connects to what it can (an ignored side keeps what it had); a
/// single connection opens its far end too; with nothing to connect to the
/// pipe keeps a straight pair it had, or takes `preferred` and its opposite.
fn update_pipe_state(
    world: &World,
    block: &Block,
    state: BlockStateId,
    preferred: BlockDirection,
    ignore: Option<BlockDirection>,
    pos: &BlockPos,
) -> BlockStateId {
    let dirs = BlockDirection::all();
    let open = |d: BlockDirection| flag(state, direction_name(d));
    let previous_sides = dirs.iter().filter(|d| open(**d)).count();

    let mut connected = [false; 6];
    for (i, d) in dirs.iter().enumerate() {
        connected[i] = if Some(*d) == ignore {
            open(*d)
        } else {
            can_connect_pipe(world, pos, *d)
        };
    }

    // Add the opposite end when only one side connects.
    let sides: Vec<usize> = (0..6).filter(|i| connected[*i]).collect();
    if let [only] = sides[..] {
        connected[direction_index(dirs[only].opposite())] = true;
    } else if sides.is_empty() {
        // If we can't connect to anything and weren't connected before, do
        // nothing; else use the preferred direction.
        if previous_sides == 2 {
            return state;
        }
        connected[direction_index(preferred)] = true;
        connected[direction_index(preferred.opposite())] = true;
    }

    let props: Vec<(&str, &str)> = dirs
        .iter()
        .enumerate()
        .map(|(i, d)| (direction_name(*d), bool_str(connected[i])))
        .collect();
    set_props(block, state, &props)
}

/// `FluidPipeBlock.getStateForPlacement` shared by `create:fluid_pipe` and
/// `copycats:copycat_fluid_pipe`.
pub(in crate::mods) fn pipe_on_place(args: &OnPlaceArgs<'_>) -> BlockStateId {
    let base = set_props(
        args.block,
        args.block.default_state.id,
        &[("waterlogged", bool_str(args.replacing.water_source()))],
    );
    let looking = args.player.get_entity().get_entity_facing_order()[0].to_block_direction();
    update_pipe_state(args.world, args.block, base, looking, None, args.position)
}

/// `FluidPipeBlock.updateShape` shared by `create:fluid_pipe` and
/// `copycats:copycat_fluid_pipe`.
pub(in crate::mods) fn pipe_neighbor_update(
    args: &GetStateForNeighborUpdateArgs<'_>,
) -> BlockStateId {
    if args.state_id.is_waterlogged() {
        args.world.schedule_fluid_tick(
            &Fluid::WATER,
            *args.position,
            Fluid::WATER.flow.tick_delay,
            TickPriority::Normal,
        );
    }
    update_pipe_state(
        args.world,
        args.block,
        args.state_id,
        args.direction,
        Some(args.direction.opposite()),
        args.position,
    )
}

/// `GlassFluidPipeBlock.updateShape` shared by `create:glass_fluid_pipe` and
/// `copycats:copycat_glass_fluid_pipe`.
pub(in crate::mods) fn glass_pipe_neighbor_update(
    args: &GetStateForNeighborUpdateArgs<'_>,
) -> BlockStateId {
    if args.state_id.is_waterlogged() {
        args.world.schedule_fluid_tick(
            &Fluid::WATER,
            *args.position,
            Fluid::WATER.flow.tick_delay,
            TickPriority::Normal,
        );
    }
    args.state_id
}

/// `FluidPipeBlock.getAxis`: returns the axis of a straight 2-way pipe, or
/// `None` if the pipe is an elbow, tee, cross, or closed.
#[must_use]
pub(in crate::mods) fn straight_pipe_axis(state: BlockStateId) -> Option<Axis> {
    let open_count = BlockDirection::all()
        .iter()
        .filter(|d| flag(state, direction_name(**d)))
        .count();
    if open_count != 2 {
        return None;
    }
    [Axis::X, Axis::Y, Axis::Z].into_iter().find(|&a| {
        BlockDirection::all()
            .iter()
            .filter(|d| d.to_axis() == a)
            .all(|d| flag(state, direction_name(*d)))
    })
}

/// `AxisPipeBlock.toRegularPipe` / `CopycatGlassFluidPipeBlock.toRegularPipe`.
#[must_use]
pub(in crate::mods) fn glass_to_regular_pipe_state(
    world: &World,
    pos: &BlockPos,
    pipe: &Block,
    glass_state: BlockStateId,
) -> BlockStateId {
    let axis = match mods::state_prop(glass_state, "axis") {
        Some("x") => Axis::X,
        Some("z") => Axis::Z,
        _ => Axis::Y,
    };
    let side = [
        BlockDirection::East,
        BlockDirection::Up,
        BlockDirection::South,
    ]
    .into_iter()
    .find(|d| d.to_axis() == axis)
    .unwrap_or(BlockDirection::Up);
    let base_props: Vec<(&str, &str)> = BlockDirection::all()
        .iter()
        .map(|d| (direction_name(*d), bool_str(d.to_axis() == axis)))
        .chain(std::iter::once((
            "waterlogged",
            bool_str(flag(glass_state, "waterlogged")),
        )))
        .collect();
    let base = set_props(pipe, pipe.default_state.id, &base_props);
    update_pipe_state(world, pipe, base, side, None, pos)
}

// ---------------------------------------------------------------------------
// Block Behaviours
// ---------------------------------------------------------------------------

/// Create's `FluidPipeBlock` (`create:fluid_pipe`).
pub struct FluidPipeBlock;

impl BlockMetadata for FluidPipeBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[FLUID_PIPE])
    }
}

impl BlockBehaviour for FluidPipeBlock {
    /// `getStateForPlacement`: the default state towards the way the player
    /// looks, connected as `updateBlockState` has it. The default state has
    /// every side open (Create registers no default), so a pipe in the open
    /// ends up a straight pair along the look, not a six-way cross.
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        pipe_on_place(&args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                    *args.position,
                    FLUID_PIPE,
                )));
        }
    }

    /// `updateShape`: keeps waterlogged fluid flowing and updates pipe connections.
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        pipe_neighbor_update(&args)
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state = args.world.get_block_state_id(args.position);
        if is_item(args.item_stack, "create:copper_casing")
            && let Some(encased) = Block::from_registry_key(ENCASED_FLUID_PIPE)
        {
            let props: Vec<(&str, &str)> = BlockDirection::all()
                .iter()
                .map(|d| {
                    (
                        direction_name(*d),
                        bool_str(flag(state, direction_name(*d))),
                    )
                })
                .collect();
            let next = set_props(encased, encased.default_state.id, &props);
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            args.world
                .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                    *args.position,
                    ENCASED_FLUID_PIPE,
                )));
            return BlockActionResult::Success;
        }
        if wrench::is_wrench(args.item_stack) {
            return wrench_fluid_pipe(&args, state);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// `FluidPipeBlock.onWrenched`: removes an attached bracket first, otherwise
/// converts the pipe along its straight axis (or closest perpendicular axis
/// for elbows/tees) into a `create:glass_fluid_pipe`.
fn wrench_fluid_pipe(args: &UseWithItemArgs<'_>, state: BlockStateId) -> BlockActionResult {
    if args.player.get_entity().is_sneaking() {
        return wrench::use_on(args);
    }
    if let Some(be) = args.world.get_block_entity(args.position)
        && let Some((true, Some(prev_bracket))) =
            kinetics::blocks::set_bracket(args.world, &be, None)
    {
        let prev_block = Block::from_state_id(prev_bracket);
        args.world.play_sound_fine(
            if prev_block.name == "create:metal_bracket" {
                Sound::BlockMetalBreak
            } else {
                Sound::BlockWoodBreak
            },
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            0.75,
            1.0,
        );
        if args.player.gamemode.load() != GameMode::Creative
            && let Some(prev_item) = Item::from_registry_key(prev_block.name)
        {
            offer_or_drop_stack(args.player.as_ref(), ItemStack::new(1, prev_item));
        }
        return BlockActionResult::SuccessServer;
    }
    let clicked_face = *args.hit.face;
    let axis = straight_pipe_axis(state).unwrap_or_else(|| {
        let click = Vector3::new(
            f64::from(args.hit.cursor_pos.x),
            f64::from(args.hit.cursor_pos.y),
            f64::from(args.hit.cursor_pos.z),
        );
        let mut closest = f64::MAX;
        let mut best = BlockDirection::Up;
        for dir in BlockDirection::all() {
            if clicked_face.to_axis() != dir.to_axis() {
                let off = dir.to_offset();
                let dx = f64::from(off.x) + 0.5 - click.x;
                let dy = f64::from(off.y) + 0.5 - click.y;
                let dz = f64::from(off.z) + 0.5 - click.z;
                let dist_sq = dx * dx + dy * dy + dz * dz;
                if dist_sq < closest {
                    closest = dist_sq;
                    best = dir;
                }
            }
        }
        best.to_axis()
    });
    if clicked_face.to_axis() == axis {
        return BlockActionResult::Pass;
    }
    if let Some(glass) = Block::from_registry_key(GLASS_FLUID_PIPE) {
        let next = set_props(
            glass,
            glass.default_state.id,
            &[
                ("axis", crate::mods::create::contraption::axis_name(axis)),
                ("waterlogged", bool_str(flag(state, "waterlogged"))),
            ],
        );
        args.world
            .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
        args.world
            .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                *args.position,
                GLASS_FLUID_PIPE,
            )));
        return BlockActionResult::SuccessServer;
    }
    BlockActionResult::PassToDefaultBlockAction
}

/// Create's `EncasedPipeBlock` (`create:encased_fluid_pipe`).
pub struct EncasedFluidPipeBlock;

impl BlockMetadata for EncasedFluidPipeBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[ENCASED_FLUID_PIPE])
    }
}

impl BlockBehaviour for EncasedFluidPipeBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                    *args.position,
                    ENCASED_FLUID_PIPE,
                )));
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return wrench::use_on(&args);
            }
            if let Some(pipe) = Block::from_registry_key(FLUID_PIPE) {
                let state = args.world.get_block_state_id(args.position);
                // `transferSixWayProperties` onto the default pipe, then
                // `updateBlockState` from the first open side.
                let props: Vec<(&str, &str)> = BlockDirection::all()
                    .iter()
                    .map(|d| {
                        (
                            direction_name(*d),
                            bool_str(flag(state, direction_name(*d))),
                        )
                    })
                    .collect();
                let equivalent = set_props(pipe, pipe.default_state.id, &props);
                let first_found = BlockDirection::all()
                    .into_iter()
                    .find(|d| flag(state, direction_name(*d)))
                    .unwrap_or(BlockDirection::Up);
                let next = update_pipe_state(
                    args.world,
                    pipe,
                    equivalent,
                    first_found,
                    None,
                    args.position,
                );
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                args.world
                    .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                        *args.position,
                        FLUID_PIPE,
                    )));
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Create's `GlassFluidPipeBlock` (`create:glass_fluid_pipe`).
pub struct GlassFluidPipeBlock;

impl BlockMetadata for GlassFluidPipeBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[GLASS_FLUID_PIPE])
    }
}

impl BlockBehaviour for GlassFluidPipeBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                    *args.position,
                    GLASS_FLUID_PIPE,
                )));
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        glass_pipe_neighbor_update(&args)
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return wrench::use_on(&args);
            }
            if let Some(pipe) = Block::from_registry_key(FLUID_PIPE) {
                let state = args.world.get_block_state_id(args.position);
                let next = glass_to_regular_pipe_state(args.world, args.position, pipe, state);
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                args.world
                    .add_block_entity(Arc::new(FluidPipeBlockEntity::new(
                        *args.position,
                        FLUID_PIPE,
                    )));
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Create's `PumpBlock` (`create:mechanical_pump`).
pub struct MechanicalPumpBlock;

impl BlockMetadata for MechanicalPumpBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[MECHANICAL_PUMP])
    }
}

impl BlockBehaviour for MechanicalPumpBlock {
    /// `PumpBlock.getStateForPlacement`: starts from `DirectionalKineticBlock`
    /// plus waterlogging, then snaps to the nearest connectable pipe or fluid
    /// handler when not sneaking and not already on the same axis.
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let base = kinetics::blocks::directional_kinetic_on(&args);
        let to_place = set_props(
            args.block,
            base,
            &[("waterlogged", bool_str(args.replacing.water_source()))],
        );
        let entity = args.player.get_entity();
        let sneaking = entity.is_sneaking();
        let nearest = entity.get_entity_facing_order()[0].to_block_direction();
        let target_dir = if sneaking {
            nearest
        } else {
            nearest.opposite()
        };
        let tn = target_dir.to_offset();
        let mut best_connected: Option<BlockDirection> = None;
        let mut best_distance = f64::MAX;

        for d in BlockDirection::all() {
            if !can_connect_pipe(args.world, args.position, d) {
                continue;
            }
            let dn = d.to_offset();
            let dx = f64::from(dn.x - tn.x);
            let dy = f64::from(dn.y - tn.y);
            let dz = f64::from(dn.z - tn.z);
            let distance = (dx * dx + dy * dy + dz * dz).sqrt();
            if distance > best_distance {
                continue;
            }
            best_distance = distance;
            best_connected = Some(d);
        }

        if let Some(best) = best_connected
            && best.to_axis() != target_dir.to_axis()
            && !sneaking
        {
            return set_props(args.block, to_place, &[("facing", direction_name(best))]);
        }
        to_place
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(PumpBlockEntity::new(*args.position)));
        }
        kinetics::reset(args.world, args.position);
    }

    /// `PumpBlock.updateShape`: keeps water flowing out of waterlogged pumps.
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.state_id.is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(pump) = be.as_any().downcast_ref::<PumpBlockEntity>()
        {
            pump.on_neighbor_changed(args.world);
        }
    }

    fn on_state_replaced(&self, _args: OnStateReplacedArgs<'_>) {}

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return wrench::use_on(&args);
            }
            let state = args.world.get_block_state_id(args.position);
            if let Some(facing) = crate::mods::create::decoration::facing_of(state) {
                let flipped = set_props(
                    args.block,
                    state,
                    &[("facing", direction_name(facing.opposite()))],
                );
                args.world
                    .set_block_state(args.position, flipped, BlockFlags::NOTIFY_ALL);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Create's `SmartFluidPipeBlock` (`create:smart_fluid_pipe`).
pub struct SmartFluidPipeBlock;

impl BlockMetadata for SmartFluidPipeBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[SMART_FLUID_PIPE])
    }
}

impl BlockBehaviour for SmartFluidPipeBlock {
    /// `SmartFluidPipeBlock.getStateForPlacement` over `FaceAttachedHorizontalDirectionalBlock`.
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let looking_dirs = args.nearest_looking_directions();
        let horiz = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .opposite()
            .to_block_direction();
        let first = looking_dirs[0];
        let (mut face, mut facing) = if first.to_axis() == Axis::Y {
            let face = if first == BlockDirection::Up {
                "ceiling"
            } else {
                "floor"
            };
            (face, horiz)
        } else {
            ("wall", first.opposite())
        };

        let mut preferred_axis: Option<Axis> = None;
        for dir in BlockDirection::all() {
            if !can_connect_pipe(args.world, args.position, dir) {
                continue;
            }
            if let Some(axis) = preferred_axis {
                if axis != dir.to_axis() {
                    preferred_axis = None;
                    break;
                }
            } else {
                preferred_axis = Some(dir.to_axis());
            }
        }

        if preferred_axis == Some(Axis::Y) {
            face = "wall";
            facing = facing.opposite();
        } else if let Some(axis) = preferred_axis {
            if face == "wall" {
                face = "floor";
            }
            for dir in looking_dirs {
                if dir.to_axis() == axis {
                    facing = dir.opposite();
                }
            }
        }

        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("face", face),
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(SmartFluidPipeBlockEntity::new(*args.position)));
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.state_id.is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(smart) = be.as_any().downcast_ref::<SmartFluidPipeBlockEntity>() else {
            return BlockActionResult::Pass;
        };
        if smart
            .filtering
            .on_short_interact(args.world, args.position, args.player, args.hand)
        {
            smart.sync(args.world);
            BlockActionResult::Success
        } else {
            BlockActionResult::Pass
        }
    }
}

/// Create's `FluidValveBlock` (`create:fluid_valve`).
pub struct FluidValveBlock;

impl BlockMetadata for FluidValveBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[FLUID_VALVE])
    }
}

impl BlockBehaviour for FluidValveBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let sneaking = args.player.get_entity().is_sneaking();
        let looking = args.player.get_entity().get_facing().to_block_direction();
        let facing = if sneaking {
            looking
        } else {
            looking.opposite()
        };
        let preferred_shaft = if sneaking {
            None
        } else {
            kinetics::blocks::preferred_axis(args.world, args.position)
                .filter(|a| *a != facing.to_axis())
        };
        let along_first = preferred_shaft.map_or_else(
            || {
                if sneaking {
                    return facing.to_axis() != Axis::X;
                }
                // `FluidValveBlock.prefersConnectionTo(..., shaftAxis=false)`: prefer aligning
                // the pipe axis (`!along_first`) with adjacent connectable pipes/fluid handlers.
                let pipe_axis_true = kinetics::rotation::axis_across(facing, false);
                let pipe_axis_false = kinetics::rotation::axis_across(facing, true);
                let has_pipe_on = |axis: Axis| {
                    BlockDirection::all().into_iter().any(|d| {
                        d.to_axis() == axis && can_connect_pipe(args.world, args.position, d)
                    })
                };
                match (has_pipe_on(pipe_axis_true), has_pipe_on(pipe_axis_false)) {
                    (true, false) => true,
                    (false, true) => false,
                    _ => facing.to_axis() != Axis::X,
                }
            },
            |a| kinetics::rotation::axis_across(facing, true) == a,
        );
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("axis_along_first", bool_str(along_first)),
                ("enabled", "false"),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.state_id.is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FluidValveBlockEntity::new(*args.position)));
        }
        kinetics::reset(args.world, args.position);
    }

    fn on_state_replaced(&self, _args: OnStateReplacedArgs<'_>) {}

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Ensures `ItemStack` and `inventory` stay imported cleanly.
const _: fn() -> Option<ItemStack> = || None;
pub fn _smart_pipe_at(world: &World, pos: &BlockPos) -> Option<Arc<SmartFluidPipeBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}
