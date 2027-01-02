//! Create's Wand of Symmetry (`create:wand_of_symmetry`), its four mirror
//! types (`empty`, `plane`, `cross_plane`, `triple_plane`), and block
//! placement/break mirroring hooks.
//!
//! Ported from `com.simibubi.create.content.equipment.symmetryWand` (Create
//! 6.0.10, MIT licensed).

use std::any::Any;
use std::sync::Arc;

use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockDirection, BlockStateId, HorizontalFacingExt, mods};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::modded_component::{ModdedComponentCodec, register_modded_component};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_protocol::ser::{NetworkReadExt, NetworkWriteExt};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;

use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// Create's `AllItems.WAND_OF_SYMMETRY`.
pub const WAND_OF_SYMMETRY: &str = "create:wand_of_symmetry";
/// Create's `AllDataComponents.SYMMETRY_WAND`.
pub const SYMMETRY_WAND: &str = "create:symmetry_wand";
/// Create's `AllDataComponents.SYMMETRY_WAND_ENABLE`.
pub const SYMMETRY_WAND_ENABLE: &str = "create:symmetry_wand_enable";
/// Create's `AllDataComponents.SYMMETRY_WAND_SIMULATE`.
pub const SYMMETRY_WAND_SIMULATE: &str = "create:symmetry_wand_simulate";
/// C2S `AllPackets.CONFIGURE_SYMMETRY_WAND`.
pub const CONFIGURE_SYMMETRY_WAND: &str = "create:configure_symmetry_wand";
/// S2C `AllPackets.SYMMETRY_EFFECT`.
pub const SYMMETRY_EFFECT: &str = "create:symmetry_effect";

/// `CEquipment.maxSymmetryWandRange` default (50 blocks).
const MAX_SYMMETRY_RANGE: f64 = 50.0;
/// `SymmetryWandItem` cooldown after configuring/placing (5 ticks).
const WAND_COOLDOWN_TICKS: i32 = 5;

/// Registers Wand of Symmetry data component codecs.
pub fn register_components() {
    register_modded_component(SYMMETRY_WAND, ModdedComponentCodec::SymmetryMirror);
    register_modded_component(SYMMETRY_WAND_ENABLE, ModdedComponentCodec::Bool);
    register_modded_component(SYMMETRY_WAND_SIMULATE, ModdedComponentCodec::Bool);
}

/// Mirror type in `SymmetryMirror`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorKind {
    Empty,
    Plane,
    CrossPlane,
    TriplePlane,
}

impl MirrorKind {
    #[must_use]
    pub fn from_type_name(name: &str) -> Self {
        match name {
            "plane" => Self::Plane,
            "cross_plane" => Self::CrossPlane,
            "triple_plane" => Self::TriplePlane,
            _ => Self::Empty,
        }
    }

    #[must_use]
    pub const fn type_name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Plane => "plane",
            Self::CrossPlane => "cross_plane",
            Self::TriplePlane => "triple_plane",
        }
    }
}

/// Create's `SymmetryMirror` data component payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SymmetryMirror {
    pub kind: MirrorKind,
    pub orientation_index: i32,
    pub position: Vector3<f64>,
    pub enable: bool,
}

