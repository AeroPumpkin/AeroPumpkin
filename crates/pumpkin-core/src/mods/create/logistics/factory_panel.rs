//! Create's factory gauge (`create:factory_gauge` / `create:factory_panel`).
//!
//! Up to four quadrant gauges per block monitor stock-network levels, restock
//! an attached packager or request recipe inputs from upstream gauges, track
//! promised deliveries, and coordinate with linked redstone senders/receivers.
//!
//! Ported from `com.simibubi.create.content.logistics.factoryBoard`
//! (`FactoryPanelBlock`, `FactoryPanelBlockEntity`, `FactoryPanelBehaviour`,
//! `FactoryPanelConnection`, `FactoryPanelPosition`,
//! `FactoryPanelConfigurationPacket`, `FactoryPanelConnectionPacket`,
//! `FactoryPanelEffectPacket`, `FactoryPanelSetItemMenu`,
//! `FactoryPanelBlockItem`) (Create 6.0.10, MIT licensed).

use std::any::Any;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, Weak};

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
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
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CBlockUpdate, CCustomPayload};
use pumpkin_protocol::java::server::play::SlotActionType;
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::filter;
use super::inventory::{self, ItemHandler, SlotBuffer};
use super::package::{self, BigItemStack};
use super::packager::{self, PackagerBlockEntity};
use super::redstone_requester::{GhostSlot, handle_ghost_slot_click};
use super::stock_link::{self, RequestPromiseQueue, RequestType};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, EmitsRedstonePowerArgs, GetRedstonePowerArgs,
    NormalUseArgs, OnNeighborUpdateArgs, OnPlaceArgs, OnShortInteractArgs, OnStateReplacedArgs,
    PlacedArgs, PlayerPlacedArgs, SetValueSettingsArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::mods::create::decoration::{bool_str, direction_name, is_replaceable, set_props};
use crate::mods::create::displays;
use crate::mods::create::redstone_link;
use crate::mods::create::value_settings::feedback_sound;
use crate::mods::create::wrench;
use crate::mods::is_item;
use crate::mods::packets::{read_block_pos, write_block_pos};
use crate::net::ClientPlatform;
use crate::world::World;

/// `AllBlocks.FACTORY_GAUGE`.
pub const FACTORY_GAUGE: &str = "create:factory_gauge";
/// `AllBlockEntityTypes.FACTORY_PANEL`.
pub const FACTORY_PANEL_BE: &str = "create:factory_panel";
/// `AllMenuTypes.FACTORY_PANEL_SET_ITEM`.
const SET_ITEM_MENU: &str = "create:factory_panel_set_item";
/// C2S `AllPackets.CONFIGURE_FACTORY_PANEL`.
pub const CONFIGURE_FACTORY_PANEL: &str = "create:configure_factory_panel";
/// C2S `AllPackets.CONNECT_FACTORY_PANEL`.
pub const CONNECT_FACTORY_PANEL: &str = "create:connect_factory_panel";
/// S2C `AllPackets.FACTORY_PANEL_EFFECT`.
pub const FACTORY_PANEL_EFFECT: &str = "create:factory_panel_effect";

/// Default factory gauge request interval (`factoryGaugeTimer = 100` ticks).
const GAUGE_TIMER: i32 = 100;

/// `FactoryPanelBlock.PanelSlot`: the 4 quadrants on one gauge block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelSlot {
    TopLeft = 0,
    TopRight = 1,
    BottomLeft = 2,
    BottomRight = 3,
}

impl PanelSlot {
    const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    #[must_use]
    pub const fn from_ordinal(ord: i32) -> Option<Self> {
        match ord {
            0 => Some(Self::TopLeft),
            1 => Some(Self::TopRight),
            2 => Some(Self::BottomLeft),
            3 => Some(Self::BottomRight),
            _ => None,
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "top_left" => Some(Self::TopLeft),
            "top_right" => Some(Self::TopRight),
            "bottom_left" => Some(Self::BottomLeft),
            "bottom_right" => Some(Self::BottomRight),
            _ => None,
        }
    }

    #[must_use]
    pub const fn nbt_name(self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[must_use]
    const fn xy_offset(self) -> (i32, i32) {
        match self {
            Self::TopLeft => (1, 1),
            Self::TopRight => (0, 1),
            Self::BottomLeft => (1, 0),
            Self::BottomRight => (0, 0),
        }
    }
}

/// `FactoryPanelPosition`: block pos + quadrant slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PanelPos {
    pub pos: BlockPos,
    pub slot: PanelSlot,
}

impl PanelPos {
    fn write_nbt(self) -> NbtCompound {
        let mut c = NbtCompound::new();
        inventory::write_block_pos(&mut c, "pos", self.pos);
        c.put_string("slot", self.slot.nbt_name().to_owned());
        c
    }

    fn read_nbt(c: &NbtCompound) -> Option<Self> {
        let pos = inventory::read_block_pos(c, "pos")?;
        let slot = PanelSlot::from_name(c.get_string("slot")?)?;
        Some(Self { pos, slot })
    }

    fn decode(rest: &mut &[u8]) -> Option<Self> {
        let pos = read_block_pos(rest, 0)?;
        *rest = rest.get(8..)?;
        let ord = VarInt::decode(rest).ok()?.0;
        let slot = PanelSlot::from_ordinal(ord)?;
        Some(Self { pos, slot })
    }

    fn encode(self, buf: &mut Vec<u8>) -> bool {
        write_block_pos(buf, self.pos).is_ok()
            && buf.write_var_int(&VarInt(self.slot as i32)).is_ok()
    }
}

/// `FactoryPanelConnection`: incoming connection to a gauge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PanelConnection {
    from: PanelPos,
    amount: i32,
    arrow_bending: i32,
}

impl PanelConnection {
    fn write_nbt(self) -> NbtCompound {
        let mut c = NbtCompound::new();
        c.put_compound("position", self.from.write_nbt());
        c.put_int("amount", self.amount);
        c.put_int("arrow_bending", self.arrow_bending);
        c
    }

    fn read_nbt(c: &NbtCompound) -> Option<Self> {
        Some(Self {
            from: PanelPos::read_nbt(c.get_compound("position")?)?,
            amount: c.get_int("amount").unwrap_or(1).max(0),
            arrow_bending: c.get_int("arrow_bending").unwrap_or(-1),
        })
    }
}

/// State of one quadrant (`FactoryPanelBehaviour`).
#[derive(Clone)]
struct PanelData {
    active: bool,
    network: Uuid,
    filter: ItemStack,
    count: i32,
    up_to: bool,
    timer: i32,
    last_level: i32,
    last_promised: i32,
    last_unloaded_links: i32,
    satisfied: bool,
    promised_satisfied: bool,
    waiting: bool,
    redstone_powered: bool,
    force_clear_promises: bool,
    targeting: Vec<PanelPos>,
    targeted_by: Vec<PanelConnection>,
    targeted_by_links: Vec<PanelConnection>,
    recipe_address: String,
    recipe_output: i32,
    promise_clearing_interval: i32,
    craft: Vec<ItemStack>,
    restocker_promises: RequestPromiseQueue,
}

impl Default for PanelData {
    fn default() -> Self {
        Self {
            active: false,
            network: Uuid::new_v4(),
            filter: ItemStack::EMPTY.clone(),
            count: 0,
            up_to: true,
            timer: GAUGE_TIMER,
            last_level: 0,
            last_promised: 0,
            last_unloaded_links: 0,
            satisfied: false,
            promised_satisfied: false,
            waiting: false,
            redstone_powered: false,
            force_clear_promises: false,
            targeting: Vec::new(),
            targeted_by: Vec::new(),
            targeted_by_links: Vec::new(),
            recipe_address: String::new(),
            recipe_output: 1,
            promise_clearing_interval: -1,
            craft: Vec::new(),
            restocker_promises: RequestPromiseQueue::default(),
        }
    }
}

impl PanelData {
    fn demand(&self) -> i32 {
        if self.up_to {
            self.count
        } else {
            self.count * i32::from(self.filter.get_max_stack_size().max(1))
        }
    }

    const fn expiry_ticks(&self) -> Option<i32> {
        match self.promise_clearing_interval {
            i if i < 0 => None,
            0 => Some(600),
            m => Some(m * 1200),
        }
    }

    fn write_nbt(&self, restocker: bool, client_packet: bool) -> NbtCompound {
        let mut c = NbtCompound::new();
        let mut f = NbtCompound::new();
        if !self.filter.is_empty() {
            self.filter.write_item_stack(&mut f);
        }
        c.put_compound("Filter", f);
        c.put_int("FilterAmount", self.count);
        c.put_bool("UpTo", self.up_to);
        c.put_int("Timer", self.timer);
        c.put_int("LastLevel", self.last_level);
        c.put_int("LastPromised", self.last_promised);
        c.put_int("LastUnloadedLinks", self.last_unloaded_links);
        c.put_bool("Satisfied", self.satisfied);
        c.put_bool("PromisedSatisfied", self.promised_satisfied);
        c.put_bool("Waiting", self.waiting);
        c.put_bool("RedstonePowered", self.redstone_powered);
        c.put(
            "Targeting",
            NbtTag::List(
                self.targeting
                    .iter()
                    .map(|p| NbtTag::Compound(p.write_nbt()))
                    .collect(),
            ),
        );
        c.put(
            "TargetedBy",
            NbtTag::List(
                self.targeted_by
                    .iter()
                    .map(|conn| NbtTag::Compound(conn.write_nbt()))
                    .collect(),
            ),
        );
        c.put(
            "TargetedByLinks",
            NbtTag::List(
                self.targeted_by_links
                    .iter()
                    .map(|conn| NbtTag::Compound(conn.write_nbt()))
                    .collect(),
            ),
        );
        c.put_string("RecipeAddress", self.recipe_address.clone());
        c.put_int("RecipeOutput", self.recipe_output);
        c.put_int("PromiseClearingInterval", self.promise_clearing_interval);
        c.put_uuid("Freq", self.network);
        c.put(
            "Craft",
            NbtTag::List(
                self.craft
                    .iter()
                    .map(|s| {
                        let mut item = NbtCompound::new();
                        if !s.is_empty() {
                            s.write_item_stack(&mut item);
                        }
                        NbtTag::Compound(item)
                    })
                    .collect(),
            ),
        );
        if restocker && !client_packet {
            c.put_compound("Promises", self.restocker_promises.write_nbt());
        }
        c
    }

