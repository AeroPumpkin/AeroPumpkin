//! Modular Accumulator, Creative Energy, Portable Energy Interface, and
//! Digital Adapter.

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

use super::energy::{
    CreativeEnergyStorage, EnergyStorage, InternalEnergyStorage, energy_storage_at,
};
use super::{
    CREATIVE_ENERGY, DIGITAL_ADAPTER, MOD_ID, MODULAR_ACCUMULATOR, PORTABLE_ENERGY_INTERFACE,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, OnPlaceArgs, PlacedArgs,
    UseWithItemArgs,
};
use crate::mods::create::decoration::{bool_str, set_props};
use crate::mods::create::kinetics::belt::{read_block_pos, write_block_pos};
use crate::mods::create::logistics::inventory;
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::direction_name;
use crate::world::World;

const ACCUMULATOR_CAPACITY: i32 = 2_000_000;
const ACCUMULATOR_MAX_IO: i32 = 5000;
const PEI_CAPACITY: i32 = 10_000;
const PEI_MAX_IO: i32 = 5000;

// ---------------------------------------------------------------------------
// ModularAccumulator (`createaddition:modular_accumulator`).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct AccMulti {
    controller: Option<BlockPos>,
    width: i32,
    height: i32,
}

impl Default for AccMulti {
    fn default() -> Self {
        Self {
            controller: None,
            width: 1,
            height: 1,
        }
    }
}

pub struct ModularAccumulatorBlockEntity {
    position: BlockPos,
    energy: Arc<InternalEnergyStorage>,
    multi: Mutex<AccMulti>,
    last_synced_energy: Mutex<i32>,
}

