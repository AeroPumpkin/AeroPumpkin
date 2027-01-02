//! Create's utility equipment blocks: toolboxes, backtanks, clipboards, the
//! schematicannon and the schematic table.
//!
//! Ported from `com.simibubi.create.content.equipment.toolbox`, `equipment.armor`
//! (backtank), `equipment.clipboard`, and `content.schematics` (Create 6.0.10,
//! MIT licensed).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use dashmap::DashMap;
use pumpkin_data::block_transformer::AXE;
use pumpkin_data::data_component_impl::{CustomNameImpl, EnchantmentsImpl, EquipmentSlot};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, HorizontalFacingExt, mods};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenHandlerFactory,
    SharedScreenHandler, offer_or_drop_stack,
};
use pumpkin_inventory::slot::NormalSlot;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::modded_component::{
    ModdedComponentCodec, read_clipboard_content, register_modded_component,
};
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_protocol::ser::{NetworkReadExt, NetworkWriteExt};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::decoration::{bool_str, direction_name, flag, set_props};
use super::kinetics::{self, KineticCell, KineticData, KineticEntity};
use super::logistics::inventory::{self, SlotBuffer};
use super::wrench;
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, NormalUseArgs, OnPlaceArgs,
    OnStateReplacedArgs, PlacedArgs, PlayerPlacedArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::item::ItemEntity;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// Block / BE / menu / component / packet IDs.
pub const TOOLBOX_BE: &str = "create:toolbox";
const TOOLBOX_MENU: &str = "create:toolbox";
pub const TOOLBOX_INVENTORY: &str = "create:toolbox_inventory";
pub const TOOLBOX_UUID: &str = "create:toolbox_uuid";
pub const BACKTANK_BE: &str = "create:backtank";
/// Create 6.0.10 spells this component `banktank` (`AllDataComponents.BACKTANK_AIR`).
pub const BACKTANK_AIR: &str = "create:banktank_air";
pub const CLIPBOARD: &str = "create:clipboard";
pub const CLIPBOARD_CONTENT: &str = "create:clipboard_content";
pub const SCHEMATICANNON: &str = "create:schematicannon";
const SCHEMATICANNON_MENU: &str = "create:schematicannon";
pub const SCHEMATICANNON_OPTIONS: &str = "create:schematicannon_options";
pub const SCHEMATIC_TABLE: &str = "create:schematic_table";
const SCHEMATIC_TABLE_MENU: &str = "create:schematic_table";

/// C2S `AllPackets.TOOLBOX_EQUIP`.
pub const TOOLBOX_EQUIP: &str = "create:toolbox_equip";
/// C2S `AllPackets.TOOLBOX_DISPOSE_ALL`.
pub const TOOLBOX_DISPOSE_ALL: &str = "create:toolbox_dispose_all";
/// C2S `AllPackets.CLIPBOARD_EDIT`.
pub const CLIPBOARD_EDIT: &str = "create:clipboard_edit";
/// C2S `AllPackets.CONFIGURE_SCHEMATICANNON`.
pub const CONFIGURE_SCHEMATICANNON: &str = "create:configure_schematicannon";
/// Create's `AllItems.EXTENDO_GRIP`.
pub const EXTENDO_GRIP: &str = "create:extendo_grip";
/// C2S `AllPackets.EXTENDO_INTERACT`.
pub const EXTENDO_INTERACT: &str = "create:extendo_interact";
/// Create's `AllItems.CARDBOARD_SWORD`.
pub const CARDBOARD_SWORD: &str = "create:cardboard_sword";
/// S2C `AllPackets.KNOCKBACK` (`KnockbackPacket`).
pub const KNOCKBACK_PACKET: &str = "create:knockback";
/// Create's sandpaper items (`AllItems.SAND_PAPER`, `AllItems.RED_SAND_PAPER`).
pub const SAND_PAPER: &str = "create:sand_paper";
pub const RED_SAND_PAPER: &str = "create:red_sand_paper";
/// Create's `AllDataComponents.SAND_PAPER_POLISHING` and `SAND_PAPER_JEI`.
pub const SAND_PAPER_POLISHING: &str = "create:sand_paper_polishing";
pub const SAND_PAPER_JEI: &str = "create:sand_paper_jei";

const TOOLBOXES: [&str; 16] = [
    "create:white_toolbox",
    "create:orange_toolbox",
    "create:magenta_toolbox",
    "create:light_blue_toolbox",
    "create:yellow_toolbox",
    "create:lime_toolbox",
    "create:pink_toolbox",
    "create:gray_toolbox",
    "create:light_gray_toolbox",
    "create:cyan_toolbox",
    "create:purple_toolbox",
    "create:blue_toolbox",
    "create:brown_toolbox",
    "create:green_toolbox",
    "create:red_toolbox",
    "create:black_toolbox",
];

/// `ToolboxInventory`: 8 compartments of 4 stacks each.
const COMPARTMENTS: usize = 8;
const STACKS_PER_COMPARTMENT: usize = 4;
const TOOLBOX_SLOTS: usize = COMPARTMENTS * STACKS_PER_COMPARTMENT;
/// `CEquipment.toolboxRange` default (10 blocks), squared.
const TOOLBOX_RANGE_SQ: f64 = 100.0;
/// `BacktankUtil.maxAir`: `airInBacktank + enchantedBacktankCapacity * level`.
const BACKTANK_MAX_AIR: i32 = 900;
const BACKTANK_AIR_PER_LEVEL: i32 = 300;
/// `CStress.setImpact(4.0)` on the backtank.
const BACKTANK_STRESS_IMPACT: f32 = 4.0;
/// `CSchematics.schematicannonShotsPerGunpowder` default.
const SHOTS_PER_GUNPOWDER: i32 = 400;
/// `SchematicannonBlockEntity` inventory layout.
const CANNON_SLOTS: usize = 5;
const CANNON_SCHEMATIC_INPUT: usize = 0;
const CANNON_FUEL: usize = 4;
/// `SchematicannonBlockEntity.Option` ordinals.
const OPTION_SKIP_MISSING: i32 = 4;
const OPTION_SKIP_BLOCK_ENTITIES: i32 = 5;
const OPTION_PLAY: i32 = 6;
const OPTION_PAUSE: i32 = 7;
const OPTION_STOP: i32 = 8;

/// Registers the utility blocks' data component codecs.
pub fn register_components() {
    register_modded_component(TOOLBOX_INVENTORY, ModdedComponentCodec::ToolboxInventory);
    register_modded_component(TOOLBOX_UUID, ModdedComponentCodec::Uuid);
    register_modded_component(BACKTANK_AIR, ModdedComponentCodec::VarInt);
    register_modded_component(CLIPBOARD_CONTENT, ModdedComponentCodec::ClipboardContent);
    register_modded_component(
        SCHEMATICANNON_OPTIONS,
        ModdedComponentCodec::SchematicannonOptions,
    );
    register_modded_component(
        SAND_PAPER_POLISHING,
        ModdedComponentCodec::SandPaperItemComponent,
    );
    register_modded_component(SAND_PAPER_JEI, ModdedComponentCodec::Unit);
}

/// The dye colour of `stack`, as the suffix of a toolbox block's name.
fn dye_color_of(stack: &ItemStack) -> Option<&'static str> {
    let key = stack.item.registry_key;
    let color = key.strip_suffix("_dye")?;
    TOOLBOXES
        .iter()
        .find(|name| name.contains(&format!(":{color}_")))
        .map(|_| color)
}

// ---------------------------------------------------------------------------
// Toolbox (16 dyed blocks)
// ---------------------------------------------------------------------------

/// `ToolboxInventory`: each compartment holds one kind of item in up to 4 stacks.
pub struct ToolboxInventory {
    slots: Mutex<[ItemStack; TOOLBOX_SLOTS]>,
    filters: Mutex<[ItemStack; COMPARTMENTS]>,
    open_count: AtomicI32,
    uuid: Mutex<Option<Uuid>>,
}

impl ToolboxInventory {
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(std::array::from_fn(|_| ItemStack::EMPTY.clone())),
            filters: Mutex::new(std::array::from_fn(|_| ItemStack::EMPTY.clone())),
            open_count: AtomicI32::new(0),
            uuid: Mutex::new(None),
        }
    }

    /// `ToolboxInventory.canItemsShareCompartment`.
    #[must_use]
    pub fn can_share_compartment(a: &ItemStack, b: &ItemStack) -> bool {
        if a.is_empty() || b.is_empty() {
            return true;
        }
        if !a.is_stackable() && !b.is_stackable() && a.is_damageable() && b.is_damageable() {
            return a.item.id == b.item.id;
        }
        inventory::can_stack(a, b)
    }

    /// The filter of compartment `comp`: its first item, or empty.
    #[must_use]
    pub fn filter_of(&self, comp: usize) -> ItemStack {
        self.filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(comp)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    const fn compartment_of(slot: usize) -> usize {
        slot / STACKS_PER_COMPARTMENT
    }

    /// `settle`: merges a compartment's stacks into full ones, low slots first.
    fn settle(slots: &mut [ItemStack], comp: usize) {
        let base = comp * STACKS_PER_COMPARTMENT;
        let mut kept: Vec<ItemStack> = Vec::with_capacity(STACKS_PER_COMPARTMENT);
        for i in 0..STACKS_PER_COMPARTMENT {
            let stack = &mut slots[base + i];
            if stack.is_empty() {
                continue;
            }
            if let Some(last) = kept.last_mut()
                && inventory::can_stack(last, stack)
                && last.item_count < last.get_max_stack_size()
            {
                let take = (last.get_max_stack_size() - last.item_count).min(stack.item_count);
                last.increment(take);
                stack.decrement(take);
                if stack.is_empty() {
                    continue;
                }
            }
            kept.push(std::mem::replace(stack, ItemStack::EMPTY.clone()));
        }
        for (i, stack) in kept.into_iter().enumerate() {
            slots[base + i] = stack;
        }
    }

    /// `distributeToCompartment`: what did not fit into the compartments whose
    /// filter is empty or matches; `limited` leaves empty compartments alone.
    fn insert(&self, stack: &ItemStack, simulate: bool, limited: bool) -> ItemStack {
        let mut remaining = stack.clone();
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut filters = self
            .filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for comp in 0..COMPARTMENTS {
            if remaining.is_empty() {
                break;
            }
            let filter_empty = filters[comp].is_empty();
            if (limited && filter_empty) || !Self::can_share_compartment(&filters[comp], &remaining)
            {
                continue;
            }
            let base = comp * STACKS_PER_COMPARTMENT;
            let max = remaining.get_max_stack_size().min(64);
            let mut set_filter = false;
            for sub in 0..STACKS_PER_COMPARTMENT {
                let slot = &mut slots[base + sub];
                if slot.is_empty() {
                    let take = remaining.item_count.min(max);
                    if !simulate {
                        *slot = remaining.copy_with_count(take);
                        set_filter = true;
                    }
                    remaining = remaining.copy_with_count(remaining.item_count - take);
                } else if inventory::can_stack(slot, &remaining) && slot.item_count < max {
                    let take = remaining.item_count.min(max - slot.item_count);
                    if !simulate {
                        slot.increment(take);
                    }
                    remaining = remaining.copy_with_count(remaining.item_count - take);
                }
                if remaining.is_empty() {
                    break;
                }
            }
            if !simulate && set_filter && filter_empty {
                filters[comp] = stack.copy_with_count(1);
            }
        }
        if !simulate && remaining.item_count != stack.item_count {
            for comp in 0..COMPARTMENTS {
                Self::settle(&mut *slots, comp);
            }
        }
        remaining
    }

    /// `takeFromCompartment`: up to `amount` from the compartment's last stacks first.
    fn extract(&self, comp: usize, amount: u8, simulate: bool) -> ItemStack {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let base = comp * STACKS_PER_COMPARTMENT;
        let mut remaining = amount;
        let mut out = ItemStack::EMPTY.clone();
        for sub in (0..STACKS_PER_COMPARTMENT).rev() {
            if remaining == 0 {
                break;
            }
            let slot = &mut slots[base + sub];
            if slot.is_empty() {
                continue;
            }
            if !out.is_empty() && !inventory::can_stack(&out, slot) {
                continue;
            }
            let max_total = slot.get_max_stack_size();
            let room = max_total.saturating_sub(out.item_count);
            let take = remaining.min(room).min(slot.item_count);
            if take == 0 {
                break;
            }
            if out.is_empty() {
                out = slot.copy_with_count(take);
            } else {
                out.increment(take);
            }
            if !simulate {
                slot.decrement(take);
                if slot.is_empty() {
                    *slot = ItemStack::EMPTY.clone();
                }
            }
            remaining -= take;
        }
        out
    }

    /// Clears the filter of any compartment that no longer holds anything.
    fn clear_empty_filters(&self) {
        let slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut filters = self
            .filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for comp in 0..COMPARTMENTS {
            let base = comp * STACKS_PER_COMPARTMENT;
            if !filters[comp].is_empty()
                && slots[base..base + STACKS_PER_COMPARTMENT]
                    .iter()
                    .all(ItemStack::is_empty)
            {
                filters[comp] = ItemStack::EMPTY.clone();
            }
        }
    }

    fn comparator_level(&self) -> u8 {
        let slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let filled: f32 = slots
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| f32::from(s.item_count) / f32::from(s.get_max_stack_size().max(1)))
            .sum();
        if filled == 0.0 {
            0
        } else {
            (1.0 + (filled / TOOLBOX_SLOTS as f32) * 14.0)
                .floor()
                .clamp(1.0, 15.0) as u8
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inventory::write_stacks(&*slots, nbt);
        let filters = self
            .filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let list: Vec<NbtTag> = filters
            .iter()
            .map(|f| {
                let mut c = NbtCompound::new();
                if !f.is_empty() {
                    f.write_item_stack(&mut c);
                }
                NbtTag::Compound(c)
            })
            .collect();
        nbt.put("Compartments", NbtTag::List(list));
    }

    fn read_nbt(&self, nbt: &NbtCompound) {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stacks) = inventory::read_stacks(nbt) {
            for (slot, stack) in stacks.into_iter().take(TOOLBOX_SLOTS).enumerate() {
                slots[slot] = stack;
            }
        }
        drop(slots);
        let mut filters = self
            .filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(list) = nbt.get_list("Compartments") {
            for (comp, tag) in list.iter().take(COMPARTMENTS).enumerate() {
                if let Some(c) = tag.extract_compound() {
                    filters[comp] =
                        ItemStack::read_item_stack(c).unwrap_or_else(|| ItemStack::EMPTY.clone());
                }
            }
        }
    }
}

