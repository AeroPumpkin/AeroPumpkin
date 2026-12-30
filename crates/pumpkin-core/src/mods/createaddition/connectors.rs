//! Connectors (`connector`, `small_light_connector`, `large_connector`),
//! Redstone Relay (`redstone_relay`), and Wire Spools (`*spool`).

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::CustomDataImpl;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::energy::{
    LocalNode, WireType, distribute_over_wires, energy_storage_at, read_nodes_list,
    write_nodes_list,
};
use super::{
    COPPER_SPOOL, ELECTRUM_SPOOL, FESTIVE_SPOOL, GOLD_SPOOL, LARGE_CONNECTOR, MOD_ID,
    REDSTONE_RELAY, SMALL_CONNECTOR, SMALL_LIGHT_CONNECTOR, SPOOL,
};
use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, OnNeighborUpdateArgs, OnPlaceArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::decoration::{bool_str, horizontal_facing, set_props};
use crate::mods::create::logistics::inventory;
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const SMALL_MAX_IO: i32 = 1000;
const LARGE_MAX_IO: i32 = 5000;
const SMALL_MAX_LENGTH: i32 = 16;
const LARGE_MAX_LENGTH: i32 = 32;
const LIGHT_CONSUMPTION: i32 = 1;

// ---------------------------------------------------------------------------
// ConnectorBlockEntity (`connector`, `small_light_connector`, `large_connector`).
// ---------------------------------------------------------------------------

pub struct ConnectorBlockEntity {
    kind: &'static str,
    position: BlockPos,
    nodes: Mutex<Vec<Option<LocalNode>>>,
    light_timer: Mutex<i32>,
}

impl ConnectorBlockEntity {
    #[must_use]
    pub fn new(kind: &'static str, position: BlockPos) -> Self {
        let count = if kind == LARGE_CONNECTOR { 8 } else { 4 };
        Self {
            kind,
            position,
            nodes: Mutex::new(vec![None; count]),
            light_timer: Mutex::new(0),
        }
    }

    pub fn read(kind: &'static str, nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(kind, position);
        let max_nodes = if kind == LARGE_CONNECTOR { 8 } else { 4 };
        *be.nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_nodes_list(nbt, max_nodes);
        be
    }

    #[must_use]
    pub fn max_io(&self) -> i32 {
        if self.kind == LARGE_CONNECTOR {
            LARGE_MAX_IO
        } else {
            SMALL_MAX_IO
        }
    }

    #[must_use]
    pub fn max_wire_length(&self) -> i32 {
        if self.kind == LARGE_CONNECTOR {
            LARGE_MAX_LENGTH
        } else {
            SMALL_MAX_LENGTH
        }
    }

    #[must_use]
    pub fn snapshot_nodes(&self) -> Vec<LocalNode> {
        self.nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .flatten()
            .copied()
            .collect()
    }

    pub fn first_free_node(&self) -> Option<usize> {
        self.nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .position(Option::is_none)
    }

    pub fn set_node(&self, world: &Arc<World>, index: usize, node: LocalNode) {
        let mut nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index < nodes.len() {
            nodes[index] = Some(node);
        }
        drop(nodes);
        self.sync(world);
    }

    pub fn clear_node(&self, world: &Arc<World>, index: usize) -> Option<LocalNode> {
        let mut nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = nodes.get_mut(index).and_then(Option::take);
        drop(nodes);
        if old.is_some() {
            self.sync(world);
        }
        old
    }

    /// Receives FE from the wire network and pushes it to the attached block
    /// (when `mode == "push"`), or powers the lamp on `small_light_connector`.
    pub fn receive_from_network(&self, world: &Arc<World>, max_receive: i32) -> i32 {
        if max_receive <= 0 {
            return 0;
        }
        let mut used = 0;
        if self.kind == SMALL_LIGHT_CONNECTOR && max_receive >= LIGHT_CONSUMPTION {
            used += LIGHT_CONSUMPTION;
            *self
                .light_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = 10;
            let state_id = world.get_block_state_id(&self.position);
            if mods::state_prop(state_id, "powered") == Some("false") {
                let block = Block::from_state_id(state_id);
                let next = set_props(block, state_id, &[("powered", "true")]);
                world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
            }
        }
        let rem = max_receive - used;
        if rem <= 0 {
            return used;
        }
        let state_id = world.get_block_state_id(&self.position);
        if mods::state_prop(state_id, "mode") != Some("push") {
            return used;
        }
        let Some(dir) = facing(state_id) else {
            return used;
        };
        let target = self.position.offset(dir.to_offset());
        if let Some(storage) = energy_storage_at(world, &target, Some(dir.opposite())) {
            let cap = rem.min(self.max_io());
            used += storage.receive_energy(cap, false);
        }
        used
    }

