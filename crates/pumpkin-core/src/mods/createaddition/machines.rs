//! Tesla Coil, Liquid Blaze Burner (+ Straw), Barbed Wire, Chocolate/Honey
//! Cake, and Diamond Grit Sandpaper.

use std::any::Any;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::damage::DamageType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;

use super::energy::{EnergyStorage, InternalEnergyStorage};
use super::{
    BARBED_WIRE, BIOETHANOL, CHOCOLATE_CAKE, DIAMOND_GRIT_SANDPAPER, HONEY_CAKE,
    LIQUID_BLAZE_BURNER, MOD_ID, SEED_OIL, STRAW, TESLA_COIL,
};
use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, NormalUseArgs, OnEntityCollisionArgs, OnPlaceArgs,
    UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::decoration::{bool_str, horizontal_facing, set_props};
use crate::mods::create::fluids::{self, FluidHandler, FluidStack, FluidTank};
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const TESLA_CAPACITY: i32 = 40_000;
const TESLA_MAX_IN: i32 = 10_000;
const TESLA_RECIPE_RATE: i32 = 2000;
const TESLA_HURT_ENERGY: i32 = 1000;
const TESLA_HURT_RANGE: f64 = 3.0;
const TESLA_HURT_COOLDOWN: i32 = 20;
const LIQUID_BURNER_CAPACITY: i32 = 1000;
const LIQUID_BURNER_MAX_HEAT: i32 = 10_000;

// ---------------------------------------------------------------------------
// TeslaCoil (`createaddition:tesla_coil`).
// ---------------------------------------------------------------------------

pub struct TeslaCoilBlockEntity {
    position: BlockPos,
    energy: Arc<InternalEnergyStorage>,
    powered_timer: AtomicI32,
    dmg_tick: AtomicI32,
    charge_acc: AtomicI32,
}

impl TeslaCoilBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            energy: Arc::new(InternalEnergyStorage::new(TESLA_CAPACITY, TESLA_MAX_IN, 0)),
            powered_timer: AtomicI32::new(0),
            dmg_tick: AtomicI32::new(0),
            charge_acc: AtomicI32::new(0),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.energy.read_nbt(nbt);
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }

    fn set_powered_state(&self, world: &Arc<World>, powered: bool) {
        let (block, state) = world.get_block_and_state(&self.position);
        let want = bool_str(powered);
        if block.name == TESLA_COIL && mods::state_prop(state.id, "powered") != Some(want) {
            let next = set_props(block, state.id, &[("powered", want)]);
            world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
        }
    }

    fn tick_depot_charging(&self, world: &Arc<World>) {
        let target_pos = self.position.down().down();
        let Some(depot) = crate::mods::create::logistics::depot::depot_at(world, &target_pos)
        else {
            self.charge_acc.store(0, Ordering::Relaxed);
            return;
        };
        let held = depot.held_stack();
        if held.is_empty() {
            self.charge_acc.store(0, Ordering::Relaxed);
            return;
        }
        let Some(recipe) = mods::processing_recipe("createaddition:charging", held.item) else {
            self.charge_acc.store(0, Ordering::Relaxed);
            return;
        };
        let needed = (recipe.time as i32).clamp(4000, 100_000);
        let current = self.charge_acc.load(Ordering::Relaxed);
        let take = TESLA_RECIPE_RATE.min(needed - current);
        let consumed = self.energy.internal_consume_energy(take);
        if consumed <= 0 {
            return;
        }
        self.powered_timer.store(10, Ordering::Relaxed);
        let next_acc = current + consumed;
        if next_acc >= needed {
            self.charge_acc.store(0, Ordering::Relaxed);
            if let Some((res_stack, _)) = recipe.results.first() {
                depot.replace_held(world, res_stack.clone());
            }
        } else {
            self.charge_acc.store(next_acc, Ordering::Relaxed);
        }
    }

    fn zap_entities(&self, world: &Arc<World>) {
        if self.energy.internal_consume_energy(TESLA_HURT_ENERGY) < TESLA_HURT_ENERGY {
            return;
        }
        let dir = facing(world.get_block_state_id(&self.position))
            .map_or(BlockDirection::Down, |d| d.opposite());
        let origin = self.position.offset(dir.to_offset());
        let area = BoundingBox::from_block(&origin).expand(
            TESLA_HURT_RANGE,
            TESLA_HURT_RANGE,
            TESLA_HURT_RANGE,
        );
        for entity in world.entities.load().iter() {
            if entity.get_entity().is_removed() || entity.get_living_entity().is_none() {
                continue;
            }
            if !area.intersects(&entity.get_entity().bounding_box.load()) {
                continue;
            }
            let dmg = if entity.get_player().is_some() {
                2.0
            } else {
                3.0
            };
            entity.damage_with_context(
                entity.as_ref(),
                dmg,
                DamageType::LIGHTNING_BOLT,
                Some(self.position.to_centered_f64()),
                None,
                None,
            );
        }
    }
}