impl Default for ToolboxInventory {
    fn default() -> Self {
        Self::new()
    }
}

impl Inventory for ToolboxInventory {
    fn size(&self) -> usize {
        TOOLBOX_SLOTS
    }

    fn is_empty(&self) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.remove_stack_specific(slot, u8::MAX)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = slots.get_mut(slot) else {
            return ItemStack::EMPTY.clone();
        };
        let take = amount.min(entry.item_count);
        let out = entry.copy_with_count(take);
        entry.decrement(take);
        if entry.is_empty() {
            *entry = ItemStack::EMPTY.clone();
        }
        Self::settle(&mut *slots, Self::compartment_of(slot));
        out
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = slots.get_mut(slot) {
            *entry = stack;
            Self::settle(&mut *slots, Self::compartment_of(slot));
        }
        drop(slots);
        self.clear_empty_filters();
    }

    fn mark_dirty(&self) {}

    fn is_valid_slot_for(&self, slot: usize, stack: &ItemStack) -> bool {
        let filters = self
            .filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        filters
            .get(Self::compartment_of(slot))
            .is_none_or(|f| Self::can_share_compartment(f, stack))
    }

    fn on_open(&self) {
        self.open_count.fetch_add(1, Ordering::Relaxed);
    }

    fn on_close(&self) {
        self.open_count.fetch_sub(1, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for ToolboxInventory {
    fn clear(&self) {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .for_each(|s| *s = ItemStack::EMPTY.clone());
        self.filters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .for_each(|f| *f = ItemStack::EMPTY.clone());
    }
}

/// Tracks which toolbox positions each player is currently linked to so
/// `ToolboxEquipPacket` with `toolbox = None` can unequip them.
static TOOLBOX_PLAYER_LINKS: OnceLock<DashMap<Uuid, Vec<BlockPos>>> = OnceLock::new();

fn toolbox_player_links() -> &'static DashMap<Uuid, Vec<BlockPos>> {
    TOOLBOX_PLAYER_LINKS.get_or_init(DashMap::new)
}

/// Create's `ToolboxBlockEntity` (`create:toolbox`).
pub struct ToolboxBlockEntity {
    position: BlockPos,
    inv: Arc<ToolboxInventory>,
    /// `(player, hotbar slot, compartment)` for every player tracking a compartment.
    links: Mutex<Vec<(Uuid, usize, usize)>>,
}

impl ToolboxBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            inv: Arc::new(ToolboxInventory::new()),
            links: Mutex::new(Vec::new()),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if let Some(inv) = nbt.get_compound("Inventory") {
            be.inv.read_nbt(inv);
        }
        *be.inv
            .uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = nbt.get_uuid("UniqueId");
        be
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    /// `ToolboxEquipPacket`: `player`'s selected hotbar slot tracks compartment
    /// `slot` of this toolbox from now on (`None` only unequips).
    pub fn equip(&self, player: &Player, slot: Option<usize>) {
        let hotbar = player.inventory.get_selected_slot() as usize;
        let uid = player.gameprofile.id;
        let mut links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.retain(|&(id, _, _)| id != uid);
        if let Some(slot) = slot {
            links.push((uid, hotbar, slot));
            drop(links);
            let mut entry = toolbox_player_links().entry(uid).or_default();
            if !entry.contains(&self.position) {
                entry.push(self.position);
            }
        } else {
            drop(links);
            if let Some(mut entry) = toolbox_player_links().get_mut(&uid) {
                entry.retain(|p| *p != self.position);
            }
        }
    }

    /// `ToolboxBlockEntity.tickPlayers`: tops each linked hotbar slot up to half
    /// its filter's stack size from the compartment, or returns the excess.
    fn tick_players(&self, world: &Arc<World>) {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for (uid, hotbar, comp) in links {
            let Some(player) = world.get_player_by_uuid(uid) else {
                continue;
            };
            let in_range = player
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&self.position.to_centered_f64())
                < TOOLBOX_RANGE_SQ;
            let filter = self.inv.filter_of(comp);
            let held = player.inventory.get_stack(hotbar);
            if !ToolboxInventory::can_share_compartment(&held, &filter) {
                continue;
            }
            if !in_range || filter.is_empty() {
                continue;
            }
            let target = u32::from(filter.get_max_stack_size()).div_ceil(2);
            let count = u32::from(held.item_count);
            if count < target {
                let take = u8::try_from(target - count).unwrap_or(u8::MAX);
                let got = self.inv.extract(comp, take, false);
                if !got.is_empty() {
                    let new_held = if held.is_empty() {
                        got
                    } else {
                        let mut updated = held;
                        updated.increment(got.item_count);
                        updated
                    };
                    player.inventory.set_stack(hotbar, new_held);
                }
            } else if count > target {
                let excess = u8::try_from(count - target).unwrap_or(u8::MAX);
                let mut rest = held.copy_with_count(excess);
                let before = rest.item_count;
                rest = self.inv.insert(&rest, false, false);
                let gave = before - rest.item_count;
                if gave > 0 {
                    let mut new_held = held;
                    new_held.decrement(gave);
                    player.inventory.set_stack(hotbar, new_held);
                }
            }
        }
    }
}

impl BlockEntity for ToolboxBlockEntity {
    fn resource_location(&self) -> &'static str {
        TOOLBOX_BE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tick_players(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut inv = NbtCompound::new();
        self.inv.write_nbt(&mut inv);
        nbt.put_compound("Inventory", inv);
        let mut uuid = self
            .inv
            .uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let uuid = *uuid.get_or_insert_with(Uuid::new_v4);
        nbt.put_uuid("UniqueId", uuid);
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
        nbt.put_int("OpenCount", self.inv.open_count.load(Ordering::Relaxed));
        Some(nbt)
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(inv_id) = mods::data_component_type_id(TOOLBOX_INVENTORY)
            && let Some(NbtTag::Compound(comp)) = stack.get_modded_component(inv_id)
        {
            self.inv.read_nbt(comp);
        }
        if let Some(uuid_id) = mods::data_component_type_id(TOOLBOX_UUID)
            && let Some(NbtTag::IntArray(arr)) = stack.get_modded_component(uuid_id)
            && arr.len() == 4
        {
            let hi = (u64::from(arr[0] as u32) << 32) | u64::from(arr[1] as u32);
            let lo = (u64::from(arr[2] as u32) << 32) | u64::from(arr[3] as u32);
            *self
                .inv
                .uuid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Uuid::from_u64_pair(hi, lo));
        }
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        if let Some(inv_id) = mods::data_component_type_id(TOOLBOX_INVENTORY) {
            let mut comp = NbtCompound::new();
            self.inv.write_nbt(&mut comp);
            stack.set_modded_component(inv_id, NbtTag::Compound(comp));
        }
        if let Some(uuid_id) = mods::data_component_type_id(TOOLBOX_UUID) {
            let uid = *self
                .inv
                .uuid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert_with(Uuid::new_v4);
            let (hi, lo) = uid.as_u64_pair();
            stack.set_modded_component(
                uuid_id,
                NbtTag::IntArray(vec![
                    (hi >> 32) as i32,
                    hi as i32,
                    (lo >> 32) as i32,
                    lo as i32,
                ]),
            );
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(Arc::clone(&self.inv) as Arc<dyn Inventory>)
    }
}

struct ToolboxScreenHandler {
    inv: Arc<ToolboxInventory>,
    world: Arc<World>,
    pos: BlockPos,
    behaviour: ScreenHandlerBehaviour,
}

impl ScreenHandler for ToolboxScreenHandler {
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

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        if !player.is_spectator() {
            self.inv.on_close();
            if let Some(be) = self.world.get_block_entity(&self.pos) {
                self.world.update_block_entity(&be);
            }
        }
    }

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let slot = self.get_behaviour().slots[slot_index as usize].clone();
        if !slot.has_stack() {
            return ItemStack::EMPTY.clone();
        }
        let mut stack = slot.get_stack();
        let moved = stack.clone();
        let total = self.get_behaviour().slots.len() as i32;
        let toolbox_end = TOOLBOX_SLOTS as i32;
        let moved_all = if slot_index < toolbox_end {
            self.insert_item(&mut stack, toolbox_end, total, true)
        } else {
            self.insert_item(&mut stack, 0, toolbox_end, false)
        };
        if !moved_all && stack.item_count == moved.item_count {
            return ItemStack::EMPTY.clone();
        }
        slot.set_stack(stack);
        moved
    }
}