impl SymmetryMirror {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            kind: MirrorKind::Empty,
            orientation_index: 0,
            position: Vector3::new(0.0, 0.0, 0.0),
            enable: true,
        }
    }

    #[must_use]
    pub fn to_nbt(&self) -> NbtCompound {
        let mut tag = NbtCompound::new();
        tag.put_int("orientation_index", self.orientation_index);
        tag.put(
            "position",
            NbtTag::List(vec![
                NbtTag::Double(self.position.x),
                NbtTag::Double(self.position.y),
                NbtTag::Double(self.position.z),
            ]),
        );
        tag.put_string("type", self.kind.type_name().to_owned());
        tag.put_bool("enable", self.enable);
        tag
    }

    #[must_use]
    pub fn from_nbt(tag: &NbtCompound) -> Self {
        let orientation_index = tag.get_int("orientation_index").unwrap_or(0);
        let pos_list = tag.get_list("position").unwrap_or(&[]);
        let x = pos_list
            .first()
            .and_then(NbtTag::extract_double)
            .unwrap_or(0.0);
        let y = pos_list
            .get(1)
            .and_then(NbtTag::extract_double)
            .unwrap_or(0.0);
        let z = pos_list
            .get(2)
            .and_then(NbtTag::extract_double)
            .unwrap_or(0.0);
        let kind = MirrorKind::from_type_name(tag.get_string("type").unwrap_or("empty"));
        let enable = tag.get_bool("enable").unwrap_or(true);
        Self {
            kind,
            orientation_index,
            position: Vector3::new(x, y, z),
            enable,
        }
    }

    #[must_use]
    pub fn block_pos(&self) -> BlockPos {
        BlockPos::new(
            self.position.x.floor() as i32,
            self.position.y.floor() as i32,
            self.position.z.floor() as i32,
        )
    }

    /// `SymmetryMirror.getIDiff`: integer offset from mirror `position` to `pos`.
    fn idiff(&self, pos: BlockPos) -> (i32, i32, i32) {
        (
            (f64::from(pos.0.x) - self.position.x) as i32,
            (f64::from(pos.0.y) - self.position.y) as i32,
            (f64::from(pos.0.z) - self.position.z) as i32,
        )
    }

    fn flip_x_pos(&self, pos: BlockPos) -> BlockPos {
        let (dx, _, _) = self.idiff(pos);
        BlockPos::new(pos.0.x - 2 * dx, pos.0.y, pos.0.z)
    }

    fn flip_z_pos(&self, pos: BlockPos) -> BlockPos {
        let (_, _, dz) = self.idiff(pos);
        BlockPos::new(pos.0.x, pos.0.y, pos.0.z - 2 * dz)
    }

    fn flip_d1_pos(&self, pos: BlockPos) -> BlockPos {
        let (dx, _, dz) = self.idiff(pos);
        BlockPos::new(pos.0.x - dx - dz, pos.0.y, pos.0.z - dz - dx)
    }

    fn flip_d2_pos(&self, pos: BlockPos) -> BlockPos {
        let (dx, _, dz) = self.idiff(pos);
        BlockPos::new(pos.0.x - dx + dz, pos.0.y, pos.0.z - dz + dx)
    }

    fn flip_x_state(state: BlockStateId) -> BlockStateId {
        state.mirror(Mirror::FrontBack).id
    }

    fn flip_z_state(state: BlockStateId) -> BlockStateId {
        state.mirror(Mirror::LeftRight).id
    }

    fn flip_d1_state(state: BlockStateId) -> BlockStateId {
        state
            .rotate(Rotation::CounterClockwise90)
            .id
            .mirror(Mirror::FrontBack)
            .id
    }

    fn flip_d2_state(state: BlockStateId) -> BlockStateId {
        state
            .rotate(Rotation::CounterClockwise90)
            .id
            .mirror(Mirror::LeftRight)
            .id
    }

    /// Computes all mirrored `(BlockPos, BlockStateId)` copies for `(pos, state)`,
    /// matching `PlaneMirror`, `CrossPlaneMirror`, and `TriplePlaneMirror.process`.
    #[must_use]
    pub fn process(&self, pos: BlockPos, state: BlockStateId) -> Vec<(BlockPos, BlockStateId)> {
        let mut out = Vec::new();
        match self.kind {
            MirrorKind::Empty => {}
            MirrorKind::Plane => match self.orientation_index.rem_euclid(2) {
                // PlaneMirror.Align.XY -> flipZ
                0 => out.push((self.flip_z_pos(pos), Self::flip_z_state(state))),
                // PlaneMirror.Align.YZ -> flipX
                _ => out.push((self.flip_x_pos(pos), Self::flip_x_state(state))),
            },
            MirrorKind::CrossPlane => match self.orientation_index.rem_euclid(2) {
                // CrossPlaneMirror.Align.Y -> X, Z, X+Z
                0 => {
                    let fx = (self.flip_x_pos(pos), Self::flip_x_state(state));
                    let fz = (self.flip_z_pos(pos), Self::flip_z_state(state));
                    let fxz = (self.flip_x_pos(fz.0), Self::flip_x_state(fz.1));
                    out.push(fx);
                    out.push(fz);
                    out.push(fxz);
                }
                // CrossPlaneMirror.Align.D -> D1, D2, D1(D2)
                _ => {
                    let d1 = (self.flip_d1_pos(pos), Self::flip_d1_state(state));
                    let d2 = (self.flip_d2_pos(pos), Self::flip_d2_state(state));
                    let d12 = (self.flip_d1_pos(d2.0), Self::flip_d1_state(d2.1));
                    out.push(d1);
                    out.push(d2);
                    out.push(d12);
                }
            },
            MirrorKind::TriplePlane => {
                // TriplePlaneMirror.process: X, Z, X(Z), D1, D1(X), D1(Z), D1(X(Z))
                let fx = (self.flip_x_pos(pos), Self::flip_x_state(state));
                let fz = (self.flip_z_pos(pos), Self::flip_z_state(state));
                let fxz = (self.flip_x_pos(fz.0), Self::flip_x_state(fz.1));
                let d1 = (self.flip_d1_pos(pos), Self::flip_d1_state(state));
                let d1x = (self.flip_d1_pos(fx.0), Self::flip_d1_state(fx.1));
                let d1z = (self.flip_d1_pos(fz.0), Self::flip_d1_state(fz.1));
                let d1xz = (self.flip_d1_pos(fxz.0), Self::flip_d1_state(fxz.1));
                out.extend([fx, fz, fxz, d1, d1x, d1z, d1xz]);
            }
        }
        out
    }
}

