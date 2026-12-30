//! Blaze Enchanter, Classic Blaze Enchanter, and Blaze Forger
//! (`create_enchantment_industry:blaze_enchanter`, `classic_blaze_enchanter`,
//! `blaze_forger`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::Enchantment;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockId, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    BLAZE_ENCHANTER, BLAZE_FORGER, CLASSIC_BLAZE_ENCHANTER, ENCHANTING_TEMPLATE, EXPERIENCE_CAKE,
    EXPERIENCE_CAKE_SLICE, EXPERIENCE_FLUID, MOD_ID, SUPER_ENCHANTING_TEMPLATE,
    SUPER_EXPERIENCE_NUGGET, enchantment_xp_cost, is_template, read_enchantments,
    write_enchantments,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, NormalUseArgs, OnPlaceArgs, SetValueSettingsArgs,
    UseWithItemArgs,
};
use crate::entity::player::Player;
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::create::fluids::{FluidHandler, FluidStack, FluidTank};
use crate::mods::create::logistics::inventory::{self, ItemHandler, SlotBuffer};
use crate::mods::create::value_settings::feedback_sound;
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::direction_name;
use crate::world::World;

const BLAZE_TANK_CAPACITY: i32 = 4000;
const PROCESSING_TIME: i32 = 200;

// ---------------------------------------------------------------------------
// Shared dual-tank (normal XP + super XP) for BlazeExperienceBlockEntities.
// ---------------------------------------------------------------------------

pub struct BlazeExperienceTanks {
    normal: Arc<FluidTank>,
    special: Arc<FluidTank>,
    creative: AtomicBool,
}

impl BlazeExperienceTanks {
    #[must_use]
    pub fn new(capacity: i32) -> Self {
        Self {
            normal: Arc::new(FluidTank::new(capacity)),
            special: Arc::new(FluidTank::new(capacity)),
            creative: AtomicBool::new(false),
        }
    }

    pub fn read_nbt(&self, nbt: &NbtCompound) {
        self.creative.store(
            nbt.get_bool("isCreative").unwrap_or(false),
            Ordering::Relaxed,
        );
        if let Some(t) = nbt.get_compound("TankContent") {
            self.normal.read_nbt(t);
        }
        if let Some(t) = nbt.get_compound("SpecialTankContent") {
            self.special.read_nbt(t);
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("isCreative", self.creative.load(Ordering::Relaxed));
        nbt.put_compound("TankContent", self.normal.write_nbt());
        nbt.put_compound("SpecialTankContent", self.special.write_nbt());
    }

    #[must_use]
    pub fn is_seething(&self) -> bool {
        self.special.amount() > 0
    }

    #[must_use]
    pub fn heat_level_name(&self) -> &'static str {
        if self.special.amount() > 0 {
            "seething"
        } else if self.normal.amount() > 0 {
            if (self.normal.amount() as f64 / self.normal.capacity().max(1) as f64) < 0.0125 {
                "fading"
            } else {
                "kindled"
            }
        } else {
            "smouldering"
        }
    }

    pub fn update_heat_state(&self, world: &Arc<World>, pos: &BlockPos) {
        let (block, state) = world.get_block_and_state(pos);
        let want = self.heat_level_name();
        if mods::state_prop(state.id, "blaze").is_some_and(|cur| cur != want) {
            let next = set_props(block, state.id, &[("blaze", want)]);
            world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
        }
    }

    pub fn consume_experience(&self, amount: i32, special: bool, simulate: bool) -> bool {
        if amount <= 0 {
            return true;
        }
        if self.creative.load(Ordering::Relaxed) {
            return true;
        }
        if special {
            let drained = self
                .special
                .drain_matching(&FluidStack::new(EXPERIENCE_FLUID, amount), simulate);
            drained.amount >= amount
        } else {
            let total = self.normal.amount() + self.special.amount();
            if total < amount {
                return false;
            }
            if !simulate {
                let from_normal = self
                    .normal
                    .drain_matching(&FluidStack::new(EXPERIENCE_FLUID, amount), false)
                    .amount;
                let rem = amount - from_normal;
                if rem > 0 {
                    self.special
                        .drain_matching(&FluidStack::new(EXPERIENCE_FLUID, rem), false);
                }
            }
            true
        }
    }