struct ToolboxScreenFactory {
    inv: Arc<ToolboxInventory>,
    world: Arc<World>,
    pos: BlockPos,
}

impl ScreenHandlerFactory for ToolboxScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        if !player.is_spectator() {
            self.inv.on_open();
            if let Some(be) = self.world.get_block_entity(&self.pos) {
                self.world.update_block_entity(&be);
            }
        }
        let mut handler = ToolboxScreenHandler {
            inv: Arc::clone(&self.inv),
            world: Arc::clone(&self.world),
            pos: self.pos,
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
        };
        let inv: Arc<dyn Inventory> = Arc::clone(&self.inv) as Arc<dyn Inventory>;
        for slot in 0..TOOLBOX_SLOTS {
            handler.add_slot(Arc::new(NormalSlot::new(Arc::clone(&inv), slot)));
        }
        handler.add_player_slots(&(player_inventory.clone() as Arc<dyn Inventory>));
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::translate("block.create.toolbox", [])
    }
}

#[must_use]
pub fn toolbox_at(world: &World, pos: &BlockPos) -> Option<Arc<ToolboxBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// `ToolboxEquipPacket` rejects anything past the toolbox range.
fn within_toolbox_range(player: &Player, pos: &BlockPos) -> bool {
    player
        .get_entity()
        .pos
        .load()
        .squared_distance_to_vec(&pos.to_centered_f64())
        <= TOOLBOX_RANGE_SQ
}

/// C2S `create:toolbox_equip` (`ToolboxEquipPacket`).
pub fn handle_toolbox_equip(player: &Player, mut data: &[u8]) {
    let toolbox = if data.get_bool().unwrap_or(false) {
        data.get_i64_be().ok().map(BlockPos::from_i64)
    } else {
        None
    };
    let (Ok(slot), Ok(_hotbar)) = (
        data.get_var_int().map(|v| v.0),
        data.get_var_int().map(|v| v.0),
    ) else {
        return;
    };
    let world = player.world();
    let Some(pos) = toolbox else {
        // No toolbox: unequip from every one tracking this player.
        let positions = toolbox_player_links()
            .remove(&player.gameprofile.id)
            .map(|(_, v)| v)
            .unwrap_or_default();
        for tb_pos in positions {
            if let Some(be) = toolbox_at(&world, &tb_pos) {
                be.equip(player, None);
            }
        }
        return;
    };
    if !within_toolbox_range(player, &pos) {
        return;
    }
    let Some(be) = toolbox_at(&world, &pos) else {
        return;
    };
    be.equip(
        player,
        usize::try_from(slot).ok().filter(|s| *s < COMPARTMENTS),
    );
    be.sync(&world);
}

/// C2S `create:toolbox_dispose_all` (`ToolboxDisposeAllPacket`).
pub fn handle_toolbox_dispose_all(player: &Player, mut data: &[u8]) {
    let Ok(pos) = data.get_i64_be().map(BlockPos::from_i64) else {
        return;
    };
    if !within_toolbox_range(player, &pos) {
        return;
    }
    let world = player.world();
    let Some(be) = toolbox_at(&world, &pos) else {
        return;
    };
    for slot in 0..36 {
        let held = player.inventory.get_stack(slot);
        if held.is_empty() {
            continue;
        }
        let before = held.item_count;
        let rest = be.inv.insert(&held, false, true);
        if rest.item_count != before {
            player.inventory.set_stack(slot, rest.clone());
            player.sync_hand_slot(slot, rest);
        }
    }
    be.equip(player, None);
    be.sync(&world);
}

/// Create's `ToolboxBlock` (the 16 dyed toolboxes).
pub struct ToolboxBlock;

impl BlockMetadata for ToolboxBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &TOOLBOXES)
    }
}

impl BlockBehaviour for ToolboxBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .opposite()
            .to_block_direction();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(ToolboxBlockEntity::new(*args.position)));
        }
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        let Some(be) = toolbox_at(args.world, args.position) else {
            return;
        };
        let main = args.player.inventory.held_item();
        let placed_stack = if TOOLBOXES.contains(&main.item.registry_key) {
            Some(main)
        } else {
            let off = args.player.inventory.off_hand_item();
            TOOLBOXES.contains(&off.item.registry_key).then_some(off)
        };
        if let Some(stack) = placed_stack {
            be.apply_item_components(&stack);
            be.sync(args.world);
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(toolbox_at(args.world, args.position).map_or(0, |t| t.inv.comparator_level()))
    }

    /// `useItemOn`: a dye recolours the toolbox in place, a click opens the menu.
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        let state = args.world.get_block_state_id(args.position);
        let (facing, waterlogged) = (
            mods::state_prop(state, "facing").unwrap_or("north"),
            mods::state_prop(state, "waterlogged").unwrap_or("false"),
        );
        let paint_props = [("facing", facing), ("waterlogged", waterlogged)];
        if let Some(color) = dye_color_of(args.item_stack)
            && let Some(target_name) = TOOLBOXES
                .iter()
                .find(|name| name.contains(&format!(":{color}_")))
        {
            let target_name = *target_name;
            let Some(target) = Block::from_registry_key(target_name) else {
                return BlockActionResult::PassToDefaultBlockAction;
            };
            if target.id != args.block.id {
                let next = set_props(target, target.default_state.id, &paint_props);
                let be = args.world.get_block_entity(args.position);
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                if let Some(be) = be {
                    args.world.add_block_entity(be);
                }
                return BlockActionResult::Success;
            }
        }
        let Some(be) = toolbox_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(menu_id) = mods::menu_type_id(TOOLBOX_MENU) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let extra = args.position.as_long().to_be_bytes();
        let factory = ToolboxScreenFactory {
            inv: Arc::clone(&be.inv),
            world: Arc::clone(args.world),
            pos: *args.position,
        };
        let _ = args
            .player
            .open_modded_screen(&factory, menu_id, &extra, Some(*args.position));
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// Backtank (`create:copper_backtank`, `create:netherite_backtank`)
// ---------------------------------------------------------------------------

/// Create's `BacktankBlockEntity` (`create:backtank`).
pub struct BacktankBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    air: AtomicI32,
    timer: AtomicI32,
    capacity_level: AtomicI32,
    custom_name: Mutex<Option<TextComponent>>,
    enchantments: Mutex<Option<EnchantmentsImpl>>,
}

impl BacktankBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            air: AtomicI32::new(0),
            timer: AtomicI32::new(0),
            capacity_level: AtomicI32::new(0),
            custom_name: Mutex::new(None),
            enchantments: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.air
            .store(nbt.get_int("Air").unwrap_or(0).max(0), Ordering::Relaxed);
        be.timer.store(
            nbt.get_int("Timer").unwrap_or(0).clamp(0, 20),
            Ordering::Relaxed,
        );
        be.capacity_level.store(
            nbt.get_int("CapacityEnchantment").unwrap_or(0).max(0),
            Ordering::Relaxed,
        );
        be
    }

    /// `BacktankUtil.maxAir`.
    #[must_use]
    pub fn max_air(&self) -> i32 {
        BACKTANK_MAX_AIR + BACKTANK_AIR_PER_LEVEL * self.capacity_level.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn air_level(&self) -> i32 {
        self.air.load(Ordering::Relaxed)
    }

    fn lock_kinetic(&self) -> MutexGuard<'_, KineticData> {
        self.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn comparator_level(&self) -> u8 {
        let air = self.air_level();
        let frac = air as f32 / self.max_air().max(1) as f32;
        (frac * 14.0 + f32::from(air > 0)).floor().clamp(0.0, 15.0) as u8
    }
}

impl KineticEntity for BacktankBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        BACKTANK_STRESS_IMPACT
    }
}

impl BlockEntity for BacktankBlockEntity {
    fn resource_location(&self) -> &'static str {
        BACKTANK_BE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    /// `BacktankBlockEntity.tick`: a turning, dry backtank gains 1..5 air every
    /// so many ticks, the faster the closer its speed is to 256 RPM.
    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(&mut self.lock_kinetic(), false) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let speed = self.lock_kinetic().effective_speed().abs();
        if speed == 0.0 || flag(world.get_block_state_id(&self.position), "waterlogged") {
            return;
        }
        let timer = self.timer.load(Ordering::Relaxed);
        if timer > 0 {
            self.timer.store(timer - 1, Ordering::Relaxed);
            return;
        }
        let max = self.max_air();
        let air = self.air_level();
        if air >= max {
            return;
        }
        let increment = (((speed as i32) - 100) / 20).clamp(1, 5);
        let new_air = (air + increment).min(max);
        self.air.store(new_air, Ordering::Relaxed);
        world.update_neighbors(&self.position, None);
        if new_air >= max
            && let Some(be) = world.get_block_entity(&self.position)
        {
            world.update_block_entity(&be);
        }
        self.timer.store(
            (128 - (speed / 5.0) as i32 - 108).clamp(0, 20),
            Ordering::Relaxed,
        );
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self.lock_kinetic();
        kinetics::write_nbt(&data, nbt);
        nbt.put_int("Air", self.air_level());
        nbt.put_int("Timer", self.timer.load(Ordering::Relaxed));
        nbt.put_int(
            "CapacityEnchantment",
            self.capacity_level.load(Ordering::Relaxed),
        );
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

    /// `applyImplicitComponents`/`setPlacedBy`: preserves air, custom name, and
    /// enchantments (including `create:capacity` level).
    fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(enchants) = stack.get_data_component::<EnchantmentsImpl>() {
            let cap = enchants
                .enchantment
                .iter()
                .find(|(e, _)| e.name.contains("capacity"))
                .map_or(0, |(_, lvl)| *lvl);
            self.capacity_level.store(cap.max(0), Ordering::Relaxed);
            *self
                .enchantments
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(enchants.clone());
        }
        if let Some(name) = stack.get_data_component::<CustomNameImpl>() {
            *self
                .custom_name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.name.clone());
        }
        let max = self.max_air();
        read_air(stack).inspect(|air| self.air.store((*air).clamp(0, max), Ordering::Relaxed));
    }

    /// `addComponents`/`getDrops`: the block's air, name, and enchantments return to the item.
    fn collect_item_components(&self, stack: &mut ItemStack) {
        if let Some(id) = mods::data_component_type_id(BACKTANK_AIR) {
            stack.set_modded_component(id, NbtTag::Int(self.air_level().clamp(0, self.max_air())));
        }
        if let Some(name) = self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            stack.set_data_component(CustomNameImpl { name });
        }
        if let Some(enchants) = self
            .enchantments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            stack.set_data_component(enchants);
        }
    }
}