impl ModularAccumulatorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            energy: Arc::new(InternalEnergyStorage::new(
                ACCUMULATOR_CAPACITY,
                ACCUMULATOR_MAX_IO,
                ACCUMULATOR_MAX_IO,
            )),
            multi: Mutex::new(AccMulti::default()),
            last_synced_energy: Mutex::new(0),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        let controller = read_block_pos(nbt, "Controller").filter(|c| *c != position);
        let width = nbt.get_int("Size").unwrap_or(1).clamp(1, 3);
        let height = nbt.get_int("Height").unwrap_or(1).clamp(1, 5);
        *be.multi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = AccMulti {
            controller,
            width,
            height,
        };
        if controller.is_none() {
            let blocks = (width * width * height).max(1);
            be.energy
                .set_capacity(blocks.saturating_mul(ACCUMULATOR_CAPACITY));
            if let Some(ec) = nbt.get_compound("EnergyContent") {
                be.energy.read_nbt(ec);
            }
        }
        be
    }

    #[must_use]
    pub fn controller_be(&self, world: &World) -> Option<Arc<Self>> {
        let ctrl = self
            .multi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .controller;
        let pos = ctrl.unwrap_or(self.position);
        inventory::downcast_block_entity(&world.get_block_entity(&pos)?)
    }

    #[must_use]
    pub fn energy(&self, world: &World) -> Arc<dyn EnergyStorage> {
        self.controller_be(world).map_or_else(
            || Arc::clone(&self.energy) as Arc<dyn EnergyStorage>,
            |ctrl| Arc::clone(&ctrl.energy) as Arc<dyn EnergyStorage>,
        )
    }

    #[must_use]
    pub fn comparator_level(&self, world: &World) -> u8 {
        let storage = self.energy(world);
        let cap = storage.max_energy_stored().max(1);
        let amt = storage.energy_stored().clamp(0, cap);
        if amt == 0 {
            0
        } else {
            (1 + (i64::from(amt) * 14 / i64::from(cap))).min(15) as u8
        }
    }

    /// Recomputes vertical column connectivity (stacking up to 5 blocks high).
    pub fn refresh_column(&self, world: &Arc<World>) {
        // Walk down to lowest contiguous accumulator.
        let mut base = self.position;
        for _ in 0..5 {
            let below = base.down();
            if world.get_block(&below).name == MODULAR_ACCUMULATOR {
                base = below;
            } else {
                break;
            }
        }
        // Walk up to count contiguous height.
        let mut height = 0i32;
        while height < 5 {
            let p = BlockPos::new(base.0.x, base.0.y + height, base.0.z);
            if world.get_block(&p).name == MODULAR_ACCUMULATOR {
                height += 1;
            } else {
                break;
            }
        }
        if height <= 0 {
            return;
        }
        let mut total_energy = 0i32;
        for dy in 0..height {
            let p = BlockPos::new(base.0.x, base.0.y + dy, base.0.z);
            if let Some(be) = world.get_block_entity(&p)
                && let Some(acc) = be.as_any().downcast_ref::<Self>()
            {
                let m = *acc
                    .multi
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if m.controller.is_none() {
                    total_energy = total_energy.saturating_add(acc.energy.energy_stored());
                }
            }
        }
        for dy in 0..height {
            let p = BlockPos::new(base.0.x, base.0.y + dy, base.0.z);
            let (block, st) = world.get_block_and_state(&p);
            let want_bottom = bool_str(dy == 0);
            let want_top = bool_str(dy == height - 1);
            let next = set_props(block, st.id, &[("bottom", want_bottom), ("top", want_top)]);
            if next != st.id {
                world.set_block_state(&p, next, BlockFlags::NOTIFY_ALL);
            }
            if let Some(be) = world.get_block_entity(&p)
                && let Some(acc) = be.as_any().downcast_ref::<Self>()
            {
                let mut m = acc
                    .multi
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                m.width = 1;
                m.height = height;
                m.controller = if dy == 0 { None } else { Some(base) };
                drop(m);
                if dy == 0 {
                    acc.energy
                        .set_capacity(height.saturating_mul(ACCUMULATOR_CAPACITY));
                    let cur = acc.energy.energy_stored();
                    if total_energy > cur {
                        acc.energy.internal_produce_energy(total_energy - cur);
                    }
                } else {
                    acc.energy.set_capacity(ACCUMULATOR_CAPACITY);
                    acc.energy
                        .internal_consume_energy(acc.energy.energy_stored());
                }
                world.update_block_entity(&be);
            }
        }
    }
}

impl BlockEntity for ModularAccumulatorBlockEntity {
    fn resource_location(&self) -> &'static str {
        MODULAR_ACCUMULATOR
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let state_id = world.get_block_state_id(&self.position);
        let energy = self.energy(world);
        if mods::state_prop(state_id, "top") == Some("true")
            && let Some(target) =
                energy_storage_at(world, &self.position.up(), Some(BlockDirection::Down))
        {
            let want = target.receive_energy(ACCUMULATOR_MAX_IO, true);
            if want > 0 {
                let ext = energy.extract_energy(want, false);
                if ext > 0 {
                    target.receive_energy(ext, false);
                }
            }
        }
        if mods::state_prop(state_id, "bottom") == Some("true")
            && let Some(target) =
                energy_storage_at(world, &self.position.down(), Some(BlockDirection::Up))
        {
            let want = target.receive_energy(ACCUMULATOR_MAX_IO, true);
            if want > 0 {
                let ext = energy.extract_energy(want, false);
                if ext > 0 {
                    target.receive_energy(ext, false);
                }
            }
        }