    pub fn try_feed_item(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        player: &Player,
        stack: &mut ItemStack,
    ) -> bool {
        let fuel: Option<(i32, bool)> = match stack.item.registry_key {
            "create:experience_nugget" => Some((3, false)),
            SUPER_EXPERIENCE_NUGGET => Some((27, true)),
            EXPERIENCE_CAKE => Some((1000, true)),
            EXPERIENCE_CAKE_SLICE => Some((250, true)),
            "create:creative_blaze_cake" => {
                self.creative.store(true, Ordering::Relaxed);
                let cap = self.special.capacity();
                self.special
                    .fill(&FluidStack::new(EXPERIENCE_FLUID, cap), false);
                self.update_heat_state(world, pos);
                return true;
            }
            _ => None,
        };
        let Some((xp, special)) = fuel else {
            return false;
        };
        let tank = if special { &self.special } else { &self.normal };
        let filled = tank.fill(&FluidStack::new(EXPERIENCE_FLUID, xp), false);
        if filled <= 0 {
            return false;
        }
        if player.gamemode.load() != GameMode::Creative {
            stack.decrement(1);
        }
        self.update_heat_state(world, pos);
        world.play_sound(
            Sound::EntityBlazeAmbient,
            SoundCategory::Blocks,
            &pos.to_centered_f64(),
        );
        true
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>, pos: BlockPos) -> Arc<dyn FluidHandler> {
        Arc::new(BlazeFluidHandler {
            world: Arc::clone(world),
            position: pos,
            normal: Arc::clone(&self.normal),
            special: Arc::clone(&self.special),
        })
    }
}

struct BlazeFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    normal: Arc<FluidTank>,
    special: Arc<FluidTank>,
}

impl FluidHandler for BlazeFluidHandler {
    fn tanks(&self) -> usize {
        2
    }

    fn fluid_in_tank(&self, tank: usize) -> FluidStack {
        if tank == 0 {
            self.normal.fluid()
        } else {
            self.special.fluid()
        }
    }

    fn tank_capacity(&self, tank: usize) -> i32 {
        if tank == 0 {
            self.normal.capacity()
        } else {
            self.special.capacity()
        }
    }