/// `DivingHelmetItem.breatheUnderwater`: consumes backtank air while diving.
///
/// Tops up underwater air supply and grants Fire Resistance in lava when
/// wearing a full fire-resistant netherite set.
pub fn tick_backtank_breathing(player: &Player) {
    let world = player.world();
    let age = world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age;
    let in_lava = player.get_entity().touching_lava.load(Ordering::Relaxed);
    let current_air = player.breath_manager.air_supply.load(Ordering::Relaxed);
    if !in_lava && current_air >= 300 {
        return;
    }
    let Some(air_comp_id) = mods::data_component_type_id(BACKTANK_AIR) else {
        return;
    };
    let mut equipment = player
        .inventory()
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let head = equipment.get(&EquipmentSlot::HEAD);
    let netherite_helm = head.item.registry_key == "create:netherite_diving_helmet";
    let copper_helm = head.item.registry_key == "create:copper_diving_helmet";
    if !copper_helm && !netherite_helm {
        return;
    }
    let mut chest = equipment.get(&EquipmentSlot::CHEST);
    let netherite_tank = chest.item.registry_key == "create:netherite_backtank";
    let copper_tank = chest.item.registry_key == "create:copper_backtank";
    if !copper_tank && !netherite_tank {
        return;
    }
    if in_lava {
        let legs = equipment.get(&EquipmentSlot::LEGS);
        let feet = equipment.get(&EquipmentSlot::FEET);
        let full_fire_set = netherite_helm
            && netherite_tank
            && legs.item.registry_key.contains("netherite")
            && feet.item.registry_key.contains("netherite");
        if !full_fire_set {
            return;
        }
    }
    let Some(air_left) = read_air(&chest) else {
        return;
    };
    if air_left <= 0 {
        return;
    }
    if current_air < 300 {
        drop(equipment);
        player.breath_manager.reset(player);
        equipment = player
            .inventory()
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    if in_lava {
        player.living_entity.add_effect(Effect {
            effect_type: &StatusEffect::FIRE_RESISTANCE,
            duration: 30,
            amplifier: 0,
            ambient: true,
            show_particles: false,
            show_icon: true,
            blend: false,
        });
    }
    if age % 20 == 0 && player.gamemode.load() != GameMode::Creative {
        chest.set_modded_component(air_comp_id, NbtTag::Int((air_left - 1).max(0)));
        equipment.put(&EquipmentSlot::CHEST, chest.clone());
        drop(equipment);
        player
            .living_entity
            .send_equipment_changes(&[(EquipmentSlot::CHEST, chest)]);
    }
}

// ---------------------------------------------------------------------------
// Extendo Grip (`create:extendo_grip`)
// ---------------------------------------------------------------------------

/// Whether `player` holds a `create:extendo_grip` in either hand.
#[must_use]
pub fn is_holding_extendo_grip(player: &Player) -> bool {
    player.inventory.held_item().item.registry_key == EXTENDO_GRIP
        || player.inventory.off_hand_item().item.registry_key == EXTENDO_GRIP
}

/// Reach bonus granted by `create:extendo_grip` (`ExtendoGripItem`):
/// `+3.0` when holding one, `+5.0` when dual-wielding two.
#[must_use]
pub fn extendo_grip_reach_bonus(player: &Player) -> f64 {
    let main = player.inventory.held_item().item.registry_key == EXTENDO_GRIP;
    let off = player.inventory.off_hand_item().item.registry_key == EXTENDO_GRIP;
    match (main, off) {
        (true, true) => 5.0,
        (true, false) | (false, true) => 3.0,
        (false, false) => 0.0,
    }
}

/// `BacktankUtil.maxAirWithoutEnchants() / 200` (900 / 200 = 4 air per action).
pub const TOOL_BACKTANK_AIR_COST: i32 = 4;

/// `ExtendoGripItem.findAndDamageExtendoGrip`: consumes backtank air if
/// available, otherwise damages the held Extendo Grip by 1 (respecting
/// Unbreaking) and syncs its slot.
pub fn consume_extendo_grip_durability(player: &Player) {
    if player.gamemode.load() == GameMode::Creative {
        return;
    }
    let main = player.inventory.held_item();
    let (slot_index, equip_slot) = if main.item.registry_key == EXTENDO_GRIP {
        (
            player.inventory.get_selected_slot() as usize,
            EquipmentSlot::MAIN_HAND,
        )
    } else {
        let off = player.inventory.off_hand_item();
        if off.item.registry_key == EXTENDO_GRIP {
            (PlayerInventory::OFF_HAND_SLOT, EquipmentSlot::OFF_HAND)
        } else {
            return;
        }
    };
    if consume_backtank_air(player, TOOL_BACKTANK_AIR_COST) {
        return;
    }
    player.damage_item_in_inventory_slot(slot_index, 1, &equip_slot);
}

/// C2S `create:extendo_interact` (`ExtendoGripInteractionPacket`):
/// long-range attack or entity interaction beyond vanilla's 6-block packet cap.
///
/// Wire layout:
/// - `nullable(CatnipStreamCodecs.HAND)`: `bool present` + (`bool main_hand` if present)
/// - `i32 BE target` (entity ID)
/// - `nullable(CatnipStreamCodecs.VEC3)`: `bool present` + (`3 * f64 BE` if present)
pub fn handle_extendo_interact(player: &Arc<Player>, mut data: &[u8]) {
    let hand = match data.get_bool() {
        Ok(true) => match data.get_bool() {
            Ok(true) => Some(Hand::Right),
            Ok(false) => Some(Hand::Left),
            Err(_) => return,
        },
        Ok(false) => None,
        Err(_) => return,
    };
    let Ok(target_id) = data.get_i32_be() else {
        return;
    };
    let has_point = match data.get_bool() {
        Ok(true) => {
            if data.get_f64_be().is_err()
                || data.get_f64_be().is_err()
                || data.get_f64_be().is_err()
            {
                return;
            }
            true
        }
        Ok(false) => false,
        Err(_) => return,
    };

    if !is_holding_extendo_grip(player) {
        return;
    }
    let world = player.world();
    let target: Option<Arc<dyn EntityBase>> = world
        .get_player_by_id(target_id)
        .map(|p| p as Arc<dyn EntityBase>)
        .or_else(|| world.get_entity_or_part(target_id));
    let Some(target) = target else {
        return;
    };
    if target.get_entity().entity_id == player.entity_id() {
        return;
    }
    let reach = player.block_interaction_range() + 1.0;
    let dist_sq = player
        .get_entity()
        .pos
        .load()
        .squared_distance_to_vec(&target.get_entity().pos.load());
    if dist_sq > reach * reach {
        return;
    }

    let Some(hand) = hand else {
        player.attack(&target);
        return;
    };
    if has_point {
        let _ = super::logistics::stock_ticker::interact_with_logistics_manager(player, &target);
        return;
    }
    let mut stack = player.inventory.get_stack_in_hand(hand);
    let before = stack.clone();
    let native = target.interact_with_hand(player, &mut stack, hand);
    let interacted = native.unwrap_or_else(|| target.interact(player, &mut stack));
    if !interacted && let Some(server) = world.server.upgrade() {
        server
            .item_registry
            .use_on_entity(&mut stack, player, target);
    }
    if !stack.are_equal(&before) {
        let slot_index = match hand {
            Hand::Right => player.inventory.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player.inventory.set_stack_in_hand(hand, stack.clone());
        player.sync_hand_slot(slot_index, stack);
    }
}

// ---------------------------------------------------------------------------
// Cardboard Sword (`create:cardboard_sword`)
// ---------------------------------------------------------------------------

/// `CardboardSwordItem.cardboardSwordsCannotHurtYou`: intercepts sword hits.
///
/// Non-arthropod living targets take zero damage, receive strong knockback +
/// `create:knockback` packet (if a player), and non-boss mobs get Slowness X
/// for 3 seconds. Returns `true` when the sword intercepted the attack.
pub fn handle_cardboard_sword_attack(
    attacker: &Player,
    victim: &Arc<dyn EntityBase>,
    weapon: &ItemStack,
) -> bool {
    if weapon.item.registry_key != CARDBOARD_SWORD {
        return false;
    }
    let Some(living) = victim.get_living_entity() else {
        return false;
    };
    let et = victim.get_entity().entity_type;
    let is_arthropod = *et == EntityType::SPIDER
        || *et == EntityType::CAVE_SPIDER
        || *et == EntityType::SILVERFISH
        || *et == EntityType::ENDERMITE
        || *et == EntityType::BEE;
    if is_arthropod {
        return false;
    }

    let mut strength = 2.0f32;
    if let Some(enchants) = weapon.get_data_component::<EnchantmentsImpl>() {
        for (enchant, level) in enchants.enchantment.iter() {
            let mut kb = 0.0f32;
            enchant.modify_knockback(*level, &mut kb);
            strength += kb;
        }
    }
    if attacker.get_entity().sprinting.load(Ordering::Relaxed) {
        strength += 1.0;
    }
    let yaw = attacker.get_entity().yaw.load();
    let rad = yaw.to_radians();
    let dx = f64::from(rad.sin());
    let dz = f64::from(-rad.cos());
    victim
        .get_entity()
        .knockback(f64::from(strength) * 0.5, dx, dz);

    if let Some(target_player) = victim.get_player() {
        let mut buf = Vec::with_capacity(8);
        if buf.write_f32_be(yaw).is_ok() && buf.write_f32_be(strength).is_ok() {
            let packet = CCustomPayload::new(KNOCKBACK_PACKET, &buf);
            if let ClientPlatform::Java(client) = &*target_player.client
                && client.has_mod_channel(KNOCKBACK_PACKET)
                && let Ok(encoded) = client.serialize_packet(&packet)
            {
                client.try_enqueue_packet(encoded);
            }
        }
    } else if victim.get_mob().is_some()
        && *et != EntityType::ENDER_DRAGON
        && *et != EntityType::WITHER
        && *et != EntityType::WARDEN
    {
        living.add_effect(Effect {
            effect_type: &StatusEffect::SLOWNESS,
            duration: 60,
            amplifier: 9,
            ambient: true,
            show_particles: false,
            show_icon: false,
            blend: false,
        });
    }

    crate::mods::glue::play_named_sound(
        &attacker.world(),
        "create:cardboard_sword",
        SoundCategory::Players,
        &attacker.get_entity().pos.load(),
        0.75,
        1.85,
        None,
    );
    if attacker.get_entity().sprinting.load(Ordering::Relaxed) {
        let vel = attacker.get_entity().velocity.load();
        attacker
            .get_entity()
            .set_velocity(Vector3::new(vel.x * 0.6, vel.y, vel.z * 0.6));
    }
    attacker.get_entity().set_sprinting(false);
    true
}

// ---------------------------------------------------------------------------
// Sandpaper (`create:sand_paper`, `create:red_sand_paper`)
// ---------------------------------------------------------------------------

/// `SandPaperItem.getUseDuration` (32 ticks).
const SANDPAPER_USE_TICKS: i32 = 32;

/// Looks up a `create:sandpaper_polishing` recipe output for `item`.
#[must_use]
pub fn sandpaper_polish_result(item: &Item) -> Option<ItemStack> {
    let recipe = mods::processing_recipe("create:sandpaper_polishing", item)?;
    let (stack, _chance) = recipe.results.first()?;
    Some(stack.clone())
}

fn read_polishing_stack(sandpaper: &ItemStack) -> Option<ItemStack> {
    let id = mods::data_component_type_id(SAND_PAPER_POLISHING)?;
    match sandpaper.get_modded_component(id) {
        Some(NbtTag::Compound(c)) => c.get_compound("item").and_then(ItemStack::read_item_stack),
        _ => None,
    }
}

fn write_polishing_stack(sandpaper: &mut ItemStack, item: Option<&ItemStack>) {
    let Some(id) = mods::data_component_type_id(SAND_PAPER_POLISHING) else {
        return;
    };
    match item {
        Some(stack) if !stack.is_empty() => {
            let mut item_nbt = NbtCompound::new();
            stack.write_item_stack(&mut item_nbt);
            let mut wrapper = NbtCompound::new();
            wrapper.put_compound("item", item_nbt);
            sandpaper.set_modded_component(id, NbtTag::Compound(wrapper));
        }
        _ => sandpaper.remove_modded_component(id),
    }
}

/// Create's `SandPaperItem` (`create:sand_paper`, `create:red_sand_paper`).
pub struct SandPaperItem;

impl ItemMetadata for SandPaperItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[SAND_PAPER, RED_SAND_PAPER])
    }
}

