//! Forge Energy (FE) storage primitives, capability lookup, and wire node
//! representations matching Create Crafts & Additions' NBT format.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use super::{
    COPPER_SPOOL, COPPER_WIRE, ELECTRUM_SPOOL, ELECTRUM_WIRE, FESTIVE_SPOOL, GOLD_SPOOL, GOLD_WIRE,
};
use crate::mods::create::logistics::inventory;
use crate::world::World;

/// Forge Energy (`IEnergyStorage`) equivalent.
pub trait EnergyStorage: Send + Sync {
    fn receive_energy(&self, max_receive: i32, simulate: bool) -> i32;
    fn extract_energy(&self, max_extract: i32, simulate: bool) -> i32;
    fn energy_stored(&self) -> i32;
    fn max_energy_stored(&self) -> i32;
    fn can_extract(&self) -> bool;
    fn can_receive(&self) -> bool;
}

#[derive(Clone, Copy)]
struct EnergyInner {
    energy: i32,
    capacity: i32,
    max_receive: i32,
    max_extract: i32,
}

/// `InternalEnergyStorage`: thread-safe FE buffer matching `"energy"` NBT key.
pub struct InternalEnergyStorage {
    inner: Mutex<EnergyInner>,
}

impl InternalEnergyStorage {
    #[must_use]
    pub fn new(capacity: i32, max_receive: i32, max_extract: i32) -> Self {
        Self {
            inner: Mutex::new(EnergyInner {
                energy: 0,
                capacity: capacity.max(0),
                max_receive: max_receive.max(0),
                max_extract: max_extract.max(0),
            }),
        }
    }

    pub fn read_nbt(&self, nbt: &NbtCompound) {
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.energy = nbt.get_int("energy").unwrap_or(0).clamp(0, g.capacity);
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_int("energy", g.energy);
    }

    pub fn set_capacity(&self, capacity: i32) {
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.capacity = capacity.max(0);
        if g.energy > g.capacity {
            g.energy = g.capacity;
        }
    }

    pub fn internal_produce_energy(&self, produce: i32) -> i32 {
        if produce <= 0 {
            return 0;
        }
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = g.energy;
        g.energy = g.energy.saturating_add(produce).min(g.capacity);
        g.energy - old
    }

    pub fn internal_consume_energy(&self, consume: i32) -> i32 {
        if consume <= 0 {
            return 0;
        }
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = g.energy;
        g.energy = g.energy.saturating_sub(consume).max(0);
        old - g.energy
    }
}

impl EnergyStorage for InternalEnergyStorage {
    fn receive_energy(&self, max_receive: i32, simulate: bool) -> i32 {
        if max_receive <= 0 {
            return 0;
        }
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.max_receive <= 0 {
            return 0;
        }
        let accepted = (g.capacity - g.energy)
            .min(g.max_receive)
            .min(max_receive)
            .max(0);
        if !simulate {
            g.energy += accepted;
        }
        accepted
    }

    fn extract_energy(&self, max_extract: i32, simulate: bool) -> i32 {
        if max_extract <= 0 {
            return 0;
        }
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.max_extract <= 0 {
            return 0;
        }
        let extracted = g.energy.min(g.max_extract).min(max_extract).max(0);
        if !simulate {
            g.energy -= extracted;
        }
        extracted
    }

    fn energy_stored(&self) -> i32 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .energy
    }

    fn max_energy_stored(&self) -> i32 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capacity
    }

    fn can_extract(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .max_extract
            > 0
    }

    fn can_receive(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .max_receive
            > 0
    }
}

/// `CreativeEnergyStorage`: infinite FE source and sink.
pub struct CreativeEnergyStorage;

impl EnergyStorage for CreativeEnergyStorage {
    fn receive_energy(&self, max_receive: i32, _simulate: bool) -> i32 {
        max_receive.max(0)
    }

    fn extract_energy(&self, max_extract: i32, _simulate: bool) -> i32 {
        max_extract.max(0)
    }

    fn energy_stored(&self) -> i32 {
        i32::MAX
    }

    fn max_energy_stored(&self) -> i32 {
        i32::MAX
    }

    fn can_extract(&self) -> bool {
        true
    }

