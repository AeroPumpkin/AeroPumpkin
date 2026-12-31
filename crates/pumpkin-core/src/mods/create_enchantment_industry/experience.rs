//! Experience Hatch (`create_enchantment_industry:experience_hatch`) and
//! Experience Lantern (`create_enchantment_industry:experience_lantern`).

use std::any::Any;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::block_properties::Axis;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, BlockId, BlockState, BlockStateId, mods};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::{
    EXPERIENCE_FLUID, EXPERIENCE_HATCH, EXPERIENCE_LANTERN, MOD_ID, adjust_player_xp,
    player_total_xp,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, NormalUseArgs, OnPlaceArgs, OnShortInteractArgs,
    PathComputationType, SetValueSettingsArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::mods::create::decoration::{bool_str, set_props};
use crate::mods::create::fluids::{self, FluidHandler, FluidStack, FluidTank};
use crate::mods::create::logistics::{filter, inventory};
use crate::mods::create::value_settings::feedback_sound;
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const HATCH_POINTS_PER_SCROLL: i32 = 10;
const HATCH_MAX_SCROLL: i32 = 100;
const LANTERN_CAPACITY: i32 = 1000;
const LANTERN_DRAIN_RATE: i32 = 50;
const LANTERN_PULL_RADIUS: f64 = 10.0;
const LANTERN_PULL_FORCE: f64 = 0.075;

// ---------------------------------------------------------------------------
// ExperienceHatchBlock & ExperienceHatchBlockEntity.
// ---------------------------------------------------------------------------

pub struct ExperienceHatchBlockEntity {
    position: BlockPos,
    scroll: AtomicI32,
    filter: Mutex<ItemStack>,
}

impl ExperienceHatchBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            scroll: AtomicI32::new(0),
            filter: Mutex::new(ItemStack::EMPTY.clone()),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.scroll.store(
            nbt.get_int("Scroll")
                .unwrap_or(0)
                .clamp(0, HATCH_MAX_SCROLL),
            Ordering::Relaxed,
        );
        if let Some(filter_nbt) = nbt.get_compound("Filter") {
            *be.filter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(filter_nbt);
        }
        be
    }

    #[must_use]
    pub fn scroll(&self) -> i32 {
        self.scroll.load(Ordering::Relaxed)
    }
}

impl BlockEntity for ExperienceHatchBlockEntity {
    fn resource_location(&self) -> &'static str {
        EXPERIENCE_HATCH
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let filter = self
            .filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("Filter", inventory::write_stack(&filter));
        nbt.put_int("Scroll", self.scroll());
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

pub struct ExperienceHatchBlock;

impl BlockMetadata for ExperienceHatchBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[EXPERIENCE_HATCH])
    }
}

