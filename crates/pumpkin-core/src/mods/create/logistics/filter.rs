//! Create's filter slot (`FilteringBehaviour`) and filter item matching
//! (`FilterItemStack`), ported from Create 6.0.10 (MIT).
//!
//! `C:` is `com.simibubi.create.foundation.blockEntity.behaviour.filtering`
//! and `com.simibubi.create.content.logistics.filter`. Attribute filters and
//! the filter item configuration menu are deferred until Pumpkin supports
//! modded menu types; plain item filters and pre-configured `create:filter`
//! list filters work in full.

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, mods};
use pumpkin_inventory::inventory::Inventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenHandlerFactory,
    offer_or_drop_stack,
};
use pumpkin_inventory::slot::NormalSlot;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::modded_component::{ModdedComponentCodec, register_modded_component};
use pumpkin_protocol::java::server::play::SlotActionType;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_util::{GameMode, Hand};

use super::inventory::{ExtractionCountMode, SlotBuffer};
use super::package;
use super::redstone_requester::{GhostSlot, LockedSlot, handle_ghost_slot_click};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::value_settings::{self, ValueSettings};
use crate::mods::create::wrench;
use crate::mods::is_item;
use crate::world::World;

pub const LIST_FILTER: &str = "create:filter";
pub const ATTRIBUTE_FILTER: &str = "create:attribute_filter";
pub const PACKAGE_FILTER: &str = "create:package_filter";

pub const FILTER_MENU: &str = "create:filter";
pub const PACKAGE_FILTER_MENU: &str = "create:package_filter";
pub const CONFIGURE_FILTER: &str = "create:configure_filter";

pub const FILTER_ITEMS: &str = "create:filter_items";
pub const FILTER_RESPECT_NBT: &str = "create:filter_items_respect_nbt";
pub const FILTER_BLACKLIST: &str = "create:filter_items_blacklist";
const FILTER_SLOTS: usize = 18;

/// `ValueBoxTransform.getScale() / 2`: hit radius around a filter slot.
const VALUE_BOX_RADIUS_SQ: f64 = 0.25 * 0.25;
/// Bound recursive nested `create:filter` checks.
const MAX_FILTER_DEPTH: usize = 8;

/// Registers the modded data component codecs carried by `create:filter`.
pub fn register_components() {
    register_modded_component(FILTER_ITEMS, ModdedComponentCodec::ItemContainerContents);
    register_modded_component(FILTER_RESPECT_NBT, ModdedComponentCodec::Bool);
    register_modded_component(FILTER_BLACKLIST, ModdedComponentCodec::Bool);
}

/// `FilterItemStack.isFilterItem`: whether `stack` is one of Create's filter items.
#[must_use]
pub fn is_filter_item(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && matches!(
            stack.item.namespaced_key().as_ref(),
            LIST_FILTER | ATTRIBUTE_FILTER | PACKAGE_FILTER
        )
}

/// `FilteringBehaviour.canShortInteract`: tools with their own interaction
/// skip the filter slot.
#[must_use]
pub fn can_short_interact(stack: &ItemStack) -> bool {
    !wrench::is_wrench(stack) && !is_item(stack, "create:mechanical_arm")
}

/// `VecHelper.rotateCentered(VecHelper.voxelSpace(vx, vy, vz), horizontalAngle(dir), Axis.Y)`.
///
/// The voxel coordinates are given for a `South` (`+Z`) facing and rotated
/// around the block centre `(0.5, 0.5, 0.5)` to `direction`.
#[must_use]
pub fn offset_for_horizontal(
    direction: BlockDirection,
    vx: f64,
    vy: f64,
    vz: f64,
) -> Option<Vector3<f64>> {
    let dx = vx / 16.0 - 0.5;
    let y = vy / 16.0;
    let dz = vz / 16.0 - 0.5;
    let (rx, rz) = match direction {
        BlockDirection::South => (dx, dz),
        BlockDirection::East => (dz, -dx),
        BlockDirection::North => (-dx, -dz),
        BlockDirection::West => (-dz, dx),
        BlockDirection::Up | BlockDirection::Down => return None,
    };
    Some(Vector3::new(0.5 + rx, y, 0.5 + rz))
}

