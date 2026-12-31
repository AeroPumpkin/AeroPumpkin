//! Pumpkin's port of Create: Enchantment Industry (`create_enchantment_industry`).
//!
//! Adds liquid experience handling (Experience Hatch, Experience Lantern, open
//! pipe XP orb dispensing, Experience Bucket), mechanical grindstones &
//! grindstone drains, printers, and blaze enchanters / classic enchanters /
//! blaze forgers.

pub mod blaze;
pub mod experience;
pub mod grindstone;
pub mod printer;

use std::borrow::Cow;
use std::sync::Arc;

use pumpkin_data::Enchantment;
use pumpkin_data::data_component_impl::{EnchantmentsImpl, RepairCostImpl, StoredEnchantmentsImpl};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};

/// Mod namespace.
pub const MOD_ID: &str = "create_enchantment_industry";

/// Fluid & bucket identifiers.
pub const EXPERIENCE_FLUID: &str = "create_enchantment_industry:experience";
pub const EXPERIENCE_FLOWING_FLUID: &str = "create_enchantment_industry:flowing_experience";
pub const EXPERIENCE_BUCKET: &str = "create_enchantment_industry:experience_bucket";

/// Block & block entity identifiers.
pub const MECHANICAL_GRINDSTONE: &str = "create_enchantment_industry:mechanical_grindstone";
pub const GRINDSTONE_DRAIN: &str = "create_enchantment_industry:grindstone_drain";
pub const EXPERIENCE_HATCH: &str = "create_enchantment_industry:experience_hatch";
pub const PRINTER: &str = "create_enchantment_industry:printer";
pub const BLAZE_ENCHANTER: &str = "create_enchantment_industry:blaze_enchanter";
pub const BLAZE_FORGER: &str = "create_enchantment_industry:blaze_forger";
pub const CLASSIC_BLAZE_ENCHANTER: &str = "create_enchantment_industry:classic_blaze_enchanter";
pub const EXPERIENCE_LANTERN: &str = "create_enchantment_industry:experience_lantern";

/// Item identifiers.
pub const SUPER_EXPERIENCE_NUGGET: &str = "create_enchantment_industry:super_experience_nugget";
pub const SUPER_EXPERIENCE_BLOCK: &str = "create_enchantment_industry:super_experience_block";
pub const ENCHANTING_TEMPLATE: &str = "create_enchantment_industry:enchanting_template";
pub const SUPER_ENCHANTING_TEMPLATE: &str = "create_enchantment_industry:super_enchanting_template";
pub const EXPERIENCE_CAKE: &str = "create_enchantment_industry:experience_cake";
pub const EXPERIENCE_CAKE_SLICE: &str = "create_enchantment_industry:experience_cake_slice";

// ---------------------------------------------------------------------------
// Vanilla XP math (`ExperienceHelper.java`).
// ---------------------------------------------------------------------------

#[must_use]
pub const fn xp_for_next_level(level: i32) -> i32 {
    if level >= 30 {
        9 * level - 158
    } else if level >= 15 {
        5 * level - 38
    } else {
        2 * level + 7
    }
}

#[must_use]
pub fn xp_for_total_level(level: i32) -> i32 {
    if level <= 0 {
        return 0;
    }
    if level >= 31 {
        let lvl = i64::from(level);
        ((9 * lvl * lvl - 325 * lvl) / 2 + 2220).clamp(0, i64::from(i32::MAX)) as i32
    } else if level >= 16 {
        (5 * level * level - 81 * level) / 2 + 360
    } else {
        level * level + 6 * level
    }
}

#[must_use]
pub fn player_total_xp(player: &Player) -> i32 {
    let level = player.get_experience_level().max(0);
    let progress = player.get_experience_progress().clamp(0.0, 1.0);
    let base = i64::from(xp_for_total_level(level));
    let bar = (progress * xp_for_next_level(level) as f32).round() as i64;
    (base + bar).clamp(0, i64::from(i32::MAX)) as i32
}