    fn can_receive(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// WireType & LocalNode (`WireType.java`, `LocalNode.java`).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireType {
    Copper = 0,
    Gold = 1,
    Electrum = 2,
    Festive = 3,
}

impl WireType {
    #[must_use]
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Gold,
            2 => Self::Electrum,
            3 => Self::Festive,
            _ => Self::Copper,
        }
    }

    #[must_use]
    pub fn from_spool_key(key: &str) -> Option<Self> {
        match key {
            COPPER_SPOOL => Some(Self::Copper),
            GOLD_SPOOL => Some(Self::Gold),
            ELECTRUM_SPOOL => Some(Self::Electrum),
            FESTIVE_SPOOL => Some(Self::Festive),
            _ => None,
        }
    }

    #[must_use]
    pub const fn transfer(self) -> i32 {
        match self {
            Self::Copper | Self::Festive => 256,
            Self::Gold => 1024,
            Self::Electrum => 8196,
        }
    }

    #[must_use]
    pub fn wire_drop(self) -> Option<ItemStack> {
        let key = match self {
            Self::Copper | Self::Festive => COPPER_WIRE,
            Self::Gold => GOLD_WIRE,
            Self::Electrum => ELECTRUM_WIRE,
        };
        Item::from_registry_key(key).map(|item| ItemStack::new(4, item))
    }

    #[must_use]
    pub fn spool_drop(self) -> Option<ItemStack> {
        let key = match self {
            Self::Copper => COPPER_SPOOL,
            Self::Gold => GOLD_SPOOL,
            Self::Electrum => ELECTRUM_SPOOL,
            Self::Festive => FESTIVE_SPOOL,
        };
        Item::from_registry_key(key).map(|item| ItemStack::new(1, item))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LocalNode {
    pub index: i32,
    pub other_index: i32,
    pub wire_type: WireType,
    pub relative_pos: Vector3<i32>,
}

impl LocalNode {
    #[must_use]
    pub const fn target_pos(self, origin: BlockPos) -> BlockPos {
        BlockPos::new(
            origin.0.x + self.relative_pos.x,
            origin.0.y + self.relative_pos.y,
            origin.0.z + self.relative_pos.z,
        )
    }

    #[must_use]
    pub fn write_nbt(self) -> NbtCompound {
        let mut tag = NbtCompound::new();
        tag.put_int("id", self.index);
        tag.put_int("other", self.other_index);
        tag.put_int("type", self.wire_type as i32);
        tag.put_int("x", self.relative_pos.x);
        tag.put_int("y", self.relative_pos.y);
        tag.put_int("z", self.relative_pos.z);
        tag
    }

    #[must_use]
    pub fn read_nbt(tag: &NbtCompound) -> Self {
        Self {
            index: tag.get_int("id").unwrap_or(0),
            other_index: tag.get_int("other").unwrap_or(0),
            wire_type: WireType::from_index(tag.get_int("type").unwrap_or(0)),
            relative_pos: Vector3::new(
                tag.get_int("x").unwrap_or(0),
                tag.get_int("y").unwrap_or(0),
                tag.get_int("z").unwrap_or(0),
            ),
        }
    }
}

#[must_use]
pub fn read_nodes_list(nbt: &NbtCompound, max_nodes: usize) -> Vec<Option<LocalNode>> {
    let mut out = vec![None; max_nodes];
    if let Some(list) = nbt.get_list("nodes") {
        for tag in list {
            if let NbtTag::Compound(comp) = tag {
                let node = LocalNode::read_nbt(comp);
                if let Ok(idx) = usize::try_from(node.index)
                    && idx < max_nodes
                {
                    out[idx] = Some(node);
                }
            }
        }
    }
    out
}

pub fn write_nodes_list(nodes: &[Option<LocalNode>], nbt: &mut NbtCompound) {
    let list: Vec<NbtTag> = nodes
        .iter()
        .flatten()
        .map(|node| NbtTag::Compound(node.write_nbt()))
        .collect();
    nbt.put_list("nodes", list);
}

// ---------------------------------------------------------------------------
// Capability resolution & wire-network energy distribution.
// ---------------------------------------------------------------------------

/// Resolves the `EnergyStorage` exposed by the block at `pos` on `side`.
#[must_use]
pub fn energy_storage_at(
    world: &World,
    pos: &BlockPos,
    side: Option<BlockDirection>,
) -> Option<Arc<dyn EnergyStorage>> {
    let be = world.get_block_entity(pos)?;
    if let Some(alt) =
        inventory::downcast_block_entity::<super::kinetics::AlternatorBlockEntity>(&be)
    {
        return Some(alt.energy());
    }
    if let Some(motor) =
        inventory::downcast_block_entity::<super::kinetics::ElectricMotorBlockEntity>(&be)
    {
        return Some(motor.energy());
    }
    if let Some(servo) =
        inventory::downcast_block_entity::<super::kinetics::ServoMotorBlockEntity>(&be)
    {
        return Some(servo.energy());
    }
    if let Some(pump) =
        inventory::downcast_block_entity::<super::kinetics::ElectricPumpBlockEntity>(&be)
    {
        return Some(pump.energy());
    }
    if let Some(mt) =
        inventory::downcast_block_entity::<super::kinetics::MotorTerminalBlockEntity>(&be)
    {
        return Some(mt.energy());
    }
    if let Some(gt) =
        inventory::downcast_block_entity::<super::kinetics::GeneratorTerminalBlockEntity>(&be)
    {
        return Some(gt.energy());
    }
    if let Some(acc) =
        inventory::downcast_block_entity::<super::storage::ModularAccumulatorBlockEntity>(&be)
    {
        return Some(acc.energy(world));
    }
    if let Some(ce) =
        inventory::downcast_block_entity::<super::storage::CreativeEnergyBlockEntity>(&be)
    {
        return Some(ce.energy());
    }
    if let Some(pei) =
        inventory::downcast_block_entity::<super::storage::PortableEnergyInterfaceBlockEntity>(&be)
    {
        return Some(pei.energy());
    }
    if let Some(coil) =
        inventory::downcast_block_entity::<super::machines::TeslaCoilBlockEntity>(&be)
    {
        if let Some(s) = side
            && crate::mods::simulated::directional_axis::facing(world.get_block_state_id(pos))
                .map(|d| d.opposite())
                == Some(s)
        {
            return None;
        }
        return Some(coil.energy());
    }
    None
}

/// Pushes up to `amount` FE from `source_pos` across its connected wire graph
/// to reachable `Push` connectors and lights up any `small_light_connector`
/// nodes along the network. Returns total FE delivered.
pub fn distribute_over_wires(world: &Arc<World>, source_pos: BlockPos, available: i32) -> i32 {
    if available <= 0 {
        return 0;
    }
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(source_pos);
    queue.push_back((source_pos, available));

    let mut remaining = available;
    let mut steps = 0usize;

    while let Some((pos, cap)) = queue.pop_front() {
        if remaining <= 0 || steps >= 256 {
            break;
        }
        steps += 1;
        let Some(be) = world.get_block_entity(&pos) else {
            continue;
        };

        if let Some(conn) =
            inventory::downcast_block_entity::<super::connectors::ConnectorBlockEntity>(&be)
        {
            if pos != source_pos {
                let consumed = conn.receive_from_network(world, remaining.min(cap));
                remaining -= consumed;
                if remaining <= 0 {
                    break;
                }
            }
            for node in conn.snapshot_nodes() {
                let next = node.target_pos(pos);
                let edge_cap = cap.min(node.wire_type.transfer());
                if visited.insert(next) {
                    queue.push_back((next, edge_cap));
                }
            }
        } else if let Some(relay) =
            inventory::downcast_block_entity::<super::connectors::RedstoneRelayBlockEntity>(&be)
        {
            let powered = pumpkin_data::mods::state_prop(world.get_block_state_id(&pos), "powered")
                == Some("true");
            if !powered {
                continue;
            }
            for node in relay.snapshot_nodes() {
                let next = node.target_pos(pos);
                let edge_cap = cap.min(node.wire_type.transfer());
                if visited.insert(next) {
                    queue.push_back((next, edge_cap));
                }
            }
        }
    }

    available - remaining
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_storage_caps_and_roundtrips_nbt() {
        let storage = InternalEnergyStorage::new(1000, 300, 200);
        assert_eq!(storage.receive_energy(500, true), 300);
        assert_eq!(storage.energy_stored(), 0);
        assert_eq!(storage.receive_energy(500, false), 300);
        assert_eq!(storage.extract_energy(500, false), 200);
        assert_eq!(storage.energy_stored(), 100);

        let mut nbt = NbtCompound::new();
        storage.write_nbt(&mut nbt);
        let restored = InternalEnergyStorage::new(1000, 300, 200);
        restored.read_nbt(&nbt);
        assert_eq!(restored.energy_stored(), 100);
    }

    #[test]
    fn wire_nodes_roundtrip_exact_ca_nbt_schema() {
        let node = LocalNode {
            index: 1,
            other_index: 3,
            wire_type: WireType::Gold,
            relative_pos: Vector3::new(-4, 2, 7),
        };
        let mut nbt = NbtCompound::new();
        write_nodes_list(&[None, Some(node)], &mut nbt);
        let decoded = read_nodes_list(&nbt, 4);
        assert!(decoded[0].is_none());
        let restored = decoded[1].expect("slot 1 should round-trip");
        assert_eq!(restored.index, 1);
        assert_eq!(restored.other_index, 3);
        assert_eq!(restored.wire_type, WireType::Gold);
        assert_eq!(restored.relative_pos, Vector3::new(-4, 2, 7));
        assert_eq!(
            restored.target_pos(BlockPos::new(10, 64, 10)),
            BlockPos::new(6, 66, 17)
        );
    }
}