/// `ValueBoxTransform.testHit`: whether a block-local click lands within
/// `scale / 2` (`0.25`) of the slot offset.
#[must_use]
pub fn hit_within(cursor_pos: &Vector3<f32>, offset: Vector3<f64>) -> bool {
    let dx = f64::from(cursor_pos.x) - offset.x;
    let dy = f64::from(cursor_pos.y) - offset.y;
    let dz = f64::from(cursor_pos.z) - offset.z;
    dx * dx + dy * dy + dz * dz < VALUE_BOX_RADIUS_SQ
}

/// Snapshot of a filter slot's state, used when a funnel converts between
/// regular and belt forms without losing its configuration.
#[derive(Clone)]
pub struct FilterSnapshot {
    filter: ItemStack,
    count: u8,
    up_to: bool,
}

#[derive(Clone)]
struct FilterData {
    filter: ItemStack,
    count: u8,
    up_to: bool,
}

impl Default for FilterData {
    fn default() -> Self {
        Self {
            filter: ItemStack::EMPTY.clone(),
            count: 64,
            up_to: true,
        }
    }
}

/// Create's `FilteringBehaviour`: a filter item stack, target amount and
/// up-to/exactly mode attached to a block entity.
#[derive(Default)]
pub struct FilteringBehaviour {
    data: Mutex<FilterData>,
}