/// Adjusts `player`'s total experience by `delta` points (positive or negative)
/// and syncs level/progress/points to the client.
pub fn adjust_player_xp(player: &Arc<Player>, delta: i32) {
    if delta == 0 {
        return;
    }
    let current = player_total_xp(player);
    let target = current.saturating_add(delta).max(0);
    let mut level = 0i32;
    let mut remaining = target;
    loop {
        let next = xp_for_next_level(level).max(1);
        if remaining < next {
            let progress = remaining as f32 / next as f32;
            player.set_experience(level, progress, target);
            return;
        }
        remaining -= next;
        level += 1;
    }
}

// ---------------------------------------------------------------------------
// Enchantment helpers (`GrindstoneHelper.java` & `BlazeForgerInventory.java`).
// ---------------------------------------------------------------------------

#[must_use]
pub fn is_curse(ench: &'static Enchantment) -> bool {
    ench.name.contains("curse")
}

#[must_use]
pub fn is_template(stack: &ItemStack) -> bool {
    matches!(
        stack.item.registry_key,
        ENCHANTING_TEMPLATE | SUPER_ENCHANTING_TEMPLATE
    )
}

#[must_use]
pub fn is_stored_enchantment_holder(stack: &ItemStack) -> bool {
    stack.item.id == Item::ENCHANTED_BOOK.id || is_template(stack)
}

/// Reads either `stored_enchantments` (for books/templates) or `enchantments`.
#[must_use]
pub fn read_enchantments(stack: &ItemStack) -> Vec<(&'static Enchantment, i32)> {
    if is_stored_enchantment_holder(stack) {
        stack
            .get_data_component::<StoredEnchantmentsImpl>()
            .map(|e| e.enchantment.iter().copied().collect())
            .unwrap_or_default()
    } else {
        stack
            .get_data_component::<EnchantmentsImpl>()
            .map(|e| e.enchantment.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// Writes `entries` back to `stored_enchantments` or `enchantments`.
pub fn write_enchantments(stack: &mut ItemStack, entries: Vec<(&'static Enchantment, i32)>) {
    if is_stored_enchantment_holder(stack) {
        stack.set_data_component(StoredEnchantmentsImpl {
            enchantment: Cow::Owned(entries),
        });
    } else {
        stack.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(entries),
        });
    }
}

#[must_use]
pub fn enchantment_xp_cost(ench: &'static Enchantment, level: i32) -> i32 {
    (ench.min_cost.base + ench.min_cost.per_level_above_first * (level - 1).max(0)).max(1)
}

#[must_use]
pub fn enchantment_max_cost(ench: &'static Enchantment, level: i32) -> i32 {
    (ench.max_cost.base + ench.max_cost.per_level_above_first * (level - 1).max(0)).max(1)
}

/// `CEIEnchantmentHelper.getEnchantmentCost(holder, level)`: recursive sum of
/// `xp_for_next_level(min_cost(i))` for `i = 1..=level`.
#[must_use]
pub fn cei_enchantment_cost(ench: &'static Enchantment, level: i32) -> i32 {
    let mut total = 0i32;
    for lvl in 1..=level.max(1) {
        total = total.saturating_add(xp_for_next_level(enchantment_xp_cost(ench, lvl)));
    }
    total.max(1)
}

/// `CEIEnchantmentHelper.levelExtension`: +1 for most enchantments, 0 for
/// Mending and Infinity (`data_maps/enchantment/super_enchanting/custom_level_extension.json`).
#[must_use]
pub fn super_level_extension(ench: &'static Enchantment) -> i32 {
    if matches!(ench.name, "minecraft:mending" | "minecraft:infinity") {
        0
    } else {
        1
    }
}

/// `GrindstoneHelper.getExperienceFromItem`: total min-cost XP of non-curse enchantments.
#[must_use]
pub fn item_disenchant_xp(stack: &ItemStack) -> i32 {
    read_enchantments(stack)
        .into_iter()
        .filter(|(e, _)| !is_curse(e))
        .map(|(e, lvl)| enchantment_xp_cost(e, lvl))
        .sum()
}

/// Removes all non-curse enchantments from `stack`, returning `(result, xp_gained)`.
#[must_use]
pub fn disenchant_item(stack: &ItemStack) -> Option<(ItemStack, i32)> {
    let entries = read_enchantments(stack);
    if entries.is_empty() {
        return None;
    }
    let mut kept = Vec::new();
    let mut xp = 0i32;
    for (ench, lvl) in entries {
        if is_curse(ench) {
            kept.push((ench, lvl));
        } else {
            xp += enchantment_xp_cost(ench, lvl);
        }
    }
    if xp == 0 {
        return None;
    }
    let mut out = if stack.item.id == Item::ENCHANTED_BOOK.id && kept.is_empty() {
        ItemStack::new(1, &Item::BOOK)
    } else {
        let mut copy = stack.copy_with_count(1);
        write_enchantments(&mut copy, kept.clone());
        copy
    };
    let mut repair_cost = 0i32;
    for _ in 0..kept.len() {
        repair_cost = repair_cost * 2 + 1;
    }
    out.set_data_component(RepairCostImpl { cost: repair_cost });
    let average = ((xp as f64) / 2.0).ceil() as i32;
    Some((out, average.max(1)))
}

// ---------------------------------------------------------------------------
// SuperExperienceNuggetItem (`create_enchantment_industry:super_experience_nugget`).
// ---------------------------------------------------------------------------

pub struct SuperExperienceNuggetItem;

impl ItemMetadata for SuperExperienceNuggetItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[SUPER_EXPERIENCE_NUGGET])
    }
}