    fn read_nbt(c: &NbtCompound) -> Self {
        let mut p = Self {
            active: true,
            ..Self::default()
        };
        if let Some(f) = c.get_compound("Filter")
            && let Some(stack) = ItemStack::read_item_stack(f)
        {
            p.filter = stack;
        }
        p.count = c.get_int("FilterAmount").unwrap_or(0).max(0);
        p.up_to = c.get_bool("UpTo").unwrap_or(true);
        p.timer = c.get_int("Timer").unwrap_or(GAUGE_TIMER);
        p.last_level = c.get_int("LastLevel").unwrap_or(0);
        p.last_promised = c.get_int("LastPromised").unwrap_or(0);
        p.last_unloaded_links = c.get_int("LastUnloadedLinks").unwrap_or(0);
        p.satisfied = c.get_bool("Satisfied").unwrap_or(false);
        p.promised_satisfied = c.get_bool("PromisedSatisfied").unwrap_or(false);
        p.waiting = c.get_bool("Waiting").unwrap_or(false);
        p.redstone_powered = c.get_bool("RedstonePowered").unwrap_or(false);
        if let Some(list) = c.get_list("Targeting") {
            p.targeting = list
                .iter()
                .filter_map(|t| PanelPos::read_nbt(t.extract_compound()?))
                .collect();
        }
        if let Some(list) = c.get_list("TargetedBy") {
            p.targeted_by = list
                .iter()
                .filter_map(|t| PanelConnection::read_nbt(t.extract_compound()?))
                .collect();
        }
        if let Some(list) = c.get_list("TargetedByLinks") {
            p.targeted_by_links = list
                .iter()
                .filter_map(|t| PanelConnection::read_nbt(t.extract_compound()?))
                .collect();
        }
        if let Some(addr) = c.get_string("RecipeAddress") {
            addr.clone_into(&mut p.recipe_address);
        }
        p.recipe_output = c.get_int("RecipeOutput").unwrap_or(1).max(1);
        p.promise_clearing_interval = c.get_int("PromiseClearingInterval").unwrap_or(-1);
        if let Some(freq) = c.get_uuid("Freq") {
            p.network = freq;
        }
        if let Some(craft) = c.get_list("Craft") {
            p.craft = craft
                .iter()
                .map(|t| {
                    t.extract_compound()
                        .and_then(ItemStack::read_item_stack)
                        .unwrap_or_else(|| ItemStack::EMPTY.clone())
                })
                .collect();
        }
        if let Some(promises) = c.get_compound("Promises") {
            p.restocker_promises = RequestPromiseQueue::read_nbt(promises);
        }
        p
    }
}

struct PanelBlockState {
    restocker: bool,
    redraw: bool,
    panels: [PanelData; 4],
    lazy_countdown: i32,
}

impl Default for PanelBlockState {
    fn default() -> Self {
        Self {
            restocker: false,
            redraw: true,
            panels: [
                PanelData::default(),
                PanelData::default(),
                PanelData::default(),
                PanelData::default(),
            ],
            lazy_countdown: 0,
        }
    }
}

/// Create's `FactoryPanelBlockEntity` (`create:factory_panel`).
pub struct FactoryPanelBlockEntity {
    position: BlockPos,
    state: Mutex<PanelBlockState>,
}