    fn detach_all_wires(&self, world: &Arc<World>, drop_wires: bool) {
        let existing: Vec<LocalNode> = {
            let mut nodes = self
                .nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            nodes.iter_mut().filter_map(Option::take).collect()
        };
        let at = self.position.to_centered_f64();
        for node in existing {
            let other_pos = node.target_pos(self.position);
            clear_remote_node(world, &other_pos, node.other_index as usize);
            if drop_wires && let Some(stack) = node.wire_type.wire_drop() {
                world.drop_stack_at(at, Vector3::default(), stack);
            }
        }
        self.sync(world);
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for ConnectorBlockEntity {
    fn resource_location(&self) -> &'static str {
        self.kind
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if self.kind == SMALL_LIGHT_CONNECTOR {
            let off = {
                let mut t = self
                    .light_timer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if *t > 0 {
                    *t -= 1;
                    *t == 0
                } else {
                    false
                }
            };
            if off {
                let state_id = world.get_block_state_id(&self.position);
                if mods::state_prop(state_id, "powered") == Some("true") {
                    let block = Block::from_state_id(state_id);
                    let next = set_props(block, state_id, &[("powered", "false")]);
                    world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
                }
            }
        }
        let state_id = world.get_block_state_id(&self.position);
        if mods::state_prop(state_id, "mode") != Some("pull") {
            return;
        }
        let Some(dir) = facing(state_id) else {
            return;
        };
        let attached = self.position.offset(dir.to_offset());
        let Some(source) = energy_storage_at(world, &attached, Some(dir.opposite())) else {
            return;
        };
        let avail = source.extract_energy(self.max_io(), true);
        if avail <= 0 {
            return;
        }
        let delivered = distribute_over_wires(world, self.position, avail);
        if delivered > 0 {
            source.extract_energy(delivered, false);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_nodes_list(&nodes, nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(SMALL_CONNECTOR, nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        self.detach_all_wires(world, true);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn next_connector_mode(current: &str) -> &'static str {
    match current {
        "push" => "pull",
        "pull" => "none",
        _ => "push",
    }
}

pub struct ConnectorBlock;

impl BlockMetadata for ConnectorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(
            MOD_ID,
            &[SMALL_CONNECTOR, SMALL_LIGHT_CONNECTOR, LARGE_CONNECTOR],
        )
    }
}

impl BlockBehaviour for ConnectorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = args.direction;
        let target = args.position.offset(dir.to_offset());
        let mode = energy_storage_at(args.world, &target, Some(dir.opposite())).map_or(
            "none",
            |storage| {
                if storage.can_extract() {
                    "pull"
                } else if storage.can_receive() {
                    "push"
                } else {
                    "none"
                }
            },
        );
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(dir)),
                ("mode", mode),
                ("rotation", "none"),
                ("variant", "default"),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if args.item_stack.item.registry_key == "minecraft:shears"
            && let Some(be) = args.world.get_block_entity(args.position)
            && let Some(conn) = be.as_any().downcast_ref::<ConnectorBlockEntity>()
        {
            conn.detach_all_wires(args.world, !args.player.is_creative());
            return BlockActionResult::Success;
        }
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                if let Some(be) = args.world.get_block_entity(args.position)
                    && let Some(conn) = be.as_any().downcast_ref::<ConnectorBlockEntity>()
                {
                    conn.detach_all_wires(args.world, !args.player.is_creative());
                }
                return wrench::use_on(&args);
            }
            let state_id = args.world.get_block_state_id(args.position);
            let cur = mods::state_prop(state_id, "mode").unwrap_or("none");
            let next = set_props(args.block, state_id, &[("mode", next_connector_mode(cur))]);
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            return BlockActionResult::Success;
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// RedstoneRelayBlock & RedstoneRelayBlockEntity (`createaddition:redstone_relay`).
// ---------------------------------------------------------------------------

pub struct RedstoneRelayBlockEntity {
    position: BlockPos,
    nodes: Mutex<Vec<Option<LocalNode>>>,
}

impl RedstoneRelayBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            nodes: Mutex::new(vec![None; 8]),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_nodes_list(nbt, 8);
        be
    }

    #[must_use]
    pub fn snapshot_nodes(&self) -> Vec<LocalNode> {
        self.nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .flatten()
            .copied()
            .collect()
    }

    pub fn first_free_node(&self, upper: bool) -> Option<usize> {
        let nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut range = if upper { 4..8 } else { 0..4 };
        range.find(|&i| nodes[i].is_none())
    }

    pub fn set_node(&self, world: &Arc<World>, index: usize, node: LocalNode) {
        let mut nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index < nodes.len() {
            nodes[index] = Some(node);
        }
        drop(nodes);
        self.sync(world);
    }

    pub fn clear_node(&self, world: &Arc<World>, index: usize) -> Option<LocalNode> {
        let mut nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = nodes.get_mut(index).and_then(Option::take);
        drop(nodes);
        if old.is_some() {
            self.sync(world);
        }
        old
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for RedstoneRelayBlockEntity {
    fn resource_location(&self) -> &'static str {
        REDSTONE_RELAY
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_nodes_list(&nodes, nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let existing: Vec<LocalNode> = {
            let mut nodes = self
                .nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            nodes.iter_mut().filter_map(Option::take).collect()
        };
        let at = self.position.to_centered_f64();
        for node in existing {
            clear_remote_node(
                world,
                &node.target_pos(self.position),
                node.other_index as usize,
            );
            if let Some(stack) = node.wire_type.wire_drop() {
                world.drop_stack_at(at, Vector3::default(), stack);
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct RedstoneRelayBlock;

impl BlockMetadata for RedstoneRelayBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[REDSTONE_RELAY])
    }
}

impl BlockBehaviour for RedstoneRelayBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked = args.direction.opposite();
        let vertical = clicked.to_axis() != pumpkin_data::block_properties::Axis::Y;
        let dir = if vertical {
            clicked
        } else {
            horizontal_facing(args.player).opposite()
        };
        let powered = block_receives_redstone_power(args.world, args.position);
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(dir)),
                ("vertical", bool_str(vertical)),
                ("powered", bool_str(powered)),
                ("rotation", "none"),
            ],
        )
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let powered = block_receives_redstone_power(args.world, args.position);
        let next = set_props(args.block, state_id, &[("powered", bool_str(powered))]);
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// WireSpoolItem (`spool`, `copper_spool`, `gold_spool`, `electrum_spool`, `festive_spool`).
// ---------------------------------------------------------------------------