impl BlockBehaviour for ExperienceHatchBlock {
    /// `ExperienceHatchBlock.getStateForPlacement`: rejects vertical faces.
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        !args
            .direction
            .is_some_and(|dir| dir.opposite().to_axis() == Axis::Y)
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked = args.direction.opposite();
        let facing_dir = if clicked.to_axis() == Axis::Y {
            BlockDirection::North
        } else {
            clicked.opposite()
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing_dir)),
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

    /// `ExperienceHatchBehaviour.setFilter`: allows clearing or setting an
    /// experience fluid container filter on the hatch's value box.
    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(hatch) = be.as_any().downcast_ref::<ExperienceHatchBlockEntity>() else {
            return BlockActionResult::Pass;
        };
        let held = args.player.inventory().get_stack_in_hand(args.hand);
        if !filter::can_short_interact(&held) {
            return BlockActionResult::Pass;
        }
        if held.is_empty() {
            *hatch
                .filter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
            args.world.update_block_entity(&be);
            args.world.play_sound_fine(
                Sound::EntityItemFrameRemoveItem,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                0.25,
                0.1,
            );
            return BlockActionResult::Success;
        }
        let valid = fluids::fluid_from_item(&held)
            .is_some_and(|(fluid, _)| fluid.matches_id(EXPERIENCE_FLUID));
        if !valid {
            play_named_sound(
                args.world,
                "create:deny",
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
                None,
            );
            return BlockActionResult::Success;
        }
        *hatch
            .filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = held.copy_with_count(1);
        args.world.update_block_entity(&be);
        args.world.play_sound_fine(
            Sound::EntityItemFrameAddItem,
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            0.25,
            0.1,
        );
        BlockActionResult::Success
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let Some(dir) = facing(state_id) else {
            return BlockActionResult::Pass;
        };
        let target_pos = args.position.offset(dir.to_offset());
        let Some(handler) = fluids::fluid_handler_at(args.world, &target_pos, None) else {
            return BlockActionResult::Pass;
        };
        let scroll = args
            .world
            .get_block_entity(args.position)
            .and_then(|be| {
                be.as_any()
                    .downcast_ref::<ExperienceHatchBlockEntity>()
                    .map(ExperienceHatchBlockEntity::scroll)
            })
            .unwrap_or(0);
        let max_amount = if scroll <= 0 {
            i32::MAX
        } else {
            scroll.saturating_mul(HATCH_POINTS_PER_SCROLL)
        };

        if args.player.get_entity().is_sneaking() {
            // Drain liquid experience from attached tank -> give XP to player.
            let drained =
                handler.drain_matching(&FluidStack::new(EXPERIENCE_FLUID, max_amount), false);
            if drained.is_empty() {
                return BlockActionResult::Pass;
            }
            adjust_player_xp(args.player, drained.amount);
        } else {
            // Drain XP from player -> fill attached tank with liquid experience.
            let available = player_total_xp(args.player);
            let want = available.min(max_amount);
            if want <= 0 {
                return BlockActionResult::Pass;
            }
            let filled = handler.fill(&FluidStack::new(EXPERIENCE_FLUID, want), false);
            if filled <= 0 {
                return BlockActionResult::Pass;
            }
            adjust_player_xp(args.player, -filled);
        }
        args.world.play_sound(
            Sound::EntityExperienceOrbPickup,
            SoundCategory::Players,
            &args.position.to_centered_f64(),
        );
        BlockActionResult::Success
    }

    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        if args.behaviour != 0 {
            return;
        }
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(hatch) = be.as_any().downcast_ref::<ExperienceHatchBlockEntity>()
        {
            hatch.scroll.store(
                args.settings.value.clamp(0, HATCH_MAX_SCROLL),
                Ordering::Relaxed,
            );
            args.world.update_block_entity(&be);
            feedback_sound(args.world, args.position);
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// ExperienceLanternBlock & ExperienceLanternBlockEntity.
// ---------------------------------------------------------------------------

struct LanternFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    tank: Arc<FluidTank>,
}

impl FluidHandler for LanternFluidHandler {
    fn tanks(&self) -> usize {
        1
    }

    fn fluid_in_tank(&self, _tank: usize) -> FluidStack {
        self.tank.fluid()
    }

    fn tank_capacity(&self, _tank: usize) -> i32 {
        self.tank.capacity()
    }

    fn fill(&self, resource: &FluidStack, simulate: bool) -> i32 {
        if !resource.matches_id(EXPERIENCE_FLUID) {
            return 0;
        }
        let filled = self.tank.fill(resource, simulate);
        if filled > 0 && !simulate {
            sync_lantern(&self.world, &self.position, &self.tank);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.tank.drain(max_drain, simulate);
        if !out.is_empty() && !simulate {
            sync_lantern(&self.world, &self.position, &self.tank);
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.tank.drain_matching(resource, simulate);
        if !out.is_empty() && !simulate {
            sync_lantern(&self.world, &self.position, &self.tank);
        }
        out
    }
}

fn sync_lantern(world: &Arc<World>, pos: &BlockPos, tank: &FluidTank) {
    let cap = tank.capacity().max(1);
    let amt = tank.amount().clamp(0, cap);
    let light = (((amt as f32 / cap as f32) * 15.0) as i32).clamp(0, 15);
    let (block, state) = world.get_block_and_state(pos);
    if block.name == EXPERIENCE_LANTERN {
        let light_str = light.to_string();
        if mods::state_prop(state.id, "light") != Some(light_str.as_str()) {
            let next = set_props(block, state.id, &[("light", &light_str)]);
            world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
        }
    }
    if let Some(be) = world.get_block_entity(pos) {
        world.update_block_entity(&be);
    }
}

pub struct ExperienceLanternBlockEntity {
    position: BlockPos,
    tank: Arc<FluidTank>,
    tick_counter: AtomicU32,
}

impl ExperienceLanternBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tank: Arc::new(FluidTank::new(LANTERN_CAPACITY)),
            tick_counter: AtomicU32::new(0),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if nbt.get_list("Tanks").is_some() {
            fluids::read_tank_list(nbt, "Tanks", std::slice::from_ref(be.tank.as_ref()));
        } else if let Some(tank_nbt) = nbt.get_compound("TankContent") {
            be.tank.read_nbt(tank_nbt);
        }
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        Arc::new(LanternFluidHandler {
            world: Arc::clone(world),
            position: self.position,
            tank: Arc::clone(&self.tank),
        })
    }