impl FactoryPanelBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            state: Mutex::new(PanelBlockState::default()),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        let mut s = be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.restocker = nbt.get_bool("Restocker").unwrap_or(false);
        for slot in PanelSlot::ALL {
            if let Some(panel_nbt) = nbt.get_compound(slot.nbt_name()) {
                s.panels[slot.index()] = PanelData::read_nbt(panel_nbt);
            } else {
                s.panels[slot.index()].active = false;
            }
        }
        drop(s);
        be
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    #[must_use]
    pub fn is_restocker(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restocker
    }

    #[must_use]
    pub fn active_panels(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .panels
            .iter()
            .filter(|p| p.active)
            .count()
    }

    /// `FactoryPanelBlockEntity.addPanel`.
    pub fn add_panel(&self, world: &Arc<World>, slot: PanelSlot, frequency: Uuid) -> bool {
        let active_after = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &mut s.panels[slot.index()];
            if p.active {
                return false;
            }
            p.active = true;
            p.network = frequency;
            s.redraw = true;
            s.panels.iter().filter(|panel| panel.active).count()
        };
        self.sync(world);
        if active_after > 1 {
            world.play_sound_fine(
                Sound::BlockCopperPlace,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                1.0,
                0.8,
            );
        }
        true
    }

    /// `FactoryPanelBlockEntity.removePanel`.
    pub fn remove_panel(&self, world: &Arc<World>, slot: PanelSlot) -> bool {
        let (targets, sources, links) = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &mut s.panels[slot.index()];
            if !p.active {
                return false;
            }
            let targets = std::mem::take(&mut p.targeting);
            let sources: Vec<PanelPos> = std::mem::take(&mut p.targeted_by)
                .into_iter()
                .map(|c| c.from)
                .collect();
            let links = std::mem::take(&mut p.targeted_by_links);
            *p = PanelData::default();
            s.redraw = true;
            (targets, sources, links)
        };
        let self_pos = PanelPos {
            pos: self.position,
            slot,
        };
        disconnect_peers(world, self_pos, &targets, &sources);
        disconnect_support_links(world, self_pos, &links);
        let remaining = self.active_panels();
        if remaining > 0 {
            world.play_sound_fine(
                Sound::BlockCopperBreak,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                1.0,
                0.8,
            );
        }
        self.sync(world);
        true
    }

    /// `FactoryPanelBehaviour.checkForRedstoneInput`: pauses this quadrant when
    /// any linked receiver Redstone Link is receiving a redstone signal.
    pub fn check_for_redstone_input(&self, world: &Arc<World>, slot: PanelSlot) {
        let links = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &s.panels[slot.index()];
            if !p.active {
                return;
            }
            p.targeted_by_links.clone()
        };
        let mut should_power = false;
        for conn in &links {
            if !world.level.is_chunk_loaded(&conn.from.pos.chunk_position()) {
                return;
            }
            if let Some(link) = redstone_link::link_at(world, &conn.from.pos) {
                should_power |= link.should_panel_be_powered();
            } else if displays::display_link_at(world, &conn.from.pos).is_none() {
                return;
            }
        }
        let changed = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &mut s.panels[slot.index()];
            if p.active && p.redstone_powered != should_power {
                p.redstone_powered = should_power;
                p.timer = 1;
                true
            } else {
                false
            }
        };
        if changed {
            self.sync(world);
        }
    }

    /// Called by `PackagerBlockEntity::submit_new_arrivals` when items enter
    /// this Restocker gauge's attached inventory.
    pub(super) fn item_entered_restocker(&self, stack: &ItemStack, amount: i32) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !s.restocker {
            return;
        }
        for p in &mut s.panels {
            if p.active {
                p.restocker_promises.item_entered_system(stack, amount);
            }
        }
    }

    /// `FactoryPanelBlockEntity.getRestockedPackager`.
    fn restocked_packager(&self, world: &Arc<World>) -> Option<Arc<PackagerBlockEntity>> {
        if !self.is_restocker() {
            return None;
        }
        let state = world.get_block_state_id(&self.position);
        let attached_dir = attached_direction(state);
        let behind = self.position.offset(attached_dir.to_offset());
        if !world.level.is_chunk_loaded(&behind.chunk_position()) {
            return None;
        }
        let pkg = packager::packager_at(world, &behind)?;
        (!pkg.is_repackager()).then_some(pkg)
    }

    /// Detects if this factory gauge is attached directly to a `create:packager`
    /// (not a repackager), switching into Restocker mode.
    fn check_restocker(&self, world: &Arc<World>) {
        let state = world.get_block_state_id(&self.position);
        if Block::from_state_id(state).name != FACTORY_GAUGE {
            return;
        }
        let attached_dir = attached_direction(state);
        let behind = self.position.offset(attached_dir.to_offset());
        let is_packager = world.get_block(&behind).name == packager::PACKAGER;
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.restocker != is_packager {
            s.restocker = is_packager;
            s.redraw = true;
            drop(s);
            self.sync(world);
        }
    }

    /// Sets network, filter, count, and target address on `slot`.
    pub fn configure_slot(
        &self,
        world: &Arc<World>,
        slot: PanelSlot,
        network: Option<Uuid>,
        filter_item: Option<ItemStack>,
        count: Option<i32>,
        address: Option<String>,
    ) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &mut s.panels[slot.index()];
        p.active = true;
        if let Some(net) = network {
            p.network = net;
        }
        if let Some(item) = filter_item {
            p.filter = item;
        }
        if let Some(cnt) = count {
            p.count = cnt.max(0);
        }
        if let Some(addr) = address {
            p.recipe_address = addr;
        }
        s.redraw = true;
        drop(s);
        self.sync(world);
    }

    #[expect(clippy::too_many_lines)]
    fn tick_panels(&self, world: &Arc<World>) {
        let world_age = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age;
        stock_link::tick_network_promises(world_age);

        // Lazy check for restocker mode and empty block cleanup every 20 ticks.
        let run_lazy = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.lazy_countdown += 1;
            if s.lazy_countdown >= 20 {
                s.lazy_countdown = 0;
                true
            } else {
                false
            }
        };
        if run_lazy {
            if self.active_panels() == 0 {
                world.set_block_state(
                    &self.position,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
                return;
            }
            self.check_restocker(world);
            for slot in PanelSlot::ALL {
                self.check_for_redstone_input(world, slot);
            }
        }

        let restocker = self.is_restocker();
        let restocker_pkg = if restocker {
            self.restocked_packager(world)
        } else {
            None
        };

        let mut any_changed = false;
        for slot in PanelSlot::ALL {
            let snapshot = {
                let s = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let p = &s.panels[slot.index()];
                if !p.active {
                    continue;
                }
                p.clone()
            };

            let unloaded_links = if restocker {
                i32::from(restocker_pkg.is_none())
            } else {
                stock_link::unloaded_link_count(world, snapshot.network)
            };

            let in_storage = if snapshot.filter.is_empty() {
                0
            } else if restocker {
                restocker_pkg.as_ref().map_or(0, |pkg| {
                    pkg.get_available_items(world)
                        .get_count_of(&snapshot.filter)
                })
            } else {
                stock_link::summary_of_network(world, snapshot.network)
                    .get_count_of(&snapshot.filter)
            };

            let demand = snapshot.demand();
            let expiry = snapshot.expiry_ticks();

            // Tick restocker promises and query promised count.
            let promised = if snapshot.filter.is_empty() {
                0
            } else if restocker {
                let mut s = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let p = &mut s.panels[slot.index()];
                p.restocker_promises.tick();
                if p.force_clear_promises {
                    p.restocker_promises.force_clear(&snapshot.filter);
                    p.timer = GAUGE_TIMER / 2;
                    p.force_clear_promises = false;
                }
                p.restocker_promises
                    .get_total_promised_and_remove_expired(&snapshot.filter, expiry)
                    .0
            } else {
                let force_clear = {
                    let mut s = self
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let p = &mut s.panels[slot.index()];
                    let fc = p.force_clear_promises;
                    if fc {
                        p.force_clear_promises = false;
                        p.timer = GAUGE_TIMER / 2;
                    }
                    fc
                };
                if force_clear {
                    stock_link::force_clear_network_promises(snapshot.network, &snapshot.filter);
                }
                stock_link::get_network_promised(snapshot.network, &snapshot.filter, expiry)
            };

            let should_satisfy = snapshot.filter.is_empty() || in_storage >= demand;
            let should_promise_satisfy =
                snapshot.filter.is_empty() || in_storage + promised >= demand;
            let should_wait = unloaded_links > 0;

            let (should_request, became_satisfied, notify_links) = {
                let mut s = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let p = &mut s.panels[slot.index()];
                let newly_sat = !p.satisfied && should_satisfy && demand > 0;
                let sat_changed = p.satisfied != should_satisfy;
                if p.last_level != in_storage
                    || p.last_promised != promised
                    || p.last_unloaded_links != unloaded_links
                    || sat_changed
                    || p.promised_satisfied != should_promise_satisfy
                    || p.waiting != should_wait
                {
                    p.last_level = in_storage;
                    p.last_promised = promised;
                    p.last_unloaded_links = unloaded_links;
                    p.satisfied = should_satisfy;
                    p.promised_satisfied = should_promise_satisfy;
                    p.waiting = should_wait;
                    any_changed = true;
                }
                let can_req = (restocker || !p.targeted_by.is_empty())
                    && !p.filter.is_empty()
                    && demand > 0
                    && !should_satisfy
                    && !should_promise_satisfy
                    && !should_wait
                    && !p.redstone_powered;
                let mut fire = false;
                if can_req {
                    if p.timer > 0 {
                        p.timer = p.timer.min(GAUGE_TIMER) - 1;
                    } else {
                        p.timer = GAUGE_TIMER;
                        fire = !p.recipe_address.trim().is_empty();
                    }
                }
                let links = (sat_changed && !p.targeted_by_links.is_empty())
                    .then(|| p.targeted_by_links.clone());
                (fire, newly_sat, links)
            };

            if became_satisfied {
                world.play_sound_fine(
                    Sound::BlockNoteBlockChime,
                    SoundCategory::Blocks,
                    &self.position.to_centered_f64(),
                    0.075,
                    1.0,
                );
                world.play_sound_fine(
                    Sound::BlockNoteBlockBell,
                    SoundCategory::Blocks,
                    &self.position.to_centered_f64(),
                    0.125,
                    0.575,
                );
            }

            if let Some(links) = notify_links {
                notify_redstone_outputs(world, &links);
            }

            if should_request {
                if restocker {
                    self.try_restock(
                        world,
                        slot,
                        restocker_pkg.as_ref(),
                        in_storage,
                        promised,
                        demand,
                    );
                } else {
                    self.try_recipe_request(world, slot);
                }
                any_changed = true;
            }
        }

        if any_changed {
            self.sync(world);
        }
    }

    fn try_restock(
        &self,
        world: &Arc<World>,
        slot: PanelSlot,
        restocker_pkg: Option<&Arc<PackagerBlockEntity>>,
        in_storage: i32,
        promised: i32,
        demand: i32,
    ) {
        let Some(pkg) = restocker_pkg else {
            return;
        };
        let (network, filter_item, address) = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &s.panels[slot.index()];
            (p.network, p.filter.clone(), p.recipe_address.clone())
        };
        if filter_item.is_empty() {
            return;
        }
        let self_pos = PanelPos {
            pos: self.position,
            slot,
        };
        let ignored = pkg.target_inventory_key(world);
        let available = stock_link::summary_of_network_ignoring(world, network, ignored)
            .get_count_of(&filter_item);
        if available <= 0 {
            send_panel_effect(world, self_pos, self_pos, false);
            return;
        }
        let max_order = i32::from(filter_item.get_max_stack_size().max(1)) * 9;
        let needed = (demand - promised - in_storage)
            .clamp(0, max_order)
            .min(available);
        if needed <= 0 {
            return;
        }
        let order = [BigItemStack::new(filter_item.copy_with_count(1), needed)];
        let ctx = package::simple_order_context(&order);
        send_panel_effect(world, self_pos, self_pos, true);
        if stock_link::broadcast_package_request_ignoring(
            world,
            network,
            RequestType::Restock,
            &order,
            Some(ctx),
            ignored,
            &address,
        ) {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.panels[slot.index()]
                .restocker_promises
                .add(&filter_item, needed);
        }
    }

    #[expect(clippy::too_many_lines)]
    fn try_recipe_request(&self, world: &Arc<World>, slot: PanelSlot) {
        struct ItemConnections {
            item: ItemStack,
            total_amount: i32,
            sources: Vec<PanelPos>,
        }

        let (panel_net, targeted_by, filter_item, output_count, address, craft) = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &s.panels[slot.index()];
            (
                p.network,
                p.targeted_by.clone(),
                p.filter.clone(),
                p.recipe_output,
                p.recipe_address.clone(),
                p.craft.clone(),
            )
        };
        let to_pos = PanelPos {
            pos: self.position,
            slot,
        };

        // Consolidate incoming connections per (network, item) just like
        // `FactoryPanelBehaviour.tickRequests`.
        let mut consolidated: HashMap<Uuid, Vec<ItemConnections>> = HashMap::new();
        for conn in &targeted_by {
            let Some(src_be) = panel_at(world, &conn.from.pos) else {
                return;
            };
            let (src_active, src_net, src_item) = {
                let s = src_be
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let sp = &s.panels[conn.from.slot.index()];
                (sp.active, sp.network, sp.filter.clone())
            };
            if !src_active {
                return;
            }
            let group = consolidated.entry(src_net).or_default();
            if let Some(existing) = group
                .iter_mut()
                .find(|entry| entry.item.are_items_and_components_equal(&src_item))
            {
                existing.total_amount += conn.amount;
                existing.sources.push(conn.from);
            } else {
                group.push(ItemConnections {
                    item: src_item,
                    total_amount: conn.amount,
                    sources: vec![conn.from],
                });
            }
        }

        let mut failed = false;
        let mut to_request: HashMap<Uuid, Vec<BigItemStack>> = HashMap::new();
        for (net, entries) in &consolidated {
            let summary = stock_link::summary_of_network(world, *net);
            for entry in entries {
                let ok = entry.total_amount > 0
                    && !entry.item.is_empty()
                    && summary.get_count_of(&entry.item) >= entry.total_amount;
                for &from in &entry.sources {
                    send_panel_effect(world, from, to_pos, ok);
                }
                if ok {
                    to_request.entry(*net).or_default().push(BigItemStack::new(
                        entry.item.copy_with_count(1),
                        entry.total_amount,
                    ));
                } else {
                    failed = true;
                }
            }
        }
        if failed || to_request.is_empty() {
            return;
        }

        let craft_pattern: Vec<BigItemStack> = craft
            .iter()
            .map(|stack| {
                if stack.is_empty() {
                    BigItemStack::new(ItemStack::EMPTY.clone(), 1)
                } else {
                    BigItemStack::new(stack.copy_with_count(1), 1)
                }
            })
            .collect();
        let craft_opt = (!craft_pattern.is_empty()).then_some(craft_pattern.as_slice());

        // Plan all network batches first so we verify every target packager is
        // not too busy before dispatching any packages (`FactoryPanelBehaviour.tickRequests`).
        let mut planned_batches = Vec::with_capacity(to_request.len());
        for (net, stacks) in &to_request {
            let order_ctx = package::order_context_with_crafts(stacks, craft_opt);
            let planned = stock_link::plan_package_request_ignoring(
                world,
                *net,
                stacks,
                Some(order_ctx),
                None,
                &address,
            );
            if planned.is_empty() || planned.any_too_busy_for(RequestType::Restock) {
                return;
            }
            planned_batches.push(planned);
        }
        for planned in planned_batches {
            planned.execute(world);
        }
        if !filter_item.is_empty() {
            stock_link::add_network_promise(panel_net, &filter_item, output_count);
        }
    }

    fn open_set_item_menu(self: &Arc<Self>, player: &Player, slot: PanelSlot) {
        let Some(menu_id) = mods::menu_type_id(SET_ITEM_MENU) else {
            return;
        };
        let ghost = Arc::new(SlotBuffer::new(1));
        let cur = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .panels[slot.index()]
        .filter
        .clone();
        ghost.set_stack(0, cur);
        let factory = SetItemScreenFactory {
            panel: Arc::downgrade(self),
            world: Arc::downgrade(&player.world()),
            slot,
            ghost,
        };
        let mut extra = Vec::with_capacity(12);
        let panel_pos = PanelPos {
            pos: self.position,
            slot,
        };
        if panel_pos.encode(&mut extra) {
            let _ = player.open_modded_screen(&factory, menu_id, &extra, Some(self.position));
        }
    }

    fn write_data(&self, nbt: &mut NbtCompound, client_packet: bool) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_bool("Restocker", s.restocker);
        for slot in PanelSlot::ALL {
            let p = &s.panels[slot.index()];
            if p.active {
                nbt.put_compound(slot.nbt_name(), p.write_nbt(s.restocker, client_packet));
            }
        }
        if client_packet && s.redraw {
            let mut marker = NbtCompound::new();
            marker.put_bool("marker", true);
            nbt.put_compound("Redraw", marker);
            s.redraw = false;
        }
    }
}