fn ensure_wand_components(stack: &mut ItemStack) {
    let Some(wand_id) = mods::data_component_type_id(SYMMETRY_WAND) else {
        return;
    };
    if stack.get_modded_component(wand_id).is_none() {
        stack.set_modded_component(wand_id, NbtTag::Compound(SymmetryMirror::empty().to_nbt()));
        if let Some(en_id) = mods::data_component_type_id(SYMMETRY_WAND_ENABLE) {
            stack.set_modded_component(en_id, NbtTag::Byte(0));
        }
    }
}

fn get_mirror(stack: &ItemStack) -> Option<SymmetryMirror> {
    let wand_id = mods::data_component_type_id(SYMMETRY_WAND)?;
    match stack.get_modded_component(wand_id) {
        Some(NbtTag::Compound(tag)) => Some(SymmetryMirror::from_nbt(tag)),
        _ => None,
    }
}

fn is_enabled(stack: &ItemStack) -> bool {
    let enabled = mods::data_component_type_id(SYMMETRY_WAND_ENABLE)
        .and_then(|id| stack.get_modded_component(id))
        .is_some_and(|tag| matches!(tag, NbtTag::Byte(b) if *b != 0));
    let simulated = mods::data_component_type_id(SYMMETRY_WAND_SIMULATE)
        .and_then(|id| stack.get_modded_component(id))
        .is_some_and(|tag| matches!(tag, NbtTag::Byte(b) if *b != 0));
    enabled && !simulated
}

/// Encodes S2C `SymmetryEffectPacket` (`create:symmetry_effect`).
#[must_use]
pub fn encode_symmetry_effect(mirror: BlockPos, positions: &[BlockPos]) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(12 + positions.len() * 8);
    buf.write_i64_be(mirror.as_long()).ok()?;
    buf.write_var_int(&VarInt(i32::try_from(positions.len()).ok()?))
        .ok()?;
    for pos in positions {
        buf.write_i64_be(pos.as_long()).ok()?;
    }
    Some(buf)
}

fn broadcast_symmetry_effect(source: &Player, mirror: BlockPos, positions: &[BlockPos]) {
    let Some(bytes) = encode_symmetry_effect(mirror, positions) else {
        return;
    };
    let packet = CCustomPayload::new(SYMMETRY_EFFECT, &bytes);
    let source_pos = source.get_entity().pos.load();
    let world = source.world();
    for player in world.players.load().iter() {
        if player.entity_id() != source.entity_id()
            && player
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&source_pos)
                > 100.0 * 100.0
        {
            continue;
        }
        if let ClientPlatform::Java(client) = &*player.client
            && client.has_mod_channel(SYMMETRY_EFFECT)
            && let Ok(encoded) = client.serialize_packet(&packet)
        {
            client.try_enqueue_packet(encoded);
        }
    }
}