impl BlockEntity for TeslaCoilBlockEntity {
    fn resource_location(&self) -> &'static str {
        TESLA_COIL
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.tick_depot_charging(world);
        let redstone = block_receives_redstone_power(world, &self.position);
        if redstone && self.energy.energy_stored() >= TESLA_HURT_ENERGY {
            self.powered_timer.store(10, Ordering::Relaxed);
            let tick = self.dmg_tick.fetch_add(1, Ordering::Relaxed);
            if tick.rem_euclid(TESLA_HURT_COOLDOWN) == 0 {
                self.zap_entities(world);
            }
        }
        let pt = self.powered_timer.load(Ordering::Relaxed);
        if pt > 0 {
            self.set_powered_state(world, true);
            self.powered_timer.store(pt - 1, Ordering::Relaxed);
        } else {
            self.set_powered_state(world, false);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.energy.write_nbt(nbt);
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

pub struct TeslaCoilBlock;

impl BlockMetadata for TeslaCoilBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[TESLA_COIL])
    }
}

impl BlockBehaviour for TeslaCoilBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = args.direction;
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(dir)), ("powered", "false")],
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
// LiquidBlazeBurner (`createaddition:liquid_blaze_burner`) & StrawItem.
// ---------------------------------------------------------------------------

fn liquid_fuel_burn(fluid_id: &str) -> Option<(i32, bool)> {
    match fluids::canonical_fluid(fluid_id) {
        BIOETHANOL => Some((24000, true)),
        SEED_OIL => Some((4800, false)),
        "minecraft:lava" => Some((20000, false)),
        _ => None,
    }
}

struct LiquidBurnerFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    tank: Arc<FluidTank>,
}

impl FluidHandler for LiquidBurnerFluidHandler {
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
        if liquid_fuel_burn(&resource.id).is_none() {
            return 0;
        }
        let filled = self.tank.fill(resource, simulate);
        if filled > 0
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.tank.drain(max_drain, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.tank.drain_matching(resource, simulate);
        if !out.is_empty()
            && !simulate
            && let Some(be) = self.world.get_block_entity(&self.position)
        {
            self.world.update_block_entity(&be);
        }
        out
    }
}

#[derive(Clone, Copy, Default)]
struct BurnerState {
    fuel_level: i32, // 0=NONE, 1=NORMAL, 2=SPECIAL
    remaining_burn_time: i32,
    is_creative: bool,
}

pub struct LiquidBlazeBurnerBlockEntity {
    position: BlockPos,
    tank: Arc<FluidTank>,
    state: Mutex<BurnerState>,
}

impl LiquidBlazeBurnerBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tank: Arc::new(FluidTank::new(LIQUID_BURNER_CAPACITY)),
            state: Mutex::new(BurnerState::default()),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if let Some(t) = nbt.get_compound("TankContent") {
            be.tank.read_nbt(t);
        }
        *be.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = BurnerState {
            fuel_level: nbt.get_int("fuelLevel").unwrap_or(0).clamp(0, 2),
            remaining_burn_time: nbt.get_int("burnTimeRemaining").unwrap_or(0).max(0),
            is_creative: nbt.get_bool("isCreative").unwrap_or(false),
        };
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        Arc::new(LiquidBurnerFluidHandler {
            world: Arc::clone(world),
            position: self.position,
            tank: Arc::clone(&self.tank),
        })
    }

    fn update_block_heat(&self, world: &Arc<World>) {
        let s = *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heat = match s.fuel_level {
            2 => "seething",
            1 => {
                if (f64::from(s.remaining_burn_time) / f64::from(LIQUID_BURNER_MAX_HEAT)) < 0.0125 {
                    "fading"
                } else {
                    "kindled"
                }
            }
            _ => "smouldering",
        };
        let (block, state) = world.get_block_and_state(&self.position);
        if block.name == LIQUID_BLAZE_BURNER && mods::state_prop(state.id, "blaze") != Some(heat) {
            let next = set_props(block, state.id, &[("blaze", heat)]);
            world.set_block_state(&self.position, next, BlockFlags::NOTIFY_ALL);
            if let Some(be) = world.get_block_entity(&self.position) {
                world.update_block_entity(&be);
            }
        }
    }
}

impl BlockEntity for LiquidBlazeBurnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        LIQUID_BLAZE_BURNER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let fluid = self.tank.fluid();
        if !fluid.is_empty()
            && fluid.amount >= 100
            && let Some((full_burn, superheated)) = liquid_fuel_burn(&fluid.id)
        {
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.remaining_burn_time <= LIQUID_BURNER_MAX_HEAT {
                let step_burn = full_burn / 10;
                let want_level = if superheated { 2 } else { 1 };
                s.remaining_burn_time = if s.fuel_level == want_level {
                    s.remaining_burn_time + step_burn
                } else {
                    step_burn
                };
                s.fuel_level = want_level;
                drop(s);
                self.tank.drain(100, false);
                self.update_block_heat(world);
            }
        }
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.is_creative {
            return;
        }
        if s.remaining_burn_time > 0 {
            s.remaining_burn_time -= 1;
        }
        if s.remaining_burn_time == 0 {
            if s.fuel_level == 2 {
                s.fuel_level = 1;
                s.remaining_burn_time = LIQUID_BURNER_MAX_HEAT / 2;
            } else {
                s.fuel_level = 0;
            }
            drop(s);
            self.update_block_heat(world);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let s = *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.is_creative {
            nbt.put_bool("isCreative", true);
        } else {
            nbt.put_int("fuelLevel", s.fuel_level);
            nbt.put_int("burnTimeRemaining", s.remaining_burn_time);
        }
        nbt.put_compound("TankContent", self.tank.write_nbt());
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

pub struct LiquidBlazeBurnerBlock;

impl BlockMetadata for LiquidBlazeBurnerBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[LIQUID_BLAZE_BURNER])
    }
}

impl BlockBehaviour for LiquidBlazeBurnerBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing)), ("blaze", "smouldering")],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(burner) = be.as_any().downcast_ref::<LiquidBlazeBurnerBlockEntity>() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if let Some((fluid, remainder)) = fluids::fluid_from_item(args.item_stack)
            && liquid_fuel_burn(&fluid.id).is_some()
            && burner.tank.fill(&fluid, true) >= fluid.amount
        {
            burner.tank.fill(&fluid, false);
            if args.player.gamemode.load() != GameMode::Creative {
                args.item_stack.decrement(1);
                if !remainder.is_empty() {
                    offer_or_drop_stack(args.player.as_ref(), remainder);
                }
            }
            args.world.play_sound(
                Sound::ItemBucketEmpty,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            args.world.update_block_entity(&be);
            return BlockActionResult::Success;
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

/// `StrawItem`: converts a Create `blaze_burner` into `createaddition:liquid_blaze_burner`.
pub struct StrawItem;

impl ItemMetadata for StrawItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[STRAW])
    }
}

