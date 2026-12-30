//! Design n' Decor's decorative blocks, dyed containers, and full belt item.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use pumpkin_data::block_properties::Axis;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState, BlockStateId, mods};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    BEAM, BELT, BELT_CONNECTOR, DIAGONAL_GIRDER, DIAGONAL_METAL_SUPPORT, METAL_SUPPORT, MOD_ID,
    ORNATE_GRATE, is_bolt, is_catwalk, is_container, is_frontlight, is_lamp, is_large_chain,
    is_velvet, is_wrench_pillar,
};
use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, OnLandedUponArgs, OnNeighborUpdateArgs,
    OnPlaceArgs, PathComputationType, PlacedArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::contraption::axis_name;
use crate::mods::create::contraption::seat::dye_colour;
use crate::mods::create::decoration::{bool_str, horizontal_facing, is_replaceable, set_props};
use crate::mods::create::kinetics::belt;
use crate::mods::create::logistics::vault;
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::is_item;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

// ---------------------------------------------------------------------------
// BeamBlock (`dndecor:beam`).
// ---------------------------------------------------------------------------

pub struct BeamBlock;

impl BlockMetadata for BeamBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BEAM])
    }
}

impl BlockBehaviour for BeamBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked = args.direction.opposite();
        let axis = if clicked.to_axis() == Axis::Y {
            horizontal_facing(args.player).to_axis()
        } else {
            clicked.to_axis()
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[("axis", axis_name(axis)), ("beam", "both")],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return wrench::use_on(&args);
        }
        let state_id = args.world.get_block_state_id(args.position);
        let current = mods::state_prop(state_id, "beam").unwrap_or("both");
        let next_beam = match *args.hit.face {
            BlockDirection::Up => {
                if current == "top" {
                    "both"
                } else {
                    "top"
                }
            }
            BlockDirection::Down => {
                if current == "bottom" {
                    "both"
                } else {
                    "bottom"
                }
            }
            _ => current,
        };
        let next = set_props(args.block, state_id, &[("beam", next_beam)]);
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            play_named_sound(
                args.world,
                "create:wrench_rotate",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
        }
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// BoltBlock (`dndecor:*_bolt`).
// ---------------------------------------------------------------------------

const BOLT_ROTS: [&str; 8] = ["0", "45", "90", "135", "180", "225", "270", "315"];

fn bolt_rot_from_yaw(yaw: f64) -> &'static str {
    let wrapped = yaw.rem_euclid(360.0);
    let idx = (((wrapped + 22.5) / 45.0).floor() as usize) % 8;
    BOLT_ROTS[idx]
}

fn next_bolt_rot(current: &str) -> &'static str {
    let idx = BOLT_ROTS.iter().position(|&r| r == current).unwrap_or(0);
    BOLT_ROTS[(idx + 1) % 8]
}

pub struct BoltBlock;

impl BlockMetadata for BoltBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_bolt)
    }
}

impl BlockBehaviour for BoltBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let face = args.direction.opposite();
        let rot = if face.to_axis() == Axis::Y {
            let mut yaw = f64::from(args.player.get_entity().yaw.load());
            if face == BlockDirection::Up {
                yaw = -(yaw + 180.0);
            }
            bolt_rot_from_yaw(yaw)
        } else {
            "180"
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("facing", direction_name(face)),
                ("rotation", rot),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return wrench::use_on(&args);
        }
        let state_id = args.world.get_block_state_id(args.position);
        let cur = mods::state_prop(state_id, "rotation").unwrap_or("0");
        let next = set_props(args.block, state_id, &[("rotation", next_bolt_rot(cur))]);
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            play_named_sound(
                args.world,
                "create:wrench_rotate",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
        }
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// CatwalkBlock (`dndecor:*_catwalk`).
// ---------------------------------------------------------------------------

pub struct CatwalkBlock;

impl BlockMetadata for CatwalkBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_catwalk)
    }
}