impl BlockEntity for FactoryPanelBlockEntity {
    fn resource_location(&self) -> &'static str {
        FACTORY_PANEL_BE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tick_panels(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_data(nbt, false);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_data(&mut nbt, true);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let (active_count, to_disconnect) = {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut count = 0usize;
            let mut list = Vec::new();
            for slot in PanelSlot::ALL {
                let p = &mut s.panels[slot.index()];
                if p.active {
                    count += 1;
                    let targets = std::mem::take(&mut p.targeting);
                    let sources: Vec<PanelPos> = std::mem::take(&mut p.targeted_by)
                        .into_iter()
                        .map(|c| c.from)
                        .collect();
                    let links = std::mem::take(&mut p.targeted_by_links);
                    list.push((slot, targets, sources, links));
                }
            }
            (count, list)
        };
        for (slot, targets, sources, links) in to_disconnect {
            let self_pos = PanelPos {
                pos: *position,
                slot,
            };
            disconnect_peers(world, self_pos, &targets, &sources);
            disconnect_support_links(world, self_pos, &links);
        }
        // `FactoryPanelBlockEntity.destroy`: drop extra gauges beyond the 1st.
        if active_count > 1
            && let Some(item) = Item::from_registry_key(FACTORY_GAUGE)
        {
            world.drop_stack_at(
                position.to_centered_f64(),
                Vector3::default(),
                ItemStack::new((active_count - 1) as u8, item),
            );
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn disconnect_peers(
    world: &Arc<World>,
    self_pos: PanelPos,
    targets: &[PanelPos],
    sources: &[PanelPos],
) {
    for &src in sources {
        if let Some(other) = panel_at(world, &src.pos) {
            let mut os = other
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            os.panels[src.slot.index()]
                .targeting
                .retain(|&t| t != self_pos);
            drop(os);
            other.sync(world);
        }
    }
    for &dst in targets {
        if let Some(other) = panel_at(world, &dst.pos) {
            let mut os = other
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            os.panels[dst.slot.index()]
                .targeted_by
                .retain(|c| c.from != self_pos);
            drop(os);
            other.sync(world);
        }
    }
}

fn disconnect_support_links(world: &Arc<World>, self_pos: PanelPos, links: &[PanelConnection]) {
    let slot_name = self_pos.slot.nbt_name();
    for conn in links {
        if !world.level.is_chunk_loaded(&conn.from.pos.chunk_position()) {
            continue;
        }
        if let Some(link) = redstone_link::link_at(world, &conn.from.pos) {
            link.disconnect_gauge(world, self_pos.pos, slot_name);
        } else if let Some(dlink) = displays::display_link_at(world, &conn.from.pos) {
            dlink.disconnect_gauge(world, self_pos.pos, slot_name);
        }
    }
}

fn connect_support_links(world: &Arc<World>, self_pos: PanelPos, links: &[PanelConnection]) {
    let slot_name = self_pos.slot.nbt_name();
    for conn in links {
        if !world.level.is_chunk_loaded(&conn.from.pos.chunk_position()) {
            continue;
        }
        if let Some(link) = redstone_link::link_at(world, &conn.from.pos) {
            link.connect_gauge(world, self_pos.pos, slot_name);
        } else if let Some(dlink) = displays::display_link_at(world, &conn.from.pos) {
            dlink.connect_gauge(world, self_pos.pos, slot_name);
        }
    }
}

/// `FactoryPanelBehaviour.notifyRedstoneOutputs`: notifies connected
/// transmitter Redstone Links and Display Links when a gauge's state changes.
fn notify_redstone_outputs(world: &Arc<World>, links: &[PanelConnection]) {
    for conn in links {
        if !world.level.is_chunk_loaded(&conn.from.pos.chunk_position()) {
            continue;
        }
        if let Some(link) = redstone_link::link_at(world, &conn.from.pos) {
            if link.is_transmitter() {
                link.update_transmitted_signal(world);
            }
        } else if let Some(dlink) = displays::display_link_at(world, &conn.from.pos) {
            dlink.update_gathered_data(world);
        }
    }
}

/// Tristate status of a factory gauge queried by a transmitter Redstone Link
/// (`FactoryPanelSupportBehaviour.shouldBePoweredTristate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPowerCheck {
    Unloaded,
    Missing,
    Powered,
    Unpowered,
}

/// Queries whether `(pos, slot_name)` should power a linked transmitter Redstone Link.
#[must_use]
pub fn check_panel_power(world: &World, pos: &BlockPos, slot_name: &str) -> PanelPowerCheck {
    if !world.level.is_chunk_loaded(&pos.chunk_position()) {
        return PanelPowerCheck::Unloaded;
    }
    let Some(slot) = PanelSlot::from_name(slot_name) else {
        return PanelPowerCheck::Missing;
    };
    let Some(be) = panel_at(world, pos) else {
        return PanelPowerCheck::Missing;
    };
    let s = be
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let p = &s.panels[slot.index()];
    if !p.active {
        return PanelPowerCheck::Missing;
    }
    if p.satisfied && p.count != 0 {
        PanelPowerCheck::Powered
    } else {
        PanelPowerCheck::Unpowered
    }
}

/// Called by `RedstoneLinkBlockEntity` when a receiver's signal or mode changes.
pub fn notify_gauges_redstone_changed(world: &Arc<World>, gauges: &[(BlockPos, String)]) {
    for (pos, slot_name) in gauges {
        if !world.level.is_chunk_loaded(&pos.chunk_position()) {
            continue;
        }
        let Some(slot) = PanelSlot::from_name(slot_name) else {
            continue;
        };
        if let Some(be) = panel_at(world, pos) {
            be.check_for_redstone_input(world, slot);
        }
    }
}

/// Called by `RedstoneLinkBlockEntity` / `DisplayLinkBlockEntity` when broken.
pub fn on_support_link_destroyed(
    world: &Arc<World>,
    link_pos: BlockPos,
    gauges: &[(BlockPos, String)],
) {
    for (pos, slot_name) in gauges {
        if !world.level.is_chunk_loaded(&pos.chunk_position()) {
            continue;
        }
        let Some(slot) = PanelSlot::from_name(slot_name) else {
            continue;
        };
        if let Some(be) = panel_at(world, pos) {
            let changed = {
                let mut s = be
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let p = &mut s.panels[slot.index()];
                let before = p.targeted_by_links.len();
                p.targeted_by_links.retain(|c| c.from.pos != link_pos);
                p.targeted_by_links.len() != before
            };
            if changed {
                be.check_for_redstone_input(world, slot);
                be.sync(world);
            }
        }
    }
}

/// `FactoryGaugeDisplaySource.createEntry`: formats one gauge quadrant's status
/// for a linked Display Link.
#[must_use]
pub fn format_gauge_display_line(world: &World, pos: &BlockPos, slot_name: &str) -> Option<String> {
    if !world.level.is_chunk_loaded(&pos.chunk_position()) {
        return None;
    }
    let slot = PanelSlot::from_name(slot_name)?;
    let be = panel_at(world, pos)?;
    let s = be
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let p = &s.panels[slot.index()];
    if !p.active || p.filter.is_empty() {
        return None;
    }
    let demand = p.demand();
    let symbol = if demand == 0 {
        " "
    } else if p.satisfied {
        "✔"
    } else if p.last_promised != 0 {
        "↑"
    } else {
        "▪"
    };
    let name = p
        .filter
        .item
        .registry_key
        .split(':')
        .next_back()
        .unwrap_or(p.filter.item.registry_key)
        .replace('_', " ");
    Some(format!("{} {symbol} {name}", p.last_level))
}

struct SetItemScreenHandler {
    panel: Weak<FactoryPanelBlockEntity>,
    world: Weak<World>,
    slot: PanelSlot,
    ghost: Arc<SlotBuffer>,
    behaviour: ScreenHandlerBehaviour,
}

impl ScreenHandler for SetItemScreenHandler {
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

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, _slot_index: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        let ghost = Arc::clone(&self.ghost);
        let _ = handle_ghost_slot_click(
            self,
            &ghost,
            36,
            1,
            None,
            slot_index,
            button,
            action_type,
            player,
            |stack| !filter::is_filter_item(stack),
        );
    }

    /// `FactoryPanelSetItemMenu.saveData`: persist ghost slot filter on menu close.
    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        let (Some(panel), Some(world)) = (self.panel.upgrade(), self.world.upgrade()) else {
            return;
        };
        let stack = self.ghost.stack_in_slot(0);
        if filter::is_filter_item(&stack) {
            play_deny_sound(&world, &panel.position);
            if let Some(p) = player.as_any().downcast_ref::<Player>() {
                p.send_system_message_raw(
                    &TextComponent::translate("create.logistics.filter.invalid_item", []),
                    true,
                );
            }
            return;
        }
        let item = if stack.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            stack.copy_with_count(1)
        };
        panel.configure_slot(&world, self.slot, None, Some(item), None, None);
        world.play_sound_fine(
            Sound::EntityItemFrameAddItem,
            SoundCategory::Blocks,
            &panel.position.to_centered_f64(),
            0.25,
            0.1,
        );
    }
}

struct SetItemScreenFactory {
    panel: Weak<FactoryPanelBlockEntity>,
    world: Weak<World>,
    slot: PanelSlot,
    ghost: Arc<SlotBuffer>,
}

impl ScreenHandlerFactory for SetItemScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let mut handler = SetItemScreenHandler {
            panel: self.panel.clone(),
            world: self.world.clone(),
            slot: self.slot,
            ghost: Arc::clone(&self.ghost),
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
        };
        for row in 0..3 {
            for col in 0..9 {
                let idx = col + row * 9 + 9;
                handler.add_slot(Arc::new(NormalSlot::new(
                    Arc::clone(player_inventory) as Arc<dyn Inventory>,
                    idx,
                )));
            }
        }
        for col in 0..9 {
            handler.add_slot(Arc::new(NormalSlot::new(
                Arc::clone(player_inventory) as Arc<dyn Inventory>,
                col,
            )));
        }
        handler.add_slot(Arc::new(GhostSlot::new(
            Arc::clone(&self.ghost) as Arc<dyn Inventory>,
            0,
        )));
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::text("Factory Gauge".to_owned())
    }
}

/// Handles `create:submit_ghost_item` if the player has `FactoryPanelSetItemMenu` open.
pub(super) fn try_handle_ghost_item(player: &Arc<Player>, item: &ItemStack, slot: i32) -> bool {
    if slot != 0 || filter::is_filter_item(item) {
        return false;
    }
    let handler_arc = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let target = {
        let guard = handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(screen) = guard.as_any().downcast_ref::<SetItemScreenHandler>() else {
            return false;
        };
        screen.ghost.set_stack(0, item.copy_with_count(1));
        (screen.panel.upgrade(), screen.slot)
    };
    if let (Some(panel), panel_slot) = target {
        panel.configure_slot(
            &player.world(),
            panel_slot,
            None,
            Some(item.copy_with_count(1)),
            None,
            None,
        );
    }
    true
}

pub(super) fn try_clear_ghost_menu(player: &Arc<Player>) {
    let handler_arc = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let target = {
        let guard = handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_any()
            .downcast_ref::<SetItemScreenHandler>()
            .map(|screen| {
                screen.ghost.clear();
                (screen.panel.upgrade(), screen.slot)
            })
    };
    if let Some((Some(panel), panel_slot)) = target {
        panel.configure_slot(
            &player.world(),
            panel_slot,
            None,
            Some(ItemStack::EMPTY.clone()),
            None,
            None,
        );
    }
}

fn send_panel_effect(world: &World, from: PanelPos, to: PanelPos, success: bool) {
    let mut buf = Vec::with_capacity(24);
    if !from.encode(&mut buf) || !to.encode(&mut buf) || buf.write_bool(success).is_err() {
        return;
    }
    let packet = CCustomPayload::new(FACTORY_PANEL_EFFECT, &buf);
    let center = to.pos.to_centered_f64();
    for player in world.players.load().iter() {
        let at = player.get_entity().pos.load();
        let distance_sq =
            (at.x - center.x).powi(2) + (at.y - center.y).powi(2) + (at.z - center.z).powi(2);
        if distance_sq > 64.0 * 64.0 {
            continue;
        }
        let ClientPlatform::Java(client) = &*player.client;
        if client.has_mod_channel(FACTORY_PANEL_EFFECT)
            && let Ok(bytes) = client.serialize_packet(&packet)
        {
            client.try_enqueue_packet(bytes);
        }
    }
}

