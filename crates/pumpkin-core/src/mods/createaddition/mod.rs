//! Pumpkin's port of Create Crafts & Additions (`createaddition`).
//!
//! Adds Forge Energy (FE) storage and wire networks (connectors, relays, wire
//! spools), kinetic <-> FE converters (alternator, electric motor, servo motor,
//! rotor/stator/terminals, electric pump), modular accumulators, creative
//! energy, portable energy interfaces, rolling mills, tesla coils, liquid blaze
//! burners, barbed wire, honey/chocolate cakes, and diamond grit sandpaper.

pub mod connectors;
pub mod energy;
pub mod kinetics;
pub mod machines;
pub mod storage;

use std::sync::Arc;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::block::entities::BlockEntity;

/// Mod namespace.
pub const MOD_ID: &str = "createaddition";

/// Block & block entity identifiers.
pub const ELECTRIC_MOTOR: &str = "createaddition:electric_motor";
pub const ELECTRIC_PUMP: &str = "createaddition:electric_pump";
pub const SERVO_MOTOR: &str = "createaddition:servo_motor";
pub const ALTERNATOR: &str = "createaddition:alternator";
pub const ROTOR: &str = "createaddition:rotor";
pub const STATOR: &str = "createaddition:stator";
pub const MOTOR_TERMINAL: &str = "createaddition:motor_terminal";
pub const GENERATOR_TERMINAL: &str = "createaddition:generator_terminal";
pub const ROLLING_MILL: &str = "createaddition:rolling_mill";
pub const CREATIVE_ENERGY: &str = "createaddition:creative_energy";
pub const SMALL_CONNECTOR: &str = "createaddition:connector";
pub const SMALL_LIGHT_CONNECTOR: &str = "createaddition:small_light_connector";
pub const LARGE_CONNECTOR: &str = "createaddition:large_connector";
pub const REDSTONE_RELAY: &str = "createaddition:redstone_relay";
pub const CHOCOLATE_CAKE: &str = "createaddition:chocolate_cake";
pub const HONEY_CAKE: &str = "createaddition:honey_cake";
pub const BARBED_WIRE: &str = "createaddition:barbed_wire";
pub const TESLA_COIL: &str = "createaddition:tesla_coil";
pub const MODULAR_ACCUMULATOR: &str = "createaddition:modular_accumulator";
pub const LIQUID_BLAZE_BURNER: &str = "createaddition:liquid_blaze_burner";
pub const PORTABLE_ENERGY_INTERFACE: &str = "createaddition:portable_energy_interface";
pub const DIGITAL_ADAPTER: &str = "createaddition:digital_adapter";

/// Item identifiers.
pub const SPOOL: &str = "createaddition:spool";
pub const COPPER_SPOOL: &str = "createaddition:copper_spool";
pub const GOLD_SPOOL: &str = "createaddition:gold_spool";
pub const ELECTRUM_SPOOL: &str = "createaddition:electrum_spool";
pub const FESTIVE_SPOOL: &str = "createaddition:festive_spool";
pub const COPPER_WIRE: &str = "createaddition:copper_wire";
pub const GOLD_WIRE: &str = "createaddition:gold_wire";
pub const ELECTRUM_WIRE: &str = "createaddition:electrum_wire";
pub const STRAW: &str = "createaddition:straw";
pub const DIAMOND_GRIT_SANDPAPER: &str = "createaddition:diamond_grit_sandpaper";

/// Fluid identifiers.
pub const SEED_OIL: &str = "createaddition:seed_oil";
pub const BIOETHANOL: &str = "createaddition:bioethanol";

/// Registers all Create Crafts & Additions block behaviours.
pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    blocks.register(kinetics::AlternatorBlock);
    blocks.register(kinetics::ElectricMotorBlock);
    blocks.register(kinetics::ServoMotorBlock);
    blocks.register(kinetics::ElectricPumpBlock);
    blocks.register(kinetics::RotorBlock);
    blocks.register(kinetics::StatorBlock);
    blocks.register(kinetics::MotorTerminalBlock);
    blocks.register(kinetics::GeneratorTerminalBlock);
    blocks.register(kinetics::RollingMillBlock);
    blocks.register(connectors::ConnectorBlock);
    blocks.register(connectors::RedstoneRelayBlock);
    blocks.register(storage::ModularAccumulatorBlock);
    blocks.register(storage::CreativeEnergyBlock);
    blocks.register(storage::PortableEnergyInterfaceBlock);
    blocks.register(storage::DigitalAdapterBlock);
    blocks.register(machines::TeslaCoilBlock);
    blocks.register(machines::LiquidBlazeBurnerBlock);
    blocks.register(machines::BarbedWireBlock);
    blocks.register(machines::CACakeBlock);
}

/// Registers all Create Crafts & Additions item behaviours.
pub fn register_items(items: &mut crate::item::registry::ItemRegistry) {
    items.register(connectors::WireSpoolItem);
    items.register(machines::StrawItem);
    items.register(machines::DiamondGritSandpaperItem);
}