impl BlockBehaviour for CatwalkBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let face = args.direction.opposite();
        let layer = match face {
            BlockDirection::Down => "8".to_owned(),
            BlockDirection::Up => "1".to_owned(),
            _ => {
                let adj = args.position.offset(face.opposite().to_offset());
                let adj_state = args.world.get_block_state_id(&adj);
                if let Some(adj_layer) = mods::state_prop(adj_state, "layer") {
                    adj_layer.to_owned()
                } else {
                    let v = (args.use_item_on.cursor_pos.y * 8.0 + 0.5)
                        .round()
                        .clamp(1.0, 8.0) as u8;
                    v.to_string()
                }
            }
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("layer", &layer),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return wrench::use_on(&args);
            }
            let state_id = args.world.get_block_state_id(args.position);
            let layer: u8 = mods::state_prop(state_id, "layer")
                .and_then(|s| s.parse().ok())
                .unwrap_or(8);
            let next_layer = ((layer % 8) + 1).to_string();
            let next = set_props(args.block, state_id, &[("layer", &next_layer)]);
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            play_named_sound(
                args.world,
                "create:wrench_rotate",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
            return BlockActionResult::Success;
        }
        // Horizontal placement helper when clicking with another catwalk.
        if !args.player.get_entity().is_sneaking()
            && args.player.may_build()
            && let Some(held_block) = Block::from_registry_key(args.item_stack.item.registry_key)
            && is_catwalk(held_block.name)
        {
            let state_id = args.world.get_block_state_id(args.position);
            let layer = mods::state_prop(state_id, "layer").unwrap_or("8");
            let mut dirs = [
                BlockDirection::North,
                BlockDirection::South,
                BlockDirection::East,
                BlockDirection::West,
            ];
            let cx = f64::from(args.hit.cursor_pos.x) - 0.5;
            let cz = f64::from(args.hit.cursor_pos.z) - 0.5;
            dirs.sort_by(|a, b| {
                let da = (f64::from(a.to_offset().x) - cx).hypot(f64::from(a.to_offset().z) - cz);
                let db = (f64::from(b.to_offset().x) - cx).hypot(f64::from(b.to_offset().z) - cz);
                da.total_cmp(&db)
            });
            for d in dirs {
                let target = args.position.offset(d.to_offset());
                if is_replaceable(args.world, &target) {
                    let next =
                        set_props(held_block, held_block.default_state.id, &[("layer", layer)]);
                    args.world
                        .set_block_state(&target, next, BlockFlags::NOTIFY_ALL);
                    if !args.player.is_creative() {
                        args.item_stack.decrement(1);
                    }
                    return BlockActionResult::Success;
                }
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// DiagonalGirderBlock (`dndecor:diagonal_girder`).
// ---------------------------------------------------------------------------

pub struct DiagonalGirderBlock;

impl BlockMetadata for DiagonalGirderBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[DIAGONAL_GIRDER])
    }
}

impl BlockBehaviour for DiagonalGirderBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut dir = horizontal_facing(args.player);
        if args.player.get_entity().is_sneaking() {
            dir = dir.opposite();
        }
        let facing_up = args.direction.opposite() == BlockDirection::Down;
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("facing", direction_name(dir)),
                ("facing_up", bool_str(facing_up)),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return wrench::use_on(&args);
        }
        let state_id = args.world.get_block_state_id(args.position);
        let up = mods::state_prop(state_id, "facing_up") == Some("true");
        let next = set_props(args.block, state_id, &[("facing_up", bool_str(!up))]);
        args.world
            .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
        play_named_sound(
            args.world,
            "create:wrench_rotate",
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            1.0,
            1.0,
            None,
        );
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// FrontlightBlock (`dndecor:*_frontlight`) & LampBlock (`dndecor:*_lamp`).
// ---------------------------------------------------------------------------

fn cycle_additive(cur: &str) -> &'static str {
    match cur {
        "top" => "grate",
        "grate" => "empty",
        _ => "top",
    }
}

