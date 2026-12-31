//! Mechanical Grindstone (`create_enchantment_industry:mechanical_grindstone`)
//! and Grindstone Drain (`create_enchantment_industry:grindstone_drain`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    EXPERIENCE_FLUID, GRINDSTONE_DRAIN, MECHANICAL_GRINDSTONE, MOD_ID, adjust_player_xp,
    disenchant_item, item_disenchant_xp,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, NormalUseArgs, OnPlaceArgs, PlacedArgs,
    UpdateEntityMovementAfterFallOnArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::item::ItemEntity;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::contraption::axis_name;
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::create::fluids::{self, FluidHandler, FluidStack, FluidTank};
use crate::mods::create::kinetics::{self, KineticCell, KineticData, KineticEntity};
use crate::mods::create::logistics::inventory::{self, ItemHandler, SlotBuffer};
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const GRINDSTONE_STRESS_IMPACT: f32 = 4.0;
const DRAIN_FLUID_CAPACITY: i32 = 5000;
const DRAIN_SLOTS: usize = 4;

fn grinding_recipe(item: &pumpkin_data::item::Item) -> Option<&'static mods::ProcessingRecipe> {
    mods::processing_recipe("create_enchantment_industry:grinding", item)
}

fn polishing_recipe(item: &pumpkin_data::item::Item) -> Option<&'static mods::ProcessingRecipe> {
    mods::processing_recipe("create:sandpaper_polishing", item)
}

/// Returns the `GrindstoneDrainBlockEntity` at `pos`, if any.
#[must_use]
pub fn grindstone_drain_at(
    world: &World,
    pos: &BlockPos,
) -> Option<Arc<GrindstoneDrainBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

// ---------------------------------------------------------------------------
// MechanicalGrindstoneBlock (`create_enchantment_industry:mechanical_grindstone`).
// ---------------------------------------------------------------------------

pub struct MechanicalGrindstoneBlock;

impl BlockMetadata for MechanicalGrindstoneBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[MECHANICAL_GRINDSTONE])
    }
}

impl BlockBehaviour for MechanicalGrindstoneBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        kinetics::blocks::shaft_on(&args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let below = args.position.down();
        let Some(be) = args.world.get_block_entity(&below) else {
            return BlockActionResult::Pass;
        };
        let Some(drain) = inventory::downcast_block_entity::<GrindstoneDrainBlockEntity>(&be)
        else {
            return BlockActionResult::Pass;
        };
        let extracted = drain.take_input(args.world);
        if extracted.is_empty() {
            return BlockActionResult::Pass;
        }
        offer_or_drop_stack(args.player.as_ref(), extracted);
        BlockActionResult::Success
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if args.item_stack.is_empty() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return BlockActionResult::Pass;
        }
        let speed = kinetics::at(args.world, args.position)
            .and_then(|e| kinetics::speed(&e))
            .unwrap_or(0.0)
            .abs();
        if speed < 30.0 {
            return BlockActionResult::Pass;
        }
        // 1. Sandpaper polishing recipe (`MechanicalGrindstoneBlock.useItemOn`).
        if let Some(recipe) = polishing_recipe(args.item_stack.item)
            && let Some((first_stack, _)) = recipe.results.first()
        {
            args.item_stack.decrement(1);
            offer_or_drop_stack(args.player.as_ref(), first_stack.clone());
            args.world.play_sound(
                Sound::BlockGrindstoneUse,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            return BlockActionResult::Success;
        }
        // 2. Vanilla grindstone disenchanting -> XP awarded to player.
        if let Some((result, xp)) = disenchant_item(args.item_stack) {
            args.item_stack.decrement(1);
            offer_or_drop_stack(args.player.as_ref(), result);
            adjust_player_xp(args.player, xp);
            args.world.play_sound(
                Sound::BlockGrindstoneUse,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }
}

// ---------------------------------------------------------------------------
// GrindstoneDrainBlock & GrindstoneDrainBlockEntity.
// ---------------------------------------------------------------------------

struct DrainFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    tank: Arc<FluidTank>,
}

impl FluidHandler for DrainFluidHandler {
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

struct ProcessingState {
    remaining_time: f32,
    recipe_duration: f32,
    applied_recipe: bool,
}

impl Default for ProcessingState {
    fn default() -> Self {
        Self {
            remaining_time: -1.0,
            recipe_duration: 0.0,
            applied_recipe: false,
        }
    }
}

pub struct GrindstoneDrainBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    tank: Arc<FluidTank>,
    inventory: SlotBuffer,
    processing: Mutex<ProcessingState>,
    processed_item: Mutex<ItemStack>,
    changed: AtomicBool,
}