    /// `ExperienceLanternBlockEntity.drainExp`: drains non-spectator players
    /// and XP orbs intersecting `effectiveAABB = AABB(pos).inflate(0.5)`.
    fn drain_nearby(&self, world: &Arc<World>) {
        let effective_box = BoundingBox::from_block(&self.position).expand(0.5, 0.5, 0.5);
        let mut changed = false;

        // 1. Drain XP from players touching the lantern's effective AABB.
        let players: Vec<_> = world
            .players
            .load()
            .iter()
            .filter(|p| {
                p.gamemode.load() != GameMode::Spectator
                    && !p.get_entity().is_removed()
                    && effective_box.intersects(&p.get_entity().bounding_box.load())
            })
            .cloned()
            .collect();
        let mut requested = 0i64;
        for p in &players {
            requested += i64::from(LANTERN_DRAIN_RATE.min(player_total_xp(p)));
        }
        if requested > 0 {
            let amount = requested.min(i64::from(i32::MAX)) as i32;
            let mut remaining = self
                .tank
                .fill(&FluidStack::new(EXPERIENCE_FLUID, amount), false);
            if remaining > 0 {
                changed = true;
                for p in &players {
                    if remaining == 0 {
                        break;
                    }
                    let take = LANTERN_DRAIN_RATE.min(remaining).min(player_total_xp(p));
                    if take > 0 {
                        adjust_player_xp(p, -take);
                        remaining -= take;
                    }
                }
            }
        }

        // 2. Absorb nearby XP orbs inside the lantern's effective AABB.
        for entity in world.entities.load().iter() {
            if entity.get_entity().is_removed() {
                continue;
            }
            let Some(orb) = entity.cast_any().downcast_ref::<ExperienceOrbEntity>() else {
                continue;
            };
            if !effective_box.intersects(&entity.get_entity().bounding_box.load()) {
                continue;
            }
            let val = orb.amount.load(Ordering::Relaxed) as i32;
            if val <= 0 {
                continue;
            }
            let inserted = self
                .tank
                .fill(&FluidStack::new(EXPERIENCE_FLUID, val), false);
            if inserted <= 0 {
                break;
            }
            changed = true;
            if inserted >= val {
                entity.get_entity().remove();
            } else {
                orb.amount.fetch_sub(inserted as u32, Ordering::Relaxed);
                break;
            }
        }

        if changed {
            sync_lantern(world, &self.position, &self.tank);
        }
    }

    fn pull_orbs(&self, world: &Arc<World>) {
        let center = self.position.to_centered_f64();
        let pull_box = BoundingBox::from_block(&self.position)
            .expand(0.5, 0.5, 0.5)
            .expand(
                LANTERN_PULL_RADIUS,
                LANTERN_PULL_RADIUS,
                LANTERN_PULL_RADIUS,
            );
        for entity in world.entities.load().iter() {
            if entity.get_entity().is_removed() {
                continue;
            }
            if !entity.cast_any().is::<ExperienceOrbEntity>() {
                continue;
            }
            let base = entity.get_entity();
            if !pull_box.intersects(&base.bounding_box.load()) {
                continue;
            }
            let vel = base.velocity.load();
            if vel.length_squared() > 0.25 {
                continue;
            }
            let diff = center.sub(&base.pos.load());
            let dist = diff.length();
            if dist > 1e-4 {
                let scale = (LANTERN_PULL_FORCE / dist) / dist;
                base.velocity.store(Vector3::new(
                    vel.x + diff.x * scale,
                    vel.y + diff.y * scale,
                    vel.z + diff.z * scale,
                ));
            }
        }
    }
}

impl BlockEntity for ExperienceLanternBlockEntity {
    fn resource_location(&self) -> &'static str {
        EXPERIENCE_LANTERN
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let ticks = self.tick_counter.fetch_add(1, Ordering::Relaxed);
        if ticks.is_multiple_of(10) {
            self.drain_nearby(world);
        }
        self.pull_orbs(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        fluids::write_tank_list(nbt, "Tanks", std::slice::from_ref(self.tank.as_ref()));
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

pub struct ExperienceLanternBlock;

impl BlockMetadata for ExperienceLanternBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[EXPERIENCE_LANTERN])
    }
}

impl BlockBehaviour for ExperienceLanternBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let face = args.direction.opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(face)), ("light", "0")],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}