fn clear_remote_node(world: &Arc<World>, pos: &BlockPos, index: usize) {
    let Some(be) = world.get_block_entity(pos) else {
        return;
    };
    if let Some(conn) = be.as_any().downcast_ref::<ConnectorBlockEntity>() {
        conn.clear_node(world, index);
    } else if let Some(relay) = be.as_any().downcast_ref::<RedstoneRelayBlockEntity>() {
        relay.clear_node(world, index);
    }
}

fn free_node_index(world: &World, pos: &BlockPos, cursor: Vector3<f32>) -> Option<(usize, i32)> {
    let be = world.get_block_entity(pos)?;
    if let Some(conn) = be.as_any().downcast_ref::<ConnectorBlockEntity>() {
        return conn.first_free_node().map(|i| (i, conn.max_wire_length()));
    }
    if let Some(relay) = be.as_any().downcast_ref::<RedstoneRelayBlockEntity>() {
        let upper = cursor.z < 0.5;
        return relay
            .first_free_node(upper)
            .or_else(|| relay.first_free_node(!upper))
            .map(|i| (i, SMALL_MAX_LENGTH));
    }
    None
}

fn set_wire_endpoint(world: &Arc<World>, pos: &BlockPos, idx: usize, node: LocalNode) {
    let Some(be) = world.get_block_entity(pos) else {
        return;
    };
    if let Some(conn) = be.as_any().downcast_ref::<ConnectorBlockEntity>() {
        conn.set_node(world, idx, node);
    } else if let Some(relay) = be.as_any().downcast_ref::<RedstoneRelayBlockEntity>() {
        relay.set_node(world, idx, node);
    }
}

fn disconnect_pair(world: &Arc<World>, a: BlockPos, b: BlockPos) -> Option<WireType> {
    let be_a = world.get_block_entity(&a)?;
    let nodes_a = if let Some(c) = be_a.as_any().downcast_ref::<ConnectorBlockEntity>() {
        c.snapshot_nodes()
    } else {
        let r = be_a.as_any().downcast_ref::<RedstoneRelayBlockEntity>()?;
        r.snapshot_nodes()
    };
    for node in nodes_a {
        if node.target_pos(a) == b {
            clear_remote_node(world, &a, node.index as usize);
            clear_remote_node(world, &b, node.other_index as usize);
            return Some(node.wire_type);
        }
    }
    None
}