fn play_deny_sound(world: &World, pos: &BlockPos) {
    world.play_sound_fine(
        Sound::BlockNoteBlockBass,
        SoundCategory::Blocks,
        &pos.to_centered_f64(),
        1.0,
        0.5,
    );
}

/// C2S `FactoryPanelConfigurationPacket` (`create:configure_factory_panel`).
#[expect(clippy::too_many_lines)]
pub fn handle_configure(player: &Arc<Player>, data: &[u8]) {
    let mut rest = data;
    let Some(panel_pos) = PanelPos::decode(&mut rest) else {
        return;
    };
    let Ok(addr_len) = VarInt::decode(&mut rest) else {
        return;
    };
    let Ok(addr_len) = usize::try_from(addr_len.0) else {
        return;
    };
    if addr_len > 256 || rest.len() < addr_len {
        return;
    }
    let Ok(address) = std::str::from_utf8(&rest[..addr_len]) else {
        return;
    };
    let address = address.to_owned();
    rest = &rest[addr_len..];

    let Ok(map_len) = VarInt::decode(&mut rest) else {
        return;
    };
    let Ok(map_len) = usize::try_from(map_len.0) else {
        return;
    };
    if map_len > 64 {
        return;
    }
    let mut input_amounts = Vec::with_capacity(map_len);
    for _ in 0..map_len {
        let Some(from) = PanelPos::decode(&mut rest) else {
            return;
        };
        let Some(bytes) = rest.get(..4) else {
            return;
        };
        let Ok(arr): Result<[u8; 4], _> = bytes.try_into() else {
            return;
        };
        rest = &rest[4..];
        input_amounts.push((from, i32::from_be_bytes(arr)));
    }

    let Ok(craft_len) = VarInt::decode(&mut rest) else {
        return;
    };
    let Ok(craft_len) = usize::try_from(craft_len.0) else {
        return;
    };
    if craft_len > 16 {
        return;
    }
    let mut craft = Vec::with_capacity(craft_len);
    for _ in 0..craft_len {
        let Ok(item) = ItemStackSerializer::read(&mut rest) else {
            return;
        };
        craft.push(item.to_stack());
    }

    let Ok(output_amount) = VarInt::decode(&mut rest) else {
        return;
    };
    let Ok(promise_interval) = VarInt::decode(&mut rest) else {
        return;
    };
    let Some((&has_remove, after)) = rest.split_first() else {
        return;
    };
    rest = after;
    let remove_conn = if has_remove != 0 {
        let Some(pos) = PanelPos::decode(&mut rest) else {
            return;
        };
        Some(pos)
    } else {
        None
    };
    let Some(&clear_promises) = rest.first() else {
        return;
    };
    let Some(&reset) = rest.get(1) else {
        return;
    };
    // 10th wire field in Create 6.0.10: `redstoneReset`.
    let redstone_reset = rest.get(2).copied().unwrap_or(0);

    if player.is_spectator() || !player.may_build() {
        return;
    }
    let world = player.world();
    if !world.level.is_chunk_loaded(&panel_pos.pos.chunk_position())
        || !world.block_within_reach(player, &panel_pos.pos, 20.0)
    {
        return;
    }
    let Some(be) = panel_at(&world, &panel_pos.pos) else {
        return;
    };

    let (reset_peers, disconnected_links, live_links) = {
        let mut s = be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &mut s.panels[panel_pos.slot.index()];
        p.recipe_address = if reset != 0 { String::new() } else { address };
        p.recipe_output = if reset != 0 {
            1
        } else {
            output_amount.0.max(1)
        };
        p.promise_clearing_interval = if reset != 0 { -1 } else { promise_interval.0 };
        p.craft = if reset != 0 { Vec::new() } else { craft };
        if reset != 0 {
            let targets = std::mem::take(&mut p.targeting);
            let sources: Vec<PanelPos> = std::mem::take(&mut p.targeted_by)
                .into_iter()
                .map(|c| c.from)
                .collect();
            let links = std::mem::take(&mut p.targeted_by_links);
            p.force_clear_promises = true;
            p.filter = ItemStack::EMPTY.clone();
            p.count = 0;
            p.redstone_powered = false;
            s.redraw = true;
            (Some((targets, sources)), links, Vec::new())
        } else if redstone_reset != 0 {
            let links = std::mem::take(&mut p.targeted_by_links);
            p.redstone_powered = false;
            (None, links, Vec::new())
        } else {
            if clear_promises != 0 {
                p.force_clear_promises = true;
            }
            for (from, amt) in input_amounts {
                if let Some(conn) = p.targeted_by.iter_mut().find(|c| c.from == from) {
                    conn.amount = amt.max(0);
                }
            }
            if let Some(rem) = remove_conn {
                p.targeted_by.retain(|c| c.from != rem);
            }
            (None, Vec::new(), p.targeted_by_links.clone())
        }
    };
    if let Some((targets, sources)) = reset_peers {
        disconnect_peers(&world, panel_pos, &targets, &sources);
    }
    if !disconnected_links.is_empty() {
        disconnect_support_links(&world, panel_pos, &disconnected_links);
    }
    if let Some(rem) = remove_conn
        && reset == 0
        && redstone_reset == 0
        && let Some(other) = panel_at(&world, &rem.pos)
    {
        let mut os = other
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        os.panels[rem.slot.index()]
            .targeting
            .retain(|&t| t != panel_pos);
        drop(os);
        other.sync(&world);
    }
    if !live_links.is_empty() {
        notify_redstone_outputs(&world, &live_links);
    }
    be.sync(&world);
}

/// C2S `FactoryPanelConnectionPacket` (`create:connect_factory_panel`).
pub fn handle_connect(player: &Arc<Player>, data: &[u8]) {
    let mut rest = data;
    let Some(from_pos) = PanelPos::decode(&mut rest) else {
        return;
    };
    let Some(to_pos) = PanelPos::decode(&mut rest) else {
        return;
    };
    let Some(&relocate) = rest.first() else {
        return;
    };
    if player.is_spectator() || !player.may_build() || from_pos == to_pos {
        return;
    }
    let world = player.world();
    if !world.level.is_chunk_loaded(&to_pos.pos.chunk_position())
        || !world.block_within_reach(player, &to_pos.pos, 40.0)
    {
        return;
    }
    if relocate != 0 {
        // In `FactoryPanelConnectionPacket.applySettings`: `toPos` is the
        // existing panel being relocated, and `fromPos` is the destination.
        relocate_panel(player, &world, to_pos, from_pos);
        return;
    }
    let Some(to_be) = panel_at(&world, &to_pos.pos) else {
        return;
    };

    // `FactoryPanelBehaviour.addConnection`: support links (Redstone Link /
    // Display Link) can connect to any active gauge, including Restockers.
    let rlink = redstone_link::link_at(&world, &from_pos.pos);
    let dlink = displays::display_link_at(&world, &from_pos.pos);
    if rlink.is_some() || dlink.is_some() {
        let conn = PanelConnection {
            from: from_pos,
            amount: 1,
            arrow_bending: -1,
        };
        let connected = {
            let mut ts = to_be
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let tp = &mut ts.panels[to_pos.slot.index()];
            if tp.active {
                tp.targeted_by_links.retain(|c| c.from.pos != from_pos.pos);
                tp.targeted_by_links.push(conn);
                true
            } else {
                false
            }
        };
        if !connected {
            return;
        }
        let slot_name = to_pos.slot.nbt_name();
        if let Some(link) = rlink {
            link.connect_gauge(&world, to_pos.pos, slot_name);
        } else if let Some(link) = dlink {
            link.connect_gauge(&world, to_pos.pos, slot_name);
        }
        to_be.check_for_redstone_input(&world, to_pos.slot);
        notify_redstone_outputs(&world, &[conn]);
        to_be.sync(&world);
        return;
    }

    let Some(from_be) = panel_at(&world, &from_pos.pos) else {
        return;
    };
    let mut ts = to_be
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ts.restocker {
        return;
    }
    let tp = &mut ts.panels[to_pos.slot.index()];
    if !tp.active || tp.targeted_by.len() >= 9 || tp.targeted_by.iter().any(|c| c.from == from_pos)
    {
        return;
    }
    tp.targeted_by.push(PanelConnection {
        from: from_pos,
        amount: 1,
        arrow_bending: -1,
    });
    drop(ts);
    let mut fs = from_be
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fp = &mut fs.panels[from_pos.slot.index()];
    if fp.active && !fp.targeting.contains(&to_pos) {
        fp.targeting.push(to_pos);
    }
    drop(fs);
    from_be.sync(&world);
    to_be.sync(&world);
}