impl FilteringBehaviour {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `write`: saves `Filter`, `FilterAmount` and `UpTo`.
    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut saved = NbtCompound::new();
        if !data.filter.is_empty() {
            data.filter.write_item_stack(&mut saved);
        }
        nbt.put_compound("Filter", saved);
        nbt.put_int("FilterAmount", i32::from(data.count));
        nbt.put_bool("UpTo", data.up_to);
    }

    /// `read`: loads `Filter`, `FilterAmount` and `UpTo` with Create's
    /// zero-count migration.
    pub fn read_nbt(&self, nbt: &NbtCompound) {
        let filter = nbt
            .get_compound("Filter")
            .and_then(ItemStack::read_item_stack)
            .unwrap_or_else(|| ItemStack::EMPTY.clone());
        let raw_count = nbt.get_int("FilterAmount").unwrap_or(0);
        let mut up_to = nbt.get_bool("UpTo").unwrap_or(false);
        let count = if raw_count == 0 {
            up_to = true;
            max_stack_size_of(&filter)
        } else {
            raw_count.clamp(1, 99) as u8
        };
        *self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = FilterData {
            filter,
            count,
            up_to,
        };
    }

    #[must_use]
    pub fn snapshot(&self) -> FilterSnapshot {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        FilterSnapshot {
            filter: data.filter.clone(),
            count: data.count,
            up_to: data.up_to,
        }
    }

    pub fn restore(&self, snapshot: FilterSnapshot) {
        *self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = FilterData {
            filter: snapshot.filter,
            count: snapshot.count,
            up_to: snapshot.up_to,
        };
    }

    #[must_use]
    pub fn filter(&self) -> ItemStack {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .filter
            .clone()
    }

    #[must_use]
    pub fn max_stack_size(&self) -> u8 {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        max_stack_size_of(&data.filter)
    }

    /// `isCountVisible`: `showCountPredicate && getMaxStackSize() > 1`.
    #[must_use]
    pub fn is_count_visible(&self, show_count: bool) -> bool {
        show_count && self.max_stack_size() > 1
    }

    /// `CapManipulationBehaviourBase.getAmountFromFilter` (with `-1` / `0`
    /// meaning full stack `64`).
    #[must_use]
    pub fn amount_from_filter(&self) -> u8 {
        let count = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count;
        if count == 0 { 64 } else { count }
    }

    /// `CapManipulationBehaviourBase.getModeFromFilter`.
    #[must_use]
    pub fn mode_from_filter(&self) -> ExtractionCountMode {
        let up_to = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .up_to;
        if up_to {
            ExtractionCountMode::UpTo
        } else {
            ExtractionCountMode::Exactly
        }
    }

    /// `SmartChuteBlockEntity.getExtractionAmount`.
    #[must_use]
    pub fn smart_chute_amount(&self, show_count: bool) -> u8 {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count_visible = show_count && max_stack_size_of(&data.filter) > 1;
        if count_visible && data.count != 0 {
            data.count
        } else {
            64
        }
    }

    /// `SmartChuteBlockEntity.getExtractionMode`.
    #[must_use]
    pub fn smart_chute_mode(&self, show_count: bool) -> ExtractionCountMode {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count_visible = show_count && max_stack_size_of(&data.filter) > 1;
        if count_visible && data.count != 0 && !data.up_to {
            ExtractionCountMode::Exactly
        } else {
            ExtractionCountMode::UpTo
        }
    }

    /// `FilteringBehaviour.test`: whether `stack` passes this filter.
    #[must_use]
    pub fn test(&self, stack: &ItemStack) -> bool {
        let filter = self.filter();
        test_filter_stack(&filter, stack, false, 0)
    }

    /// `FilteringBehaviour.setFilter`.
    pub fn set_filter(&self, stack: ItemStack) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !data.up_to && !stack.is_empty() {
            data.count = data.count.min(stack.get_max_stack_size());
        }
        data.filter = stack;
    }

    /// `FilteringBehaviour.setValueSettings`: returns true when the amount or
    /// mode changed.
    pub fn set_value_settings(
        &self,
        world: &World,
        position: &BlockPos,
        settings: ValueSettings,
    ) -> bool {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let max = max_stack_size_of(&data.filter);
        let current_row = i32::from(!data.up_to);
        let current_val = i32::from(if data.count == 0 { max } else { data.count });
        if current_row == settings.row && current_val == settings.value {
            return false;
        }
        data.count = settings.value.clamp(1, i32::from(max)) as u8;
        data.up_to = settings.row == 0;
        drop(data);
        value_settings::feedback_sound(world, position);
        true
    }

    /// `FilteringBehaviour.onShortInteract`: puts the held stack (or clears
    /// when empty) into the filter slot, returning any filter item that was
    /// there and taking one if a filter item was inserted in survival.
    pub fn on_short_interact(
        &self,
        world: &Arc<World>,
        position: &BlockPos,
        player: &Arc<Player>,
        hand: Hand,
    ) -> bool {
        let inventory = player.inventory();
        let item_in_hand = inventory.get_stack_in_hand(hand);
        if !can_short_interact(&item_in_hand) {
            return false;
        }

        let old_filter = self.filter();
        let creative = player.gamemode.load() == GameMode::Creative;
        if is_filter_item(&old_filter) && (!creative || !player_has_stack(player, &old_filter)) {
            offer_or_drop_stack(player.as_ref(), old_filter);
        }

        let mut to_apply = item_in_hand.clone();
        let applying_filter_item = is_filter_item(&to_apply);
        if applying_filter_item {
            to_apply.item_count = 1;
        }
        self.set_filter(to_apply);

        if !creative && applying_filter_item {
            let mut updated = item_in_hand;
            updated.decrement(1);
            let slot_index = match hand {
                Hand::Right => inventory.get_selected_slot() as usize,
                Hand::Left => PlayerInventory::OFF_HAND_SLOT,
            };
            player.sync_hand_slot(slot_index, updated.clone());
            inventory.set_stack_in_hand(hand, updated);
        }

        world.play_sound_fine(
            Sound::EntityItemFrameAddItem,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            0.25,
            0.1,
        );
        true
    }

    /// `FilteringBehaviour.destroy`: drops a filter item held in the slot.
    pub fn destroy(&self, world: &Arc<World>, position: &BlockPos) {
        let filter = std::mem::replace(
            &mut self
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .filter,
            ItemStack::EMPTY.clone(),
        );
        if is_filter_item(&filter) {
            world.drop_stack_at(position.to_centered_f64(), Vector3::default(), filter);
        }
    }
}

fn max_stack_size_of(filter: &ItemStack) -> u8 {
    if filter.is_empty() {
        64
    } else {
        filter.get_max_stack_size()
    }
}

fn player_has_stack(player: &Player, wanted: &ItemStack) -> bool {
    let inventory = player.inventory();
    for slot in 0..inventory.size() {
        let stack = inventory.get_stack(slot);
        if !stack.is_empty() && stack.are_items_and_components_equal(wanted) {
            return true;
        }
    }
    false
}

/// Reads a modded component from `stack` by its namespaced name.
fn modded_component<'a>(stack: &'a ItemStack, name: &str) -> Option<&'a NbtTag> {
    let id = mods::data_component_type_id(name)?;
    stack
        .modded
        .iter()
        .find(|component| component.type_id == id)
        .and_then(|component| component.value.as_ref())
}

fn modded_bool(stack: &ItemStack, name: &str) -> bool {
    matches!(modded_component(stack, name), Some(NbtTag::Byte(flag)) if *flag != 0)
}