impl ItemBehaviour for SuperExperienceNuggetItem {
    fn normal_use(&self, _item: &Item, player: &Player) {
        let world = player.world();
        let mut held = player.inventory().held_item();
        if held.item.registry_key != SUPER_EXPERIENCE_NUGGET || held.is_empty() {
            return;
        }
        let amount = if player.get_entity().is_sneaking() {
            held.item_count
        } else {
            1
        };
        held.decrement_unless_creative(player.gamemode.load(), amount);
        player.inventory().set_held_item(held);

        let xp = u32::from(amount) * 3;
        let pos = player
            .get_entity()
            .pos
            .load()
            .add(&Vector3::new(0.0, 1.0, 0.0));
        ExperienceOrbEntity::spawn(&world, pos, xp);
        world.play_sound(
            Sound::EntityExperienceOrbPickup,
            SoundCategory::Players,
            &pos,
        );
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `create_enchantment_industry:experience_bucket`: places `create_enchantment_industry:experience`.
pub struct ExperienceBucketItem;

impl ItemMetadata for ExperienceBucketItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[EXPERIENCE_BUCKET])
    }
}

impl ItemBehaviour for ExperienceBucketItem {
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
            return BlockActionResult::Pass;
        }
        let target = if world.get_block_state(&location).replaceable() {
            location
        } else {
            location.offset(face.to_offset())
        };
        if !world.get_block_state(&target).replaceable()
            || world.is_in_spawn_protection(player, &target)
        {
            return BlockActionResult::Pass;
        }
        let Some(fluid_block) = Block::from_registry_key(EXPERIENCE_FLUID) else {
            return BlockActionResult::Pass;
        };
        world.set_block_state(
            &target,
            fluid_block.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.play_sound_fine(
            Sound::ItemBucketEmpty,
            SoundCategory::Blocks,
            &target.to_centered_f64(),
            1.0,
            1.0,
        );
        if player.gamemode.load() != GameMode::Creative {
            *item = ItemStack::new(1, &Item::BUCKET);
        }
        BlockActionResult::SuccessServer
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Registration.
// ---------------------------------------------------------------------------

pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    blocks.register(experience::ExperienceHatchBlock);
    blocks.register(experience::ExperienceLanternBlock);
    blocks.register(grindstone::MechanicalGrindstoneBlock);
    blocks.register(grindstone::GrindstoneDrainBlock);
    blocks.register(printer::PrinterBlock);
    blocks.register(blaze::BlazeEnchanterBlock);
    blocks.register(blaze::BlazeForgerBlock);
    blocks.register(blaze::ClassicBlazeEnchanterBlock);
}