/// `FactoryPanelBehaviour.moveTo`: relocates `old_pos` to `new_pos`.
#[expect(clippy::too_many_lines)]
fn relocate_panel(player: &Arc<Player>, world: &Arc<World>, old_pos: PanelPos, new_pos: PanelPos) {
    if !world.level.is_chunk_loaded(&new_pos.pos.chunk_position())
        || !world.is_in_build_limit(new_pos.pos)
    {
        return;
    }
    let Some(old_be) = panel_at(world, &old_pos.pos) else {
        return;
    };
    let old_state = world.get_block_state_id(&old_pos.pos);
    let existing_state = world.get_block_state_id(&new_pos.pos);
    let existing_block = Block::from_state_id(existing_state);
    let is_other_gauge = existing_block.name == FACTORY_GAUGE;
    if existing_block.id != Block::AIR.id && !is_other_gauge {
        return;
    }
    if is_other_gauge && existing_state != old_state {
        return;
    }
    if let Some(dest_be) = panel_at(world, &new_pos.pos)
        && dest_be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .panels[new_pos.slot.index()]
        .active
    {
        return;
    }

    let moved = {
        let s = old_be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &s.panels[old_pos.slot.index()];
        if !p.active {
            return;
        }
        let within_24 = |a: BlockPos, b: BlockPos| {
            let dx = f64::from(a.0.x - b.0.x);
            let dy = f64::from(a.0.y - b.0.y);
            let dz = f64::from(a.0.z - b.0.z);
            dx * dx + dy * dy + dz * dz < 24.0 * 24.0
        };
        if p.targeted_by_links
            .iter()
            .any(|c| !within_24(c.from.pos, new_pos.pos))
            || p.targeted_by
                .iter()
                .any(|c| !within_24(c.from.pos, new_pos.pos))
            || p.targeting.iter().any(|t| !within_24(t.pos, new_pos.pos))
        {
            return;
        }
        p.clone()
    };

    if !is_other_gauge {
        world.set_block_state(&new_pos.pos, old_state, BlockFlags::NOTIFY_ALL);
        if world.get_block_entity(&new_pos.pos).is_none() {
            world.add_block_entity(Arc::new(FactoryPanelBlockEntity::new(new_pos.pos)));
        }
    }
    let Some(new_be) = panel_at(world, &new_pos.pos) else {
        return;
    };
    disconnect_support_links(world, old_pos, &moved.targeted_by_links);
    {
        let mut ns = new_be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ns.panels[new_pos.slot.index()] = moved.clone();
        ns.redraw = true;
    };
    {
        let mut os = old_be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        os.panels[old_pos.slot.index()] = PanelData::default();
        os.redraw = true;
    };
    for &target in &moved.targeting {
        if let Some(tbe) = panel_at(world, &target.pos) {
            let mut ts = tbe
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(conn) = ts.panels[target.slot.index()]
                .targeted_by
                .iter_mut()
                .find(|c| c.from == old_pos)
            {
                conn.from = new_pos;
            }
            drop(ts);
            tbe.sync(world);
        }
    }
    for conn in &moved.targeted_by {
        if let Some(sbe) = panel_at(world, &conn.from.pos) {
            let mut ss = sbe
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let list = &mut ss.panels[conn.from.slot.index()].targeting;
            list.retain(|&t| t != old_pos);
            if !list.contains(&new_pos) {
                list.push(new_pos);
            }
            drop(ss);
            sbe.sync(world);
        }
    }
    connect_support_links(world, new_pos, &moved.targeted_by_links);
    new_be.check_restocker(world);
    new_be.check_for_redstone_input(world, new_pos.slot);
    new_be.sync(world);
    old_be.sync(world);
    player.send_system_message_raw(
        &TextComponent::translate("create.factory_panel.relocated", []),
        true,
    );
    world.play_sound_fine(
        Sound::BlockCopperBreak,
        SoundCategory::Blocks,
        &new_pos.pos.to_centered_f64(),
        1.0,
        1.0,
    );
}

#[must_use]
pub fn panel_at(world: &World, pos: &BlockPos) -> Option<Arc<FactoryPanelBlockEntity>> {
    inventory::downcast_block_entity(&world.get_block_entity(pos)?)
}

/// `FactoryPanelBlock.connectedDirection`: the face the gauge points away from
/// its support block (`Up` on floor, `Down` on ceiling, `facing` on wall).
#[must_use]
pub fn connected_direction(state: BlockStateId) -> Option<BlockDirection> {
    if Block::from_state_id(state).name != FACTORY_GAUGE {
        return None;
    }
    match mods::state_prop(state, "face") {
        Some("floor") => Some(BlockDirection::Up),
        Some("ceiling") => Some(BlockDirection::Down),
        Some("wall") => crate::mods::create::decoration::facing_of(state),
        _ => None,
    }
}

/// The direction pointing INTO the support block behind the gauge.
fn attached_direction(state: BlockStateId) -> BlockDirection {
    connected_direction(state).map_or(BlockDirection::North, |dir| dir.opposite())
}

/// `FactoryPanelBlock.canAttachLenient`: any block with a non-empty collision
/// shape can support a factory gauge.
fn can_attach_lenient(world: &World, pos: BlockPos, support_dir: BlockDirection) -> bool {
    let support = pos.offset(support_dir.to_offset());
    world
        .get_block_state(&support)
        .get_block_collision_shapes()
        .next()
        .is_some()
}

/// `FactoryPanelBlock.getStateForPlacement` blockstate properties.
fn placement_state(
    block: &Block,
    clicked_face: BlockDirection,
    player_facing: BlockDirection,
    waterlogged: bool,
) -> BlockStateId {
    // Vanilla `FaceAttachedHorizontalDirectionalBlock` uses `player_facing`
    // (`getHorizontalDirection()`) for floor and ceiling; `FactoryPanelBlock`
    // flips `FLOOR` to `player_facing.opposite()` so gauges face the player.
    let (face, facing) = match clicked_face {
        BlockDirection::Up => ("floor", player_facing.opposite()),
        BlockDirection::Down => ("ceiling", player_facing),
        horiz => ("wall", horiz),
    };
    set_props(
        block,
        block.default_state.id,
        &[
            ("face", face),
            ("facing", direction_name(facing)),
            ("powered", "false"),
            ("waterlogged", bool_str(waterlogged)),
        ],
    )
}

/// `AngleHelper.horizontalAngle` in degrees (`South = 0, East = 90, North = 180, West = 270`).
const fn horizontal_angle_deg(dir: BlockDirection) -> f64 {
    match dir {
        BlockDirection::East => 90.0,
        BlockDirection::North => 180.0,
        BlockDirection::West => 270.0,
        _ => 0.0,
    }
}

/// `VecHelper.rotateCentered` around X or Y axis by `deg` degrees.
fn rotate_centered_x(v: (f64, f64, f64), deg: f64) -> (f64, f64, f64) {
    let rad = deg * (PI / 180.0);
    let (s, c) = rad.sin_cos();
    let (dx, dy, dz) = (v.0 - 0.5, v.1 - 0.5, v.2 - 0.5);
    (dx + 0.5, dy * c - dz * s + 0.5, dy * s + dz * c + 0.5)
}

fn rotate_centered_y(v: (f64, f64, f64), deg: f64) -> (f64, f64, f64) {
    let rad = deg * (PI / 180.0);
    let (s, c) = rad.sin_cos();
    let (dx, dy, dz) = (v.0 - 0.5, v.1 - 0.5, v.2 - 0.5);
    (dx * c + dz * s + 0.5, dy + 0.5, -dx * s + dz * c + 0.5)
}

/// `FactoryPanelBlock.getTargetedSlot`: maps a block-local click position
/// (`[0, 1]^3`) on `state` to the closest quadrant slot.
#[must_use]
pub fn get_targeted_slot_local(state: BlockStateId, local_click: Vector3<f64>) -> PanelSlot {
    let face = mods::state_prop(state, "face").unwrap_or("floor");
    let facing = crate::mods::create::decoration::facing_of(state).unwrap_or(BlockDirection::South);
    let x_rot = match face {
        "ceiling" => 90.0,
        "floor" => -90.0,
        _ => 0.0,
    };
    let y_rot = if face == "ceiling" { 180.0 } else { 0.0 } + horizontal_angle_deg(facing);
    let mut best_dist = f64::MAX;
    let mut best_slot = PanelSlot::BottomLeft;
    for slot in PanelSlot::ALL {
        let (x_off, y_off) = slot.xy_offset();
        let mut v = (
            0.25 + f64::from(x_off) * 0.5,
            0.0,
            0.25 + f64::from(y_off) * 0.5,
        );
        v = rotate_centered_y(v, 180.0);
        v = rotate_centered_x(v, x_rot + 90.0);
        v = rotate_centered_y(v, y_rot);
        let dx = v.0 - local_click.x;
        let dy = v.1 - local_click.y;
        let dz = v.2 - local_click.z;
        let dist = dx * dx + dy * dy + dz * dz;
        if dist <= best_dist {
            best_dist = dist;
            best_slot = slot;
        }
    }
    best_slot
}

/// `FactoryPanelBlockItem.place`: handles placing a tuned `create:factory_gauge`
/// onto a support block or adding a quadrant onto an existing factory gauge.
#[expect(clippy::too_many_lines)]
pub(super) fn place_factory_gauge_item(
    item: &mut ItemStack,
    player: &Player,
    world: &Arc<World>,
    location: BlockPos,
    face: BlockDirection,
    cursor_pos: Vector3<f32>,
) -> BlockActionResult {
    let Some(freq) = stock_link::network_from_stack(item) else {
        play_deny_sound(world, &location);
        player.send_system_message_raw(
            &TextComponent::translate("create.factory_panel.tune_before_placing", []),
            true,
        );
        return BlockActionResult::Fail;
    };
    let Some(block) = Block::from_item_id(item.item.id) else {
        return BlockActionResult::Pass;
    };

    let world_click = Vector3::new(
        f64::from(location.0.x) + f64::from(cursor_pos.x),
        f64::from(location.0.y) + f64::from(cursor_pos.y),
        f64::from(location.0.z) + f64::from(cursor_pos.z),
    );

    // `FactoryPanelBlock.canBeReplaced`: a gauge block with an inactive
    // quadrant at the clicked slot accepts another gauge directly in place.
    let clicked_state = world.get_block_state_id(&location);
    let can_replace_gauge = Block::from_state_id(clicked_state).name == FACTORY_GAUGE
        && panel_at(world, &location).is_some_and(|be| {
            let local = Vector3::new(
                f64::from(cursor_pos.x),
                f64::from(cursor_pos.y),
                f64::from(cursor_pos.z),
            );
            let slot = get_targeted_slot_local(clicked_state, local);
            !be.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .panels[slot.index()]
            .active
        });

    let target_pos = if can_replace_gauge || is_replaceable(world, &location) {
        location
    } else {
        location.offset(face.to_offset())
    };
    if !world.is_in_build_limit(target_pos) || world.is_in_spawn_protection(player, &target_pos) {
        return BlockActionResult::Fail;
    }

    let local_in_target = Vector3::new(
        world_click.x - f64::from(target_pos.0.x),
        world_click.y - f64::from(target_pos.0.y),
        world_click.z - f64::from(target_pos.0.z),
    );

    // If the target cell already holds a factory gauge block, add a quadrant to it.
    let existing_state = world.get_block_state_id(&target_pos);
    if Block::from_state_id(existing_state).name == FACTORY_GAUGE {
        let Some(be) = panel_at(world, &target_pos) else {
            return BlockActionResult::Fail;
        };
        let slot = get_targeted_slot_local(existing_state, local_in_target);
        if !be.add_panel(world, slot, freq) {
            return BlockActionResult::Fail;
        }
        if player.gamemode.load() != GameMode::Creative {
            item.decrement(1);
        }
        player.send_system_message_raw(
            &TextComponent::translate("create.logistically_linked.connected", []),
            true,
        );
        return BlockActionResult::Success;
    }

    if !is_replaceable(world, &target_pos)
        || !can_attach_lenient(world, target_pos, face.opposite())
    {
        return BlockActionResult::Fail;
    }

    let player_facing = player
        .get_entity()
        .get_horizontal_facing()
        .to_block_direction();
    let waterlogged = existing_state == Block::WATER.default_state.id;
    let state_id = placement_state(block, face, player_facing, waterlogged);
    let initial_slot = get_targeted_slot_local(state_id, local_in_target);

    world.set_block_state(&target_pos, state_id, BlockFlags::NOTIFY_ALL);
    player.try_send_client_packet(&CBlockUpdate::new(
        target_pos,
        VarInt(state_id.as_u32() as i32),
    ));
    if world.get_block_entity(&target_pos).is_none() {
        world.add_block_entity(Arc::new(FactoryPanelBlockEntity::new(target_pos)));
    }
    if let Some(be) = panel_at(world, &target_pos) {
        be.add_panel(world, initial_slot, freq);
        be.check_restocker(world);
    }
    world.play_sound_fine(
        Sound::BlockCopperPlace,
        SoundCategory::Blocks,
        &target_pos.to_centered_f64(),
        1.0,
        0.8,
    );
    if player.gamemode.load() != GameMode::Creative {
        item.decrement(1);
    }
    player.send_system_message_raw(
        &TextComponent::translate("create.logistically_linked.connected", []),
        true,
    );
    BlockActionResult::Success
}