/// Public entry point for evaluating a filter item stack (`create:filter`,
/// `create:package_filter`, or plain item) against `stack`.
#[must_use]
pub fn test_filter_stack_public(filter: &ItemStack, stack: &ItemStack) -> bool {
    test_filter_stack(filter, stack, false, 0)
}

/// `FilterItemStack.test` + `ListFilterItemStack.test` + `PackageFilterItemStack.test`
/// + `FilterItem.testDirect`.
fn test_filter_stack(filter: &ItemStack, stack: &ItemStack, match_nbt: bool, depth: usize) -> bool {
    if filter.is_empty() {
        return true;
    }
    if depth >= MAX_FILTER_DEPTH {
        return false;
    }
    let has_patch = !filter.patch.is_empty() || !filter.modded.is_empty();
    if is_item(filter, PACKAGE_FILTER) {
        if !package::is_package(stack) {
            return false;
        }
        let pattern = package::get_address(filter);
        if pattern.is_empty() {
            return true;
        }
        return package::match_address(&package::get_address(stack), &pattern);
    }
    if has_patch && is_item(filter, LIST_FILTER) {
        let has_items = modded_component(filter, FILTER_ITEMS).is_some();
        let respect_nbt = has_items && modded_bool(filter, FILTER_RESPECT_NBT);
        let is_blacklist = has_items && modded_bool(filter, FILTER_BLACKLIST);
        if let Some(NbtTag::List(entries)) = modded_component(filter, FILTER_ITEMS) {
            for entry in entries {
                if let NbtTag::Compound(entry) = entry
                    && let Some(item_nbt) = entry.get_compound("item")
                    && let Some(listed) = ItemStack::read_item_stack(item_nbt)
                    && !listed.is_empty()
                    && test_filter_stack(&listed, stack, respect_nbt, depth + 1)
                {
                    return !is_blacklist;
                }
            }
        }
        return is_blacklist;
    }
    test_direct(filter, stack, match_nbt)
}

/// `FilterItemStack.test(Level, FluidStack)`: tests whether `fluid` matches a
/// filter item (plain fluid container or `create:filter` list filter).
#[must_use]
pub fn test_fluid(filter: &ItemStack, fluid: &crate::mods::create::fluids::FluidStack) -> bool {
    test_fluid_depth(filter, fluid, 0)
}

fn test_fluid_depth(
    filter: &ItemStack,
    fluid: &crate::mods::create::fluids::FluidStack,
    depth: usize,
) -> bool {
    if filter.is_empty() || fluid.is_empty() {
        return true;
    }
    if depth >= MAX_FILTER_DEPTH {
        return false;
    }
    let has_patch = !filter.patch.is_empty() || !filter.modded.is_empty();
    if has_patch && is_item(filter, LIST_FILTER) {
        let has_items = modded_component(filter, FILTER_ITEMS).is_some();
        let is_blacklist = has_items && modded_bool(filter, FILTER_BLACKLIST);
        if let Some(NbtTag::List(entries)) = modded_component(filter, FILTER_ITEMS) {
            for entry in entries {
                if let NbtTag::Compound(entry) = entry
                    && let Some(item_nbt) = entry.get_compound("item")
                    && let Some(listed) = ItemStack::read_item_stack(item_nbt)
                    && !listed.is_empty()
                    && test_fluid_depth(&listed, fluid, depth + 1)
                {
                    return !is_blacklist;
                }
            }
        }
        return is_blacklist;
    }
    if let Some((expected, _)) = crate::mods::create::fluids::fluid_from_item(filter) {
        return expected.same_fluid(fluid);
    }
    false
}

/// `FilterItem.testDirect`: exact components when `match_nbt`, otherwise
/// `ItemHelper.sameItem` (with package style+contents comparison).
fn test_direct(filter: &ItemStack, stack: &ItemStack, match_nbt: bool) -> bool {
    if stack.is_empty() {
        return false;
    }
    if match_nbt {
        filter.are_items_and_components_equal(stack)
    } else if package::is_package(filter) && package::is_package(stack) {
        filter.item.id == stack.item.id
            && package::get_address(filter) == package::get_address(stack)
    } else {
        filter.item.id == stack.item.id
    }
}

// ---------------------------------------------------------------------------
// Filter Item & Menus (`FilterItem`, `PackageFilterItem`, `FilterScreenPacket`)
// ---------------------------------------------------------------------------