        let is_ctrl = self
            .multi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .controller
            .is_none();
        if is_ctrl {
            let stored = self.energy.energy_stored();
            let mut last = self
                .last_synced_energy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if (stored - *last).abs() > 256 {
                *last = stored;
                drop(last);
                if let Some(be) = world.get_block_entity(&self.position) {
                    world.update_block_entity(&be);
                }
            }
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let m = *self
            .multi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(ctrl) = m.controller {
            write_block_pos(ctrl, "Controller", nbt);
        } else {
            let mut ec = NbtCompound::new();
            self.energy.write_nbt(&mut ec);
            nbt.put_compound("EnergyContent", ec);
            nbt.put_int(
                "EnergyCapacity",
                (m.width * m.width * m.height).max(1) * ACCUMULATOR_CAPACITY,
            );
            nbt.put_int("Size", m.width);
            nbt.put_int("Height", m.height);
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
        for p in [position.up(), position.down()] {
            if let Some(be) = world.get_block_entity(&p)
                && let Some(acc) = be.as_any().downcast_ref::<Self>()
            {
                acc.refresh_column(world);
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct ModularAccumulatorBlock;

impl BlockMetadata for ModularAccumulatorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[MODULAR_ACCUMULATOR])
    }
}

impl BlockBehaviour for ModularAccumulatorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        set_props(
            args.block,
            args.block.default_state.id,
            &[("top", "true"), ("bottom", "true")],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(acc) = be.as_any().downcast_ref::<ModularAccumulatorBlockEntity>()
        {
            acc.refresh_column(args.world);
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        args.world.get_block_entity(args.position).and_then(|be| {
            be.as_any()
                .downcast_ref::<ModularAccumulatorBlockEntity>()
                .map(|acc| acc.comparator_level(args.world))
        })
    }
}

// ---------------------------------------------------------------------------
// CreativeEnergy (`createaddition:creative_energy`).
// ---------------------------------------------------------------------------

pub struct CreativeEnergyBlockEntity {
    position: BlockPos,
    energy: Arc<CreativeEnergyStorage>,
}

impl CreativeEnergyBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            energy: Arc::new(CreativeEnergyStorage),
        }
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }
}

impl BlockEntity for CreativeEnergyBlockEntity {
    fn resource_location(&self) -> &'static str {
        CREATIVE_ENERGY
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        for dir in BlockDirection::all() {
            let neighbor = self.position.offset(dir.to_offset());
            if let Some(target) = energy_storage_at(world, &neighbor, Some(dir.opposite())) {
                target.receive_energy(i32::MAX, false);
            }
        }
    }

    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::new(position)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct CreativeEnergyBlock;

impl BlockMetadata for CreativeEnergyBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[CREATIVE_ENERGY])
    }
}

impl BlockBehaviour for CreativeEnergyBlock {
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// PortableEnergyInterface & DigitalAdapter.
// ---------------------------------------------------------------------------

pub struct PortableEnergyInterfaceBlockEntity {
    position: BlockPos,
    energy: Arc<InternalEnergyStorage>,
}

impl PortableEnergyInterfaceBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            energy: Arc::new(InternalEnergyStorage::new(
                PEI_CAPACITY,
                PEI_MAX_IO,
                PEI_MAX_IO,
            )),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.energy.read_nbt(nbt);
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }
}

impl BlockEntity for PortableEnergyInterfaceBlockEntity {
    fn resource_location(&self) -> &'static str {
        PORTABLE_ENERGY_INTERFACE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.energy.write_nbt(nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct PortableEnergyInterfaceBlock;

impl BlockMetadata for PortableEnergyInterfaceBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[PORTABLE_ENERGY_INTERFACE])
    }
}

impl BlockBehaviour for PortableEnergyInterfaceBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = args.direction.opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(dir))],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct DigitalAdapterBlockEntity {
    position: BlockPos,
}

impl DigitalAdapterBlockEntity {
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self { position }
    }
}

impl BlockEntity for DigitalAdapterBlockEntity {
    fn resource_location(&self) -> &'static str {
        DIGITAL_ADAPTER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::new(position)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct DigitalAdapterBlock;

impl BlockMetadata for DigitalAdapterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[DIGITAL_ADAPTER])
    }
}

impl BlockBehaviour for DigitalAdapterBlock {
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

#[allow(dead_code)]
const fn _assert_block_import(_: &Block) {}
