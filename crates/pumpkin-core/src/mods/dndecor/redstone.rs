//! Design n' Decor's stepped lever (`dndecor:stepped_lever`) and breaker
//! switch (`dndecor:breaker_switch`).

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState, BlockStateId, mods};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use super::{BREAKER_SWITCH, MOD_ID, STEPPED_LEVER};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, EmitsRedstonePowerArgs, GetRedstonePowerArgs, NormalUseArgs,
    OnPlaceArgs, OnStateReplacedArgs, PathComputationType,
};
use crate::entity::EntityBase;
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const CHANGE_DELAY: i32 = 15;

fn connected_direction(state_id: BlockStateId) -> BlockDirection {
    match mods::state_prop(state_id, "face") {
        Some("ceiling") => BlockDirection::Down,
        Some("floor") => BlockDirection::Up,
        _ => facing(state_id).unwrap_or(BlockDirection::North),
    }
}

fn place_face_attached(args: &OnPlaceArgs<'_>) -> BlockStateId {
    let clicked = args.direction.opposite();
    let (face, dir) = match clicked {
        BlockDirection::Up => ("floor", horizontal_facing(args.player)),
        BlockDirection::Down => ("ceiling", horizontal_facing(args.player)),
        other => ("wall", other),
    };
    set_props(
        args.block,
        args.block.default_state.id,
        &[("face", face), ("facing", direction_name(dir))],
    )
}

fn update_lever_neighbors(
    world: &Arc<World>,
    pos: &BlockPos,
    state_id: BlockStateId,
    _block: &Block,
) {
    world.update_neighbors(pos, None);
    let support = pos.offset(connected_direction(state_id).opposite().to_offset());
    world.update_neighbors(&support, None);
}

// ---------------------------------------------------------------------------
// SteppedLeverBlock & SteppedLeverBlockEntity (`dndecor:stepped_lever`).
// ---------------------------------------------------------------------------

/// `SteppedLeverBE`: 16-step analog lever (`State` 0..=15).
pub struct SteppedLeverBlockEntity {
    position: BlockPos,
    state: Mutex<i32>,
    change_timer: Mutex<i32>,
}

impl SteppedLeverBlockEntity {
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            state: Mutex::new(0),
            change_timer: Mutex::new(0),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("State").unwrap_or(0).clamp(0, 15);
        *be.change_timer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ChangeTimer").unwrap_or(0);
        be
    }

    fn state(&self) -> i32 {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn change_state(&self, world: &Arc<World>, back: bool) -> Option<i32> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = *st;
        *st = (prev + if back { -1 } else { 1 }).clamp(0, 15);
        let next = *st;
        drop(st);
        (prev != next).then(|| {
            *self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = CHANGE_DELAY;
            if let Some(be) = world.get_block_entity(&self.position) {
                world.update_block_entity(&be);
            }
            next
        })
    }
}

impl BlockEntity for SteppedLeverBlockEntity {
    fn resource_location(&self) -> &'static str {
        STEPPED_LEVER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let fire = {
            let mut timer = self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *timer > 0 {
                *timer -= 1;
                *timer == 0
            } else {
                false
            }
        };
        if fire {
            let (block, state) = world.get_block_and_state(&self.position);
            update_lever_neighbors(world, &self.position, state.id, block);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("State", self.state());
        nbt.put_int(
            "ChangeTimer",
            *self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `SteppedLeverBlock` (`dndecor:stepped_lever`).
pub struct SteppedLeverBlock;

impl BlockMetadata for SteppedLeverBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[STEPPED_LEVER])
    }
}

impl BlockBehaviour for SteppedLeverBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        place_face_attached(&args)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let sneak = args.player.get_entity().is_sneaking();
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(lever) = be.as_any().downcast_ref::<SteppedLeverBlockEntity>()
            && lever.change_state(args.world, sneak).is_some()
        {
            args.world.play_block_sound_expect(
                args.player,
                Sound::BlockLeverClick,
                SoundCategory::Blocks,
                *args.position,
            );
        }
        BlockActionResult::Success
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        args.world
            .get_block_entity(args.position)
            .and_then(|be| {
                be.as_any()
                    .downcast_ref::<SteppedLeverBlockEntity>()
                    .map(SteppedLeverBlockEntity::state)
            })
            .unwrap_or(0) as u8
    }

    fn get_strong_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if connected_direction(args.state.id) == args.direction {
            self.get_weak_redstone_power(args)
        } else {
            0
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved || args.world.get_block(args.position).id == args.block.id {
            return;
        }
        update_lever_neighbors(args.world, args.position, args.old_state_id, args.block);
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// BreakerSwitchBlock & BreakerSwitchBlockEntity (`dndecor:breaker_switch`).
// ---------------------------------------------------------------------------

/// `BreakerSwitchBE`: 3-step switch (`State` 0, 1, 2 -> redstone 0, 8, 15).
pub struct BreakerSwitchBlockEntity {
    position: BlockPos,
    state: Mutex<i32>,
    change_timer: Mutex<i32>,
}

impl BreakerSwitchBlockEntity {
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            state: Mutex::new(0),
            change_timer: Mutex::new(0),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("State").unwrap_or(0).clamp(0, 2);
        *be.change_timer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ChangeTimer").unwrap_or(0);
        be
    }

    fn state(&self) -> i32 {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn signal(&self) -> u8 {
        ((self.state() as f32 / 2.0) * 15.0).round() as u8
    }

    fn change_state(&self, world: &Arc<World>, sneak: bool) -> Option<i32> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = *st;
        *st = (prev + if sneak { -1 } else { 1 }).clamp(0, 2);
        let next = *st;
        drop(st);
        (prev != next).then(|| {
            *self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = CHANGE_DELAY;
            if let Some(be) = world.get_block_entity(&self.position) {
                world.update_block_entity(&be);
            }
            next
        })
    }
}

impl BlockEntity for BreakerSwitchBlockEntity {
    fn resource_location(&self) -> &'static str {
        BREAKER_SWITCH
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let fire = {
            let mut timer = self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *timer > 0 {
                *timer -= 1;
                *timer == 0
            } else {
                false
            }
        };
        if fire {
            let (block, state) = world.get_block_and_state(&self.position);
            update_lever_neighbors(world, &self.position, state.id, block);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("State", self.state());
        nbt.put_int(
            "ChangeTimer",
            *self
                .change_timer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `BreakerSwitchBlock` (`dndecor:breaker_switch`).
pub struct BreakerSwitchBlock;

impl BlockMetadata for BreakerSwitchBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BREAKER_SWITCH])
    }
}

impl BlockBehaviour for BreakerSwitchBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        place_face_attached(&args)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let sneak = args.player.get_entity().is_sneaking();
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(sw) = be.as_any().downcast_ref::<BreakerSwitchBlockEntity>()
            && sw.change_state(args.world, sneak).is_some()
        {
            args.world.play_block_sound_expect(
                args.player,
                Sound::BlockLeverClick,
                SoundCategory::Blocks,
                *args.position,
            );
        }
        BlockActionResult::Success
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        args.world
            .get_block_entity(args.position)
            .and_then(|be| {
                be.as_any()
                    .downcast_ref::<BreakerSwitchBlockEntity>()
                    .map(BreakerSwitchBlockEntity::signal)
            })
            .unwrap_or(0)
    }

    fn get_strong_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if connected_direction(args.state.id) == args.direction {
            self.get_weak_redstone_power(args)
        } else {
            0
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved || args.world.get_block(args.position).id == args.block.id {
            return;
        }
        update_lever_neighbors(args.world, args.position, args.old_state_id, args.block);
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}
