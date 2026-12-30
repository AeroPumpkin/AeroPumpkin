//! Design n' Decor's decorative multi-size boilers (`dndecor:*_boiler`) and
//! invisible bounding structure blocks (`dndecor:boiler_structure`).

use std::any::Any;
use std::sync::Arc;

use pumpkin_data::block_properties::Axis;
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

use super::{BOILER_BE, BOILER_STRUCTURE, MOD_ID, is_boiler};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, GetStateForNeighborUpdateArgs,
    OnNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs, OnStateReplacedArgs, PlacedArgs,
    UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::mods::create::contraption::axis_name;
use crate::mods::create::decoration::{is_replaceable, set_props};
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

/// Minimal block entity for `dndecor:boiler` (client uses it for expanded render bounds).
pub struct BoilerBlockEntity {
    position: BlockPos,
}

impl BoilerBlockEntity {
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self { position }
    }
}

impl BlockEntity for BoilerBlockEntity {
    fn resource_location(&self) -> &'static str {
        BOILER_BE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::new(position)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn grow_size(size: &str) -> &'static str {
    match size {
        "small" => "normal",
        "normal" => "medium",
        _ => "large",
    }
}

fn shrink_size(size: &str) -> &'static str {
    match size {
        "large" => "medium",
        "medium" => "normal",
        _ => "small",
    }
}

fn boiler_axis(state: BlockStateId) -> Axis {
    match mods::state_prop(state, "axis") {
        Some("x") => Axis::X,
        Some("y") => Axis::Y,
        _ => Axis::Z,
    }
}

fn can_boiler_survive(world: &dyn BlockAccessor, pos: &BlockPos, axis: Axis) -> bool {
    for dir in BlockDirection::all() {
        if dir.to_axis() == axis {
            continue;
        }
        let target_pos = pos.offset(dir.to_offset());
        let (target_block, target_state) = world.get_block_and_state(&target_pos);
        if is_boiler(target_block.name) {
            return false;
        }
        if target_block.name == BOILER_STRUCTURE && facing(target_state.id) != Some(dir.opposite())
        {
            return false;
        }
    }
    true
}

fn has_required_large_space(world: &World, pos: &BlockPos, axis: Axis) -> bool {
    for dir in BlockDirection::all() {
        if dir.to_axis() == axis {
            continue;
        }
        let off = pos.offset(dir.to_offset());
        if world.get_block(&off).name == BOILER_STRUCTURE {
            continue;
        }
        if !is_replaceable(world, &off) {
            return false;
        }
    }
    true
}

/// `BoilerBlock.checkBlocks`: spawns, updates, or clears `dndecor:boiler_structure`
/// on the four faces perpendicular to the boiler's axis.
pub fn check_boiler_blocks(world: &Arc<World>, pos: &BlockPos, state: BlockStateId) {
    let block = Block::from_state_id(state);
    if !is_boiler(block.name) {
        return;
    }
    let Some(structure_block) = Block::from_registry_key(BOILER_STRUCTURE) else {
        return;
    };
    let size = mods::state_prop(state, "size").unwrap_or("small");
    let axis = boiler_axis(state);
    for dir in BlockDirection::all() {
        if dir.to_axis() == axis {
            continue;
        }
        let off = pos.offset(dir.to_offset());
        let (off_block, off_state) = world.get_block_and_state(&off);
        if size == "small" {
            if off_block.name == BOILER_STRUCTURE {
                world.set_block_state(&off, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            }
            continue;
        }
        let new_state = set_props(
            structure_block,
            structure_block.default_state.id,
            &[("facing", direction_name(dir.opposite())), ("size", size)],
        );
        if off_state.id == new_state {
            continue;
        }
        if off_block.name == BOILER_STRUCTURE {
            world.set_block_state(&off, new_state, BlockFlags::NOTIFY_ALL);
            continue;
        }
        if off_state.is_air() || is_replaceable(world, &off) {
            world.set_block_state(&off, new_state, BlockFlags::NOTIFY_ALL);
        }
    }
}

fn wrench_boiler(
    world: &Arc<World>,
    pos: &BlockPos,
    sneaking: bool,
    args: &UseWithItemArgs<'_>,
) -> BlockActionResult {
    let state_id = world.get_block_state_id(pos);
    let block = Block::from_state_id(state_id);
    let size = mods::state_prop(state_id, "size").unwrap_or("small");
    let axis = boiler_axis(state_id);

    if sneaking {
        if size == "small" {
            return wrench::use_on(args);
        }
        let next_size = shrink_size(size);
        if !can_boiler_survive(world.as_ref(), pos, axis) {
            return BlockActionResult::Fail;
        }
        let next_state = set_props(block, state_id, &[("size", next_size)]);
        world.set_block_state(pos, next_state, BlockFlags::NOTIFY_ALL);
        check_boiler_blocks(world, pos, next_state);
        if next_state != state_id {
            play_named_sound(
                world,
                "create:wrench_rotate",
                SoundCategory::Blocks,
                &pos.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
        }
        return BlockActionResult::Success;
    }

    let next_size = grow_size(size);
    if next_size == size {
        return BlockActionResult::Fail;
    }
    if next_size == "large" && !has_required_large_space(world, pos, axis) {
        return BlockActionResult::Fail;
    }
    if !can_boiler_survive(world.as_ref(), pos, axis) {
        return BlockActionResult::Fail;
    }
    let next_state = set_props(block, state_id, &[("size", next_size)]);
    world.set_block_state(pos, next_state, BlockFlags::NOTIFY_ALL);
    check_boiler_blocks(world, pos, next_state);
    if next_state != state_id {
        play_named_sound(
            world,
            "create:wrench_rotate",
            SoundCategory::Blocks,
            &pos.to_centered_f64(),
            1.0,
            1.0,
            None,
        );
    }
    BlockActionResult::Success
}

/// `BoilerBlock` (`dndecor:<metal>_boiler`).
pub struct BoilerBlock;

impl BlockMetadata for BoilerBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks_matching(MOD_ID, is_boiler)
    }
}