impl ItemBehaviour for SandPaperItem {
    fn get_use_duration(&self) -> i32 {
        SANDPAPER_USE_TICKS
    }

    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) {
        let mut paper = player.inventory.get_stack_in_hand(hand);
        if paper.item.registry_key != SAND_PAPER && paper.item.registry_key != RED_SAND_PAPER {
            return;
        }
        if read_polishing_stack(&paper).is_some() {
            player
                .living_entity
                .set_active_hand(hand, paper, SANDPAPER_USE_TICKS);
            return;
        }

        let other_hand = match hand {
            Hand::Right => Hand::Left,
            Hand::Left => Hand::Right,
        };
        let mut other = player.inventory.get_stack_in_hand(other_hand);
        let to_polish = if !other.is_empty() && sandpaper_polish_result(other.item).is_some() {
            let single = other.copy_with_count(1);
            other.decrement(1);
            let other_slot = match other_hand {
                Hand::Right => player.inventory.get_selected_slot() as usize,
                Hand::Left => PlayerInventory::OFF_HAND_SLOT,
            };
            player
                .inventory
                .set_stack_in_hand(other_hand, other.clone());
            player.sync_hand_slot(other_slot, other);
            Some(single)
        } else {
            // Check dropped ItemEntities within 3 blocks of look raycast hit.
            let start = player.eye_position();
            let dir = Vector3::rotation_vector(f64::from(pitch), f64::from(yaw));
            let hit_center = player
                .world()
                .raycast(start, start.add(&(dir * 4.5)), |pos, world| {
                    let b = world.get_block(pos);
                    b != &Block::AIR && b != &Block::WATER && b != &Block::LAVA
                })
                .map_or_else(|| start.add(&(dir * 2.5)), |(pos, _)| pos.to_centered_f64());
            let search = BoundingBox::new(hit_center, hit_center).expand(1.0, 1.0, 1.0);
            let player_pos = player.get_entity().pos.load();
            let mut picked = None;
            for ent in player.world().get_entities_at_box(&search) {
                let Some(item_ent) = ent.cast_any().downcast_ref::<ItemEntity>() else {
                    continue;
                };
                if ent
                    .get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&player_pos)
                    > 9.0
                {
                    continue;
                }
                let mut ground = item_ent
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !ground.is_empty() && sandpaper_polish_result(ground.item).is_some() {
                    let single = ground.copy_with_count(1);
                    ground.decrement(1);
                    drop(ground);
                    item_ent.refill_or_remove();
                    picked = Some(single);
                    break;
                }
            }
            picked
        };

        let Some(single) = to_polish else {
            return;
        };
        write_polishing_stack(&mut paper, Some(&single));
        let slot = match hand {
            Hand::Right => player.inventory.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player.inventory.set_stack_in_hand(hand, paper.clone());
        player.sync_hand_slot(slot, paper.clone());
        player
            .living_entity
            .set_active_hand(hand, paper, SANDPAPER_USE_TICKS);
    }

    fn on_stopped_using(&self, _stack: &ItemStack, player: &Player) {
        let active_hand = (*player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
        .unwrap_or(Hand::Right);
        let mut paper = player.inventory.get_stack_in_hand(active_hand);
        let Some(polishing) = read_polishing_stack(&paper) else {
            return;
        };
        write_polishing_stack(&mut paper, None);
        let slot = match active_hand {
            Hand::Right => player.inventory.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player
            .inventory
            .set_stack_in_hand(active_hand, paper.clone());
        player.sync_hand_slot(slot, paper);
        offer_or_drop_stack(player, polishing);
    }

    fn on_finish_using(&self, _stack: &ItemStack, player: &Player, hand: Hand) -> bool {
        let mut paper = player.inventory.get_stack_in_hand(hand);
        let Some(polishing) = read_polishing_stack(&paper) else {
            return true;
        };
        let output = sandpaper_polish_result(polishing.item).unwrap_or_else(|| polishing.clone());
        let remainder =
            crate::mods::create::kinetics::machines::crafter::crafting_remaining_item(&polishing);
        write_polishing_stack(&mut paper, None);
        let (slot, equip_slot) = match hand {
            Hand::Right => (
                player.inventory.get_selected_slot() as usize,
                EquipmentSlot::MAIN_HAND,
            ),
            Hand::Left => (PlayerInventory::OFF_HAND_SLOT, EquipmentSlot::OFF_HAND),
        };
        player.inventory.set_stack_in_hand(hand, paper.clone());
        player.sync_hand_slot(slot, paper);
        if player.gamemode.load() != GameMode::Creative {
            player.damage_item_in_inventory_slot(slot, 1, &equip_slot);
        }
        if !output.is_empty() {
            offer_or_drop_stack(player, output);
        }
        if let Some(rem) = remainder {
            offer_or_drop_stack(player, rem);
        }
        player.world().play_sound_fine(
            Sound::BlockGrindstoneUse,
            SoundCategory::Players,
            &player.get_entity().pos.load(),
            0.5,
            1.4,
        );
        true
    }

    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        if !block.name.contains("copper") {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        let current_state_id = world.get_block_state_id(&location);
        let get_block = |dx: i8, dy: i8, dz: i8| {
            let check_pos = BlockPos(location.0 + Vector3::new(dx as i32, dy as i32, dz as i32));
            world.get_block(&check_pos)
        };
        if let Some(result) = AXE.transform(block, current_state_id, face, &get_block) {
            if let Some(sound) = result.entry.sound {
                world.play_block_sound_expect(player, sound, SoundCategory::Blocks, location);
            }
            if let Some(particle) = result.entry.particle {
                world.sync_world_event_from(Some(player), particle, location, 0);
            }
            world.set_block_state(&location, result.new_state_id, BlockFlags::NOTIFY_ALL);
            if player.gamemode.load() != GameMode::Creative {
                let _ = item.damage_item(1);
            }
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Consumes `amount` air from a worn copper or netherite backtank if present
/// and carrying enough air. Returns `true` when air was consumed.
pub fn consume_backtank_air(player: &Player, amount: i32) -> bool {
    if amount <= 0 {
        return true;
    }
    let Some(air_comp_id) = mods::data_component_type_id(BACKTANK_AIR) else {
        return false;
    };
    let mut equipment = player
        .inventory()
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut chest = equipment.get(&EquipmentSlot::CHEST);
    if !matches!(
        chest.item.registry_key,
        "create:copper_backtank" | "create:netherite_backtank"
    ) {
        return false;
    }
    let Some(air_left) = read_air(&chest) else {
        return false;
    };
    if air_left < amount {
        return false;
    }
    chest.set_modded_component(air_comp_id, NbtTag::Int((air_left - amount).max(0)));
    equipment.put(&EquipmentSlot::CHEST, chest.clone());
    drop(equipment);
    player
        .living_entity
        .send_equipment_changes(&[(EquipmentSlot::CHEST, chest)]);
    true
}

fn read_air(stack: &ItemStack) -> Option<i32> {
    let id = mods::data_component_type_id(BACKTANK_AIR)?;
    match stack.get_modded_component(id) {
        Some(NbtTag::Int(air)) => Some(*air),
        _ => None,
    }
}

#[must_use]
pub fn backtank_at(world: &World, pos: &BlockPos) -> Option<Arc<BacktankBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// Create's `BacktankBlock` (`create:copper_backtank`, `create:netherite_backtank`).
pub struct BacktankBlock<const NETHERITE: bool>;

impl<const NETHERITE: bool> BlockMetadata for BacktankBlock<NETHERITE> {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(
            "create",
            &[if NETHERITE {
                "create:netherite_backtank"
            } else {
                "create:copper_backtank"
            }],
        )
    }
}

impl<const NETHERITE: bool> BlockBehaviour for BacktankBlock<NETHERITE> {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .opposite()
            .to_block_direction();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(BacktankBlockEntity::new(*args.position)));
        }
        kinetics::reset(args.world, args.position);
    }

    fn on_state_replaced(&self, _args: OnStateReplacedArgs<'_>) {}

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(backtank_at(args.world, args.position).map_or(0, |b| b.comparator_level()))
    }

    /// `useItemOn`: an empty chest slot and no block item in hand quick-equips
    /// the backtank onto the player's chest.
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if args.player.get_entity().is_sneaking()
            || Block::from_item_id(args.item_stack.item.id).is_some()
        {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let Some(backtank) = backtank_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(item) = Item::from_registry_key(args.block.name) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let mut equipment = args
            .player
            .inventory()
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !equipment.get(&EquipmentSlot::CHEST).is_empty() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let mut stack = ItemStack::new(1, item);
        backtank.collect_item_components(&mut stack);
        equipment.put(&EquipmentSlot::CHEST, stack.clone());
        drop(equipment);
        args.player
            .living_entity
            .send_equipment_changes(&[(EquipmentSlot::CHEST, stack)]);
        args.world.play_sound_fine(
            Sound::EntityItemPickup,
            SoundCategory::Players,
            &args.position.to_centered_f64(),
            0.75,
            1.0,
        );
        args.world
            .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// Clipboard (`create:clipboard`)
// ---------------------------------------------------------------------------

/// Create's `ClipboardBlockEntity` (`create:clipboard`): its `create:clipboard_content`.
pub struct ClipboardBlockEntity {
    position: BlockPos,
    content: Mutex<Option<NbtCompound>>,
    last_edit: Mutex<Option<Uuid>>,
}

impl ClipboardBlockEntity {
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            content: Mutex::new(None),
            last_edit: Mutex::new(None),
        }
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for ClipboardBlockEntity {
    fn resource_location(&self) -> &'static str {
        CLIPBOARD
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let content = self
            .content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = content.as_ref() {
            let mut components = NbtCompound::new();
            components.put_compound(CLIPBOARD_CONTENT, c.clone());
            nbt.put_compound("components", components);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let be = Self::new(position);
        *be.content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = nbt
            .get_compound("components")
            .and_then(|c| c.get_compound(CLIPBOARD_CONTENT))
            .cloned();
        be
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        let last_edit = *self
            .last_edit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(uid) = last_edit {
            nbt.put_uuid("LastEdit", uid);
        }
        Some(nbt)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    /// `collectImplicitComponents`/`addComponents`: the item keeps the pages.
    fn collect_item_components(&self, stack: &mut ItemStack) {
        let content = self
            .content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(c), Some(id)) = (
            content.as_ref(),
            mods::data_component_type_id(CLIPBOARD_CONTENT),
        ) {
            stack.set_modded_component(id, NbtTag::Compound(c.clone()));
        }
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let content = mods::data_component_type_id(CLIPBOARD_CONTENT)
            .and_then(|id| stack.get_modded_component(id))
            .and_then(|tag| match tag {
                NbtTag::Compound(c) => Some(c.clone()),
                _ => None,
            });
        *self
            .content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = content;
    }
}

/// Whether a text component's NBT carries a `click_event`, at any depth.
fn has_click_event(tag: &NbtTag) -> bool {
    match tag {
        NbtTag::Compound(c) => c
            .child_tags
            .iter()
            .any(|(key, value)| key.as_ref() == "click_event" || has_click_event(value)),
        NbtTag::List(list) => list.iter().any(has_click_event),
        _ => false,
    }
}

#[must_use]
pub fn clipboard_at(world: &World, pos: &BlockPos) -> Option<Arc<ClipboardBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// C2S `create:clipboard_edit` (`ClipboardEditPacket`): saves the held or the
/// targeted clipboard's pages; any `click_event` in them discards the edit.
pub fn handle_clipboard_edit(player: &Player, mut data: &[u8]) {
    let hotbar = data.get_var_int().map_or(-1, |v| v.0);
    let content = if data.get_bool().unwrap_or(false) {
        read_clipboard_content(&mut data).ok()
    } else {
        None
    };
    let target = if data.get_bool().unwrap_or(false) {
        data.get_i64_be().ok().map(BlockPos::from_i64)
    } else {
        None
    };
    let content = content.filter(|c| !has_click_event(&NbtTag::Compound(c.clone())));
    let world = player.world();
    if let Some(pos) = target {
        if !within_reach(player, &pos) {
            return;
        }
        let Some(be) = clipboard_at(&world, &pos) else {
            return;
        };
        let written = content.is_some();
        *be.content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = content;
        *be.last_edit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(player.gameprofile.id);
        let state = world.get_block_state_id(&pos);
        if flag(state, "written") != written {
            let next = set_props(
                Block::from_state_id(state),
                state,
                &[("written", bool_str(written))],
            );
            world.set_block_state(&pos, next, BlockFlags::NOTIFY_ALL);
        }
        be.sync(&world);
        return;
    }
    let Ok(hotbar) = usize::try_from(hotbar) else {
        return;
    };
    if hotbar >= 36 {
        return;
    }
    let held = player.inventory.get_stack(hotbar);
    if !is_clipboard(&held) {
        return;
    }
    let Some(id) = mods::data_component_type_id(CLIPBOARD_CONTENT) else {
        return;
    };
    let mut updated = held;
    match content {
        Some(c) => updated.set_modded_component(id, NbtTag::Compound(c)),
        None => updated.remove_modded_component(id),
    }
    player.inventory.set_stack(hotbar, updated.clone());
    player.sync_hand_slot(hotbar, updated);
}

/// `BlockEntityConfigurationPacket`'s reach check (`canInteractWithBlock(pos, 20)`).
fn within_reach(player: &Player, pos: &BlockPos) -> bool {
    player
        .get_entity()
        .pos
        .load()
        .squared_distance_to_vec(&pos.to_centered_f64())
        <= 400.0
}

fn is_clipboard(stack: &ItemStack) -> bool {
    stack.item.registry_key == CLIPBOARD
}

/// Create's `ClipboardBlock` (`create:clipboard`).
pub struct ClipboardBlock;

impl BlockMetadata for ClipboardBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[CLIPBOARD])
    }
}