pub fn register_items(items: &mut crate::item::registry::ItemRegistry) {
    items.register(SuperExperienceNuggetItem);
    items.register(ExperienceBucketItem);
    items.register(grindstone::MechanicalGrindStoneItem);
}

pub(crate) fn create_block_entity(kind: &str, position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        MECHANICAL_GRINDSTONE => Some(Arc::new(
            crate::mods::create::kinetics::blocks::KineticBlockEntity::simple(
                MECHANICAL_GRINDSTONE,
                position,
            ),
        )),
        GRINDSTONE_DRAIN => Some(Arc::new(grindstone::GrindstoneDrainBlockEntity::new(
            position,
        ))),
        EXPERIENCE_HATCH => Some(Arc::new(experience::ExperienceHatchBlockEntity::new(
            position,
        ))),
        EXPERIENCE_LANTERN => Some(Arc::new(experience::ExperienceLanternBlockEntity::new(
            position,
        ))),
        PRINTER => Some(Arc::new(printer::PrinterBlockEntity::new(position))),
        BLAZE_ENCHANTER => Some(Arc::new(blaze::BlazeEnchanterBlockEntity::new(position))),
        BLAZE_FORGER => Some(Arc::new(blaze::BlazeForgerBlockEntity::new(position))),
        CLASSIC_BLAZE_ENCHANTER => Some(Arc::new(blaze::ClassicBlazeEnchanterBlockEntity::new(
            position,
        ))),
        _ => None,
    }
}

pub(crate) fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        MECHANICAL_GRINDSTONE => Some(Arc::new(
            crate::mods::create::kinetics::blocks::KineticBlockEntity::read_simple(
                MECHANICAL_GRINDSTONE,
                nbt,
                position,
            ),
        )),
        GRINDSTONE_DRAIN => Some(Arc::new(grindstone::GrindstoneDrainBlockEntity::read(
            nbt, position,
        ))),
        EXPERIENCE_HATCH => Some(Arc::new(experience::ExperienceHatchBlockEntity::read(
            nbt, position,
        ))),
        EXPERIENCE_LANTERN => Some(Arc::new(experience::ExperienceLanternBlockEntity::read(
            nbt, position,
        ))),
        PRINTER => Some(Arc::new(printer::PrinterBlockEntity::read(nbt, position))),
        BLAZE_ENCHANTER => Some(Arc::new(blaze::BlazeEnchanterBlockEntity::read(
            nbt, position,
        ))),
        BLAZE_FORGER => Some(Arc::new(blaze::BlazeForgerBlockEntity::read(nbt, position))),
        CLASSIC_BLAZE_ENCHANTER => Some(Arc::new(blaze::ClassicBlazeEnchanterBlockEntity::read(
            nbt, position,
        ))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Enchantment;
    use pumpkin_data::item::Item;

    #[test]
    fn vanilla_xp_level_curve_matches_known_values() {
        assert_eq!(xp_for_next_level(0), 7);
        assert_eq!(xp_for_next_level(15), 37);
        assert_eq!(xp_for_next_level(16), 42);
        assert_eq!(xp_for_next_level(30), 112);

        assert_eq!(xp_for_total_level(0), 0);
        assert_eq!(xp_for_total_level(1), 7);
        assert_eq!(xp_for_total_level(16), 352);
        assert_eq!(xp_for_total_level(30), 1395);
        assert_eq!(xp_for_total_level(31), 1507);
    }

    #[test]
    fn disenchant_strips_non_curses_and_keeps_curses() {
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        write_enchantments(
            &mut sword,
            vec![
                (&Enchantment::SHARPNESS, 5),
                (&Enchantment::VANISHING_CURSE, 1),
            ],
        );
        let (out, xp) = disenchant_item(&sword).expect("sharpness should disenchant");
        assert!(xp > 0);
        let remaining = read_enchantments(&out);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0.id, Enchantment::VANISHING_CURSE.id);
        assert_eq!(remaining[0].1, 1);
        assert!(disenchant_item(&out).is_none());
    }
}