/// Returns the first enabled `create:wand_of_symmetry` in the player's hotbar (slots 0..9).
fn find_enabled_wand(player: &Player) -> Option<SymmetryMirror> {
    for slot in 0..9 {
        let stack = player.inventory.get_stack(slot);
        if stack.item.registry_key == WAND_OF_SYMMETRY && is_enabled(&stack) {
            return get_mirror(&stack);
        }
    }
    None
}

/// Removes `1` item matching `block`'s item from `player`'s inventory (survival mode).
fn consume_block_item(player: &Player, block: &Block) -> bool {
    let item_id = block.item_id;
    if item_id == u16::MAX {
        return false;
    }
    // Check offhand first, then main inventory.
    let offhand = player.inventory.off_hand_item();
    if !offhand.is_empty() && offhand.item.id == item_id {
        let mut updated = offhand;
        updated.decrement(1);
        player
            .inventory
            .set_stack_in_hand(Hand::Left, updated.clone());
        player.sync_hand_slot(PlayerInventory::OFF_HAND_SLOT, updated);
        return true;
    }
    let main_len = player
        .inventory
        .main_inventory
        .read()
        .map(|inv| inv.len())
        .unwrap_or(0);
    for slot in 0..main_len {
        let stack = player.inventory.get_stack(slot);
        if !stack.is_empty() && stack.item.id == item_id {
            let mut updated = stack;
            updated.decrement(1);
            player.inventory.set_stack(slot, updated.clone());
            player.sync_hand_slot(slot, updated);
            return true;
        }
    }
    false
}

/// `SymmetryHandler.onBlockPlaced`: mirrors a block placement if the player has
/// an enabled Wand of Symmetry in their hotbar.
pub fn on_block_placed(world: &Arc<World>, player: &Player, pos: BlockPos, state_id: BlockStateId) {
    if !player.may_build() {
        return;
    }
    let Some(mirror) = find_enabled_wand(player) else {
        return;
    };
    if mirror.kind == MirrorKind::Empty {
        return;
    }
    let block = Block::from_state_id(state_id);
    if block.item_id == u16::MAX {
        return;
    }
    let pos_vec = Vector3::new(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z));
    if mirror.position.squared_distance_to_vec(&pos_vec) > MAX_SYMMETRY_RANGE * MAX_SYMMETRY_RANGE {
        return;
    }

    let creative = player.gamemode.load() == GameMode::Creative;
    let copies = mirror.process(pos, state_id);
    let mut placed_positions = vec![pos];
    let mut seen = Vec::new();
    for (mpos, mstate) in copies {
        if mpos == pos || seen.contains(&mpos) {
            continue;
        }
        seen.push(mpos);
        if mpos.0.y < world.get_bottom_y() || mpos.0.y > world.get_top_y() {
            continue;
        }
        if !creative {
            let (existing_block, existing_state) = world.get_block_and_state(&mpos);
            if !existing_state.replaceable() || existing_block.hardness < 0.0 {
                continue;
            }
            if !consume_block_item(player, block) {
                continue;
            }
        }
        world.set_block_state(&mpos, mstate, BlockFlags::NOTIFY_ALL);
        placed_positions.push(mpos);
    }
    if placed_positions.len() > 1 {
        broadcast_symmetry_effect(player, mirror.block_pos(), &placed_positions);
    }
}

/// `SymmetryHandler.onBlockDestroyed`: mirrors a block break if the player has
/// an enabled Wand of Symmetry in their hotbar.
pub fn on_block_broken(
    world: &Arc<World>,
    player: &Arc<Player>,
    pos: BlockPos,
    broken_block: &Block,
) {
    if !player.may_build() {
        return;
    }
    let Some(mirror) = find_enabled_wand(player) else {
        return;
    };
    if mirror.kind == MirrorKind::Empty {
        return;
    }
    let pos_vec = Vector3::new(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z));
    if mirror.position.squared_distance_to_vec(&pos_vec) > MAX_SYMMETRY_RANGE * MAX_SYMMETRY_RANGE {
        return;
    }

    let creative = player.gamemode.load() == GameMode::Creative;
    let copies = mirror.process(pos, BlockStateId::AIR);
    let mut broken_positions = vec![pos];
    let mut seen = Vec::new();
    for (mpos, _) in copies {
        if mpos == pos || seen.contains(&mpos) {
            continue;
        }
        seen.push(mpos);
        if mpos.0.y < world.get_bottom_y() || mpos.0.y > world.get_top_y() {
            continue;
        }
        let (target_block, target_state) = world.get_block_and_state(&mpos);
        if target_state.is_air() {
            continue;
        }
        if !creative && (target_block.id != broken_block.id || target_block.hardness < 0.0) {
            continue;
        }
        let flags = if creative {
            BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_DROPS
        } else {
            BlockFlags::NOTIFY_ALL
        };
        if world.break_block(&mpos, Some(player), flags).is_some() {
            broken_positions.push(mpos);
            if !creative {
                let held = player.inventory.held_item();
                if held.is_damageable() {
                    let slot = player.inventory.get_selected_slot() as usize;
                    player.damage_item_in_inventory_slot(
                        slot,
                        1,
                        &pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND,
                    );
                }
            }
        }
    }
    if broken_positions.len() > 1 {
        broadcast_symmetry_effect(player, mirror.block_pos(), &broken_positions);
    }
}