fn check_and_flip_bulb(world: &Arc<World>, pos: &BlockPos, block: &Block) {
    let state_id = world.get_block_state_id(pos);
    let signal = block_receives_redstone_power(world, pos);
    let powered = mods::state_prop(state_id, "powered") == Some("true");
    if signal == powered {
        return;
    }
    let lit = mods::state_prop(state_id, "lit") == Some("true");
    let next_lit = if powered { lit } else { !lit };
    let next = set_props(
        block,
        state_id,
        &[("powered", bool_str(signal)), ("lit", bool_str(next_lit))],
    );
    world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
    if !powered {
        let sound = if next_lit {
            Sound::BlockCopperBulbTurnOn
        } else {
            Sound::BlockCopperBulbTurnOff
        };
        world.play_sound(sound, SoundCategory::Blocks, &pos.to_centered_f64());
    }
}

pub struct FrontlightBlock;

impl BlockMetadata for FrontlightBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_frontlight)
    }
}

impl BlockBehaviour for FrontlightBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let face = args.direction.opposite();
        let powered = block_receives_redstone_power(args.world, args.position);
        let additive = if face.to_axis() == Axis::Y {
            "empty"
        } else {
            "top"
        };
        let no_base = args.player.get_entity().is_sneaking();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(face)),
                ("powered", bool_str(powered)),
                ("lit", bool_str(powered)),
                ("additive", additive),
                ("rotated", "false"),
                ("no_base", bool_str(no_base)),
            ],
        )
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        check_and_flip_bulb(args.world, args.position, args.block);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return wrench::use_on(&args);
        }
        let state_id = args.world.get_block_state_id(args.position);
        let face = facing(state_id).unwrap_or(BlockDirection::North);
        let next = if args.hit.face.to_axis() == face.to_axis() {
            let rotated = mods::state_prop(state_id, "rotated") == Some("true");
            set_props(args.block, state_id, &[("rotated", bool_str(!rotated))])
        } else {
            let cur = mods::state_prop(state_id, "additive").unwrap_or("top");
            set_props(args.block, state_id, &[("additive", cycle_additive(cur))])
        };
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            play_named_sound(
                args.world,
                "create:wrench_rotate",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
        }
        BlockActionResult::Success
    }
}

pub struct LampBlock;

impl BlockMetadata for LampBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_lamp)
    }
}

impl BlockBehaviour for LampBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let powered = block_receives_redstone_power(args.world, args.position);
        set_props(
            args.block,
            args.block.default_state.id,
            &[("powered", bool_str(powered)), ("lit", bool_str(powered))],
        )
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        check_and_flip_bulb(args.world, args.position, args.block);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        if args.player.get_entity().is_sneaking() {
            return wrench::use_on(&args);
        }
        let state_id = args.world.get_block_state_id(args.position);
        let lit = mods::state_prop(state_id, "lit") == Some("true");
        let next = set_props(args.block, state_id, &[("lit", bool_str(!lit))]);
        args.world
            .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
        play_named_sound(
            args.world,
            "create:wrench_rotate",
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            1.0,
            1.0,
            None,
        );
        BlockActionResult::Success
    }
}

// ---------------------------------------------------------------------------
// MetalSupportBlock & DiagonalMetalSupportBlock.
// ---------------------------------------------------------------------------

pub struct MetalSupportBlock;

impl BlockMetadata for MetalSupportBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[METAL_SUPPORT])
    }
}

impl BlockBehaviour for MetalSupportBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let axis = horizontal_facing(args.player).rotate_clockwise().to_axis();
        let top = args.world.get_block(&args.position.up()).id != args.block.id;
        set_props(
            args.block,
            args.block.default_state.id,
            &[("axis", axis_name(axis)), ("top", bool_str(top))],
        )
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let top = args.world.get_block(&args.position.up()).id != args.block.id;
        let next = set_props(args.block, state_id, &[("top", bool_str(top))]);
        if next != state_id {
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_LISTENERS);
        }
    }
}

pub struct DiagonalMetalSupportBlock;

impl BlockMetadata for DiagonalMetalSupportBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[DIAGONAL_METAL_SUPPORT])
    }
}

impl BlockBehaviour for DiagonalMetalSupportBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }
}

// ---------------------------------------------------------------------------
// LargeChainBlock, OrnateGrateBlock, VelvetBlock, WrenchPillarBlock.
// ---------------------------------------------------------------------------

pub struct LargeChainBlock;

impl BlockMetadata for LargeChainBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_large_chain)
    }
}