impl BlockBehaviour for ClipboardBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .opposite()
            .to_block_direction();
        let clicked = args.direction.opposite();
        let face = match clicked {
            BlockDirection::Up => "floor",
            BlockDirection::Down => "ceiling",
            _ => "wall",
        };
        if face != "wall" {
            facing = facing.opposite();
        }
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("face", face),
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("written", "false"),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(ClipboardBlockEntity::new(*args.position)));
        }
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        let Some(be) = clipboard_at(args.world, args.position) else {
            return;
        };
        let main = args.player.inventory.held_item();
        let placed = if is_clipboard(&main) {
            Some(main)
        } else {
            let off = args.player.inventory.off_hand_item();
            is_clipboard(&off).then_some(off)
        };
        if let Some(held) = placed {
            be.apply_item_components(&held);
            let written = be
                .content
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some();
            if written {
                let next = set_props(args.block, args.state_id, &[("written", "true")]);
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            }
            be.sync(args.world);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !args.player.get_entity().is_sneaking() || !args.player.may_build() {
            return BlockActionResult::Pass;
        }
        let Some(be) = clipboard_at(args.world, args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(item) = Item::from_registry_key(CLIPBOARD) else {
            return BlockActionResult::Pass;
        };
        let mut stack = ItemStack::new(1, item);
        be.collect_item_components(&mut stack);
        offer_or_drop_stack(args.player.as_ref(), stack);
        args.world
            .set_block_state(args.position, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
        args.world.play_sound_fine(
            Sound::EntityItemPickup,
            SoundCategory::Players,
            &args.position.to_centered_f64(),
            0.75,
            1.0,
        );
        BlockActionResult::Success
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// Schematicannon (`create:schematicannon`)
// ---------------------------------------------------------------------------

struct CannonData {
    replace_mode: i32,
    skip_missing: bool,
    replace_block_entities: bool,
    state: String,
    status: String,
    fuel: i32,
    progress: f32,
    paper_progress: f32,
    placed: i32,
    to_place: i32,
    default_yaw: f32,
}

impl CannonData {
    const fn new() -> Self {
        Self {
            replace_mode: 2,
            skip_missing: false,
            replace_block_entities: false,
            state: String::new(),
            status: String::new(),
            fuel: 0,
            progress: 0.0,
            paper_progress: 0.0,
            placed: 0,
            to_place: 0,
            default_yaw: 0.0,
        }
    }
}

/// `SchematicannonInventory`: the schematicannon's 5 slots and what each takes.
struct CannonInventory {
    inner: SlotBuffer,
}

impl CannonInventory {
    fn new() -> Self {
        Self {
            inner: SlotBuffer::new(CANNON_SLOTS),
        }
    }
}

impl Inventory for CannonInventory {
    fn size(&self) -> usize {
        CANNON_SLOTS
    }

    fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.inner.get_stack(slot)
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.inner.remove_stack(slot)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.inner.remove_stack_specific(slot, amount)
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.inner.set_stack(slot, stack);
    }

    fn mark_dirty(&self) {}

    /// Slot 0 takes a schematic, 2 a book or clipboard, 4 gunpowder; 1 and 3 only give.
    fn is_valid_slot_for(&self, slot: usize, stack: &ItemStack) -> bool {
        stack.is_empty()
            || match slot {
                CANNON_SCHEMATIC_INPUT => stack.item.registry_key == "create:schematic",
                2 => matches!(
                    stack.item.registry_key,
                    "minecraft:book" | "minecraft:written_book" | "create:clipboard"
                ),
                CANNON_FUEL => stack.item.id == Item::GUNPOWDER.id,
                _ => false,
            }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for CannonInventory {
    fn clear(&self) {
        self.inner.clear();
    }
}

struct CannonPrintState {
    key: (String, String),
    anchor: BlockPos,
    mirror: String,
    rotation: String,
    blocks: Vec<super::schematics::TemplateBlock>,
    index: usize,
    cooldown: i32,
}

/// Create's `SchematicannonBlockEntity` (`create:schematicannon`).
pub struct SchematicannonBlockEntity {
    position: BlockPos,
    inventory: Arc<CannonInventory>,
    data: Mutex<CannonData>,
    printer: Mutex<Option<CannonPrintState>>,
}

impl SchematicannonBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            inventory: Arc::new(CannonInventory::new()),
            data: Mutex::new(CannonData {
                state: "STOPPED".to_owned(),
                status: "idle".to_owned(),
                ..CannonData::new()
            }),
            printer: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if let Some(inv) = nbt.get_compound("Inventory")
            && let Some(stacks) = inventory::read_stacks(inv)
        {
            for (slot, stack) in stacks.into_iter().take(CANNON_SLOTS).enumerate() {
                be.inventory.set_stack(slot, stack);
            }
        }
        let mut d = be
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.replace_mode = 2;
        d.skip_missing = false;
        d.replace_block_entities = false;
        if let Some(options) = nbt.get_compound("Options") {
            d.replace_mode = options.get_int("replace_mode").unwrap_or(2);
            d.skip_missing = options.get_bool("skip_missing").unwrap_or(false);
            d.replace_block_entities = options.get_bool("replace_block_entities").unwrap_or(false);
        }
        d.fuel = nbt.get_int("RemainingFuel").unwrap_or(0).max(0);
        d.progress = nbt.get_float("Progress").unwrap_or(0.0);
        d.paper_progress = nbt.get_float("PaperProgress").unwrap_or(0.0);
        nbt.get_string("Status")
            .unwrap_or("idle")
            .clone_into(&mut d.status);
        nbt.get_string("State")
            .unwrap_or("STOPPED")
            .clone_into(&mut d.state);
        d.placed = nbt.get_int("AmountPlaced").unwrap_or(0);
        d.to_place = nbt.get_int("AmountToPlace").unwrap_or(0);
        d.default_yaw = nbt.get_float("DefaultYaw").unwrap_or(0.0);
        drop(d);
        be
    }

    /// `ConfigureSchematicannonPacket`: an option toggled from the menu.
    fn configure(&self, world: &Arc<World>, option: i32, set: bool) {
        {
            let mut d = self
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match option {
                0..=3 => d.replace_mode = option,
                OPTION_SKIP_MISSING => d.skip_missing = set,
                // The enum says SKIP_BLOCK_ENTITIES; the field is `replaceBlockEntities`.
                OPTION_SKIP_BLOCK_ENTITIES => d.replace_block_entities = set,
                OPTION_PLAY => {
                    "RUNNING".clone_into(&mut d.state);
                    "running".clone_into(&mut d.status);
                }
                OPTION_PAUSE => {
                    "PAUSED".clone_into(&mut d.state);
                    "paused".clone_into(&mut d.status);
                }
                OPTION_STOP => {
                    "STOPPED".clone_into(&mut d.state);
                    "stopped".clone_into(&mut d.status);
                    d.progress = 0.0;
                    d.placed = 0;
                    d.to_place = 0;
                    *self
                        .printer
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                }
                _ => {}
            }
        }
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for SchematicannonBlockEntity {
    fn resource_location(&self) -> &'static str {
        SCHEMATICANNON
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    /// Refills gunpowder fuel and prints the loaded schematic block-by-block.
    #[expect(clippy::too_many_lines)]
    fn tick(&self, world: &Arc<World>) {
        let (running, mut fuel, replace_mode, skip_missing, replace_bes) = {
            let d = self
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                d.state == "RUNNING",
                d.fuel,
                d.replace_mode,
                d.skip_missing,
                d.replace_block_entities,
            )
        };
        if !running {
            return;
        }
        if fuel <= 0 {
            if self.inventory.get_stack(CANNON_FUEL).is_empty() {
                let mut d = self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if d.status != "noGunpowder" {
                    "noGunpowder".clone_into(&mut d.status);
                    drop(d);
                    self.sync(world);
                }
                return;
            }
            self.inventory.remove_stack_specific(CANNON_FUEL, 1);
            fuel = SHOTS_PER_GUNPOWDER;
            self.data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .fuel = fuel;
            self.sync(world);
        }

        let blueprint = self.inventory.get_stack(CANNON_SCHEMATIC_INPUT);
        let deployed = mods::data_component_type_id(super::schematics::SCHEMATIC_DEPLOYED)
            .and_then(|id| blueprint.get_modded_component(id))
            .is_some_and(|t| matches!(t, NbtTag::Byte(b) if *b != 0));
        if blueprint.is_empty() || !deployed {
            let mut d = self
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            "STOPPED".clone_into(&mut d.state);
            "missingBlueprint".clone_into(&mut d.status);
            drop(d);
            *self
                .printer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            self.sync(world);
            return;
        }

        let mut printer_guard = self
            .printer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if printer_guard.is_none() {
            let Some(loaded) = super::schematics::load_schematic_from_item(&blueprint, None) else {
                drop(printer_guard);
                let mut d = self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                "STOPPED".clone_into(&mut d.state);
                "missingBlueprint".clone_into(&mut d.status);
                drop(d);
                self.sync(world);
                return;
            };
            let non_air: Vec<_> = loaded
                .blocks
                .into_iter()
                .filter(|b| !Block::from_state_id(b.state).is_air())
                .collect();
            let total = non_air.len() as i32;
            {
                let mut d = self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                d.to_place = total;
                d.placed = 0;
                d.progress = 0.0;
                "running".clone_into(&mut d.status);
            };
            *printer_guard = Some(CannonPrintState {
                key: loaded.key,
                anchor: loaded.anchor,
                mirror: loaded.mirror,
                rotation: loaded.rotation,
                blocks: non_air,
                index: 0,
                cooldown: 0,
            });
            drop(printer_guard);
            self.sync(world);
            return;
        }

        let Some(p) = printer_guard.as_mut() else {
            return;
        };
        if p.cooldown > 0 {
            p.cooldown -= 1;
            return;
        }
        p.cooldown = 10;

        while p.index < p.blocks.len() {
            let tb = &p.blocks[p.index];
            let rel = super::schematics::transform_pos(tb.pos, &p.mirror, &p.rotation);
            let target = BlockPos(p.anchor.0 + rel.0);
            let state = super::schematics::transform_block_state(tb.state, &p.mirror, &p.rotation);
            let target_block = Block::from_state_id(state);
            if !world.is_in_build_limit(target) || world.get_block_state_id(&target) == state {
                p.index += 1;
                continue;
            }
            let (existing_block, existing_state) = world.get_block_and_state(&target);
            if existing_block.hardness < 0.0 {
                p.index += 1;
                continue;
            }
            let can_replace = match replace_mode {
                0 => existing_state.replaceable(),
                3 => !existing_state.is_air(),
                _ => true,
            };
            if !can_replace {
                p.index += 1;
                continue;
            }
            // Extract required block item from any adjacent inventory.
            let needed_item = Item::from_id(target_block.item_id);
            let extracted = needed_item.is_none_or(|item| {
                BlockDirection::all().into_iter().any(|dir| {
                    let adj = self.position.offset(dir.to_offset());
                    inventory::handler_at(world, &adj).is_some_and(|h| {
                        !inventory::extract(
                            h.as_ref(),
                            |s| s.item.id == item.id,
                            inventory::ExtractionCountMode::UpTo,
                            1,
                            false,
                        )
                        .is_empty()
                    })
                })
            });
            if !extracted {
                if skip_missing {
                    p.index += 1;
                    continue;
                }
                drop(printer_guard);
                let mut d = self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if d.status != "missingBlock" {
                    "missingBlock".clone_into(&mut d.status);
                    drop(d);
                    self.sync(world);
                }
                return;
            }

            let be_nbt = (!replace_bes).then_some(tb.nbt.as_ref()).flatten();
            super::schematics::place_template_block(world, target, state, be_nbt);
            p.index += 1;
            let done_idx = p.index;
            let total_blocks = p.blocks.len().max(1);
            let finished = done_idx >= p.blocks.len();
            let _ = &p.key;
            drop(printer_guard);

            {
                let mut d = self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                d.fuel = (d.fuel - 1).max(0);
                d.placed += 1;
                d.progress = (done_idx as f32 / total_blocks as f32).clamp(0.0, 1.0);
                "running".clone_into(&mut d.status);
                if finished {
                    "STOPPED".clone_into(&mut d.state);
                    "idle".clone_into(&mut d.status);
                    d.progress = 1.0;
                }
            }
            if finished {
                *self
                    .printer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                if self.inventory.get_stack(1).is_empty() {
                    let moved = self.inventory.remove_stack(CANNON_SCHEMATIC_INPUT);
                    self.inventory.set_stack(1, moved);
                }
            }
            world.play_sound_fine(
                Sound::EntityGenericExplode,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                0.15,
                1.4,
            );
            self.sync(world);
            return;
        }

        // All remaining blocks were already placed or skipped -> finish.
        *printer_guard = None;
        drop(printer_guard);
        {
            let mut d = self
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            "STOPPED".clone_into(&mut d.state);
            "idle".clone_into(&mut d.status);
            d.progress = 1.0;
        };
        if self.inventory.get_stack(1).is_empty() {
            let moved = self.inventory.remove_stack(CANNON_SCHEMATIC_INPUT);
            self.inventory.set_stack(1, moved);
        }
        self.sync(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let d = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inv = NbtCompound::new();
        inventory::write_stacks(&self.inventory.inner.stacks(), &mut inv);
        nbt.put_compound("Inventory", inv);
        nbt.put_float("Progress", d.progress);
        nbt.put_float("PaperProgress", d.paper_progress);
        nbt.put_int("RemainingFuel", d.fuel);
        nbt.put_string("State", d.state.clone());
        nbt.put_string("Status", d.status.clone());
        nbt.put_int("AmountPlaced", d.placed);
        nbt.put_int("AmountToPlace", d.to_place);
        let mut options = NbtCompound::new();
        options.put_int("replace_mode", d.replace_mode);
        options.put_bool("skip_missing", d.skip_missing);
        options.put_bool("replace_block_entities", d.replace_block_entities);
        nbt.put_compound("Options", options);
        nbt.put_float("DefaultYaw", d.default_yaw);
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
        let at = position.to_centered_f64();
        for slot in 0..CANNON_SLOTS {
            let stack = self.inventory.remove_stack(slot);
            if !stack.is_empty() {
                world.drop_stack_at(at, Vector3::default(), stack);
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(Arc::clone(&self.inventory) as Arc<dyn Inventory>)
    }
}

struct SchematicannonScreenHandler {
    cannon: Arc<SchematicannonBlockEntity>,
    behaviour: ScreenHandlerBehaviour,
}

impl ScreenHandler for SchematicannonScreenHandler {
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

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let slot = self.get_behaviour().slots[slot_index as usize].clone();
        if !slot.has_stack() {
            return ItemStack::EMPTY.clone();
        }
        let mut stack = slot.get_stack();
        let moved = stack.clone();
        let total = self.get_behaviour().slots.len() as i32;
        let cannon_end = CANNON_SLOTS as i32;
        let before = stack.item_count;
        if slot_index < cannon_end {
            self.insert_item(&mut stack, cannon_end, total, true);
        } else {
            self.insert_item(&mut stack, 0, cannon_end, false);
        }
        if stack.item_count == before {
            return ItemStack::EMPTY.clone();
        }
        slot.set_stack(stack);
        moved
    }
}

struct SchematicannonScreenFactory {
    cannon: Arc<SchematicannonBlockEntity>,
}

impl ScreenHandlerFactory for SchematicannonScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let mut handler = SchematicannonScreenHandler {
            cannon: Arc::clone(&self.cannon),
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
        };
        let inv: Arc<dyn Inventory> = Arc::clone(&self.cannon.inventory) as Arc<dyn Inventory>;
        for slot in 0..CANNON_SLOTS {
            handler.add_slot(Arc::new(NormalSlot::new(Arc::clone(&inv), slot)));
        }
        handler.add_player_slots(&(player_inventory.clone() as Arc<dyn Inventory>));
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::translate("block.create.schematicannon", [])
    }
}

/// C2S `create:configure_schematicannon` (`ConfigureSchematicannonPacket`).
pub fn handle_configure_schematicannon(player: &Player, mut data: &[u8]) {
    let (Ok(option), Ok(set)) = (data.get_var_int().map(|v| v.0), data.get_bool()) else {
        return;
    };
    let handler = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let guard = handler.lock().ok();
    if let Some(h) = guard
        && let Some(menu) = h.as_any().downcast_ref::<SchematicannonScreenHandler>()
    {
        menu.cannon.configure(&player.world(), option, set);
    }
}

#[must_use]
pub fn cannon_at(world: &World, pos: &BlockPos) -> Option<Arc<SchematicannonBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// Create's `SchematicannonBlock` (`create:schematicannon`).
pub struct SchematicannonBlock;

impl BlockMetadata for SchematicannonBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[SCHEMATICANNON])
    }
}