pub struct WireSpoolItem;

impl ItemMetadata for WireSpoolItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(
            MOD_ID,
            &[
                SPOOL,
                COPPER_SPOOL,
                GOLD_SPOOL,
                ELECTRUM_SPOOL,
                FESTIVE_SPOOL,
            ],
        )
    }
}

impl ItemBehaviour for WireSpoolItem {
    #[expect(clippy::too_many_lines)]
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        _face: BlockDirection,
        cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &crate::server::Server,
    ) -> BlockActionResult {
        let world = player.world();
        let Some(be) = world.get_block_entity(&location) else {
            return BlockActionResult::Pass;
        };
        let is_wire_node = inventory::downcast_block_entity::<ConnectorBlockEntity>(&be).is_some()
            || inventory::downcast_block_entity::<RedstoneRelayBlockEntity>(&be).is_some();
        if !is_wire_node {
            return BlockActionResult::Pass;
        }

        let is_remover = item.item.registry_key == SPOOL;
        let existing = item.get_data_component::<CustomDataImpl>().and_then(|c| {
            let x = c.data.get_int("x")?;
            let y = c.data.get_int("y")?;
            let z = c.data.get_int("z")?;
            let node = c.data.get_int("node")?;
            Some((BlockPos::new(x, y, z), node as usize))
        });

        if let Some((first_pos, first_idx)) = existing {
            // Clear custom data regardless of outcome.
            item.remove_data_component(DataComponent::CustomData);
            if first_pos == location {
                return BlockActionResult::Consume;
            }
            if is_remover {
                if let Some(wtype) = disconnect_pair(&world, location, first_pos) {
                    if player.gamemode.load() != GameMode::Creative {
                        item.decrement(1);
                        if let Some(spool) = wtype.spool_drop()
                            && let Some(p) = world.get_player_by_uuid(player.gameprofile.id)
                        {
                            offer_or_drop_stack(p.as_ref(), spool);
                        }
                    }
                    world.play_sound(
                        Sound::BlockNoteBlockXylophone,
                        SoundCategory::Blocks,
                        &location.to_centered_f64(),
                    );
                }
                return BlockActionResult::Consume;
            }

            let Some(wire_type) = WireType::from_spool_key(item.item.registry_key) else {
                return BlockActionResult::Consume;
            };
            let Some((second_idx, max_len)) = free_node_index(&world, &location, cursor_pos) else {
                return BlockActionResult::Consume;
            };
            if first_pos.squared_distance(&location) > max_len * max_len {
                return BlockActionResult::Consume;
            }
            let diff_12 = Vector3::new(
                location.0.x - first_pos.0.x,
                location.0.y - first_pos.0.y,
                location.0.z - first_pos.0.z,
            );
            let diff_21 = Vector3::new(-diff_12.x, -diff_12.y, -diff_12.z);
            set_wire_endpoint(
                &world,
                &first_pos,
                first_idx,
                LocalNode {
                    index: first_idx as i32,
                    other_index: second_idx as i32,
                    wire_type,
                    relative_pos: diff_12,
                },
            );
            set_wire_endpoint(
                &world,
                &location,
                second_idx,
                LocalNode {
                    index: second_idx as i32,
                    other_index: first_idx as i32,
                    wire_type,
                    relative_pos: diff_21,
                },
            );
            if player.gamemode.load() != GameMode::Creative {
                item.decrement(1);
                if let Some(empty_spool) = Item::from_registry_key(SPOOL)
                    && let Some(p) = world.get_player_by_uuid(player.gameprofile.id)
                {
                    offer_or_drop_stack(p.as_ref(), ItemStack::new(1, empty_spool));
                }
            }
            world.play_sound(
                Sound::BlockNoteBlockXylophone,
                SoundCategory::Blocks,
                &location.to_centered_f64(),
            );
            return BlockActionResult::Consume;
        }

        // First click: save position and node index in CustomData.
        let Some((idx, _)) = free_node_index(&world, &location, cursor_pos) else {
            return BlockActionResult::Pass;
        };
        let mut tag = NbtCompound::new();
        tag.put_int("x", location.0.x);
        tag.put_int("y", location.0.y);
        tag.put_int("z", location.0.z);
        tag.put_int("node", idx as i32);
        item.set_data_component(CustomDataImpl { data: tag });
        BlockActionResult::Consume
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