impl ItemBehaviour for StrawItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &crate::server::Server,
    ) -> BlockActionResult {
        if block.name != "create:blaze_burner" {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        let state_id = world.get_block_state_id(&location);
        if mods::state_prop(state_id, "blaze") == Some("none") {
            return BlockActionResult::Pass;
        }
        let Some(liquid_burner) = Block::from_registry_key(LIQUID_BLAZE_BURNER) else {
            return BlockActionResult::Pass;
        };
        let facing_prop = mods::state_prop(state_id, "facing").unwrap_or("north");
        let blaze_prop = mods::state_prop(state_id, "blaze").unwrap_or("smouldering");
        let next = set_props(
            liquid_burner,
            liquid_burner.default_state.id,
            &[("facing", facing_prop), ("blaze", blaze_prop)],
        );
        world.set_block_state(&location, next, BlockFlags::NOTIFY_ALL);
        if player.gamemode.load() != GameMode::Creative {
            item.decrement(1);
        }
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// BarbedWireBlock, CACakeBlock, DiamondGritSandpaperItem.
// ---------------------------------------------------------------------------

pub struct BarbedWireBlock;

impl BlockMetadata for BarbedWireBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[BARBED_WIRE])
    }
}

impl BlockBehaviour for BarbedWireBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked = args.direction.opposite();
        let vertical = clicked.to_axis() != pumpkin_data::block_properties::Axis::Y;
        let dir = if vertical {
            clicked.opposite()
        } else if args.player.get_entity().is_sneaking() {
            horizontal_facing(args.player).rotate_clockwise()
        } else {
            horizontal_facing(args.player)
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("vertical", bool_str(vertical)),
                ("facing", direction_name(dir)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        if args.entity.get_living_entity().is_some() {
            let base = args.entity.get_entity();
            let vel = base.velocity.load();
            if vel.length_squared() > 1e-6 {
                args.entity.damage_with_context(
                    args.entity,
                    2.0,
                    DamageType::SWEET_BERRY_BUSH,
                    Some(args.position.to_centered_f64()),
                    None,
                    None,
                );
            }
            base.velocity
                .store(Vector3::new(vel.x * 0.25, vel.y * 0.05, vel.z * 0.25));
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct CACakeBlock;

impl BlockMetadata for CACakeBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[CHOCOLATE_CAKE, HONEY_CAKE])
    }
}

impl BlockBehaviour for CACakeBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let bites: u8 = mods::state_prop(state_id, "bites")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if bites < 6 {
            let next_str = (bites + 1).to_string();
            let next = set_props(args.block, state_id, &[("bites", &next_str)]);
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
        } else {
            args.world.set_block_state(
                args.position,
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
        args.player.hunger_manager.eat(args.player, 3, 0.3);
        BlockActionResult::Success
    }
}

pub struct DiamondGritSandpaperItem;

impl ItemMetadata for DiamondGritSandpaperItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items(MOD_ID, &[DIAMOND_GRIT_SANDPAPER])
    }
}

impl ItemBehaviour for DiamondGritSandpaperItem {
    fn normal_use(&self, _item: &Item, player: &Player) {
        let mut offhand = player.inventory().off_hand_item();
        if offhand.is_empty() {
            return;
        }
        let Some(recipe) = mods::processing_recipe("create:sandpaper_polishing", offhand.item)
        else {
            return;
        };
        let Some((res_stack, _)) = recipe.results.first() else {
            return;
        };
        offhand.decrement(1);
        player.inventory().set_stack_in_hand(Hand::Left, offhand);
        offer_or_drop_stack(player, res_stack.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