impl GrindstoneDrainBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            tank: Arc::new(FluidTank::new(DRAIN_FLUID_CAPACITY)),
            inventory: SlotBuffer::new(DRAIN_SLOTS),
            processing: Mutex::new(ProcessingState::default()),
            processed_item: Mutex::new(ItemStack::EMPTY.clone()),
            changed: AtomicBool::new(false),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        if nbt.get_list("Tanks").is_some() {
            fluids::read_tank_list(nbt, "Tanks", std::slice::from_ref(be.tank.as_ref()));
        } else if let Some(tank_nbt) = nbt.get_compound("TankContent") {
            be.tank.read_nbt(tank_nbt);
        }
        if let Some(inv_nbt) = nbt.get_compound("Inventory") {
            let loaded = SlotBuffer::from_nbt(inv_nbt, DRAIN_SLOTS);
            for s in 0..DRAIN_SLOTS {
                be.inventory.set_stack(s, loaded.stack_in_slot(s));
            }
            let mut proc = be
                .processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            proc.remaining_time = inv_nbt.get_float("ProcessingTime").unwrap_or(-1.0);
            proc.recipe_duration = inv_nbt
                .get_float("RecipeTime")
                .or_else(|| inv_nbt.get_float("RecipeDuration"))
                .unwrap_or(0.0);
            proc.applied_recipe = inv_nbt.get_bool("AppliedRecipe").unwrap_or(false);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        Arc::new(DrainFluidHandler {
            world: Arc::clone(world),
            position: self.position,
            tank: Arc::clone(&self.tank),
        })
    }

    fn speed(&self) -> f32 {
        kinetics::cell_speed(&self.kinetic)
    }

    fn relative_speed(&self, world: &Arc<World>) -> f32 {
        let speed = self.speed();
        if speed == 0.0 {
            return 0.0;
        }
        let above = self.position.up();
        let (above_block, above_state) = world.get_block_and_state(&above);
        if above_block.name != MECHANICAL_GRINDSTONE {
            return 0.0;
        }
        let Some(drain_facing) = facing(world.get_block_state_id(&self.position)) else {
            return 0.0;
        };
        let above_axis = mods::state_prop(above_state.id, "axis").unwrap_or("y");
        if above_axis != axis_name(drain_facing.to_axis()) {
            return 0.0;
        }
        let above_speed = kinetics::at(world, &above)
            .and_then(|e| kinetics::speed(&e))
            .unwrap_or(0.0);
        if speed > 0.0 {
            if above_speed < 0.0 {
                speed.min(-above_speed)
            } else {
                0.0
            }
        } else if above_speed > 0.0 {
            (-speed).min(above_speed)
        } else {
            0.0
        }
    }

    fn output_side(&self, world: &World) -> BlockDirection {
        let dir = facing(world.get_block_state_id(&self.position)).unwrap_or(BlockDirection::North);
        let speed = if matches!(dir, BlockDirection::West | BlockDirection::North) {
            -self.speed()
        } else {
            self.speed()
        };
        if speed > 0.0 {
            dir.rotate_clockwise()
        } else {
            dir.rotate_counter_clockwise()
        }
    }

    fn all_slots_empty(&self) -> bool {
        (0..DRAIN_SLOTS).all(|s| self.inventory.stack_in_slot(s).is_empty())
    }

    /// True when no item is currently being processed or awaiting export.
    #[must_use]
    pub fn can_accept_item(&self) -> bool {
        if !self.all_slots_empty() {
            return false;
        }
        let proc = self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        proc.remaining_time < 0.0
    }

    fn required_fluid_space(stack: &ItemStack) -> i32 {
        let disenchant_xp = item_disenchant_xp(stack);
        let recipe_fluid = grinding_recipe(stack.item)
            .and_then(|r| r.fluid_results.first())
            .map_or(0, |f| f.amount);
        disenchant_xp.max(recipe_fluid)
    }

    /// `GrindstoneDrainBlockEntity.getProcessDuration`.
    fn process_duration(stack: &ItemStack) -> f32 {
        let size_mod = (i32::from(stack.item_count) / 5).max(1) as f32;
        if let Some(recipe) = grinding_recipe(stack.item) {
            return (recipe.time as f32) * size_mod;
        }
        if polishing_recipe(stack.item).is_some() || disenchant_item(stack).is_some() {
            return 50.0 * size_mod;
        }
        10.0
    }

    fn insert_single(&self, stack: &ItemStack, simulate: bool) -> ItemStack {
        if stack.is_empty() || !self.can_accept_item() {
            return stack.clone();
        }
        if Self::required_fluid_space(stack) > self.tank.space() {
            return stack.clone();
        }
        let single = stack.copy_with_count(1);
        if !simulate {
            let duration = Self::process_duration(&single);
            self.inventory.set_stack(0, single);
            let mut proc = self
                .processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            proc.remaining_time = duration;
            proc.recipe_duration = duration;
            proc.applied_recipe = false;
            drop(proc);
            self.changed.store(true, Ordering::Relaxed);
        }
        if stack.item_count > 1 {
            stack.copy_with_count(stack.item_count - 1)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    /// `DirectBeltInputBehaviour.handleInsertion` for belts and chutes.
    pub fn insert_direct(
        &self,
        world: &Arc<World>,
        stack: &ItemStack,
        simulate: bool,
    ) -> ItemStack {
        let rem = self.insert_single(stack, simulate);
        if !simulate && rem.item_count != stack.item_count {
            self.changed.store(false, Ordering::Relaxed);
            self.sync(world);
        }
        rem
    }

    pub fn try_insert_stack(&self, world: &Arc<World>, stack: ItemStack) -> ItemStack {
        self.insert_direct(world, &stack, false)
    }

    fn apply_recipe(&self) {
        let input = self.inventory.stack_in_slot(0);
        if input.is_empty() {
            return;
        }
        // 1. CEI Grinding recipe (with fluid ingredient drain or fluid result fill).
        if let Some(recipe) = grinding_recipe(input.item) {
            if let Some(fluid_ing) = recipe.fluid_ingredients.first() {
                let current = self.tank.fluid();
                if !current.matches_ingredient(fluid_ing) {
                    return;
                }
                let _ = self.tank.drain(fluid_ing.amount, false);
            } else if let Some(fluid_out) = recipe.fluid_results.first() {
                let fs = FluidStack::new(fluid_out.id, fluid_out.amount);
                if self.tank.fill(&fs, true) < fs.amount {
                    return;
                }
                let _ = self.tank.fill(&fs, false);
            }
            for s in 0..DRAIN_SLOTS {
                self.inventory.set_stack(s, ItemStack::EMPTY.clone());
            }
            for (idx, (res_stack, _)) in recipe.results.iter().take(DRAIN_SLOTS - 1).enumerate() {
                self.inventory.set_stack(idx + 1, res_stack.clone());
            }
            return;
        }
        // 2. Create Sandpaper Polishing recipe.
        if let Some(recipe) = polishing_recipe(input.item)
            && let Some((res_stack, _)) = recipe.results.first()
        {
            for s in 0..DRAIN_SLOTS {
                self.inventory.set_stack(s, ItemStack::EMPTY.clone());
            }
            self.inventory.set_stack(1, res_stack.clone());
            return;
        }
        // 3. Vanilla grindstone disenchanting -> liquid XP.
        if let Some((out, xp)) = disenchant_item(&input) {
            let fs = FluidStack::new(EXPERIENCE_FLUID, xp);
            if self.tank.fill(&fs, true) >= fs.amount {
                let _ = self.tank.fill(&fs, false);
                for s in 0..DRAIN_SLOTS {
                    self.inventory.set_stack(s, ItemStack::EMPTY.clone());
                }
                self.inventory.set_stack(1, out);
            }
        }
    }

    pub fn take_input(&self, world: &Arc<World>) -> ItemStack {
        let stack = self.inventory.stack_in_slot(0);
        if stack.is_empty() {
            return ItemStack::EMPTY.clone();
        }
        for s in 0..DRAIN_SLOTS {
            self.inventory.set_stack(s, ItemStack::EMPTY.clone());
        }
        let mut proc = self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        proc.remaining_time = -1.0;
        proc.applied_recipe = false;
        drop(proc);
        self.sync(world);
        stack
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl KineticEntity for GrindstoneDrainBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        GRINDSTONE_STRESS_IMPACT
    }
}

impl BlockEntity for GrindstoneDrainBlockEntity {
    fn resource_location(&self) -> &'static str {
        GRINDSTONE_DRAIN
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
        if self.changed.swap(false, Ordering::Relaxed) {
            self.sync(world);
        }
        let rel_speed = self.relative_speed(world);
        if rel_speed <= 0.0 {
            return;
        }
        let step = (rel_speed / 24.0).clamp(1.0, 128.0);
        let mut should_apply = false;
        let mut should_export = false;
        {
            let mut proc = self
                .processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if proc.remaining_time < 0.0 {
                let input = self.inventory.stack_in_slot(0);
                if !input.is_empty() && !proc.applied_recipe {
                    let duration = Self::process_duration(&input);
                    proc.remaining_time = duration;
                    proc.recipe_duration = duration;
                } else {
                    return;
                }
            }
            proc.remaining_time -= step;
            if proc.remaining_time < 5.0 && !proc.applied_recipe {
                should_apply = true;
                proc.applied_recipe = true;
                proc.recipe_duration = 20.0;
                proc.remaining_time = 20.0;
            } else if proc.remaining_time <= 0.0 {
                proc.remaining_time = 0.0;
                should_export = true;
            }
        }
        if should_apply {
            let input = self.inventory.stack_in_slot(0);
            if !input.is_empty() {
                *self
                    .processed_item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = input;
            }
            self.apply_recipe();
            world.play_sound(
                Sound::BlockGrindstoneUse,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
            );
            self.sync(world);
        }
        if should_export {
            let out_dir = self.output_side(world);
            let output_pos = self.position.offset(out_dir.to_offset());
            if let Some(target) =
                crate::mods::create::kinetics::belt::direct_input_at(world, &output_pos)
            {
                let mut moved = false;
                if crate::mods::create::kinetics::belt::can_insert_from_side(
                    &target, world, out_dir,
                ) {
                    for slot in 0..DRAIN_SLOTS {
                        let stack = self.inventory.stack_in_slot(slot);
                        if stack.is_empty() {
                            continue;
                        }
                        let rem = crate::mods::create::kinetics::belt::insert_from_side(
                            &target, world, &stack, out_dir,
                        );
                        if !ItemStack::are_equal(&rem, &stack) {
                            self.inventory.set_stack(slot, rem);
                            moved = true;
                        }
                    }
                }
                if self.all_slots_empty() {
                    let mut proc = self
                        .processing
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    proc.remaining_time = -1.0;
                    proc.applied_recipe = false;
                    moved = true;
                }
                if moved {
                    self.sync(world);
                }
                return;
            }
            let out_pos = self.position.to_centered_f64().add(&Vector3::new(
                f64::from(out_dir.to_offset().x) * 0.5,
                0.5,
                f64::from(out_dir.to_offset().z) * 0.5,
            ));
            let out_vel = Vector3::new(
                f64::from(out_dir.to_offset().x) * 0.0625,
                0.125,
                f64::from(out_dir.to_offset().z) * 0.0625,
            );
            for slot in 0..DRAIN_SLOTS {
                let stack = self.inventory.stack_in_slot(slot);
                if !stack.is_empty() {
                    self.inventory.set_stack(slot, ItemStack::EMPTY.clone());
                    world.drop_stack_at(out_pos, out_vel, stack);
                }
            }
            {
                let mut proc = self
                    .processing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                proc.remaining_time = -1.0;
                proc.applied_recipe = false;
            }
            self.sync(world);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
        fluids::write_tank_list(nbt, "Tanks", std::slice::from_ref(self.tank.as_ref()));
        let mut inv = NbtCompound::new();
        self.inventory.write(&mut inv);
        let proc = self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.put_float("ProcessingTime", proc.remaining_time);
        inv.put_float("RecipeTime", proc.recipe_duration);
        inv.put_bool("AppliedRecipe", proc.applied_recipe);
        nbt.put_compound("Inventory", inv);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        let processed = std::mem::replace(
            &mut *self
                .processed_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            ItemStack::EMPTY.clone(),
        );
        if !processed.is_empty() {
            nbt.put_compound("ProcessedItem", inventory::write_stack(&processed));
        }
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
        let at = position.to_centered_f64();
        for stack in self.inventory.stacks() {
            if !stack.is_empty() {
                world.drop_stack_at(at, Vector3::default(), stack);
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ItemHandler for GrindstoneDrainBlockEntity {
    fn slots(&self) -> usize {
        DRAIN_SLOTS
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        self.inventory.stack_in_slot(slot)
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot != 0 {
            return stack.clone();
        }
        self.insert_single(stack, simulate)
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot == 0 {
            return ItemStack::EMPTY.clone();
        }
        self.inventory.extract(slot, amount, simulate)
    }

    fn slot_limit(&self, slot: usize) -> u8 {
        if slot == 0 {
            1
        } else {
            self.inventory.slot_limit(slot)
        }
    }

    fn is_item_valid(&self, slot: usize, _stack: &ItemStack) -> bool {
        slot == 0
    }
}

pub struct GrindstoneDrainBlock;

impl BlockMetadata for GrindstoneDrainBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[GRINDSTONE_DRAIN])
    }
}

impl BlockBehaviour for GrindstoneDrainBlock {
    /// `GrindstoneDrainBlock.getPreferredHorizontalFacing`: prefers adjacent
    /// horizontal kinetic shafts, then adjacent fluid pipes (opposite), then
    /// opposite of the player's horizontal facing.
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let preferred = if args.player.get_entity().is_sneaking() {
            None
        } else {
            kinetics::blocks::preferred_horizontal_facing(args.world, args.position).or_else(|| {
                let mut pipe_side: Option<BlockDirection> = None;
                for dir in [
                    BlockDirection::North,
                    BlockDirection::East,
                    BlockDirection::South,
                    BlockDirection::West,
                ] {
                    let adj = args.position.offset(dir.to_offset());
                    let name = args.world.get_block(&adj).name;
                    if matches!(
                        name,
                        "create:fluid_pipe"
                            | "create:encased_fluid_pipe"
                            | "create:glass_fluid_pipe"
                            | "create:mechanical_pump"
                            | "create:smart_fluid_pipe"
                            | "create:fluid_valve"
                    ) {
                        if pipe_side.is_some_and(|prev| prev.to_axis() != dir.to_axis()) {
                            return None;
                        }
                        pipe_side = Some(dir);
                    }
                }
                pipe_side.map(|d| d.opposite())
            })
        };
        let facing = preferred.unwrap_or_else(|| horizontal_facing(args.player).opposite());
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(GrindstoneDrainBlockEntity::new(*args.position)));
        }
        kinetics::reset(args.world, args.position);
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if *args.hit.face == BlockDirection::Up {
            let Some(be) = args.world.get_block_entity(args.position) else {
                return BlockActionResult::Pass;
            };
            let Some(drain) = inventory::downcast_block_entity::<GrindstoneDrainBlockEntity>(&be)
            else {
                return BlockActionResult::Pass;
            };
            let extracted = drain.take_input(args.world);
            if !extracted.is_empty() {
                offer_or_drop_stack(args.player.as_ref(), extracted);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if args.item_stack.is_empty() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if *args.hit.face == BlockDirection::Up {
            return MechanicalGrindstoneBlock.use_with_item(args);
        }
        BlockActionResult::Pass
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        let Some(item_ent) = args.entity.cast_any().downcast_ref::<ItemEntity>() else {
            return;
        };
        let base = args.entity.get_entity();
        if base.is_removed() {
            return;
        }
        let world = base.world.load_full();
        let pos = base.block_pos.load();
        let Some(be) = world.get_block_entity(&pos) else {
            return;
        };
        let Some(drain) = inventory::downcast_block_entity::<GrindstoneDrainBlockEntity>(&be)
        else {
            return;
        };
        let current = item_ent
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let rem = drain.try_insert_stack(&world, current);
        if rem.is_empty() {
            item_ent.set_item_stack(ItemStack::EMPTY.clone());
            base.remove();
        } else {
            item_ent.set_item_stack(rem);
        }
    }
}

/// `MechanicalGrindStoneItem`: right-clicking a `create:item_drain` replaces it
/// in place with `create_enchantment_industry:grindstone_drain` facing opposite
/// the player.
pub struct MechanicalGrindStoneItem;

impl ItemMetadata for MechanicalGrindStoneItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[MECHANICAL_GRINDSTONE])
    }
}

impl ItemBehaviour for MechanicalGrindStoneItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &crate::server::Server,
    ) -> BlockActionResult {
        if block.name != crate::mods::create::fluids::processing::ITEM_DRAIN {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        if !player.may_build() || world.is_in_spawn_protection(player, &location) {
            return BlockActionResult::Fail;
        }
        let Some(drain_block) = Block::from_registry_key(GRINDSTONE_DRAIN) else {
            return BlockActionResult::Pass;
        };
        let facing_dir = horizontal_facing(player).opposite();
        let next = set_props(
            drain_block,
            drain_block.default_state.id,
            &[("facing", direction_name(facing_dir))],
        );
        world.set_block_state(&location, next, BlockFlags::NOTIFY_ALL);
        if grindstone_drain_at(&world, &location).is_none() {
            world.add_block_entity(Arc::new(GrindstoneDrainBlockEntity::new(location)));
        }
        kinetics::reset(&world, &location);
        if player.gamemode.load() != GameMode::Creative {
            item.decrement(1);
        }
        world.play_sound(
            Sound::BlockCopperPlace,
            SoundCategory::Blocks,
            &location.to_centered_f64(),
        );
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