/// C2S `create:configure_symmetry_wand` (`ConfigureSymmetryWandPacket`).
///
/// Wire layout:
/// - `CatnipStreamCodecs.HAND`: `bool` (`true` = main hand, `false` = offhand)
/// - `SymmetryMirror.STREAM_CODEC`: `i32 BE orientation`, `3 * f64 BE pos`, `string type`, `bool enable`
pub fn handle_configure_symmetry_wand(player: &Player, mut data: &[u8]) {
    let Ok(main_hand) = data.get_bool() else {
        return;
    };
    let Ok(orientation_index) = data.get_i32_be() else {
        return;
    };
    let (Ok(x), Ok(y), Ok(z)) = (data.get_f64_be(), data.get_f64_be(), data.get_f64_be()) else {
        return;
    };
    if !x.is_finite()
        || !y.is_finite()
        || !z.is_finite()
        || x.abs() > 30_000_000.0
        || y.abs() > 30_000_000.0
        || z.abs() > 30_000_000.0
    {
        return;
    }
    let Ok(kind_str) = data.get_str_bounded(64) else {
        return;
    };
    let Ok(enable) = data.get_bool() else {
        return;
    };

    let hand = if main_hand { Hand::Right } else { Hand::Left };
    let mut stack = player.inventory.get_stack_in_hand(hand);
    if stack.item.registry_key != WAND_OF_SYMMETRY {
        return;
    }
    ensure_wand_components(&mut stack);
    let mirror = SymmetryMirror {
        kind: MirrorKind::from_type_name(&kind_str),
        orientation_index,
        position: Vector3::new(x, y, z),
        enable,
    };
    if let Some(wand_id) = mods::data_component_type_id(SYMMETRY_WAND) {
        stack.set_modded_component(wand_id, NbtTag::Compound(mirror.to_nbt()));
    }
    let slot_index = match hand {
        Hand::Right => player.inventory.get_selected_slot() as usize,
        Hand::Left => PlayerInventory::OFF_HAND_SLOT,
    };
    player.inventory.set_stack_in_hand(hand, stack.clone());
    player.sync_hand_slot(slot_index, stack);
}

/// Create's `SymmetryWandItem` (`create:wand_of_symmetry`).
pub struct SymmetryWandItem;

impl ItemMetadata for SymmetryWandItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[WAND_OF_SYMMETRY])
    }
}