struct FilterScreenHandler {
    ghost_inv: Arc<SlotBuffer>,
    held_slot: usize,
    is_package_filter: bool,
    blacklist: bool,
    respect_nbt: bool,
    address: String,
    behaviour: ScreenHandlerBehaviour,
}

impl FilterScreenHandler {
    fn new(
        sync_id: u8,
        player_inv: &Arc<PlayerInventory>,
        held: &ItemStack,
        held_slot: usize,
        is_package_filter: bool,
    ) -> Self {
        let ghost_inv = Arc::new(SlotBuffer::new(if is_package_filter {
            0
        } else {
            FILTER_SLOTS
        }));
        let mut blacklist = false;
        let mut respect_nbt = false;
        let address = if is_package_filter {
            package::get_address(held)
        } else {
            blacklist = modded_bool(held, FILTER_BLACKLIST);
            respect_nbt = modded_bool(held, FILTER_RESPECT_NBT);
            if let Some(NbtTag::List(entries)) = modded_component(held, FILTER_ITEMS) {
                for entry in entries {
                    if let NbtTag::Compound(c) = entry
                        && let Some(slot) = c
                            .get_int("slot")
                            .and_then(|s| usize::try_from(s).ok())
                            .filter(|&s| s < FILTER_SLOTS)
                        && let Some(item_nbt) = c.get_compound("item")
                        && let Some(stack) = ItemStack::read_item_stack(item_nbt)
                        && !stack.is_empty()
                    {
                        ghost_inv.set_stack(slot, stack);
                    }
                }
            }
            String::new()
        };
        let mut handler = Self {
            ghost_inv: Arc::clone(&ghost_inv),
            held_slot,
            is_package_filter,
            blacklist,
            respect_nbt,
            address,
            behaviour: ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Generic9x3)),
        };
        let inv: Arc<dyn Inventory> = player_inv.clone();
        // 36 player inventory slots (matching `AbstractFilterMenu.addSlots`),
        // locking the held filter slot so it cannot be moved while editing.
        for row in 0..3 {
            for col in 0..9 {
                let slot = col + row * 9 + 9;
                if slot == held_slot {
                    handler.add_slot(Arc::new(LockedSlot::new(inv.clone(), slot)));
                } else {
                    handler.add_slot(Arc::new(NormalSlot::new(inv.clone(), slot)));
                }
            }
        }
        for col in 0..9 {
            if col == held_slot {
                handler.add_slot(Arc::new(LockedSlot::new(inv.clone(), col)));
            } else {
                handler.add_slot(Arc::new(NormalSlot::new(inv.clone(), col)));
            }
        }
        if !is_package_filter {
            let g_inv: Arc<dyn Inventory> = ghost_inv;
            for i in 0..FILTER_SLOTS {
                handler.add_slot(Arc::new(GhostSlot::new(g_inv.clone(), i)));
            }
        }
        handler
    }

    fn save_to_player(&self, player: &dyn InventoryPlayer) {
        let inv = player.get_inventory();
        let mut stack = inv.get_stack(self.held_slot);
        if !is_filter_item(&stack) {
            return;
        }
        if self.is_package_filter {
            if let Some(addr_id) = mods::data_component_type_id(package::PACKAGE_ADDRESS) {
                if self.address.trim().is_empty() {
                    stack.remove_modded_component(addr_id);
                } else {
                    stack
                        .set_modded_component(addr_id, NbtTag::String(self.address.clone().into()));
                }
            }
        } else {
            let mut entries = Vec::new();
            for i in 0..FILTER_SLOTS {
                let s = self.ghost_inv.get_stack(i);
                if !s.is_empty() {
                    let mut item_nbt = NbtCompound::new();
                    s.copy_with_count(1).write_item_stack(&mut item_nbt);
                    let mut entry = NbtCompound::new();
                    entry.put_int("slot", i as i32);
                    entry.put_compound("item", item_nbt);
                    entries.push(NbtTag::Compound(entry));
                }
            }
            if let Some(items_id) = mods::data_component_type_id(FILTER_ITEMS) {
                if entries.is_empty() {
                    stack.remove_modded_component(items_id);
                } else {
                    stack.set_modded_component(items_id, NbtTag::List(entries));
                }
            }
            if let Some(bl_id) = mods::data_component_type_id(FILTER_BLACKLIST) {
                if self.blacklist || !self.ghost_inv.is_empty() {
                    stack.set_modded_component(bl_id, NbtTag::Byte(i8::from(self.blacklist)));
                } else {
                    stack.remove_modded_component(bl_id);
                }
            }
            if let Some(nbt_id) = mods::data_component_type_id(FILTER_RESPECT_NBT) {
                if self.respect_nbt || !self.ghost_inv.is_empty() {
                    stack.set_modded_component(nbt_id, NbtTag::Byte(i8::from(self.respect_nbt)));
                } else {
                    stack.remove_modded_component(nbt_id);
                }
            }
        }
        inv.set_stack(self.held_slot, stack);
    }
}

