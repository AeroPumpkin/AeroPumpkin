//! Printer (`create_enchantment_industry:printer`).
//!
//! Copies enchanted books, enchanting templates, custom names, and written
//! books onto items passing underneath on a depot or belt, consuming liquid
//! experience.

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::data_component_impl::CustomNameImpl;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{BlockId, BlockState, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use super::{
    EXPERIENCE_FLUID, MOD_ID, PRINTER, item_disenchant_xp, read_enchantments, write_enchantments,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, NormalUseArgs, OnPlaceArgs,
    PathComputationType, UseWithItemArgs,
};
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::create::fluids::{self, FluidHandler, FluidStack, FluidTank};
use crate::mods::create::logistics::inventory;
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::simulated::directional_axis::direction_name;
use crate::world::World;

const PRINTER_FLUID_CAPACITY: i32 = 4000;
const PROCESSING_TIME: i32 = 50;
const NAME_PRINT_COST: i32 = 10;

struct PrinterFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    tank: Arc<FluidTank>,
}

impl FluidHandler for PrinterFluidHandler {
    fn tanks(&self) -> usize {
        1
    }

    fn fluid_in_tank(&self, _tank: usize) -> FluidStack {
        self.tank.fluid()
    }

    fn tank_capacity(&self, _tank: usize) -> i32 {
        self.tank.capacity()
    }

    fn fill(&self, resource: &FluidStack, simulate: bool) -> i32 {
        let filled = self.tank.fill(resource, simulate);
        if filled > 0
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.tank.drain(max_drain, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.tank.drain_matching(resource, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }
}

pub struct PrinterBlockEntity {
    position: BlockPos,
    tank: Arc<FluidTank>,
    template: Mutex<ItemStack>,
    processing_ticks: Mutex<i32>,
}

impl PrinterBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tank: Arc::new(FluidTank::new(PRINTER_FLUID_CAPACITY)),
            template: Mutex::new(ItemStack::EMPTY.clone()),
            processing_ticks: Mutex::new(-1),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if nbt.get_list("Tanks").is_some() {
            fluids::read_tank_list(nbt, "Tanks", std::slice::from_ref(be.tank.as_ref()));
        } else if let Some(tank_nbt) = nbt.get_compound("TankContent") {
            be.tank.read_nbt(tank_nbt);
        }
        if let Some(tpl_nbt) = nbt.get_compound("Template") {
            *be.template
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(tpl_nbt);
        }
        *be.processing_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTicks").unwrap_or(-1);
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        Arc::new(PrinterFluidHandler {
            world: Arc::clone(world),
            position: self.position,
            tank: Arc::clone(&self.tank),
        })
    }

    #[must_use]
    pub fn comparator_level(&self) -> u8 {
        let cap = self.tank.capacity().max(1);
        let amt = self.tank.amount().clamp(0, cap);
        if amt == 0 {
            0
        } else {
            (1 + (amt * 14) / cap).min(15) as u8
        }
    }

    fn set_template(&self, world: &Arc<World>, stack: ItemStack) {
        *self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    /// Attempts to print the stored template onto `input`. Returns `(result_stack, xp_cost)`.
    fn compute_print(&self, input: &ItemStack) -> Option<(ItemStack, i32)> {
        if input.is_empty() {
            return None;
        }
        let template = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if template.is_empty() {
            return None;
        }
        // 1. Enchanted book copying onto plain book.
        if template.item.registry_key == "minecraft:enchanted_book"
            && input.item.registry_key == "minecraft:book"
        {
            let enchants = read_enchantments(&template);
            if !enchants.is_empty() {
                let cost = item_disenchant_xp(&template).max(10);
                let mut out = ItemStack::new(1, &Item::ENCHANTED_BOOK);
                write_enchantments(&mut out, enchants);
                return Some((out, cost));
            }
        }
        // 2. Written book copying onto writable book or book.
        if template.item.registry_key == "minecraft:written_book"
            && matches!(
                input.item.registry_key,
                "minecraft:writable_book" | "minecraft:book"
            )
        {
            return Some((template.copy_with_count(1), 10));
        }
        // 3. Custom name copying from name tag / named item onto any item.
        if let Some(name) = template.get_data_component::<CustomNameImpl>() {
            let mut out = input.copy_with_count(1);
            out.set_data_component(name.clone());
            return Some((out, NAME_PRINT_COST));
        }
        None
    }

    fn tick_depot_below(&self, world: &Arc<World>) {
        let target_pos = self.position.down().down();
        let Some(depot) = crate::mods::create::logistics::depot::depot_at(world, &target_pos)
        else {
            return;
        };
        let held = depot.held_stack();
        let Some((result, cost)) = self.compute_print(&held) else {
            return;
        };
        let fluid = self.tank.fluid();
        if !fluid.matches_id(EXPERIENCE_FLUID) || fluid.amount < cost {
            return;
        }
        let mut ticks = self
            .processing_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *ticks < 0 {
            *ticks = PROCESSING_TIME;
            drop(ticks);
            play_named_sound(
                world,
                "create:spouting",
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                0.75,
                1.0,
                None,
            );
            if let Some(be) = world.get_block_entity(&self.position) {
                world.update_block_entity(&be);
            }
            return;
        }
        if *ticks == 5 {
            self.tank
                .drain_matching(&FluidStack::new(EXPERIENCE_FLUID, cost), false);
            depot.replace_held(world, result);
            if let Some(be) = world.get_block_entity(&self.position) {
                world.update_block_entity(&be);
            }
        }
    }
}

impl BlockEntity for PrinterBlockEntity {
    fn resource_location(&self) -> &'static str {
        PRINTER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        {
            let mut ticks = self
                .processing_ticks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *ticks >= 0 {
                *ticks -= 1;
            }
        }
        self.tick_depot_below(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        fluids::write_tank_list(nbt, "Tanks", std::slice::from_ref(self.tank.as_ref()));
        let tpl = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !tpl.is_empty() {
            nbt.put_compound("Template", inventory::write_stack(&tpl));
        }
        nbt.put_int(
            "ProcessingTicks",
            *self
                .processing_ticks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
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

pub struct PrinterBlock;

impl BlockMetadata for PrinterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[PRINTER])
    }
}

impl BlockBehaviour for PrinterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(printer) = be.as_any().downcast_ref::<PrinterBlockEntity>()
        {
            printer.set_template(args.world, ItemStack::EMPTY.clone());
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if !args.item_stack.is_empty()
            && let Some(be) = args.world.get_block_entity(args.position)
            && let Some(printer) = be.as_any().downcast_ref::<PrinterBlockEntity>()
        {
            printer.set_template(args.world, args.item_stack.copy_with_count(1));
            return BlockActionResult::Success;
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        args.world.get_block_entity(args.position).and_then(|be| {
            be.as_any()
                .downcast_ref::<PrinterBlockEntity>()
                .map(PrinterBlockEntity::comparator_level)
        })
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}