    fn fill(&self, resource: &FluidStack, simulate: bool) -> i32 {
        if !resource.matches_id(EXPERIENCE_FLUID) {
            return 0;
        }
        let filled = self.normal.fill(resource, simulate);
        if filled > 0
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.normal.drain(max_drain, simulate);
        if !out.is_empty() {
            if !simulate && let Some(be) = self.world.get_block_entity(&self.position) {
                self.world.update_block_entity(&be);
            }
            return out;
        }
        let out = self.special.drain(max_drain, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.normal.drain_matching(resource, simulate);
        if !out.is_empty() {
            if !simulate && let Some(be) = self.world.get_block_entity(&self.position) {
                self.world.update_block_entity(&be);
            }
            return out;
        }
        let out = self.special.drain_matching(resource, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }
}

/// Picks a deterministic enchantment compatible with `stack` for Blaze Enchanter / Classic Enchanter.
fn roll_enchantment(
    stack: &ItemStack,
    seed: u64,
    level_cap: i32,
    super_mode: bool,
) -> Option<(ItemStack, i32)> {
    let existing = read_enchantments(stack);
    if !existing.is_empty() {
        return None;
    }
    let candidates: Vec<&'static Enchantment> = Enchantment::ALL
        .iter()
        .copied()
        .filter(|e| {
            is_template(stack)
                || stack.item.registry_key == "minecraft:book"
                || e.can_enchant(stack.item)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let chosen = candidates[(seed as usize) % candidates.len()];
    let max_lvl = chosen.max_level + i32::from(super_mode);
    let target_lvl = ((level_cap / 10).max(1)).min(max_lvl).max(1);
    let mut out = if stack.item.registry_key == "minecraft:book" {
        ItemStack::new(1, &Item::ENCHANTED_BOOK)
    } else {
        stack.copy_with_count(1)
    };
    write_enchantments(&mut out, vec![(chosen, target_lvl)]);
    let cost = enchantment_xp_cost(chosen, target_lvl).max(15);
    Some((out, cost))
}

// ---------------------------------------------------------------------------
// BlazeEnchanterBlock & BlazeEnchanterBlockEntity.
// ---------------------------------------------------------------------------

pub struct BlazeEnchanterBlockEntity {
    position: BlockPos,
    tanks: BlazeExperienceTanks,
    held_item: Mutex<ItemStack>,
    processing_time: Mutex<i32>,
    seed: Mutex<u64>,
}

impl BlazeEnchanterBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tanks: BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY),
            held_item: Mutex::new(ItemStack::EMPTY.clone()),
            processing_time: Mutex::new(-1),
            seed: Mutex::new(position.as_long() as u64 ^ 0x517C_C1B7_2722_0A95),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.tanks.read_nbt(nbt);
        *be.processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTime").unwrap_or(-1);
        if let Some(s) = nbt.get_long("Seed") {
            *be.seed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = s as u64;
        }
        if let Some(item_nbt) = nbt.get_compound("HeldItem") {
            *be.held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(item_nbt);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    fn sync(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for BlazeEnchanterBlockEntity {
    fn resource_location(&self) -> &'static str {
        BLAZE_ENCHANTER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if held.is_empty() {
            return;
        }
        let special = self.tanks.is_seething();
        let seed = *self
            .seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((result, cost)) =
            roll_enchantment(&held, seed, if special { 60 } else { 30 }, special)
        else {
            return;
        };
        if !self.tanks.consume_experience(cost, special, true) {
            return;
        }
        let mut pt = self
            .processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *pt < 0 {
            *pt = PROCESSING_TIME;
            drop(pt);
            self.sync(world);
            return;
        }
        if *pt > 0 {
            *pt -= 1;
            return;
        }
        *pt = -1;
        drop(pt);
        self.tanks.consume_experience(cost, special, false);
        *self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = result;
        *self
            .seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        world.play_sound(
            Sound::BlockEnchantmentTableUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
        );
        self.sync(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.tanks.write_nbt(nbt);
        nbt.put_long(
            "Seed",
            *self
                .seed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) as i64,
        );
        nbt.put_int(
            "ProcessingTime",
            *self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("HeldItem", inventory::write_stack(&held));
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
        let held = std::mem::replace(
            &mut *self
                .held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            ItemStack::EMPTY.clone(),
        );
        if !held.is_empty() {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), held);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ItemHandler for BlazeEnchanterBlockEntity {
    fn slots(&self) -> usize {
        1
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot != 0 || stack.is_empty() {
            return stack.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !held.is_empty() {
            return stack.clone();
        }
        if !simulate {
            *held = stack.copy_with_count(1);
        }
        let mut rem = stack.clone();
        rem.decrement(1);
        rem
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() {
            return ItemStack::EMPTY.clone();
        }
        if simulate {
            held.clone()
        } else {
            std::mem::replace(&mut *held, ItemStack::EMPTY.clone())
        }
    }

    fn slot_limit(&self, _slot: usize) -> u8 {
        1
    }

    fn is_item_valid(&self, slot: usize, _stack: &ItemStack) -> bool {
        slot == 0
    }
}

pub struct BlazeEnchanterBlock;

impl BlockMetadata for BlazeEnchanterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BLAZE_ENCHANTER])
    }
}

impl BlockBehaviour for BlazeEnchanterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing)), ("blaze", "smouldering")],
        )
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(enc) = be.as_any().downcast_ref::<BlazeEnchanterBlockEntity>()
        {
            let taken = std::mem::replace(
                &mut *enc
                    .held_item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                ItemStack::EMPTY.clone(),
            );
            if !taken.is_empty() {
                *enc.processing_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = -1;
                offer_or_drop_stack(args.player.as_ref(), taken);
                enc.sync(args.world);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(enc) = be.as_any().downcast_ref::<BlazeEnchanterBlockEntity>() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if enc
            .tanks
            .try_feed_item(args.world, args.position, args.player, args.item_stack)
        {
            enc.sync(args.world);
            return BlockActionResult::Success;
        }
        let mut held = enc
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() && !args.item_stack.is_empty() {
            *held = args.item_stack.copy_with_count(1);
            args.item_stack.decrement(1);
            drop(held);
            enc.sync(args.world);
            return BlockActionResult::Success;
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// ClassicBlazeEnchanterBlock & ClassicBlazeEnchanterBlockEntity.
// ---------------------------------------------------------------------------

fn count_bookshelves(world: &World, pos: &BlockPos) -> i32 {
    let mut count = 0i32;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() != 2 && dz.abs() != 2 {
                continue;
            }
            for dy in 0..=1 {
                let p = BlockPos::new(pos.0.x + dx, pos.0.y + dy, pos.0.z + dz);
                if world.get_block(&p).id == Block::BOOKSHELF.id {
                    count += 1;
                }
            }
        }
    }
    count.min(15)
}

pub struct ClassicBlazeEnchanterBlockEntity {
    position: BlockPos,
    tanks: BlazeExperienceTanks,
    held_item: Mutex<ItemStack>,
    processing_time: Mutex<i32>,
}

impl ClassicBlazeEnchanterBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tanks: BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY),
            held_item: Mutex::new(ItemStack::EMPTY.clone()),
            processing_time: Mutex::new(-1),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.tanks.read_nbt(nbt);
        *be.processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTime").unwrap_or(-1);
        if let Some(item_nbt) = nbt.get_compound("HeldItem") {
            *be.held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(item_nbt);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    fn sync(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for ClassicBlazeEnchanterBlockEntity {
    fn resource_location(&self) -> &'static str {
        CLASSIC_BLAZE_ENCHANTER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if held.is_empty() {
            return;
        }
        let special = self.tanks.is_seething();
        let level_cap =
            (count_bookshelves(world, &self.position) * 2).max(1) + if special { 15 } else { 0 };
        let seed =
            (self.position.as_long() as u64) ^ (self.tanks.normal.amount() as u64).wrapping_mul(31);
        let Some((result, cost)) = roll_enchantment(&held, seed, level_cap, special) else {
            return;
        };
        if !self.tanks.consume_experience(cost, special, true) {
            return;
        }
        let mut pt = self
            .processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *pt < 0 {
            *pt = PROCESSING_TIME;
            drop(pt);
            self.sync(world);
            return;
        }
        if *pt > 0 {
            *pt -= 1;
            return;
        }
        *pt = -1;
        drop(pt);
        self.tanks.consume_experience(cost, special, false);
        *self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = result;
        world.play_sound(
            Sound::BlockEnchantmentTableUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
        );
        self.sync(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.tanks.write_nbt(nbt);
        nbt.put_int(
            "ProcessingTime",
            *self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("HeldItem", inventory::write_stack(&held));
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
        let held = std::mem::replace(
            &mut *self
                .held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            ItemStack::EMPTY.clone(),
        );
        if !held.is_empty() {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), held);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ItemHandler for ClassicBlazeEnchanterBlockEntity {
    fn slots(&self) -> usize {
        1
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot != 0 || stack.is_empty() {
            return stack.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !held.is_empty() {
            return stack.clone();
        }
        if !simulate {
            *held = stack.copy_with_count(1);
        }
        let mut rem = stack.clone();
        rem.decrement(1);
        rem
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() {
            return ItemStack::EMPTY.clone();
        }
        if simulate {
            held.clone()
        } else {
            std::mem::replace(&mut *held, ItemStack::EMPTY.clone())
        }
    }

    fn slot_limit(&self, _slot: usize) -> u8 {
        1
    }

    fn is_item_valid(&self, slot: usize, _stack: &ItemStack) -> bool {
        slot == 0
    }
}

pub struct ClassicBlazeEnchanterBlock;

impl BlockMetadata for ClassicBlazeEnchanterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[CLASSIC_BLAZE_ENCHANTER])
    }
}

impl BlockBehaviour for ClassicBlazeEnchanterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing)), ("blaze", "smouldering")],
        )
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(enc) = be
                .as_any()
                .downcast_ref::<ClassicBlazeEnchanterBlockEntity>()
        {
            let taken = std::mem::replace(
                &mut *enc
                    .held_item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                ItemStack::EMPTY.clone(),
            );
            if !taken.is_empty() {
                *enc.processing_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = -1;
                offer_or_drop_stack(args.player.as_ref(), taken);
                enc.sync(args.world);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(enc) = be
            .as_any()
            .downcast_ref::<ClassicBlazeEnchanterBlockEntity>()
        else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if enc
            .tanks
            .try_feed_item(args.world, args.position, args.player, args.item_stack)
        {
            enc.sync(args.world);
            return BlockActionResult::Success;
        }
        let mut held = enc
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() && !args.item_stack.is_empty() {
            *held = args.item_stack.copy_with_count(1);
            args.item_stack.decrement(1);
            drop(held);
            enc.sync(args.world);
            return BlockActionResult::Success;
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// BlazeForgerBlock & BlazeForgerBlockEntity.
// ---------------------------------------------------------------------------

const FORGER_SLOTS: usize = 4; // 0..2 inputs, 2..4 outputs

fn forge_items(
    first: &ItemStack,
    second: &ItemStack,
    mode: i32,
    super_mode: bool,
) -> Option<(ItemStack, ItemStack, i32)> {
    if first.is_empty() || second.is_empty() {
        return None;
    }
    let e1 = read_enchantments(first);
    let e2 = read_enchantments(second);

    if mode == 2 {
        // EXTRACT: extract one enchantment from `first` onto blank template `second`.
        if !is_template(second) || !e2.is_empty() || e1.is_empty() {
            return None;
        }
        let mut rem = e1.clone();
        let extracted = rem.pop()?;
        let mut out_first = first.copy_with_count(1);
        write_enchantments(&mut out_first, rem);
        let mut out_second = second.copy_with_count(1);
        write_enchantments(&mut out_second, vec![extracted]);
        let cost = enchantment_xp_cost(extracted.0, extracted.1).max(10);
        return Some((out_first, out_second, cost));
    }

    // MERGE (0) or APPLY (1): combine enchantments from `second` onto `first`.
    if e2.is_empty() {
        return None;
    }
    let mut combined = e1;
    let mut cost = 0i32;
    let mut changed = false;
    for (ench, lvl2) in e2 {
        if !super_mode
            && !is_template(first)
            && first.item.registry_key != "minecraft:enchanted_book"
            && !ench.can_enchant(first.item)
        {
            continue;
        }
        let max_lvl = ench.max_level + i32::from(super_mode);
        if let Some((_, lvl1)) = combined.iter_mut().find(|(e, _)| e.id == ench.id) {
            let next = if *lvl1 == lvl2 {
                (*lvl1 + 1).min(max_lvl)
            } else {
                (*lvl1).max(lvl2).min(max_lvl)
            };
            if next != *lvl1 {
                *lvl1 = next;
                cost += enchantment_xp_cost(ench, next);
                changed = true;
            }
        } else {
            let next = lvl2.min(max_lvl);
            combined.push((ench, next));
            cost += enchantment_xp_cost(ench, next);
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let mut out = first.copy_with_count(1);
    write_enchantments(&mut out, combined);
    let secondary = if second.item.registry_key == ENCHANTING_TEMPLATE
        || second.item.registry_key == SUPER_ENCHANTING_TEMPLATE
    {
        ItemStack::new(1, second.item)
    } else {
        ItemStack::EMPTY.clone()
    };
    Some((out, secondary, cost.max(10)))
}

pub struct BlazeForgerBlockEntity {
    position: BlockPos,
    tanks: BlazeExperienceTanks,
    inventory: SlotBuffer,
    forging_mode: Mutex<i32>,
    processing_time: Mutex<i32>,
}

impl BlazeForgerBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tanks: BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY),
            inventory: SlotBuffer::new(FORGER_SLOTS),
            forging_mode: Mutex::new(0),
            processing_time: Mutex::new(-1),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.tanks.read_nbt(nbt);
        *be.processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTime").unwrap_or(-1);
        *be.forging_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ForgingMode").unwrap_or(0).clamp(0, 2);
        if let Some(inv_nbt) = nbt.get_compound("Inventory") {
            let loaded = SlotBuffer::from_nbt(inv_nbt, FORGER_SLOTS);
            for s in 0..FORGER_SLOTS {
                be.inventory.set_stack(s, loaded.stack_in_slot(s));
            }
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    fn sync(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for BlazeForgerBlockEntity {
    fn resource_location(&self) -> &'static str {
        BLAZE_FORGER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tanks.update_heat_state(world, &self.position);
        if !self.inventory.stack_in_slot(2).is_empty()
            || !self.inventory.stack_in_slot(3).is_empty()
        {
            return;
        }
        let first = self.inventory.stack_in_slot(0);
        let second = self.inventory.stack_in_slot(1);
        let mode = *self
            .forging_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let special = self.tanks.is_seething();
        let Some((out1, out2, cost)) = forge_items(&first, &second, mode, special) else {
            return;
        };
        if !self.tanks.consume_experience(cost, special, true) {
            return;
        }
        let mut pt = self
            .processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *pt < 0 {
            *pt = PROCESSING_TIME;
            drop(pt);
            self.sync(world);
            return;
        }
        if *pt > 0 {
            *pt -= 1;
            return;
        }
        *pt = -1;
        drop(pt);
        self.tanks.consume_experience(cost, special, false);
        self.inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.inventory.set_stack(1, ItemStack::EMPTY.clone());
        self.inventory.set_stack(2, out1);
        self.inventory.set_stack(3, out2);
        world.play_sound(
            Sound::BlockAnvilUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
        );
        self.sync(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.tanks.write_nbt(nbt);
        nbt.put_int(
            "ProcessingTime",
            *self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        nbt.put_int(
            "ForgingMode",
            *self
                .forging_mode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let mut inv = NbtCompound::new();
        self.inventory.write(&mut inv);
        nbt.put_compound("Inventory", inv);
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

impl ItemHandler for BlazeForgerBlockEntity {
    fn slots(&self) -> usize {
        FORGER_SLOTS
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        self.inventory.stack_in_slot(slot)
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot >= 2 {
            return stack.clone();
        }
        self.inventory.insert(slot, stack, simulate)
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot < 2 {
            return ItemStack::EMPTY.clone();
        }
        self.inventory.extract(slot, amount, simulate)
    }

    fn slot_limit(&self, _slot: usize) -> u8 {
        1
    }

    fn is_item_valid(&self, slot: usize, _stack: &ItemStack) -> bool {
        slot < 2
    }
}

pub struct BlazeForgerBlock;

impl BlockMetadata for BlazeForgerBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BLAZE_FORGER])
    }
}

impl BlockBehaviour for BlazeForgerBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing)), ("blaze", "smouldering")],
        )
    }

    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        if args.behaviour != 0 {
            return;
        }
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(forger) = be.as_any().downcast_ref::<BlazeForgerBlockEntity>()
        {
            *forger
                .forging_mode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                args.settings.value.clamp(0, 2);
            forger.sync(args.world);
            feedback_sound(args.world, args.position);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(forger) = be.as_any().downcast_ref::<BlazeForgerBlockEntity>()
        {
            for slot in (0..FORGER_SLOTS).rev() {
                let st = forger.inventory.stack_in_slot(slot);
                if !st.is_empty() {
                    forger.inventory.set_stack(slot, ItemStack::EMPTY.clone());
                    offer_or_drop_stack(args.player.as_ref(), st);
                    forger.sync(args.world);
                    return BlockActionResult::Success;
                }
            }
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(forger) = be.as_any().downcast_ref::<BlazeForgerBlockEntity>() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if forger
            .tanks
            .try_feed_item(args.world, args.position, args.player, args.item_stack)
        {
            forger.sync(args.world);
            return BlockActionResult::Success;
        }
        if !args.item_stack.is_empty()
            && forger.inventory.stack_in_slot(2).is_empty()
            && forger.inventory.stack_in_slot(3).is_empty()
        {
            for slot in 0..2 {
                if forger.inventory.stack_in_slot(slot).is_empty() {
                    forger
                        .inventory
                        .set_stack(slot, args.item_stack.copy_with_count(1));
                    args.item_stack.decrement(1);
                    forger.sync(args.world);
                    return BlockActionResult::Success;
                }
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}