impl ScreenHandler for FilterScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        click_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        if self.is_package_filter {
            if self.held_slot < 9 {
                let locked_menu_slot = (27 + self.held_slot) as i32;
                if slot_index == locked_menu_slot
                    || (click_type == SlotActionType::Swap && button == self.held_slot as i32)
                {
                    self.sync_state();
                    return;
                }
            }
            self.internal_on_slot_click(slot_index, button, click_type, player);
            return;
        }
        let ghost = Arc::clone(&self.ghost_inv);
        let locked = (self.held_slot < 9).then_some(self.held_slot);
        let changed = handle_ghost_slot_click(
            self,
            &ghost,
            36,
            FILTER_SLOTS,
            locked,
            slot_index,
            button,
            click_type,
            player,
            |stack| !is_filter_item(stack),
        );
        if changed {
            self.save_to_player(player);
        }
    }

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, _slot_index: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.save_to_player(player);
        self.default_on_closed(player);
    }
}

struct FilterScreenFactory {
    held: ItemStack,
    held_slot: usize,
    is_package_filter: bool,
}

impl ScreenHandlerFactory for FilterScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inv: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<Arc<Mutex<dyn ScreenHandler>>> {
        Some(Arc::new(Mutex::new(FilterScreenHandler::new(
            sync_id,
            player_inv,
            &self.held,
            self.held_slot,
            self.is_package_filter,
        ))))
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::empty()
    }
}

/// C2S `create:configure_filter` (`FilterScreenPacket`).
pub fn handle_configure_filter(player: &Player, mut data: &[u8]) {
    let Ok(option) = data.get_var_int().map(|v| v.0) else {
        return;
    };
    let has_data = data.get_bool().unwrap_or(false);
    let tag = if has_data {
        match data.get_nbt_with_version(&JavaMinecraftVersion::V_1_21) {
            Ok(Some(NbtTag::Compound(c))) => c,
            _ => NbtCompound::new(),
        }
    } else {
        NbtCompound::new()
    };
    let handler_arc = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut handler = handler_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(screen) = handler.as_any_mut().downcast_mut::<FilterScreenHandler>() else {
        return;
    };
    if screen.is_package_filter {
        if option == 8
            && let Some(addr) = tag.get_string("Address")
        {
            screen.address = addr.chars().take(128).collect();
        }
    } else {
        match option {
            0 => screen.blacklist = false,
            2 => screen.blacklist = true,
            3 => screen.respect_nbt = true,
            4 => screen.respect_nbt = false,
            5 => {
                if let Some(slot) = tag
                    .get_int("Slot")
                    .and_then(|s| usize::try_from(s).ok())
                    .filter(|&s| s < FILTER_SLOTS)
                {
                    let stack = tag
                        .get_compound("Item")
                        .and_then(ItemStack::read_item_stack)
                        .unwrap_or_else(|| ItemStack::EMPTY.clone());
                    screen.ghost_inv.set_stack(slot, stack);
                }
            }
            _ => {}
        }
    }
    screen.save_to_player(player);
}

/// Create's `FilterItem` (`create:filter` & `create:package_filter`): opens
/// the filter configuration menu on right-click in air.
pub struct FilterItem;

impl ItemMetadata for FilterItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[LIST_FILTER, PACKAGE_FILTER])
    }
}