impl ItemBehaviour for SymmetryWandItem {
    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        _yaw: f32,
        _pitch: f32,
        hand: Hand,
    ) {
        let mut stack = player.inventory.get_stack_in_hand(hand);
        if stack.item.registry_key != WAND_OF_SYMMETRY {
            return;
        }
        ensure_wand_components(&mut stack);
        if player.get_entity().is_sneaking() {
            player.set_item_cooldown(WAND_OF_SYMMETRY, WAND_COOLDOWN_TICKS);
            return;
        }
        if let Some(en_id) = mods::data_component_type_id(SYMMETRY_WAND_ENABLE) {
            stack.set_modded_component(en_id, NbtTag::Byte(0));
        }
        let slot_index = match hand {
            Hand::Right => player.inventory.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player.inventory.set_stack_in_hand(hand, stack.clone());
        player.sync_hand_slot(slot_index, stack);
    }

    fn use_on_block(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        player.set_item_cooldown(WAND_OF_SYMMETRY, WAND_COOLDOWN_TICKS);
        ensure_wand_components(stack);
        if player.get_entity().is_sneaking() {
            return BlockActionResult::Success;
        }
        let target = location.offset(face.to_offset());
        let target_vec = Vector3::new(
            f64::from(target.0.x),
            f64::from(target.0.y),
            f64::from(target.0.z),
        );
        let facing = player
            .get_entity()
            .get_horizontal_facing()
            .to_block_direction();
        let along_ns = matches!(facing, BlockDirection::North | BlockDirection::South);

        let mut mirror = get_mirror(stack).unwrap_or_else(SymmetryMirror::empty);
        if mirror.kind == MirrorKind::Empty {
            mirror = SymmetryMirror {
                kind: MirrorKind::Plane,
                orientation_index: i32::from(!along_ns),
                position: target_vec,
                enable: true,
            };
        } else {
            mirror.position = target_vec;
            match mirror.kind {
                MirrorKind::Plane => {
                    mirror.orientation_index = i32::from(!along_ns);
                }
                MirrorKind::CrossPlane => {
                    let yaw_mod = (player.get_entity().head_yaw.load() % 90.0).abs();
                    mirror.orientation_index = i32::from(yaw_mod > 22.0 && yaw_mod < 67.0);
                }
                MirrorKind::Empty | MirrorKind::TriplePlane => {}
            }
        }
        if let Some(en_id) = mods::data_component_type_id(SYMMETRY_WAND_ENABLE) {
            stack.set_modded_component(en_id, NbtTag::Byte(1));
        }
        if let Some(wand_id) = mods::data_component_type_id(SYMMETRY_WAND) {
            stack.set_modded_component(wand_id, NbtTag::Compound(mirror.to_nbt()));
        }
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_cross_and_triple_mirrors_reflect_positions_matching_create() {
        let origin = BlockPos::new(13, 64, 7);
        let state = Block::STONE.default_state.id;

        // Plane XY (align 0) flips Z across mirror at (10, 64, 10): z = 7 -> 13.
        let plane_xy = SymmetryMirror {
            kind: MirrorKind::Plane,
            orientation_index: 0,
            position: Vector3::new(10.0, 64.0, 10.0),
            enable: true,
        };
        assert_eq!(
            plane_xy.process(origin, state),
            vec![(BlockPos::new(13, 64, 13), state)]
        );

        // Plane YZ (align 1) flips X across mirror at (10, 64, 10): x = 13 -> 7.
        let plane_yz = SymmetryMirror {
            orientation_index: 1,
            ..plane_xy.clone()
        };
        assert_eq!(
            plane_yz.process(origin, state),
            vec![(BlockPos::new(7, 64, 7), state)]
        );

        // CrossPlane Y (align 0) produces 3 mirrored copies.
        let cross_y = SymmetryMirror {
            kind: MirrorKind::CrossPlane,
            orientation_index: 0,
            position: Vector3::new(10.0, 64.0, 10.0),
            enable: true,
        };
        let cross_positions: Vec<BlockPos> = cross_y
            .process(origin, state)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(
            cross_positions,
            vec![
                BlockPos::new(7, 64, 7),
                BlockPos::new(13, 64, 13),
                BlockPos::new(7, 64, 13),
            ]
        );

        // TriplePlane produces 7 mirrored copies (octant symmetry).
        let triple = SymmetryMirror {
            kind: MirrorKind::TriplePlane,
            orientation_index: 0,
            position: Vector3::new(10.0, 64.0, 10.0),
            enable: true,
        };
        assert_eq!(triple.process(BlockPos::new(13, 64, 9), state).len(), 7);
    }

    #[test]
    fn symmetry_effect_packet_encodes_mirror_and_positions() {
        let mirror = BlockPos::new(10, 64, -5);
        let positions = [BlockPos::new(11, 64, -5), BlockPos::new(9, 64, -5)];
        let bytes = encode_symmetry_effect(mirror, &positions).expect("encode");
        assert_eq!(bytes.len(), 8 + 1 + 16);
        assert_eq!(&bytes[0..8], &mirror.as_long().to_be_bytes());
        assert_eq!(bytes[8], 2);
    }
}