/// Creates a new Create Crafts & Additions block entity.
pub(crate) fn create_block_entity(kind: &str, position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        ALTERNATOR => Some(Arc::new(kinetics::AlternatorBlockEntity::new(position))),
        ELECTRIC_MOTOR => Some(Arc::new(kinetics::ElectricMotorBlockEntity::new(position))),
        SERVO_MOTOR => Some(Arc::new(kinetics::ServoMotorBlockEntity::new(position))),
        ELECTRIC_PUMP => Some(Arc::new(kinetics::ElectricPumpBlockEntity::new(position))),
        ROTOR => Some(Arc::new(kinetics::RotorBlockEntity::new(position))),
        MOTOR_TERMINAL => Some(Arc::new(kinetics::MotorTerminalBlockEntity::new(position))),
        GENERATOR_TERMINAL => Some(Arc::new(kinetics::GeneratorTerminalBlockEntity::new(
            position,
        ))),
        ROLLING_MILL => Some(Arc::new(kinetics::RollingMillBlockEntity::new(position))),
        SMALL_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::new(
            SMALL_CONNECTOR,
            position,
        ))),
        SMALL_LIGHT_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::new(
            SMALL_LIGHT_CONNECTOR,
            position,
        ))),
        LARGE_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::new(
            LARGE_CONNECTOR,
            position,
        ))),
        REDSTONE_RELAY => Some(Arc::new(connectors::RedstoneRelayBlockEntity::new(
            position,
        ))),
        MODULAR_ACCUMULATOR => Some(Arc::new(storage::ModularAccumulatorBlockEntity::new(
            position,
        ))),
        CREATIVE_ENERGY => Some(Arc::new(storage::CreativeEnergyBlockEntity::new(position))),
        PORTABLE_ENERGY_INTERFACE => Some(Arc::new(
            storage::PortableEnergyInterfaceBlockEntity::new(position),
        )),
        DIGITAL_ADAPTER => Some(Arc::new(storage::DigitalAdapterBlockEntity::new(position))),
        TESLA_COIL => Some(Arc::new(machines::TeslaCoilBlockEntity::new(position))),
        LIQUID_BLAZE_BURNER => Some(Arc::new(machines::LiquidBlazeBurnerBlockEntity::new(
            position,
        ))),
        _ => None,
    }
}

/// Restores a Create Crafts & Additions block entity from NBT.
pub(crate) fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        ALTERNATOR => Some(Arc::new(kinetics::AlternatorBlockEntity::read(
            nbt, position,
        ))),
        ELECTRIC_MOTOR => Some(Arc::new(kinetics::ElectricMotorBlockEntity::read(
            nbt, position,
        ))),
        SERVO_MOTOR => Some(Arc::new(kinetics::ServoMotorBlockEntity::read(
            nbt, position,
        ))),
        ELECTRIC_PUMP => Some(Arc::new(kinetics::ElectricPumpBlockEntity::read(
            nbt, position,
        ))),
        ROTOR => Some(Arc::new(kinetics::RotorBlockEntity::read(nbt, position))),
        MOTOR_TERMINAL => Some(Arc::new(kinetics::MotorTerminalBlockEntity::read(
            nbt, position,
        ))),
        GENERATOR_TERMINAL => Some(Arc::new(kinetics::GeneratorTerminalBlockEntity::read(
            nbt, position,
        ))),
        ROLLING_MILL => Some(Arc::new(kinetics::RollingMillBlockEntity::read(
            nbt, position,
        ))),
        SMALL_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::read(
            SMALL_CONNECTOR,
            nbt,
            position,
        ))),
        SMALL_LIGHT_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::read(
            SMALL_LIGHT_CONNECTOR,
            nbt,
            position,
        ))),
        LARGE_CONNECTOR => Some(Arc::new(connectors::ConnectorBlockEntity::read(
            LARGE_CONNECTOR,
            nbt,
            position,
        ))),
        REDSTONE_RELAY => Some(Arc::new(connectors::RedstoneRelayBlockEntity::read(
            nbt, position,
        ))),
        MODULAR_ACCUMULATOR => Some(Arc::new(storage::ModularAccumulatorBlockEntity::read(
            nbt, position,
        ))),
        CREATIVE_ENERGY => Some(Arc::new(storage::CreativeEnergyBlockEntity::new(position))),
        PORTABLE_ENERGY_INTERFACE => Some(Arc::new(
            storage::PortableEnergyInterfaceBlockEntity::read(nbt, position),
        )),
        DIGITAL_ADAPTER => Some(Arc::new(storage::DigitalAdapterBlockEntity::new(position))),
        TESLA_COIL => Some(Arc::new(machines::TeslaCoilBlockEntity::read(
            nbt, position,
        ))),
        LIQUID_BLAZE_BURNER => Some(Arc::new(machines::LiquidBlazeBurnerBlockEntity::read(
            nbt, position,
        ))),
        _ => None,
    }
}