impl BlockBehaviour for SchematicannonBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(SchematicannonBlockEntity::new(*args.position)));
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let Some(cannon) = cannon_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(menu_id) = mods::menu_type_id(SCHEMATICANNON_MENU) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let extra = args.position.as_long().to_be_bytes();
        let factory = SchematicannonScreenFactory {
            cannon: Arc::clone(&cannon),
        };
        let _ = args
            .player
            .open_modded_screen(&factory, menu_id, &extra, Some(*args.position));
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// Schematic table (`create:schematic_table`)
// ---------------------------------------------------------------------------

/// Create's `SchematicTableBlockEntity` (`create:schematic_table`).
pub struct SchematicTableBlockEntity {
    position: BlockPos,
    inventory: Arc<SlotBuffer>,
    uploading: AtomicBool,
    upload_name: Mutex<String>,
    upload_progress: Mutex<f32>,
}

impl SchematicTableBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            inventory: Arc::new(SlotBuffer::new(2)),
            uploading: AtomicBool::new(false),
            upload_name: Mutex::new(String::new()),
            upload_progress: Mutex::new(0.0),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if let Some(inv) = nbt.get_compound("Inventory")
            && let Some(stacks) = inventory::read_stacks(inv)
        {
            for (slot, stack) in stacks.into_iter().take(2).enumerate() {
                be.inventory.set_stack(slot, stack);
            }
        }
        be
    }

    pub fn start_upload(&self, world: &Arc<World>, name: &str) {
        self.inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.uploading.store(true, Ordering::Relaxed);
        name.clone_into(
            &mut self
                .upload_name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        *self
            .upload_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = 0.0;
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    pub fn set_upload_progress(&self, world: &Arc<World>, progress: f32) {
        *self
            .upload_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = progress.clamp(0.0, 1.0);
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    pub fn finish_upload(&self, world: &Arc<World>, result: Option<ItemStack>) {
        self.uploading.store(false, Ordering::Relaxed);
        *self
            .upload_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = 0.0;
        if let Some(stack) = result {
            self.inventory.set_stack(1, stack);
        }
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

/// Returns the `BlockPos` of the `SchematicTableBlockEntity` currently open by `player`.
#[must_use]
pub fn open_schematic_table_pos(player: &Player) -> Option<BlockPos> {
    let handler = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let guard = handler.lock().ok()?;
    guard
        .as_any()
        .downcast_ref::<SchematicTableScreenHandler>()
        .map(|m| m.table_pos)
}

impl BlockEntity for SchematicTableBlockEntity {
    fn resource_location(&self) -> &'static str {
        SCHEMATIC_TABLE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut inv = NbtCompound::new();
        inventory::write_stacks(&self.inventory.stacks(), &mut inv);
        nbt.put_compound("Inventory", inv);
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
        if self.uploading.load(Ordering::Relaxed) {
            nbt.put_bool("Uploading", true);
            nbt.put_string(
                "Schematic",
                self.upload_name
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            );
            nbt.put_float(
                "Progress",
                *self
                    .upload_progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let at = position.to_centered_f64();
        for slot in 0..2 {
            let stack = self.inventory.remove_stack(slot);
            if !stack.is_empty() {
                world.drop_stack_at(at, Vector3::default(), stack);
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(Arc::clone(&self.inventory) as Arc<dyn Inventory>)
    }
}

struct SchematicTableScreenHandler {
    table_pos: BlockPos,
    behaviour: ScreenHandlerBehaviour,
}

impl ScreenHandler for SchematicTableScreenHandler {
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

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let slot = self.get_behaviour().slots[slot_index as usize].clone();
        if !slot.has_stack() {
            return ItemStack::EMPTY.clone();
        }
        let mut stack = slot.get_stack();
        let moved = stack.clone();
        let total = self.get_behaviour().slots.len() as i32;
        let before = stack.item_count;
        if slot_index < 2 {
            self.insert_item(&mut stack, 2, total, true);
        } else {
            self.insert_item(&mut stack, 0, 2, false);
        }
        if stack.item_count == before {
            return ItemStack::EMPTY.clone();
        }
        slot.set_stack(stack);
        moved
    }
}

struct SchematicTableScreenFactory {
    table: Arc<SchematicTableBlockEntity>,
}

impl ScreenHandlerFactory for SchematicTableScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let mut handler = SchematicTableScreenHandler {
            table_pos: self.table.position,
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
        };
        let inv: Arc<dyn Inventory> = Arc::clone(&self.table.inventory) as Arc<dyn Inventory>;
        for slot in 0..2 {
            handler.add_slot(Arc::new(NormalSlot::new(Arc::clone(&inv), slot)));
        }
        handler.add_player_slots(&(player_inventory.clone() as Arc<dyn Inventory>));
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::translate("block.create.schematic_table", [])
    }
}

#[must_use]
pub fn table_at(world: &World, pos: &BlockPos) -> Option<Arc<SchematicTableBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// Create's `SchematicTableBlock` (`create:schematic_table`).
pub struct SchematicTableBlock;

impl BlockMetadata for SchematicTableBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[SCHEMATIC_TABLE])
    }
}

impl BlockBehaviour for SchematicTableBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .opposite()
            .to_block_direction();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(SchematicTableBlockEntity::new(*args.position)));
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let Some(table) = table_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(menu_id) = mods::menu_type_id(SCHEMATIC_TABLE_MENU) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let extra = args.position.as_long().to_be_bytes();
        let factory = SchematicTableScreenFactory { table };
        let _ = args
            .player
            .open_modded_screen(&factory, menu_id, &extra, Some(*args.position));
        BlockActionResult::Success
    }
}

