//! Pumpkin's port of Create: Design n' Decor (`dndecor`).
//!
//! Adds decorative and industrial Create variants (cogwheels, flywheels,
//! large fans, stone crushing wheels and millstones, dyed display boards,
//! dyed containers, full belts, metal boilers, stepped levers, breaker
//! switches, text plates, beams, bolts, catwalks, frontlights, lamps,
//! girders, supports, large chains, ornate grates, velvet blocks, and
//! wrench-rotatable pillars).

pub mod boiler;
pub mod decor;
pub mod redstone;
pub mod text_plate;

use std::sync::Arc;

use pumpkin_data::mods;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::block::entities::BlockEntity;

/// Mod namespace.
pub const MOD_ID: &str = "dndecor";

/// Block & block entity identifiers.
pub const BELT: &str = "dndecor:belt";
pub const BELT_CONNECTOR: &str = "dndecor:belt_connector";
pub const BOILER_BE: &str = "dndecor:boiler";
pub const BOILER_STRUCTURE: &str = "dndecor:boiler_structure";
pub const BREAKER_SWITCH: &str = "dndecor:breaker_switch";
pub const STEPPED_LEVER: &str = "dndecor:stepped_lever";
pub const TEXT_PLATE: &str = "dndecor:text_plate";
pub const DYED_CONTAINER_BE: &str = "dndecor:dyed_container";
pub const FLAP_DISPLAY_BE: &str = "dndecor:flap_display";
pub const FLYWHEEL_BE: &str = "dndecor:flywheel";
pub const COGWHEEL_BE: &str = "dndecor:cogwheel";
pub const BEAM: &str = "dndecor:beam";
pub const DIAGONAL_GIRDER: &str = "dndecor:diagonal_girder";
pub const METAL_SUPPORT: &str = "dndecor:metal_support";
pub const DIAGONAL_METAL_SUPPORT: &str = "dndecor:diagonal_metal_support";
pub const ORNATE_GRATE: &str = "dndecor:ornate_grate";

#[must_use]
pub fn is_small_cogwheel(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_cogwheel") && !path.contains("large_")
}

#[must_use]
pub fn is_large_cogwheel(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_cogwheel") && path.contains("large_")
}

#[must_use]
pub fn is_flywheel(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path == "large_fan" || path.ends_with("_flywheel") || path.ends_with("_large_fan")
}

#[must_use]
pub fn is_crushing_wheel(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_crushing_wheel")
}

#[must_use]
pub fn is_millstone(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_millstone")
}

#[must_use]
pub fn is_display_board(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_display_board")
}

#[must_use]
pub fn is_container(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path == "container" || path.ends_with("_container")
}

#[must_use]
pub fn is_boiler(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_boiler")
}

#[must_use]
pub fn is_frontlight(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_frontlight")
}

#[must_use]
pub fn is_lamp(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_lamp")
}

#[must_use]
pub fn is_catwalk(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_catwalk")
}

#[must_use]
pub fn is_large_chain(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.starts_with("large_") && path.ends_with("_chain")
}

#[must_use]
pub fn is_bolt(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_cross_bolt")
        || path.ends_with("_dash_bolt")
        || path.ends_with("_dot_bolt")
        || path.ends_with("_flat_bolt")
}

#[must_use]
pub fn is_velvet(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path.ends_with("_velvet_block")
}

#[must_use]
pub fn is_wrench_pillar(name: &str) -> bool {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return false;
    };
    path == "large_metal_girder"
        || path.ends_with("_large_metal_girder")
        || path.ends_with("_sheet_metal")
}

/// Resolves a registered block entity type name to its `&'static str` entry in
/// the active profile so dynamic stone-type BEs keep their exact registry ID.
fn static_be_kind(kind: &str) -> Option<&'static str> {
    mods::block_entity_type_id(kind).and_then(mods::block_entity_type)
}

/// Registers the behaviours of Design n' Decor's blocks.
pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    blocks.register(boiler::BoilerBlock);
    blocks.register(boiler::BoilerStructureBlock);
    blocks.register(redstone::SteppedLeverBlock);
    blocks.register(redstone::BreakerSwitchBlock);
    blocks.register(text_plate::TextPlateBlock);
    blocks.register(decor::BeamBlock);
    blocks.register(decor::BoltBlock);
    blocks.register(decor::CatwalkBlock);
    blocks.register(decor::DiagonalGirderBlock);
    blocks.register(decor::FrontlightBlock);
    blocks.register(decor::LampBlock);
    blocks.register(decor::MetalSupportBlock);
    blocks.register(decor::DiagonalMetalSupportBlock);
    blocks.register(decor::LargeChainBlock);
    blocks.register(decor::OrnateGrateBlock);
    blocks.register(decor::VelvetBlock);
    blocks.register(decor::WrenchPillarBlock);
    blocks.register(decor::DyedContainerBlock);
}