/// `FactoryPanelBlock.tryDestroySubPanelFirst`: removes only the targeted quadrant
/// of a multi-panel factory gauge instead of breaking the whole block.
pub fn try_destroy_sub_panel_first(
    world: &Arc<World>,
    player: &Player,
    pos: &BlockPos,
    state_id: BlockStateId,
) -> bool {
    let Some(be) = panel_at(world, pos) else {
        return false;
    };
    if be.active_panels() < 2 {
        return false;
    }
    let eye = player.eye_position();
    let entity = player.get_entity();
    let yaw = f64::from(entity.yaw.load()).to_radians();
    let pitch = f64::from(entity.pitch.load()).to_radians();
    let cos_p = pitch.cos();
    let dir = Vector3::new(-yaw.sin() * cos_p, -pitch.sin(), yaw.cos() * cos_p);
    let end = Vector3::new(
        eye.x + dir.x * 8.0,
        eye.y + dir.y * 8.0,
        eye.z + dir.z * 8.0,
    );

    let px = f64::from(pos.0.x);
    let py = f64::from(pos.0.y);
    let pz = f64::from(pos.0.z);
    let (min, max) = match connected_direction(state_id).unwrap_or(BlockDirection::Up) {
        BlockDirection::Up => (
            Vector3::new(px, py, pz),
            Vector3::new(px + 1.0, py + 0.125, pz + 1.0),
        ),
        BlockDirection::Down => (
            Vector3::new(px, py + 0.875, pz),
            Vector3::new(px + 1.0, py + 1.0, pz + 1.0),
        ),
        BlockDirection::South => (
            Vector3::new(px, py, pz),
            Vector3::new(px + 1.0, py + 1.0, pz + 0.125),
        ),
        BlockDirection::North => (
            Vector3::new(px, py, pz + 0.875),
            Vector3::new(px + 1.0, py + 1.0, pz + 1.0),
        ),
        BlockDirection::East => (
            Vector3::new(px, py, pz),
            Vector3::new(px + 0.125, py + 1.0, pz + 1.0),
        ),
        BlockDirection::West => (
            Vector3::new(px + 0.875, py, pz),
            Vector3::new(px + 1.0, py + 1.0, pz + 1.0),
        ),
    };
    let hit = World::intersects_aabb_with_hit(eye, end, min, max)
        .or_else(|| {
            World::intersects_aabb_with_hit(
                eye,
                end,
                Vector3::new(px, py, pz),
                Vector3::new(px + 1.0, py + 1.0, pz + 1.0),
            )
        })
        .map_or_else(
            || Vector3::new(0.5, 0.5, 0.5),
            |(_, _, point)| Vector3::new(point.x - px, point.y - py, point.z - pz),
        );
    let slot = get_targeted_slot_local(state_id, hit);
    if !be.remove_panel(world, slot) {
        return false;
    }
    if !player.is_creative()
        && let Some(item) = Item::from_registry_key(FACTORY_GAUGE)
    {
        world.drop_stack_at(
            pos.to_centered_f64(),
            Vector3::default(),
            ItemStack::new(1, item),
        );
    }
    true
}

/// Create's `FactoryPanelBlock` (`create:factory_gauge`).
pub struct FactoryPanelBlock;

impl BlockMetadata for FactoryPanelBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("create", &[FACTORY_GAUGE])
    }
}