impl BlockBehaviour for LargeChainBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let axis = args.direction.opposite().to_axis();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("axis", axis_name(axis)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct OrnateGrateBlock;

impl BlockMetadata for OrnateGrateBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ORNATE_GRATE])
    }
}

impl BlockBehaviour for OrnateGrateBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        set_props(
            args.block,
            args.block.default_state.id,
            &[("waterlogged", bool_str(args.replacing.water_source()))],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct VelvetBlock;

impl BlockMetadata for VelvetBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_velvet)
    }
}

impl BlockBehaviour for VelvetBlock {
    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if let Some(living) = args.entity.get_living_entity() {
            living.handle_fall_damage(args.entity, args.fall_distance * 0.1, 1.0);
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let Some(colour) = dye_colour(args.item_stack) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(target_block) =
            Block::from_registry_key(&format!("dndecor:{colour}_velvet_block"))
        else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let cur_state = args.world.get_block_state_id(args.position);
        let new_state = target_block.default_state.id;
        if cur_state != new_state {
            args.world
                .set_block_state(args.position, new_state, BlockFlags::NOTIFY_ALL);
            return BlockActionResult::Success;
        }
        // Flood-fill adjacent velvet blocks up to 100 steps (`VelvetBlock.applyDye`).
        for d in BlockDirection::all() {
            let offset = args.position.offset(d.to_offset());
            let (b, st) = args.world.get_block_and_state(&offset);
            if is_velvet(b.name) && st.id != new_state {
                args.world
                    .set_block_state(&offset, new_state, BlockFlags::NOTIFY_ALL);
                return BlockActionResult::Success;
            }
        }
        let mut frontier = VecDeque::new();
        let mut visited = HashSet::new();
        frontier.push_back(*args.position);
        visited.insert(*args.position);
        let mut remaining = 100usize;
        while let Some(pos) = frontier.pop_front() {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            for d in BlockDirection::all() {
                let offset = pos.offset(d.to_offset());
                if !visited.insert(offset) {
                    continue;
                }
                let (b, st) = args.world.get_block_and_state(&offset);
                if !is_velvet(b.name) {
                    continue;
                }
                if st.id != new_state {
                    args.world
                        .set_block_state(&offset, new_state, BlockFlags::NOTIFY_ALL);
                }
                frontier.push_back(offset);
            }
        }
        BlockActionResult::Success
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

pub struct WrenchPillarBlock;

impl BlockMetadata for WrenchPillarBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_wrench_pillar)
    }
}

impl BlockBehaviour for WrenchPillarBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let axis = args.direction.opposite().to_axis();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("axis", axis_name(axis))],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// DyedContainerBlock (`dndecor:*container`).
// ---------------------------------------------------------------------------

fn container_colour_and_solid(name: &str) -> (Option<&str>, bool) {
    let Some(path) = name.strip_prefix("dndecor:") else {
        return (None, false);
    };
    if path == "container" {
        return (None, false);
    }
    if let Some(rest) = path.strip_prefix("solid_")
        && let Some(colour) = rest.strip_suffix("_container")
    {
        return (Some(colour), true);
    }
    if let Some(colour) = path.strip_suffix("_container") {
        return (Some(colour), false);
    }
    (None, false)
}