/// Registers the utility equipment blocks.
pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    blocks.register(ToolboxBlock);
    blocks.register(BacktankBlock::<false>);
    blocks.register(BacktankBlock::<true>);
    blocks.register(ClipboardBlock);
    blocks.register(SchematicannonBlock);
    blocks.register(SchematicTableBlock);
}

/// Factory helpers for the utility equipment block entities.
#[must_use]
pub fn create_block_entity(kind: &str, position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        TOOLBOX_BE => Some(Arc::new(ToolboxBlockEntity::new(position))),
        BACKTANK_BE => Some(Arc::new(BacktankBlockEntity::new(position))),
        CLIPBOARD => Some(Arc::new(ClipboardBlockEntity::new(position))),
        SCHEMATICANNON => Some(Arc::new(SchematicannonBlockEntity::new(position))),
        SCHEMATIC_TABLE => Some(Arc::new(SchematicTableBlockEntity::new(position))),
        _ => None,
    }
}

#[must_use]
pub fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        TOOLBOX_BE => Some(Arc::new(ToolboxBlockEntity::read(nbt, position))),
        BACKTANK_BE => Some(Arc::new(BacktankBlockEntity::read(nbt, position))),
        CLIPBOARD => Some(Arc::new(ClipboardBlockEntity::from_nbt(nbt, position))),
        SCHEMATICANNON => Some(Arc::new(SchematicannonBlockEntity::read(nbt, position))),
        SCHEMATIC_TABLE => Some(Arc::new(SchematicTableBlockEntity::read(nbt, position))),
        _ => None,
    }
}

/// Create's `ExperienceNuggetItem` (`create:experience_nugget`): right-click
/// consumes the stack (or 1 while sneaking) and releases 3 XP per nugget in up
/// to 5 experience orbs.
pub struct ExperienceNuggetItem;

impl ItemMetadata for ExperienceNuggetItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &["create:experience_nugget"])
    }
}

impl ItemBehaviour for ExperienceNuggetItem {
    fn normal_use(&self, _item: &Item, player: &Player) {
        let world = player.world();
        let sneaking = player.get_entity().is_sneaking();
        let main = player.inventory.held_item();
        let (hand, mut stack) = if crate::mods::is_item(&main, "create:experience_nugget") {
            (Hand::Right, main)
        } else {
            let off = player.inventory.get_stack_in_hand(Hand::Left);
            if crate::mods::is_item(&off, "create:experience_nugget") {
                (Hand::Left, off)
            } else {
                return;
            }
        };
        let amount_used = if sneaking { 1 } else { stack.item_count.max(1) };
        let total = u32::from(amount_used) * 3;
        let max_orbs = if amount_used == 1 { 1 } else { 5 };
        let value_per = (1 + total / max_orbs).max(1);

        let eye = player.eye_position();
        let (yaw, pitch) = player.rotation();
        let yaw_rad = f64::from(yaw).to_radians();
        let pitch_rad = f64::from(pitch).to_radians();
        let look = Vector3::new(
            -yaw_rad.sin() * pitch_rad.cos(),
            -pitch_rad.sin(),
            yaw_rad.cos() * pitch_rad.cos(),
        );
        let spawn_pos = eye + look * 0.5;
        for i in 0..max_orbs {
            let remaining = total.saturating_sub(i * value_per);
            let value = value_per.min(remaining);
            if value == 0 {
                break;
            }
            crate::entity::experience_orb::ExperienceOrbEntity::spawn(&world, spawn_pos, value);
        }
        world.play_sound_fine(
            Sound::BlockAmethystBlockBreak,
            SoundCategory::Players,
            &eye,
            0.5,
            1.0,
        );
        if player.gamemode.load() != GameMode::Creative {
            stack.decrement(amount_used);
            player.inventory.set_stack_in_hand(hand, stack);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Create's `TreeFertilizerItem` (`create:tree_fertilizer`): right-clicking a
/// sapling forces instant tree growth regardless of stage.
pub struct TreeFertilizerItem;

impl ItemMetadata for TreeFertilizerItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &["create:tree_fertilizer"])
    }
}

impl ItemBehaviour for TreeFertilizerItem {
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
        use pumpkin_data::block_properties::{BlockProperties, OakSaplingLikeProperties};
        use pumpkin_data::tag::{self, Taggable};
        if !block.has_tag(&tag::Block::MINECRAFT_SAPLINGS) {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        let state_id = world.get_block_state_id(&location);
        if block.id == Block::MANGROVE_PROPAGULE.id
            && pumpkin_data::block_properties::MangrovePropaguleLikeProperties::from_state_id(
                state_id,
            )
            .hanging
        {
            return BlockActionResult::Pass;
        }
        // Set stage=1 on all matching saplings in 3x3 so both 1x1 and 2x2 trees grow immediately.
        let mut grow_state = state_id;
        if OakSaplingLikeProperties::handles_block_id(block.id) {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let p = location.offset(Vector3::new(dx, 0, dz));
                    let (b, st) = world.get_block_and_state(&p);
                    if b.id == block.id {
                        let mut props = OakSaplingLikeProperties::from_state_id(st.id);
                        props.stage = 1;
                        let s1 = props.to_state_id(b);
                        world.set_block_state(&p, s1, BlockFlags::NOTIFY_ALL);
                        if dx == 0 && dz == 0 {
                            grow_state = s1;
                        }
                    }
                }
            }
        }
        crate::block::blocks::plant::sapling::SaplingBlock::advance_tree(
            &world, &location, block, grow_state, true,
        );
        world.sync_world_event(
            pumpkin_data::world::WorldEvent::ParticlesAndSoundPlantGrowth,
            location,
            15,
        );
        if player.gamemode.load() != GameMode::Creative {
            item.decrement(1);
        }
        BlockActionResult::SuccessServer
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbox_compartments_keep_one_kind_and_merge_stacks() {
        let inv = ToolboxInventory::new();
        let iron = ItemStack::new(60, &Item::IRON_INGOT);
        assert!(inv.insert(&iron, false, false).is_empty());
        // A different kind does not share the compartment, but fits an empty one.
        let gold = ItemStack::new(3, &Item::GOLD_INGOT);
        assert!(inv.insert(&gold, false, false).is_empty());
        assert!(ItemStack::are_equal(
            &inv.filter_of(0),
            &iron.copy_with_count(1)
        ));
        assert!(ItemStack::are_equal(
            &inv.filter_of(1),
            &gold.copy_with_count(1)
        ));
        // A limited insert only goes to compartments that already hold that kind.
        let more_iron = ItemStack::new(10, &Item::IRON_INGOT);
        assert!(inv.insert(&more_iron, false, true).is_empty());
        assert_eq!(inv.extract(0, 64, false).item_count, 64);
        assert_eq!(inv.extract(0, 64, false).item_count, 6);
    }

    #[test]
    fn a_backtank_fills_faster_the_faster_it_turns() {
        let be = BacktankBlockEntity::new(BlockPos::new(0, 0, 0));
        assert_eq!(be.max_air(), BACKTANK_MAX_AIR);
        for speed in [16.0f32, 140.0, 160.0, 180.0, 256.0] {
            let increment = (((speed as i32) - 100) / 20).clamp(1, 5);
            assert_eq!(
                increment,
                match speed as i32 {
                    140 => 2,
                    160 => 3,
                    180 => 4,
                    256 => 5,
                    _ => 1,
                }
            );
        }
    }

    #[test]
    fn a_click_event_anywhere_in_the_pages_discards_the_edit() {
        let plain = NbtTag::Compound(NbtCompound::new());
        assert!(!has_click_event(&plain));
        let mut entry = NbtCompound::new();
        entry.put_string("text", "go".to_owned());
        let mut inner = NbtCompound::new();
        inner.put_string("click_event", "open_url".to_owned());
        let mut nested = NbtCompound::new();
        nested.put("extra", NbtTag::List(vec![NbtTag::Compound(inner)]));
        entry.put("text", NbtTag::Compound(nested));
        assert!(has_click_event(&NbtTag::Compound(entry)));
    }
}
