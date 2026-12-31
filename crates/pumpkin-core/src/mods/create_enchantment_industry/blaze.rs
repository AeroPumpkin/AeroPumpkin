//! Blaze Enchanter, Classic Blaze Enchanter, and Blaze Forger
//! (`create_enchantment_industry:blaze_enchanter`, `classic_blaze_enchanter`,
//! `blaze_forger`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::Enchantment;
use pumpkin_data::block_properties::Axis;
use pumpkin_data::data_component_impl::{DamageImpl, MaxDamageImpl};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, BlockId, BlockState, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    BLAZE_ENCHANTER, BLAZE_FORGER, CLASSIC_BLAZE_ENCHANTER, ENCHANTING_TEMPLATE, EXPERIENCE_BUCKET,
    EXPERIENCE_CAKE, EXPERIENCE_CAKE_SLICE, EXPERIENCE_FLUID, MOD_ID, SUPER_ENCHANTING_TEMPLATE,
    SUPER_EXPERIENCE_BLOCK, SUPER_EXPERIENCE_NUGGET, enchantment_max_cost, enchantment_xp_cost,
    is_curse, is_template, read_enchantments, super_level_extension, write_enchantments,
    xp_for_next_level, xp_for_total_level,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, NormalUseArgs, OnPlaceArgs,
    OnShortInteractArgs, PathComputationType, SetValueSettingsArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::create::fluids::{FluidHandler, FluidStack, FluidTank};
use crate::mods::create::kinetics::belt;
use crate::mods::create::logistics::filter;
use crate::mods::create::logistics::inventory::{self, ItemHandler, SlotBuffer};
use crate::mods::create::value_settings::feedback_sound;
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::simulated::directional_axis::direction_name;
use crate::world::World;

const BLAZE_TANK_CAPACITY: i32 = 4000;
const PROCESSING_TIME: i32 = 200;
const MAX_ENCHANT_LEVEL: i32 = 30;
const MAX_SUPER_ENCHANT_LEVEL: i32 = 60;

/// `BlazeBlock.getAnalogOutputSignal`: `heatLevel.ordinal() - 1`.
fn blaze_comparator_level(state_id: BlockStateId) -> u8 {
    match mods::state_prop(state_id, "blaze") {
        Some("fading") => 1,
        Some("kindled") => 2,
        Some("seething") => 3,
        _ => 0,
    }
}

/// Whether `stack` can receive enchantments (a book or an item supported by at
/// least one enchantment).
fn is_enchantable_item(stack: &ItemStack) -> bool {
    if stack.is_empty() || is_template(stack) {
        return false;
    }
    if stack.item.id == Item::BOOK.id {
        return true;
    }
    Enchantment::ALL
        .iter()
        .any(|e| e.is_primary_item(stack.item))
}

fn supports_enchantment(stack: &ItemStack, ench: &'static Enchantment) -> bool {
    stack.item.id == Item::ENCHANTED_BOOK.id || is_template(stack) || ench.can_enchant(stack.item)
}

fn lcg_next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

fn weighted_pick<'a>(
    candidates: &'a [(&'static Enchantment, i32)],
    rng: &mut u64,
) -> Option<(&'static Enchantment, i32)> {
    let total_weight: u64 = candidates
        .iter()
        .map(|(e, _)| u64::try_from(e.weight.max(1)).unwrap_or(1))
        .sum();
    if total_weight == 0 {
        return None;
    }
    let mut roll = lcg_next(rng) % total_weight;
    for &(ench, lvl) in candidates {
        let w = u64::try_from(ench.weight.max(1)).unwrap_or(1);
        if roll < w {
            return Some((ench, lvl));
        }
        roll -= w;
    }
    candidates.last().copied()
}