fn recolour_container_multiblock(
    world: &Arc<World>,
    pos: &BlockPos,
    dye: Option<&str>,
    remove: bool,
) -> bool {
    let (cur_block, _) = world.get_block_and_state(pos);
    let (cur_colour, cur_solid) = container_colour_and_solid(cur_block.name);
    if remove && cur_colour.is_none() {
        return false;
    }
    let add = !remove && !cur_solid && cur_colour == dye;
    if !(add || remove || cur_colour != dye) {
        return false;
    }
    let mode = if add {
        if cur_colour.is_none() { 1 } else { 2 }
    } else if remove {
        i32::from(cur_solid)
    } else if cur_solid {
        2
    } else {
        1
    };
    let next_colour = if remove && cur_solid { cur_colour } else { dye };
    let target_name = match (mode, next_colour) {
        (0, _) | (_, None) => "dndecor:container".to_owned(),
        (2, Some(c)) => format!("dndecor:solid_{c}_container"),
        (_, Some(c)) => format!("dndecor:{c}_container"),
    };
    let Some(target_block) = Block::from_registry_key(&target_name) else {
        return false;
    };

    // Recolour this container block and all contiguous same-type container blocks.
    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    queue.push_back(*pos);
    visited.insert(*pos);
    let orig_name = cur_block.name;
    let mut changed = false;
    while let Some(p) = queue.pop_front() {
        let (b, st) = world.get_block_and_state(&p);
        if b.name != orig_name {
            continue;
        }
        let axis = mods::state_prop(st.id, "axis").unwrap_or("z");
        let large = mods::state_prop(st.id, "large").unwrap_or("false");
        let next = set_props(
            target_block,
            target_block.default_state.id,
            &[("axis", axis), ("large", large)],
        );
        world.set_block_state(&p, next, BlockFlags::NOTIFY_LISTENERS);
        changed = true;
        for d in BlockDirection::all() {
            let n = p.offset(d.to_offset());
            if visited.len() < 81 && visited.insert(n) && world.get_block(&n).name == orig_name {
                queue.push_back(n);
            }
        }
    }
    changed
}

pub struct DyedContainerBlock;

impl BlockMetadata for DyedContainerBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_container)
    }
}

impl BlockBehaviour for DyedContainerBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        vault::ItemVaultBlock.on_place(args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        vault::ItemVaultBlock.placed(args);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if let Some(colour) = dye_colour(args.item_stack) {
            if recolour_container_multiblock(args.world, args.position, Some(colour), false) {
                args.world.play_block_sound_expect(
                    args.player,
                    Sound::ItemDyeUse,
                    SoundCategory::Blocks,
                    *args.position,
                );
                return BlockActionResult::Success;
            }
        } else if (is_item(args.item_stack, "create:sand_paper")
            || is_item(args.item_stack, "minecraft:water_bucket")
            || is_item(args.item_stack, "minecraft:wet_sponge"))
            && recolour_container_multiblock(args.world, args.position, None, true)
        {
            return BlockActionResult::Success;
        }
        vault::ItemVaultBlock.use_with_item(args)
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        vault::ItemVaultBlock.get_comparator_output(args)
    }

    fn is_pathfindable(&self, state: &BlockState, kind: PathComputationType) -> bool {
        vault::ItemVaultBlock.is_pathfindable(state, kind)
    }
}

// ---------------------------------------------------------------------------
// FullBeltConnectorItem (`dndecor:belt_connector`).
// ---------------------------------------------------------------------------

/// `FullBeltConnectorItem`: lays `dndecor:belt` up to 1.25x Create's max belt length (25 blocks).
pub struct FullBeltConnectorItem;

impl ItemMetadata for FullBeltConnectorItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[BELT_CONNECTOR])
    }
}

impl ItemBehaviour for FullBeltConnectorItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        cursor_pos: Vector3<f32>,
        block: &Block,
        server: &crate::server::Server,
    ) -> BlockActionResult {
        belt::use_belt_connector(
            item, player, location, face, cursor_pos, block, server, BELT, 25,
        )
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bolt_rotation_wraps_around_45_degree_sectors() {
        assert_eq!(bolt_rot_from_yaw(0.0), "0");
        assert_eq!(bolt_rot_from_yaw(22.4), "0");
        assert_eq!(bolt_rot_from_yaw(22.6), "45");
        assert_eq!(bolt_rot_from_yaw(-45.0), "315");
        assert_eq!(bolt_rot_from_yaw(359.0), "0");
        assert_eq!(next_bolt_rot("315"), "0");
        assert_eq!(next_bolt_rot("45"), "90");
    }

    #[test]
    fn container_colour_classification_distinguishes_plain_dyed_and_solid() {
        assert_eq!(
            container_colour_and_solid("dndecor:container"),
            (None, false)
        );
        assert_eq!(
            container_colour_and_solid("dndecor:red_container"),
            (Some("red"), false)
        );
        assert_eq!(
            container_colour_and_solid("dndecor:solid_blue_container"),
            (Some("blue"), true)
        );
    }
}