/// Registers the behaviours of Design n' Decor's items.
pub fn register_items(items: &mut crate::item::registry::ItemRegistry) {
    items.register(decor::FullBeltConnectorItem);
}

/// Creates a new block entity for a Design n' Decor BE type.
pub(crate) fn create_block_entity(kind: &str, position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        BOILER_BE => Some(Arc::new(boiler::BoilerBlockEntity::new(position))),
        STEPPED_LEVER => Some(Arc::new(redstone::SteppedLeverBlockEntity::new(position))),
        BREAKER_SWITCH => Some(Arc::new(redstone::BreakerSwitchBlockEntity::new(position))),
        TEXT_PLATE => Some(Arc::new(text_plate::TextPlateBlockEntity::new(position))),
        COGWHEEL_BE => Some(Arc::new(
            crate::mods::create::kinetics::blocks::KineticBlockEntity::simple(
                COGWHEEL_BE,
                position,
            ),
        )),
        FLYWHEEL_BE => Some(Arc::new(
            crate::mods::create::fluids::steam::FlywheelBlockEntity::new_with_kind(
                FLYWHEEL_BE,
                position,
            ),
        )),
        BELT => Some(Arc::new(
            crate::mods::create::kinetics::belt::BeltBlockEntity::new_with_kind(BELT, position),
        )),
        FLAP_DISPLAY_BE => Some(Arc::new(
            crate::mods::create::displays::FlapDisplayBlockEntity::new_with_kind(
                FLAP_DISPLAY_BE,
                position,
            ),
        )),
        DYED_CONTAINER_BE => Some(Arc::new(
            crate::mods::create::logistics::vault::ItemVaultBlockEntity::new_with_kind(
                DYED_CONTAINER_BE,
                position,
            ),
        )),
        _ if is_crushing_wheel(kind) => {
            let static_kind = static_be_kind(kind)?;
            Some(Arc::new(
                crate::mods::create::kinetics::crusher::CrushingWheelBlockEntity::new_with_kind(
                    static_kind,
                    position,
                ),
            ))
        }
        _ if is_millstone(kind) => {
            let static_kind = static_be_kind(kind)?;
            Some(Arc::new(
                crate::mods::create::kinetics::machines::millstone::MillstoneBlockEntity::new_with_kind(
                    static_kind,
                    position,
                ),
            ))
        }
        _ => None,
    }
}

/// Restores a Design n' Decor block entity from NBT.
pub(crate) fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    match kind {
        BOILER_BE => Some(Arc::new(boiler::BoilerBlockEntity::new(position))),
        STEPPED_LEVER => Some(Arc::new(redstone::SteppedLeverBlockEntity::read(
            nbt, position,
        ))),
        BREAKER_SWITCH => Some(Arc::new(redstone::BreakerSwitchBlockEntity::read(
            nbt, position,
        ))),
        TEXT_PLATE => Some(Arc::new(text_plate::TextPlateBlockEntity::read(
            nbt, position,
        ))),
        COGWHEEL_BE => Some(Arc::new(
            crate::mods::create::kinetics::blocks::KineticBlockEntity::read_simple(
                COGWHEEL_BE,
                nbt,
                position,
            ),
        )),
        FLYWHEEL_BE => Some(Arc::new(
            crate::mods::create::fluids::steam::FlywheelBlockEntity::read_with_kind(
                FLYWHEEL_BE,
                nbt,
                position,
            ),
        )),
        BELT => Some(Arc::new(
            crate::mods::create::kinetics::belt::BeltBlockEntity::read_with_kind(
                BELT, nbt, position,
            ),
        )),
        FLAP_DISPLAY_BE => Some(Arc::new(
            crate::mods::create::displays::FlapDisplayBlockEntity::read_with_kind(
                FLAP_DISPLAY_BE,
                nbt,
                position,
            ),
        )),
        DYED_CONTAINER_BE => Some(Arc::new(
            crate::mods::create::logistics::vault::ItemVaultBlockEntity::read_with_kind(
                DYED_CONTAINER_BE,
                nbt,
                position,
            ),
        )),
        _ if is_crushing_wheel(kind) => {
            let static_kind = static_be_kind(kind)?;
            Some(Arc::new(
                crate::mods::create::kinetics::crusher::CrushingWheelBlockEntity::read_with_kind(
                    static_kind,
                    nbt,
                    position,
                ),
            ))
        }
        _ if is_millstone(kind) => {
            let static_kind = static_be_kind(kind)?;
            Some(Arc::new(
                crate::mods::create::kinetics::machines::millstone::MillstoneBlockEntity::read_with_kind(
                    static_kind,
                    nbt,
                    position,
                ),
            ))
        }
        _ => None,
    }
}