impl BlockBehaviour for FactoryPanelBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let Some(world) = args.world else {
            return true;
        };
        can_attach_lenient(world, *args.position, attached_direction(args.state.id))
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked_face = args.direction.opposite();
        let player_facing = args
            .player
            .get_entity()
            .get_horizontal_facing()
            .to_block_direction();
        placement_state(
            args.block,
            clicked_face,
            player_facing,
            args.replacing.water_source(),
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.world.get_block_entity(args.position).is_none() {
            args.world
                .add_block_entity(Arc::new(FactoryPanelBlockEntity::new(*args.position)));
        }
        if let Some(be) = panel_at(args.world, args.position) {
            be.check_restocker(args.world);
        }
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        let held = args.player.inventory.held_item();
        if let Some(be) = panel_at(args.world, args.position)
            && be.active_panels() == 0
        {
            let freq = stock_link::read_tuned_freq(&held).unwrap_or_else(Uuid::new_v4);
            be.add_panel(args.world, PanelSlot::TopLeft, freq);
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state = args.world.get_block_state_id(args.position);
        if !can_attach_lenient(args.world, *args.position, attached_direction(state)) {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
            return;
        }
        if let Some(be) = panel_at(args.world, args.position) {
            be.check_restocker(args.world);
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        let new_block = Block::from_state_id(args.world.get_block_state_id(args.position));
        if new_block.id != args.block.id {
            args.world.update_neighbors(args.position, None);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if args.player.get_entity().is_sneaking() {
            return BlockActionResult::Pass;
        }
        let state = args.world.get_block_state_id(args.position);
        let local_click = Vector3::new(
            f64::from(args.hit.cursor_pos.x),
            f64::from(args.hit.cursor_pos.y),
            f64::from(args.hit.cursor_pos.z),
        );
        let slot = get_targeted_slot_local(state, local_click);
        if panel_accepts_vanilla_short_interact(args.world, args.position, slot) {
            return short_interact_slot(args.world, args.position, args.player, Hand::Right, slot);
        }
        BlockActionResult::Success
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state = args.world.get_block_state_id(args.position);
        let local_click = Vector3::new(
            f64::from(args.hit.cursor_pos.x),
            f64::from(args.hit.cursor_pos.y),
            f64::from(args.hit.cursor_pos.z),
        );
        if wrench::is_wrench(args.item_stack) {
            if !args.player.may_build() {
                return BlockActionResult::PassToDefaultBlockAction;
            }
            if !args.player.get_entity().is_sneaking() {
                let slot = get_targeted_slot_local(state, local_click);
                if panel_accepts_vanilla_short_interact(args.world, args.position, slot) {
                    let hand = if matches!(args.equipment_slot, EquipmentSlot::OffHand(_)) {
                        Hand::Left
                    } else {
                        Hand::Right
                    };
                    return short_interact_slot(args.world, args.position, args.player, hand, slot);
                }
                return BlockActionResult::Pass;
            }
            let Some(be) = panel_at(args.world, args.position) else {
                return BlockActionResult::SuccessServer;
            };
            let slot = get_targeted_slot_local(state, local_click);
            if !be.remove_panel(args.world, slot) {
                return BlockActionResult::SuccessServer;
            }
            if !args.player.is_creative()
                && let Some(item) = Item::from_registry_key(FACTORY_GAUGE)
            {
                offer_or_drop_stack(args.player.as_ref(), ItemStack::new(1, item));
            }
            if be.active_panels() == 0 {
                args.world.set_block_state(
                    args.position,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
            return BlockActionResult::SuccessServer;
        }

        // `ValueSettingsInputHandler.onBlockActivated`: when an active quadrant
        // has no filter yet, `isCountVisible()` / `acceptsValueSettings()` is
        // false on the client, so the click arrives as vanilla `SUseItemOn`
        // instead of `create:value_settings`. Dispatch directly to short interact
        // (sets the filter from the held item or opens `FactoryPanelSetItemMenu`).
        if !args.player.get_entity().is_sneaking() {
            let slot = get_targeted_slot_local(state, local_click);
            if panel_accepts_vanilla_short_interact(args.world, args.position, slot) {
                let hand = if matches!(args.equipment_slot, EquipmentSlot::OffHand(_)) {
                    Hand::Left
                } else {
                    Hand::Right
                };
                return short_interact_slot(args.world, args.position, args.player, hand, slot);
            }
        }

        if is_item(args.item_stack, FACTORY_GAUGE) {
            if !args.player.may_build() {
                return BlockActionResult::Fail;
            }
            let Some(freq) = stock_link::network_from_stack(args.item_stack) else {
                play_deny_sound(args.world, args.position);
                args.player.send_system_message_raw(
                    &TextComponent::translate("create.factory_panel.tune_before_placing", []),
                    true,
                );
                return BlockActionResult::Fail;
            };
            let slot = get_targeted_slot_local(state, local_click);
            if let Some(be) = panel_at(args.world, args.position)
                && be.add_panel(args.world, slot, freq)
            {
                args.player.send_system_message_raw(
                    &TextComponent::translate("create.logistically_linked.connected", []),
                    true,
                );
                if !args.player.is_creative() {
                    args.item_stack.decrement(1);
                    let hand = if matches!(args.equipment_slot, EquipmentSlot::OffHand(_)) {
                        Hand::Left
                    } else {
                        Hand::Right
                    };
                    let inv = args.player.inventory();
                    let slot_idx = match hand {
                        Hand::Right => inv.get_selected_slot() as usize,
                        Hand::Left => PlayerInventory::OFF_HAND_SLOT,
                    };
                    args.player
                        .sync_hand_slot(slot_idx, args.item_stack.clone());
                    inv.set_stack_in_hand(hand, args.item_stack.clone());
                }
            }
            return BlockActionResult::Success;
        }

        // `FactoryPanelBlock.useItemOn`: consume clicks with other items so
        // held blocks aren't placed over the gauge when clicking outside a box.
        BlockActionResult::Success
    }

    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        // Behaviour indices 2..=5 map to PanelSlot 0..=3 (`netId = 2 + slot.ordinal()`).
        let Some(slot) = PanelSlot::from_ordinal(args.behaviour - 2) else {
            return;
        };
        let Some(be) = panel_at(args.world, args.position) else {
            return;
        };
        let new_count = args.settings.value.clamp(0, 100);
        let new_up_to = args.settings.row == 0;
        let links = {
            let mut s = be
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &mut s.panels[slot.index()];
            if !p.active || (p.count == new_count && p.up_to == new_up_to) {
                return;
            }
            p.count = new_count;
            p.up_to = new_up_to;
            p.timer = GAUGE_TIMER / 2;
            let links = p.targeted_by_links.clone();
            s.redraw = true;
            links
        };
        be.sync(args.world);
        feedback_sound(args.world, args.position);
        if !links.is_empty() {
            notify_redstone_outputs(args.world, &links);
        }
    }

    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        let Some(slot) = PanelSlot::from_ordinal(args.behaviour - 2) else {
            return BlockActionResult::Pass;
        };
        short_interact_slot(args.world, args.position, args.player, args.hand, slot)
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if mods::state_prop(args.state.id, "powered") == Some("true") {
            15
        } else {
            0
        }
    }

    fn get_strong_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if mods::state_prop(args.state.id, "powered") == Some("true")
            && args.direction == attached_direction(args.state.id).opposite()
        {
            15
        } else {
            0
        }
    }
}

/// Whether `(position, slot)` is an active quadrant with an empty filter
/// (`acceptsValueSettings() == false`), so clicks arrive via `SUseItemOn`.
fn panel_accepts_vanilla_short_interact(
    world: &World,
    position: &BlockPos,
    slot: PanelSlot,
) -> bool {
    let Some(be) = panel_at(world, position) else {
        return false;
    };
    let s = be
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let p = &s.panels[slot.index()];
    p.active && p.filter.is_empty()
}

/// `FactoryPanelBehaviour.onShortInteract`, shared between `create:value_settings`
/// (when the gauge has a filter) and `SUseItemOn` (when the gauge is empty).
#[expect(clippy::too_many_lines)]
fn short_interact_slot(
    world: &Arc<World>,
    position: &BlockPos,
    player: &Arc<Player>,
    hand: Hand,
    slot: PanelSlot,
) -> BlockActionResult {
    let Some(be) = panel_at(world, position) else {
        return BlockActionResult::Pass;
    };
    let (active, network, is_empty_filter, targeting, has_links) = {
        let s = be
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &s.panels[slot.index()];
        (
            p.active,
            p.network,
            p.filter.is_empty(),
            p.targeting.clone(),
            !p.targeted_by_links.is_empty(),
        )
    };
    if !active {
        return BlockActionResult::Pass;
    }
    if !stock_link::may_interact(network, player) {
        player.send_system_message_raw(
            &TextComponent::translate("create.logistically_linked.protected", []),
            true,
        );
        return BlockActionResult::Success;
    }

    let inv = player.inventory();
    let mut held = inv.get_stack_in_hand(hand);

    // Wrench on a connected gauge cycles outgoing arrow bend mode (0..=3).
    if (!targeting.is_empty() || has_links) && wrench::is_wrench(&held) {
        let self_pos = PanelPos {
            pos: *position,
            slot,
        };
        let mut shared_mode: Option<i32> = None;
        for target in &targeting {
            if let Some(tbe) = panel_at(world, &target.pos) {
                let mut ts = tbe
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(conn) = ts.panels[target.slot.index()]
                    .targeted_by
                    .iter_mut()
                    .find(|c| c.from == self_pos)
                {
                    let mode = *shared_mode.get_or_insert((conn.arrow_bending + 1) % 4);
                    conn.arrow_bending = mode;
                    drop(ts);
                    tbe.sync(world);
                }
            }
        }
        if has_links {
            let mut s = be
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for conn in &mut s.panels[slot.index()].targeted_by_links {
                let mode = *shared_mode.get_or_insert((conn.arrow_bending + 1) % 4);
                conn.arrow_bending = mode;
            }
            drop(s);
            be.sync(world);
        }
        if let Some(mode) = shared_mode {
            let mut boxes = ['□'; 4];
            if let Some(ch) = boxes.get_mut(mode as usize) {
                *ch = '■';
            }
            let indicator: String = boxes.iter().collect();
            player.send_system_message_raw(
                &TextComponent::translate(
                    "create.factory_panel.cycled_arrow_path",
                    [TextComponent::text(indicator)],
                ),
                true,
            );
        }
        return BlockActionResult::Success;
    }

    if is_empty_filter {
        if held.is_empty() {
            be.open_set_item_menu(player, slot);
        } else if filter::is_filter_item(&held) {
            play_deny_sound(world, position);
            player.send_system_message_raw(
                &TextComponent::translate("create.logistics.filter.invalid_item", []),
                true,
            );
        } else {
            be.configure_slot(world, slot, None, Some(held.copy_with_count(1)), None, None);
            world.play_sound_fine(
                Sound::EntityItemFrameAddItem,
                SoundCategory::Blocks,
                &position.to_centered_f64(),
                0.25,
                0.1,
            );
        }
        return BlockActionResult::Success;
    }

    // Right-clicking a configured gauge with any logistically-linked item tunes it.
    if stock_link::is_logistically_linked_item(&held) {
        stock_link::assign_frequency_for_item(&mut held, network);
        let slot_idx = match hand {
            Hand::Right => inv.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player.sync_hand_slot(slot_idx, held.clone());
        inv.set_stack_in_hand(hand, held);
        player.send_system_message_raw(
            &TextComponent::translate("create.logistically_linked.tuned", []),
            true,
        );
        return BlockActionResult::Success;
    }

    BlockActionResult::Pass
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot_for_face_facing(
        face: &str,
        facing: BlockDirection,
        local_click: (f64, f64, f64),
    ) -> PanelSlot {
        let x_rot = match face {
            "ceiling" => 90.0,
            "floor" => -90.0,
            _ => 0.0,
        };
        let y_rot = if face == "ceiling" { 180.0 } else { 0.0 } + horizontal_angle_deg(facing);
        let mut best_dist = f64::MAX;
        let mut best_slot = PanelSlot::BottomLeft;
        for slot in PanelSlot::ALL {
            let (x_off, y_off) = slot.xy_offset();
            let mut v = (
                0.25 + f64::from(x_off) * 0.5,
                0.0,
                0.25 + f64::from(y_off) * 0.5,
            );
            v = rotate_centered_y(v, 180.0);
            v = rotate_centered_x(v, x_rot + 90.0);
            v = rotate_centered_y(v, y_rot);
            let dx = v.0 - local_click.0;
            let dy = v.1 - local_click.1;
            let dz = v.2 - local_click.2;
            let dist = dx * dx + dy * dy + dz * dz;
            if dist <= best_dist {
                best_dist = dist;
                best_slot = slot;
            }
        }
        best_slot
    }

    #[test]
    fn targeted_slot_matches_java_quadrant_geometry() {
        // South-facing wall (mounted at z=0, facing +Z): standing south looking north,
        // West (x=0.25) is left, East (x=0.75) is right, y=0.75 is top, y=0.25 is bottom.
        assert_eq!(
            slot_for_face_facing("wall", BlockDirection::South, (0.25, 0.75, 0.0)),
            PanelSlot::TopLeft
        );
        assert_eq!(
            slot_for_face_facing("wall", BlockDirection::South, (0.75, 0.75, 0.0)),
            PanelSlot::TopRight
        );
        assert_eq!(
            slot_for_face_facing("wall", BlockDirection::South, (0.25, 0.25, 0.0)),
            PanelSlot::BottomLeft
        );
        assert_eq!(
            slot_for_face_facing("wall", BlockDirection::South, (0.75, 0.25, 0.0)),
            PanelSlot::BottomRight
        );

        // Floor facing South (mounted at y=0): West (x=0.25) is left, North (z=0.25) is top.
        assert_eq!(
            slot_for_face_facing("floor", BlockDirection::South, (0.25, 0.0, 0.25)),
            PanelSlot::TopLeft
        );
        assert_eq!(
            slot_for_face_facing("floor", BlockDirection::South, (0.75, 0.0, 0.75)),
            PanelSlot::BottomRight
        );
    }

    #[test]
    fn panel_pos_and_connection_round_trip_vanilla_schema() {
        let pos = PanelPos {
            pos: BlockPos::new(-12, 64, 305),
            slot: PanelSlot::BottomRight,
        };
        let mut wire = Vec::new();
        assert!(pos.encode(&mut wire));
        let mut slice = wire.as_slice();
        assert_eq!(PanelPos::decode(&mut slice), Some(pos));
        assert!(slice.is_empty());

        // Default arrow_bending when omitted must be -1 (auto-pathfind), matching Java.
        let mut raw_conn = NbtCompound::new();
        raw_conn.put_compound("position", pos.write_nbt());
        raw_conn.put_int("amount", 4);
        let parsed = PanelConnection::read_nbt(&raw_conn).expect("panel connection");
        assert_eq!(parsed.from, pos);
        assert_eq!(parsed.amount, 4);
        assert_eq!(parsed.arrow_bending, -1);

        let written = parsed.write_nbt();
        assert_eq!(written.get_int("arrow_bending"), Some(-1));
        assert_eq!(PanelConnection::read_nbt(&written), Some(parsed));
    }

    #[test]
    fn panel_data_nbt_round_trip_preserves_links_and_recipe() {
        let net = Uuid::from_u128(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00);
        let src = PanelPos {
            pos: BlockPos::new(1, 70, 2),
            slot: PanelSlot::TopLeft,
        };
        let link = PanelPos {
            pos: BlockPos::new(3, 70, 2),
            slot: PanelSlot::BottomLeft,
        };
        let mut data = PanelData {
            active: true,
            network: net,
            filter: ItemStack::new(1, &Item::IRON_INGOT),
            count: 16,
            up_to: false,
            recipe_address: "smelter".to_owned(),
            recipe_output: 4,
            promise_clearing_interval: 5,
            targeted_by: vec![PanelConnection {
                from: src,
                amount: 8,
                arrow_bending: -1,
            }],
            targeted_by_links: vec![PanelConnection {
                from: link,
                amount: 1,
                arrow_bending: 2,
            }],
            craft: vec![
                ItemStack::new(1, &Item::IRON_INGOT),
                ItemStack::EMPTY.clone(),
            ],
            ..PanelData::default()
        };
        data.restocker_promises
            .add(&ItemStack::new(1, &Item::IRON_INGOT), 12);

        let nbt = data.write_nbt(true, false);
        let restored = PanelData::read_nbt(&nbt);
        assert!(restored.active);
        assert_eq!(restored.network, net);
        assert_eq!(restored.filter.item.id, Item::IRON_INGOT.id);
        assert_eq!(restored.count, 16);
        assert!(!restored.up_to);
        assert_eq!(restored.recipe_address, "smelter");
        assert_eq!(restored.recipe_output, 4);
        assert_eq!(restored.promise_clearing_interval, 5);
        assert_eq!(restored.targeted_by, data.targeted_by);
        assert_eq!(restored.targeted_by_links, data.targeted_by_links);
        assert_eq!(restored.craft.len(), 2);
        assert_eq!(restored.craft[0].item.id, Item::IRON_INGOT.id);
        assert!(restored.craft[1].is_empty());
        let mut restored = restored;
        assert_eq!(
            restored
                .restocker_promises
                .get_total_promised_and_remove_expired(&ItemStack::new(1, &Item::IRON_INGOT), None)
                .0,
            12
        );
    }
}