impl BlockBehaviour for BoilerBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let axis = args.direction.opposite().to_axis();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("axis", axis_name(axis)), ("size", "small")],
        )
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let axis = args.direction.map_or(Axis::Z, |d| d.opposite().to_axis());
        can_boiler_survive(args.block_accessor, args.position, axis)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        check_boiler_blocks(args.world, args.position, args.state_id);
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        check_boiler_blocks(args.world, args.position, state_id);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        wrench_boiler(
            args.world,
            args.position,
            args.player.get_entity().is_sneaking(),
            &args,
        )
    }
}

// ---------------------------------------------------------------------------
// BoilerStructureBlock (`dndecor:boiler_structure`).
// ---------------------------------------------------------------------------

fn structure_still_valid(world: &World, pos: &BlockPos, state_id: BlockStateId) -> bool {
    let size = mods::state_prop(state_id, "size").unwrap_or("small");
    if size == "small" {
        return false;
    }
    let Some(dir) = facing(state_id) else {
        return false;
    };
    let target_pos = pos.offset(dir.to_offset());
    let (target_block, target_state) = world.get_block_and_state(&target_pos);
    is_boiler(target_block.name)
        && mods::state_prop(target_state.id, "size") == Some(size)
        && boiler_axis(target_state.id) != dir.to_axis()
}

fn structure_master(world: &World, pos: &BlockPos, state_id: BlockStateId) -> Option<BlockPos> {
    let dir = facing(state_id)?;
    let next = pos.offset(dir.to_offset());
    let (block, next_state) = world.get_block_and_state(&next);
    if block.name == BOILER_STRUCTURE {
        return facing(next_state.id).map(|d| next.offset(d.to_offset()));
    }
    Some(next)
}

/// `BoilerStructureBlock` (`dndecor:boiler_structure`).
pub struct BoilerStructureBlock;

impl BlockMetadata for BoilerStructureBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BOILER_STRUCTURE])
    }
}

impl BlockBehaviour for BoilerStructureBlock {
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if !wrench::is_wrench(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let state_id = args.world.get_block_state_id(args.position);
        if structure_still_valid(args.world, args.position, state_id)
            && let Some(master_pos) = structure_master(args.world, args.position, state_id)
        {
            let sneaking = args.player.get_entity().is_sneaking();
            return wrench_boiler(args.world, &master_pos, sneaking, &args);
        }
        args.world.set_block_state(
            args.position,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if !structure_still_valid(args.world, args.position, args.state_id) {
            args.world
                .schedule_block_tick(args.block, *args.position, 1, TickPriority::Normal);
        }
        args.state_id
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        if !structure_still_valid(args.world, args.position, state_id) {
            args.world.set_block_state(
                args.position,
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved {
            return;
        }
        let new_state = args.world.get_block_state(args.position);
        if !new_state.is_air() {
            return;
        }
        if structure_still_valid(args.world, args.position, args.old_state_id)
            && let Some(master_pos) = structure_master(args.world, args.position, args.old_state_id)
        {
            args.world
                .break_block(&master_pos, None, BlockFlags::NOTIFY_ALL);
        }
    }
}