impl ItemBehaviour for FilterItem {
    fn normal_use(&self, _item: &Item, player: &Player) {
        if player.get_entity().is_sneaking() {
            return;
        }
        let inv = player.inventory();
        let main = inv.held_item();
        let (held, held_slot) = if is_item(&main, LIST_FILTER) || is_item(&main, PACKAGE_FILTER) {
            (main, inv.get_selected_slot() as usize)
        } else {
            return;
        };
        let is_package_filter = is_item(&held, PACKAGE_FILTER);
        let menu_name = if is_package_filter {
            PACKAGE_FILTER_MENU
        } else {
            FILTER_MENU
        };
        let Some(menu_id) = mods::menu_type_id(menu_name) else {
            return;
        };
        let mut extra = Vec::new();
        if ItemStackSerializer::from(held.clone())
            .write(&mut extra)
            .is_err()
        {
            return;
        }
        let factory = FilterScreenFactory {
            held,
            held_slot,
            is_package_filter,
        };
        let _ = player.open_modded_screen(&factory, menu_id, &extra, None);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{DataComponentImpl, UnbreakableImpl};
    use pumpkin_data::item::Item;

    use super::*;

    fn stack(item: &str, count: u8) -> ItemStack {
        ItemStack::new(count, Item::from_registry_key(item).unwrap())
    }

    #[test]
    fn empty_and_plain_item_filters_match_as_create_does() {
        let filter = FilteringBehaviour::new();
        let iron = stack("minecraft:iron_ingot", 1);
        let gold = stack("minecraft:gold_ingot", 1);
        assert!(filter.test(&iron));
        assert!(filter.test(&gold));

        filter.set_filter(iron.clone());
        assert!(filter.test(&iron));
        assert!(!filter.test(&gold));

        // Plain filters ignore components (`matchNBT == false`).
        let mut custom_iron = iron;
        custom_iron
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));
        assert!(filter.test(&custom_iron));
        assert!(!filter.test(ItemStack::EMPTY));
    }

    #[test]
    fn filter_nbt_round_trips_and_migrates_zero_amount() {
        let filter = FilteringBehaviour::new();
        filter.set_filter(stack("minecraft:diamond", 1));
        {
            let mut data = filter.data.lock().unwrap();
            data.count = 12;
            data.up_to = false;
        };
        let mut nbt = NbtCompound::new();
        filter.write_nbt(&mut nbt);

        let loaded = FilteringBehaviour::new();
        loaded.read_nbt(&nbt);
        assert_eq!(loaded.filter().item.id, Item::DIAMOND.id);
        assert_eq!(loaded.amount_from_filter(), 12);
        assert_eq!(loaded.mode_from_filter(), ExtractionCountMode::Exactly);

        // Zero count migrates to UpTo + max stack size (16 for ender pearls).
        let mut migrated_nbt = NbtCompound::new();
        let mut pearl = NbtCompound::new();
        stack("minecraft:ender_pearl", 1).write_item_stack(&mut pearl);
        migrated_nbt.put_compound("Filter", pearl);
        migrated_nbt.put_int("FilterAmount", 0);
        migrated_nbt.put_bool("UpTo", false);

        let migrated = FilteringBehaviour::new();
        migrated.read_nbt(&migrated_nbt);
        assert_eq!(migrated.amount_from_filter(), 16);
        assert_eq!(migrated.mode_from_filter(), ExtractionCountMode::UpTo);
    }

    #[test]
    fn horizontal_slot_offsets_rotate_around_block_centre() {
        // Smart chute slot: voxelSpace(8, 11, 15.5) on South -> (0.5, 11/16, 15.5/16).
        let south = offset_for_horizontal(BlockDirection::South, 8.0, 11.0, 15.5).unwrap();
        let north = offset_for_horizontal(BlockDirection::North, 8.0, 11.0, 15.5).unwrap();
        let east = offset_for_horizontal(BlockDirection::East, 8.0, 11.0, 15.5).unwrap();
        let west = offset_for_horizontal(BlockDirection::West, 8.0, 11.0, 15.5).unwrap();

        assert!((south.x - 0.5).abs() < 1e-9 && (south.z - 15.5 / 16.0).abs() < 1e-9);
        assert!((north.x - 0.5).abs() < 1e-9 && (north.z - 0.5 / 16.0).abs() < 1e-9);
        assert!((east.x - 15.5 / 16.0).abs() < 1e-9 && (east.z - 0.5).abs() < 1e-9);
        assert!((west.x - 0.5 / 16.0).abs() < 1e-9 && (west.z - 0.5).abs() < 1e-9);
        assert!(hit_within(&Vector3::new(0.5, 11.0 / 16.0, 1.0), south));
        assert!(!hit_within(&Vector3::new(0.5, 0.1, 1.0), south));
    }
}