// ---------------------------------------------------------------------------
// Shared dual-tank (`FluidTankBehaviour` -> `"Tanks"` list of [normal, special])
// for `BlazeExperienceBlockEntity`.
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
        if let Some(list) = nbt.get_list("Tanks") {
            let tanks = [self.normal.as_ref(), self.special.as_ref()];
            for (tank, tag) in tanks.into_iter().zip(list) {
                if let Some(comp) = tag.extract_compound() {
                    tank.read_segment_nbt(comp);
                }
            }
        } else {
            if let Some(t) = nbt.get_compound("TankContent") {
                self.normal.read_nbt(t);
            }
            if let Some(t) = nbt.get_compound("SpecialTankContent") {
                self.special.read_nbt(t);
            }
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("isCreative", self.creative.load(Ordering::Relaxed));
        nbt.put(
            "Tanks",
            NbtTag::List(vec![
                NbtTag::Compound(self.normal.write_segment_nbt()),
                NbtTag::Compound(self.special.write_segment_nbt()),
            ]),
        );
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
            world.update_neighbors(pos, None);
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

    /// `BlazeExperienceBlock.applyFuel` using `data_maps/item/experience_fuel.json`.
    pub fn try_feed_item(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        player: &Player,
        stack: &mut ItemStack,
    ) -> bool {
        if stack.item.registry_key == "create:creative_blaze_cake" {
            self.creative.store(true, Ordering::Relaxed);
            let cur = self.heat_level_name();
            let cap = self.normal.capacity();
            match cur {
                "smouldering" | "fading" => {
                    self.normal
                        .set_fluid(&FluidStack::new(EXPERIENCE_FLUID, cap));
                    self.special.set_fluid(&FluidStack::EMPTY);
                }
                "kindled" => {
                    self.special
                        .set_fluid(&FluidStack::new(EXPERIENCE_FLUID, cap));
                }
                _ => {
                    self.creative.store(false, Ordering::Relaxed);
                    self.normal.set_fluid(&FluidStack::EMPTY);
                    self.special.set_fluid(&FluidStack::EMPTY);
                }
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
            return true;
        }
        if self.creative.load(Ordering::Relaxed) {
            return false;
        }
        let fuel: Option<(i32, bool, Option<&'static Item>)> = match stack.item.registry_key {
            "create:experience_nugget" => Some((3, false, None)),
            "create:experience_block" => Some((27, false, None)),
            EXPERIENCE_BUCKET => Some((1000, false, Some(&Item::BUCKET))),
            SUPER_EXPERIENCE_NUGGET => Some((3, true, None)),
            SUPER_EXPERIENCE_BLOCK => Some((27, true, None)),
            EXPERIENCE_CAKE => Some((1000, true, None)),
            EXPERIENCE_CAKE_SLICE => Some((250, true, None)),
            _ => None,
        };
        let Some((xp, special, remainder_item)) = fuel else {
            return false;
        };
        let tank = if special { &self.special } else { &self.normal };
        let filled = tank.fill(&FluidStack::new(EXPERIENCE_FLUID, xp), false);
        if filled <= 0 {
            return false;
        }
        if player.gamemode.load() != GameMode::Creative {
            if let Some(rem) = remainder_item {
                if stack.item_count == 1 {
                    *stack = ItemStack::new(1, rem);
                } else {
                    stack.decrement(1);
                    offer_or_drop_stack(player, ItemStack::new(1, rem));
                }
            } else {
                stack.decrement(1);
            }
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

impl BlazeFluidHandler {
    fn sync(&self) {
        let (block, state) = self.world.get_block_and_state(&self.position);
        let want = if self.special.amount() > 0 {
            "seething"
        } else if self.normal.amount() > 0 {
            if (self.normal.amount() as f64 / self.normal.capacity().max(1) as f64) < 0.0125 {
                "fading"
            } else {
                "kindled"
            }
        } else {
            "smouldering"
        };
        if mods::state_prop(state.id, "blaze").is_some_and(|cur| cur != want) {
            let next = set_props(block, state.id, &[("blaze", want)]);
            self.world
                .set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
            self.world.update_neighbors(&self.position, None);
        }
        if let Some(be) = self.world.get_block_entity(&self.position) {
            self.world.update_block_entity(&be);
        }
    }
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
        if filled > 0 && !simulate {
            self.sync();
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.normal.drain(max_drain, simulate);
        if !out.is_empty() {
            if !simulate {
                self.sync();
            }
            return out;
        }
        let out = self.special.drain(max_drain, simulate);
        if !out.is_empty() && !simulate {
            self.sync();
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.normal.drain_matching(resource, simulate);
        if !out.is_empty() {
            if !simulate {
                self.sync();
            }
            return out;
        }
        let out = self.special.drain_matching(resource, simulate);
        if !out.is_empty() && !simulate {
            self.sync();
        }
        out
    }
}

// ---------------------------------------------------------------------------
// CEIEnchantmentHelper / EnchantingBehaviour helpers.
// ---------------------------------------------------------------------------

/// `CEIEnchantmentHelper.getAvailableEnchantmentResults`.
fn available_enchantments_for(
    target: &ItemStack,
    enchanting_level: i32,
    special: bool,
) -> Vec<(&'static Enchantment, i32)> {
    if enchanting_level <= 0 {
        return Vec::new();
    }
    let adjusted = ((f32::from(enchanting_level as i16) * 1.15).round() as i32).max(1);
    let is_book = target.item.id == Item::BOOK.id;
    let mut out = Vec::new();
    for &ench in Enchantment::ALL {
        if is_curse(ench) {
            continue;
        }
        if !special
            && matches!(
                ench.name,
                "minecraft:mending"
                    | "minecraft:frost_walker"
                    | "minecraft:soul_speed"
                    | "minecraft:swift_sneak"
                    | "minecraft:wind_burst"
            )
        {
            continue;
        }
        if !is_book && !ench.is_primary_item(target.item) {
            continue;
        }
        let max_lvl = ench.max_level
            + if special {
                super_level_extension(ench)
            } else {
                0
            };
        for lvl in (1..=max_lvl).rev() {
            let min_c = enchantment_xp_cost(ench, lvl);
            let max_c = enchantment_max_cost(ench, lvl);
            if adjusted >= min_c && adjusted <= max_c {
                out.push((ench, lvl));
                break;
            }
        }
    }
    out
}

/// `EnchantingBehaviour.getExperienceCost`.
fn enchanter_xp_cost(enchanting_level: i32) -> i32 {
    if enchanting_level <= 0 {
        return 0;
    }
    let level_cost = (enchanting_level + 9) / 10;
    let mut xp = 0i32;
    for i in 0..level_cost {
        xp += xp_for_next_level((enchanting_level - i).max(0));
    }
    xp.max(1)
}

/// `CEIEnchantmentHelper.selectEnchantments` + `EnchantingBehaviour.getResult`.
fn select_enchanter_result(
    input: &ItemStack,
    target_for_pool: &ItemStack,
    enchanting_level: i32,
    mut seed: u64,
    special: bool,
) -> Option<ItemStack> {
    let mut available = available_enchantments_for(target_for_pool, enchanting_level, special);
    if available.is_empty() {
        return None;
    }
    let mut adjusted = ((f32::from(enchanting_level as i16) * 1.15).round() as i32).max(1);
    let mut chosen: Vec<(&'static Enchantment, i32)> = Vec::new();
    if let Some(first) = weighted_pick(&available, &mut seed) {
        chosen.push(first);
    }
    while (lcg_next(&mut seed) % 50) as i32 <= adjusted {
        if let Some(&(last, _)) = chosen.last() {
            if special {
                available.retain(|(e, _)| e.id != last.id);
            } else {
                available.retain(|(e, _)| e.are_compatible(last));
            }
        }
        if available.is_empty() {
            break;
        }
        if let Some(next) = weighted_pick(&available, &mut seed) {
            chosen.push(next);
        }
        adjusted /= 2;
    }
    if (input.item.id == Item::BOOK.id || is_template(input)) && chosen.len() > 1 {
        let drop_idx = (lcg_next(&mut seed) as usize) % chosen.len();
        chosen.remove(drop_idx);
    }
    let mut out = if input.item.id == Item::BOOK.id {
        ItemStack::new(1, &Item::ENCHANTED_BOOK)
    } else {
        input.copy_with_count(1)
    };
    write_enchantments(&mut out, chosen);
    Some(out)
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
    enchanting_level: AtomicI32,
    template: Mutex<ItemStack>,
    changed: AtomicBool,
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
            enchanting_level: AtomicI32::new(0),
            template: Mutex::new(ItemStack::EMPTY.clone()),
            changed: AtomicBool::new(false),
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
        be.enchanting_level.store(
            nbt.get_int("EnchantingLevel")
                .unwrap_or(0)
                .clamp(0, MAX_SUPER_ENCHANT_LEVEL),
            Ordering::Relaxed,
        );
        if let Some(tpl_nbt) = nbt.get_compound("EnchantingTemplate") {
            *be.template
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(tpl_nbt);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    #[must_use]
    pub fn max_enchant_level(&self) -> i32 {
        if self.tanks.is_seething() {
            MAX_SUPER_ENCHANT_LEVEL
        } else {
            MAX_ENCHANT_LEVEL
        }
    }

    fn can_process(&self, stack: &ItemStack) -> bool {
        if stack.is_empty() {
            return false;
        }
        let level = self.enchanting_level.load(Ordering::Relaxed);
        if level <= 0 {
            return false;
        }
        let special = self.tanks.is_seething();
        let template = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if template.is_empty() {
            if is_template(stack)
                || !is_enchantable_item(stack)
                || !read_enchantments(stack).is_empty()
            {
                return false;
            }
            !available_enchantments_for(stack, level, special).is_empty()
        } else {
            if !is_template(stack) || !read_enchantments(stack).is_empty() {
                return false;
            }
            let is_super_tpl = stack.item.registry_key == SUPER_ENCHANTING_TEMPLATE;
            if is_super_tpl != special {
                return false;
            }
            !available_enchantments_for(&template, level, special).is_empty()
        }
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
        if self.changed.swap(false, Ordering::Relaxed) {
            self.sync(world);
        }
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if held.is_empty() || !self.can_process(&held) {
            let mut pt = self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pt != -1 {
                *pt = -1;
                drop(pt);
                self.sync(world);
            }
            return;
        }
        let special = self.tanks.is_seething();
        let level = self.enchanting_level.load(Ordering::Relaxed);
        let cost = enchanter_xp_cost(level);
        if cost <= 0 || !self.tanks.consume_experience(cost, special, true) {
            let mut pt = self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pt != -1 {
                *pt = -1;
                drop(pt);
                self.sync(world);
            }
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

        let template = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let target_for_pool = if template.is_empty() {
            &held
        } else {
            &template
        };
        let seed = *self
            .seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(result) = select_enchanter_result(&held, target_for_pool, level, seed, special)
        else {
            return;
        };
        self.tanks.consume_experience(cost, special, false);
        *self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = result;
        *self
            .seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        world.play_sound_fine(
            Sound::BlockEnchantmentTableUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            1.0,
            0.9 + 0.1 * rand::random::<f32>(),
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
        nbt.put_int(
            "EnchantingLevel",
            self.enchanting_level.load(Ordering::Relaxed),
        );
        let tpl = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("EnchantingTemplate", inventory::write_stack(&tpl));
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
        if slot != 0 || stack.is_empty() || !self.can_process(stack) {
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
            self.changed.store(true, Ordering::Relaxed);
        }
        let mut rem = stack.clone();
        rem.decrement(1);
        rem
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let pt = *self
            .processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pt > 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() || self.can_process(&held) {
            return ItemStack::EMPTY.clone();
        }
        if simulate {
            held.clone()
        } else {
            self.changed.store(true, Ordering::Relaxed);
            std::mem::replace(&mut *held, ItemStack::EMPTY.clone())
        }
    }

    fn slot_limit(&self, _slot: usize) -> u8 {
        1
    }

    fn is_item_valid(&self, slot: usize, stack: &ItemStack) -> bool {
        slot == 0 && self.can_process(stack)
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

    /// `EnchanterBehaviour.setValue`: sets `EnchantingLevel` (0..=30 or 0..=60).
    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        if args.behaviour != 0 {
            return;
        }
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(enc) = be.as_any().downcast_ref::<BlazeEnchanterBlockEntity>()
        {
            let max = enc.max_enchant_level();
            enc.enchanting_level
                .store(args.settings.value.clamp(0, max), Ordering::Relaxed);
            enc.sync(args.world);
            feedback_sound(args.world, args.position);
        }
    }

    /// `EnchanterBehaviour.onShortInteract`: sets or clears `EnchantingTemplate`.
    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        if args.side.to_axis() == Axis::Y {
            return BlockActionResult::Pass;
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(enc) = be.as_any().downcast_ref::<BlazeEnchanterBlockEntity>() else {
            return BlockActionResult::Pass;
        };
        let held = args.player.inventory().get_stack_in_hand(args.hand);
        if !filter::can_short_interact(&held) {
            return BlockActionResult::Pass;
        }
        if held.is_empty() {
            *enc.template
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
            enc.sync(args.world);
            args.world.play_sound_fine(
                Sound::EntityItemFrameRemoveItem,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                0.25,
                0.1,
            );
            return BlockActionResult::Success;
        }
        if !is_enchantable_item(&held) {
            play_named_sound(
                args.world,
                "create:deny",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
            return BlockActionResult::Success;
        }
        *enc.template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = held.copy_with_count(1);
        enc.sync(args.world);
        args.world.play_sound_fine(
            Sound::EntityItemFrameAddItem,
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            0.25,
            0.1,
        );
        BlockActionResult::Success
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
        if !args.item_stack.is_empty() && enc.can_process(args.item_stack) {
            let mut held = enc
                .held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.is_empty() {
                *held = args.item_stack.copy_with_count(1);
                args.item_stack.decrement(1);
                drop(held);
                enc.sync(args.world);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(blaze_comparator_level(
            args.world.get_block_state_id(args.position),
        ))
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// ClassicBlazeEnchanterBlock & ClassicBlazeEnchanterBlockEntity.
// Mirrors `ClassicEnchanterBehaviour extends FilteringBehaviour` (enchanted
// template in `"Filter"` slot + `DirectBeltInputBehaviour` + `tryExport`).
// ---------------------------------------------------------------------------

/// Returns the `ClassicBlazeEnchanterBlockEntity` at `pos`, if any.
#[must_use]
pub fn classic_enchanter_at(
    world: &World,
    pos: &BlockPos,
) -> Option<Arc<ClassicBlazeEnchanterBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

fn classic_available_enchantments(
    target_template: &ItemStack,
    stack: &ItemStack,
    special: bool,
) -> Vec<(&'static Enchantment, i32)> {
    let stack_enchs = read_enchantments(stack);
    let target_enchs = read_enchantments(target_template);
    target_enchs
        .into_iter()
        .filter(|&(ench, tpl_lvl)| {
            if !ench.can_enchant(stack.item) {
                return false;
            }
            let cur_lvl = stack_enchs
                .iter()
                .find(|(e, _)| e.id == ench.id)
                .map_or(0, |(_, l)| *l);
            let level_ok = if special {
                cur_lvl <= tpl_lvl
            } else {
                cur_lvl < tpl_lvl
            };
            if !level_ok {
                return false;
            }
            stack_enchs
                .iter()
                .filter(|(e, _)| e.id != ench.id)
                .all(|(other, _)| ench.are_compatible(other))
        })
        .collect()
}

fn classic_enchantment_xp_cost(ench: &'static Enchantment, lvl: i32, special: bool) -> i32 {
    let enchanting_level = if special { 60 } else { 30 };
    let level_cost = (enchanting_level + 19) / 20;
    let mut xp = 0i32;
    for i in 0..level_cost {
        xp += xp_for_next_level(enchanting_level - i);
    }
    xp + if special {
        enchantment_xp_cost(ench, lvl)
    } else {
        enchantment_max_cost(ench, lvl)
    }
}

pub struct ClassicBlazeEnchanterBlockEntity {
    position: BlockPos,
    tanks: BlazeExperienceTanks,
    held_item: Mutex<ItemStack>,
    filter: Mutex<ItemStack>,
    processing_time: Mutex<i32>,
    changed: AtomicBool,
}

impl ClassicBlazeEnchanterBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tanks: BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY),
            held_item: Mutex::new(ItemStack::EMPTY.clone()),
            filter: Mutex::new(ItemStack::EMPTY.clone()),
            processing_time: Mutex::new(-1),
            changed: AtomicBool::new(false),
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
        if let Some(filter_nbt) = nbt.get_compound("Filter") {
            *be.filter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(filter_nbt);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    #[must_use]
    pub fn can_accept_item(&self) -> bool {
        self.held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn can_process(&self, stack: &ItemStack) -> bool {
        if stack.is_empty()
            || stack.item.id == Item::BOOK.id
            || stack.item.id == Item::ENCHANTED_BOOK.id
            || is_template(stack)
        {
            return false;
        }
        let filter = self
            .filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !is_template(&filter) {
            return false;
        }
        let special = self.tanks.is_seething();
        if (filter.item.registry_key == SUPER_ENCHANTING_TEMPLATE) != special {
            return false;
        }
        !classic_available_enchantments(&filter, stack, special).is_empty()
    }

    /// `DirectBeltInputBehaviour.handleInsertion` for belts and chutes.
    pub fn insert_direct(
        &self,
        world: &Arc<World>,
        stack: &ItemStack,
        simulate: bool,
    ) -> ItemStack {
        let rem = self.insert(0, stack, simulate);
        if !simulate && rem.item_count != stack.item_count {
            self.changed.store(false, Ordering::Relaxed);
            self.sync(world);
        }
        rem
    }

    fn try_export(&self, world: &Arc<World>) {
        let current = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if current.is_empty() {
            return;
        }
        for side in [
            BlockDirection::North,
            BlockDirection::East,
            BlockDirection::South,
            BlockDirection::West,
        ] {
            let next_pos = self.position.offset(side.to_offset());
            let Some(target) = belt::direct_input_at(world, &next_pos) else {
                continue;
            };
            if !belt::can_insert_from_side(&target, world, side) {
                continue;
            }
            let returned = belt::handle_insertion_stack(&target, world, &current, side, false);
            if returned.is_empty() || returned.item_count != current.item_count {
                *self
                    .held_item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = returned;
                self.sync(world);
                return;
            }
        }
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
        if self.changed.swap(false, Ordering::Relaxed) {
            self.sync(world);
        }
        let held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if held.is_empty() {
            return;
        }
        if !self.can_process(&held) {
            let mut pt = self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pt != -1 {
                *pt = -1;
                drop(pt);
                self.sync(world);
            }
            self.try_export(world);
            return;
        }
        let special = self.tanks.is_seething();
        let filter = self
            .filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let available = classic_available_enchantments(&filter, &held, special);
        let cost = available
            .iter()
            .map(|&(e, l)| classic_enchantment_xp_cost(e, l, special))
            .max()
            .unwrap_or(0);
        if cost <= 0 || !self.tanks.consume_experience(cost, special, true) {
            let mut pt = self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pt != -1 {
                *pt = -1;
                drop(pt);
                self.sync(world);
            }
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

        let mut rng = rand::random::<u64>();
        let Some((chosen_ench, tpl_lvl)) = weighted_pick(&available, &mut rng) else {
            return;
        };
        let mut enchs = read_enchantments(&held);
        let cur_lvl = enchs
            .iter()
            .find(|(e, _)| e.id == chosen_ench.id)
            .map_or(0, |(_, l)| *l);
        let mut apply_lvl = tpl_lvl;
        if special && apply_lvl == cur_lvl {
            let cap = chosen_ench.max_level + super_level_extension(chosen_ench);
            apply_lvl = (apply_lvl + 1).min(cap);
        }
        enchs.retain(|(e, _)| e.id != chosen_ench.id);
        enchs.push((chosen_ench, apply_lvl));
        let mut result = held.copy_with_count(1);
        write_enchantments(&mut result, enchs);

        self.tanks.consume_experience(cost, special, false);
        *self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = result;
        world.play_sound_fine(
            Sound::BlockEnchantmentTableUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            1.0,
            0.9 + 0.1 * rand::random::<f32>(),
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
        let filter = self
            .filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("Filter", inventory::write_stack(&filter));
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
        if slot != 0 || stack.is_empty() || !self.can_process(stack) {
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
            self.changed.store(true, Ordering::Relaxed);
        }
        let mut rem = stack.clone();
        rem.decrement(1);
        rem
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let pt = *self
            .processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pt > 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut held = self
            .held_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_empty() || self.can_process(&held) {
            return ItemStack::EMPTY.clone();
        }
        if simulate {
            held.clone()
        } else {
            self.changed.store(true, Ordering::Relaxed);
            std::mem::replace(&mut *held, ItemStack::EMPTY.clone())
        }
    }

    fn slot_limit(&self, _slot: usize) -> u8 {
        1
    }

    fn is_item_valid(&self, slot: usize, stack: &ItemStack) -> bool {
        slot == 0 && self.can_process(stack)
    }
}

pub struct ClassicBlazeEnchanterBlock;

impl BlockMetadata for ClassicBlazeEnchanterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[CLASSIC_BLAZE_ENCHANTER])
    }
}

/// `ClassicBlazeEnchanterBlockEntity.EnchanterTransform`: centered on each
/// horizontal side at `(8, 8, 13.5)`.
fn classic_enchanter_slot_hit(side: BlockDirection, cursor_pos: &Vector3<f32>) -> bool {
    filter::offset_for_horizontal(side, 8.0, 8.0, 13.5)
        .is_some_and(|offset| filter::hit_within(cursor_pos, offset))
}

/// `ClassicEnchanterBehaviour.setFilter`: accepts only an enchanted
/// `EnchantingTemplate` / `SuperEnchantingTemplate` (or empty hand to clear).
/// Because `isCountVisible() == false`, the Create client sends a normal
/// right-click (`use_with_item` / `normal_use`) rather than `ValueSettingsPacket`.
fn interact_classic_enchanter_filter(
    world: &Arc<World>,
    position: &BlockPos,
    side: BlockDirection,
    held: &ItemStack,
) -> BlockActionResult {
    if side.to_axis() == Axis::Y {
        return BlockActionResult::Pass;
    }
    let Some(be) = world.get_block_entity(position) else {
        return BlockActionResult::Pass;
    };
    let Some(enc) = be
        .as_any()
        .downcast_ref::<ClassicBlazeEnchanterBlockEntity>()
    else {
        return BlockActionResult::Pass;
    };
    if !filter::can_short_interact(held) {
        return BlockActionResult::Pass;
    }
    if held.is_empty() {
        *enc.filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
        enc.sync(world);
        world.play_sound_fine(
            Sound::EntityItemFrameRemoveItem,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            0.25,
            0.1,
        );
        return BlockActionResult::Success;
    }
    if !is_template(held) || read_enchantments(held).is_empty() {
        play_named_sound(
            world,
            "create:deny",
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            1.0,
            1.0,
            None,
        );
        return BlockActionResult::Success;
    }
    *enc.filter
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = held.copy_with_count(1);
    enc.sync(world);
    world.play_sound_fine(
        Sound::EntityItemFrameAddItem,
        SoundCategory::Blocks,
        &position.to_centered_f64(),
        0.25,
        0.1,
    );
    BlockActionResult::Success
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

    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        let held = args.player.inventory().get_stack_in_hand(args.hand);
        interact_classic_enchanter_filter(args.world, args.position, args.side, &held)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !args.player.get_entity().is_sneaking()
            && args.player.may_build()
            && classic_enchanter_slot_hit(*args.hit.face, args.hit.cursor_pos)
        {
            let res = interact_classic_enchanter_filter(
                args.world,
                args.position,
                *args.hit.face,
                ItemStack::EMPTY,
            );
            if res != BlockActionResult::Pass {
                return res;
            }
        }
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
        if !args.player.get_entity().is_sneaking()
            && args.player.may_build()
            && classic_enchanter_slot_hit(*args.hit.face, args.hit.cursor_pos)
        {
            let res = interact_classic_enchanter_filter(
                args.world,
                args.position,
                *args.hit.face,
                args.item_stack,
            );
            if res != BlockActionResult::Pass {
                return res;
            }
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
        if !args.item_stack.is_empty() && enc.can_process(args.item_stack) {
            let mut held = enc
                .held_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.is_empty() {
                *held = args.item_stack.copy_with_count(1);
                args.item_stack.decrement(1);
                drop(held);
                enc.sync(args.world);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(blaze_comparator_level(
            args.world.get_block_state_id(args.position),
        ))
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// BlazeForgerBlock & BlazeForgerBlockEntity.
// Mirrors `BlazeForgerInventory` (6 slots: 0..2 inputs, 2..4 outputs, 4..6
// preview results; auto-detects combine/apply/split modes; writes `Cost`,
// `Mode`, `Conflicting`, `OverCap` inside `"Inventory"`).
// ---------------------------------------------------------------------------

const FORGER_TOTAL_SLOTS: usize = 6;
const FORGER_PUBLIC_SLOTS: usize = 4;

#[derive(Clone, Copy, Default)]
struct ForgerMeta {
    cost: i32,
    mode: i32,
    conflicting: bool,
    over_cap: bool,
}

fn apply_enchantments_forger(
    base: &mut ItemStack,
    addition_enchs: &[(&'static Enchantment, i32)],
    special: bool,
    meta: &mut ForgerMeta,
) -> bool {
    meta.mode = 1;
    let mut combined = read_enchantments(base);
    let mut added_cost = 0i32;
    let mut applied = false;
    for &(ench, add_lvl) in addition_enchs {
        let base_lvl = combined
            .iter()
            .find(|(e, _)| e.id == ench.id)
            .map_or(0, |(_, l)| *l);
        let mut res_lvl = if base_lvl == add_lvl {
            add_lvl + 1
        } else {
            add_lvl.max(base_lvl)
        };
        let mut applicable = supports_enchantment(base, ench);
        for &(existing, _) in &combined {
            if existing.id != ench.id && !ench.are_compatible(existing) {
                applicable = special;
                meta.conflicting = true;
                added_cost += 1;
            }
        }
        if !applicable {
            continue;
        }
        applied = true;
        let max_lvl = ench.max_level;
        let ext_max = max_lvl + super_level_extension(ench);
        if res_lvl > ext_max {
            res_lvl = ext_max;
        } else if res_lvl > max_lvl && !special {
            res_lvl = max_lvl;
        }
        if res_lvl > max_lvl {
            meta.over_cap = true;
        }
        if let Some((_, slot_lvl)) = combined.iter_mut().find(|(e, _)| e.id == ench.id) {
            *slot_lvl = res_lvl;
        } else {
            combined.push((ench, res_lvl));
        }
        let anvil_cost = (ench.anvil_cost as i32 / 2).max(1);
        added_cost += anvil_cost * res_lvl;
    }
    if !applied {
        return false;
    }
    write_enchantments(base, combined);
    meta.cost += added_cost;
    true
}

fn split_enchantments_forger(
    base: &mut ItemStack,
    addition: &mut ItemStack,
    special: bool,
    meta: &mut ForgerMeta,
) -> bool {
    meta.mode = 2;
    let mut base_enchs = read_enchantments(base);
    if base_enchs.is_empty() {
        return false;
    }
    base_enchs.sort_by_key(|(e, _)| e.id);
    let idx = if special {
        Some(0)
    } else {
        base_enchs.iter().position(|(e, _)| !is_curse(e))
    };
    let Some(idx) = idx else {
        return false;
    };
    let (ench, mut lvl) = base_enchs.remove(idx);
    write_enchantments(base, base_enchs);
    if !special {
        let cap = ench.max_level + super_level_extension(ench);
        lvl = lvl.min(cap);
    }
    write_enchantments(addition, vec![(ench, lvl)]);
    let anvil_cost = (ench.anvil_cost as i32 / 2).max(1);
    meta.cost += anvil_cost * lvl;
    true
}

fn combine_items_forger(
    base: &mut ItemStack,
    addition: &ItemStack,
    addition_enchs: &[(&'static Enchantment, i32)],
    special: bool,
    meta: &mut ForgerMeta,
) -> bool {
    let mut applied = false;
    if let (Some(max_dmg), Some(base_dmg)) = (
        base.get_data_component::<MaxDamageImpl>(),
        base.get_data_component::<DamageImpl>(),
    ) && base_dmg.damage > 0
    {
        let add_dmg = addition
            .get_data_component::<DamageImpl>()
            .map_or(0, |d| d.damage);
        let base_dur = max_dmg.max_damage - base_dmg.damage;
        let add_dur = max_dmg.max_damage - add_dmg;
        let fix = add_dur + max_dmg.max_damage * 12 / 100;
        let new_dmg = (max_dmg.max_damage - (base_dur + fix)).max(0);
        if new_dmg < base_dmg.damage {
            base.set_data_component(DamageImpl { damage: new_dmg });
            meta.cost += 2;
            applied = true;
        }
    }
    applied |= apply_enchantments_forger(base, addition_enchs, special, meta);
    meta.mode = 0;
    applied
}

/// `BlazeForgerInventory.updateResult`: computes `(preview0, preview1, meta)`.
fn compute_forger_result(
    first: &ItemStack,
    second: &ItemStack,
    special: bool,
) -> (ItemStack, ItemStack, ForgerMeta) {
    let mut base = first.copy_with_count(1);
    let mut addition = second.copy_with_count(1);
    let mut meta = ForgerMeta::default();
    if base.is_empty() || addition.is_empty() {
        return (base, addition, meta);
    }
    let base_enchs = read_enchantments(&base);
    let add_enchs = read_enchantments(&addition);

    let tpl_compatible = |stack: &ItemStack| -> bool {
        if special {
            stack.item.registry_key == SUPER_ENCHANTING_TEMPLATE
        } else {
            stack.item.registry_key == ENCHANTING_TEMPLATE
        }
    };

    if is_template(&base) {
        if is_template(&addition) && tpl_compatible(&base) && tpl_compatible(&addition) {
            if add_enchs.is_empty() {
                if split_enchantments_forger(&mut base, &mut addition, special, &mut meta) {
                    return (base, addition, meta);
                }
            } else if combine_items_forger(&mut base, &addition, &add_enchs, special, &mut meta) {
                return (base, ItemStack::EMPTY.clone(), meta);
            }
        }
    } else if base.item.id == Item::ENCHANTED_BOOK.id {
        if is_template(&addition) {
            if tpl_compatible(&addition) {
                if add_enchs.is_empty() {
                    if base_enchs.len() == 1 {
                        let (ench, lvl) = base_enchs[0];
                        write_enchantments(&mut addition, vec![(ench, lvl)]);
                        meta.mode = 2;
                        meta.cost += (ench.anvil_cost as i32 / 2).max(1) * lvl;
                        return (ItemStack::new(1, &Item::BOOK), addition, meta);
                    }
                    if split_enchantments_forger(&mut base, &mut addition, special, &mut meta) {
                        return (base, addition, meta);
                    }
                } else if apply_enchantments_forger(&mut base, &add_enchs, special, &mut meta) {
                    return (base, ItemStack::EMPTY.clone(), meta);
                }
            }
        } else if addition.item.id == Item::ENCHANTED_BOOK.id
            && combine_items_forger(&mut base, &addition, &add_enchs, special, &mut meta)
        {
            return (base, ItemStack::EMPTY.clone(), meta);
        }
    } else if base.item.id == Item::BOOK.id && is_template(&addition) {
        if tpl_compatible(&addition) && !add_enchs.is_empty() {
            let mut book = ItemStack::new(1, &Item::ENCHANTED_BOOK);
            if apply_enchantments_forger(&mut book, &add_enchs, special, &mut meta) {
                return (book, ItemStack::EMPTY.clone(), meta);
            }
        }
    } else if is_template(&addition) {
        if tpl_compatible(&addition) {
            if add_enchs.is_empty() {
                if split_enchantments_forger(&mut base, &mut addition, special, &mut meta) {
                    return (base, addition, meta);
                }
            } else if apply_enchantments_forger(&mut base, &add_enchs, special, &mut meta) {
                return (base, ItemStack::EMPTY.clone(), meta);
            }
        }
    } else if addition.item.id == Item::ENCHANTED_BOOK.id {
        if apply_enchantments_forger(&mut base, &add_enchs, special, &mut meta) {
            return (base, ItemStack::EMPTY.clone(), meta);
        }
    } else if base.item.id == addition.item.id
        && combine_items_forger(&mut base, &addition, &add_enchs, special, &mut meta)
    {
        return (base, ItemStack::EMPTY.clone(), meta);
    }

    meta.cost = 0;
    (first.copy_with_count(1), second.copy_with_count(1), meta)
}

pub struct BlazeForgerBlockEntity {
    position: BlockPos,
    tanks: BlazeExperienceTanks,
    inventory: SlotBuffer,
    meta: Mutex<ForgerMeta>,
    processing_time: Mutex<i32>,
    last_special: AtomicBool,
    changed: AtomicBool,
}

impl BlazeForgerBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tanks: BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY),
            inventory: SlotBuffer::new(FORGER_TOTAL_SLOTS),
            meta: Mutex::new(ForgerMeta::default()),
            processing_time: Mutex::new(-1),
            last_special: AtomicBool::new(false),
            changed: AtomicBool::new(false),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.tanks.read_nbt(nbt);
        *be.processing_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTime").unwrap_or(-1);
        if let Some(inv_nbt) = nbt.get_compound("Inventory") {
            let loaded = SlotBuffer::from_nbt(inv_nbt, FORGER_TOTAL_SLOTS);
            for s in 0..FORGER_TOTAL_SLOTS {
                be.inventory.set_stack(s, loaded.stack_in_slot(s));
            }
            let mut m = be
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            m.cost = inv_nbt.get_int("Cost").unwrap_or(0);
            m.mode = inv_nbt.get_int("Mode").unwrap_or(0);
            m.conflicting = inv_nbt.get_bool("Conflicting").unwrap_or(false);
            m.over_cap = inv_nbt.get_bool("OverCap").unwrap_or(false);
        }
        be.last_special
            .store(be.tanks.is_seething(), Ordering::Relaxed);
        be.update_result();
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        self.tanks.fluid_handler(world, self.position)
    }

    fn has_remaining_output(&self) -> bool {
        !self.inventory.stack_in_slot(2).is_empty() || !self.inventory.stack_in_slot(3).is_empty()
    }

    fn update_result(&self) {
        let first = self.inventory.stack_in_slot(0);
        let second = self.inventory.stack_in_slot(1);
        let special = self.tanks.is_seething();
        let (out0, out1, meta) = compute_forger_result(&first, &second, special);
        self.inventory.set_stack(4, out0);
        self.inventory.set_stack(5, out1);
        *self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = meta;
    }

    fn experience_cost(&self) -> i32 {
        let cost = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cost;
        if cost <= 0 {
            0
        } else {
            xp_for_total_level(cost)
        }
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
        let special = self.tanks.is_seething();
        let heat_changed = self.last_special.swap(special, Ordering::Relaxed) != special;
        if heat_changed {
            self.update_result();
            self.sync(world);
        } else if self.changed.swap(false, Ordering::Relaxed) {
            self.sync(world);
        }
        if self.has_remaining_output() {
            return;
        }
        let cost = self.experience_cost();
        if cost <= 0 || !self.tanks.consume_experience(cost, special, true) {
            let mut pt = self
                .processing_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pt != -1 {
                *pt = -1;
                drop(pt);
                self.sync(world);
            }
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
        let out0 = self.inventory.stack_in_slot(4);
        let out1 = self.inventory.stack_in_slot(5);
        self.inventory.set_stack(2, out0);
        self.inventory.set_stack(3, out1);
        self.inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.inventory.set_stack(1, ItemStack::EMPTY.clone());
        self.inventory.set_stack(4, ItemStack::EMPTY.clone());
        self.inventory.set_stack(5, ItemStack::EMPTY.clone());
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cost = 0;
        world.play_sound_fine(
            Sound::BlockAnvilUse,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            1.0,
            0.9 + 0.1 * rand::random::<f32>(),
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
        let mut inv = NbtCompound::new();
        self.inventory.write(&mut inv);
        let m = *self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.put_int("Cost", m.cost);
        inv.put_int("Mode", m.mode);
        inv.put_bool("Conflicting", m.conflicting);
        inv.put_bool("OverCap", m.over_cap);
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
        for s in 0..FORGER_PUBLIC_SLOTS {
            let stack = self.inventory.stack_in_slot(s);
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
        FORGER_PUBLIC_SLOTS
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        if slot < FORGER_PUBLIC_SLOTS {
            self.inventory.stack_in_slot(slot)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot >= 2 || stack.is_empty() || self.has_remaining_output() {
            return stack.clone();
        }
        if !self.inventory.stack_in_slot(slot).is_empty() {
            return stack.clone();
        }
        if !simulate {
            self.inventory.set_stack(slot, stack.copy_with_count(1));
            self.update_result();
            self.changed.store(true, Ordering::Relaxed);
        }
        let mut rem = stack.clone();
        rem.decrement(1);
        rem
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot < 2 || slot >= FORGER_PUBLIC_SLOTS || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let out = self.inventory.extract(slot, amount, simulate);
        if !simulate && !out.is_empty() {
            self.changed.store(true, Ordering::Relaxed);
        }
        out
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

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(forger) = be.as_any().downcast_ref::<BlazeForgerBlockEntity>()
        {
            for slot in (0..FORGER_PUBLIC_SLOTS).rev() {
                let st = forger.inventory.stack_in_slot(slot);
                if !st.is_empty() {
                    forger.inventory.set_stack(slot, ItemStack::EMPTY.clone());
                    if slot < 2 {
                        *forger
                            .processing_time
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = -1;
                        forger.update_result();
                    }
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
        if !args.item_stack.is_empty() && !forger.has_remaining_output() {
            for slot in 0..2 {
                if forger.inventory.stack_in_slot(slot).is_empty() {
                    forger
                        .inventory
                        .set_stack(slot, args.item_stack.copy_with_count(1));
                    args.item_stack.decrement(1);
                    forger.update_result();
                    forger.sync(args.world);
                    return BlockActionResult::Success;
                }
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(blaze_comparator_level(
            args.world.get_block_state_id(args.position),
        ))
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blaze_tanks_write_tanks_list_matching_fluid_tank_behaviour() {
        let tanks = BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY);
        let _ = tanks
            .normal
            .fill(&FluidStack::new(EXPERIENCE_FLUID, 1200), false);
        let _ = tanks
            .special
            .fill(&FluidStack::new(EXPERIENCE_FLUID, 500), false);

        let mut nbt = NbtCompound::new();
        tanks.write_nbt(&mut nbt);
        let list = nbt
            .get_list("Tanks")
            .expect("BlazeExperienceBlockEntity writes FluidTankBehaviour Tanks list");
        assert_eq!(list.len(), 2);

        let reloaded = BlazeExperienceTanks::new(BLAZE_TANK_CAPACITY);
        reloaded.read_nbt(&nbt);
        assert_eq!(reloaded.normal.amount(), 1200);
        assert_eq!(reloaded.special.amount(), 500);
        assert_eq!(reloaded.heat_level_name(), "seething");
    }

    #[test]
    fn blaze_forger_combines_enchanted_books_and_writes_preview_nbt() {
        let pos = BlockPos::new(1, 2, 3);
        let be = BlazeForgerBlockEntity::new(pos);
        let mut book1 = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        write_enchantments(&mut book1, vec![(&Enchantment::SHARPNESS, 1)]);
        let mut book2 = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        write_enchantments(&mut book2, vec![(&Enchantment::SHARPNESS, 1)]);

        be.inventory.set_stack(0, book1);
        be.inventory.set_stack(1, book2);
        be.update_result();

        let preview = be.inventory.stack_in_slot(4);
        let enchs = read_enchantments(&preview);
        assert_eq!(enchs.len(), 1);
        assert_eq!(enchs[0].0.id, Enchantment::SHARPNESS.id);
        assert_eq!(enchs[0].1, 2);
        assert!(be.experience_cost() > 0);

        let mut nbt = NbtCompound::new();
        be.write_nbt(&mut nbt);
        let inv = nbt.get_compound("Inventory").expect("Inventory compound");
        assert!(inv.get_int("Cost").unwrap_or(0) > 0);
        assert_eq!(inv.get_int("Mode"), Some(0));
    }
}
