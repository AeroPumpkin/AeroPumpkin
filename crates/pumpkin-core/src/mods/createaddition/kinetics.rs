//! Kinetic <-> FE blocks: Alternator, Electric Motor, Servo Motor, Electric
//! Pump, Rotor/Stator/Motor Terminal/Generator Terminal, and Rolling Mill.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::block_properties::Axis;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::energy::{EnergyStorage, InternalEnergyStorage, energy_storage_at};
use super::{
    ALTERNATOR, ELECTRIC_MOTOR, ELECTRIC_PUMP, GENERATOR_TERMINAL, MOD_ID, MOTOR_TERMINAL,
    ROLLING_MILL, ROTOR, SERVO_MOTOR, STATOR,
};
use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, NormalUseArgs, OnNeighborUpdateArgs, OnPlaceArgs,
    OnStateReplacedArgs, PlacedArgs, SetValueSettingsArgs, UpdateEntityMovementAfterFallOnArgs,
    UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::item::ItemEntity;
use crate::mods::create::contraption::axis_name;
use crate::mods::create::decoration::{bool_str, horizontal_facing, set_props};
use crate::mods::create::fluids;
use crate::mods::create::kinetics::{self, KineticCell, KineticData, KineticEntity};
use crate::mods::create::logistics::inventory::{self, ItemHandler, SlotBuffer};
use crate::mods::create::value_settings::feedback_sound;
use crate::mods::create::wrench;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const FE_AT_MAX_RPM: f64 = 480.0;
const MAX_STRESS_BASE: f32 = 16384.0 / 256.0; // 64.0 SU/RPM
const ALTERNATOR_EFFICIENCY: f64 = 0.75;
const ALTERNATOR_CAPACITY: i32 = 5000;
const ALTERNATOR_MAX_OUT: i32 = 5000;
const MOTOR_CAPACITY: i32 = 5000;
const MOTOR_MAX_IN: i32 = 5000;
const MOTOR_MIN_CONSUMPTION: i32 = 8;
const TERMINAL_CAPACITY: i32 = 40_000;
const TERMINAL_MAX_IO: i32 = 20_000;
const ROLLING_DURATION: i32 = 120;
const ROLLING_STRESS: f32 = 8.0;

// ---------------------------------------------------------------------------
// Alternator (`createaddition:alternator`).
// ---------------------------------------------------------------------------

pub struct AlternatorBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    energy: Arc<InternalEnergyStorage>,
}

impl AlternatorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            energy: Arc::new(InternalEnergyStorage::new(
                ALTERNATOR_CAPACITY,
                0,
                ALTERNATOR_MAX_OUT,
            )),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.energy.read_nbt(nbt);
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }

    #[must_use]
    pub fn production_rate(rpm: f32) -> i32 {
        let r = f64::from(rpm.abs());
        if r < 32.0 {
            return 0;
        }
        (FE_AT_MAX_RPM * (r / 256.0) * ALTERNATOR_EFFICIENCY) as i32
    }
}

impl KineticEntity for AlternatorBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        MAX_STRESS_BASE
    }
}

impl BlockEntity for AlternatorBlockEntity {
    fn resource_location(&self) -> &'static str {
        ALTERNATOR
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let speed = kinetics::cell_speed(&self.kinetic);
        let generated = Self::production_rate(speed);
        if generated > 0 {
            self.energy.internal_produce_energy(generated);
        }
        for dir in BlockDirection::all() {
            let neighbor = self.position.offset(dir.to_offset());
            if let Some(target) = energy_storage_at(world, &neighbor, Some(dir.opposite())) {
                let want = target.receive_energy(ALTERNATOR_MAX_OUT, true);
                if want > 0 {
                    let ext = self.energy.extract_energy(want, false);
                    if ext > 0 {
                        target.receive_energy(ext, false);
                    }
                }
            }
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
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

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct AlternatorBlock;

impl BlockMetadata for AlternatorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ALTERNATOR])
    }
}

impl BlockBehaviour for AlternatorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = if args.player.get_entity().is_sneaking() {
            args.direction.opposite()
        } else {
            args.direction
        };
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(dir))],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// ElectricMotor & ServoMotor (`createaddition:electric_motor`, `servo_motor`).
// ---------------------------------------------------------------------------

fn motor_consumption(rpm: f32) -> i32 {
    let r = f64::from(rpm.abs());
    if r == 0.0 {
        0
    } else {
        ((FE_AT_MAX_RPM * (r / 256.0)) as i32).max(MOTOR_MIN_CONSUMPTION)
    }
}

pub struct ElectricMotorBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    energy: Arc<InternalEnergyStorage>,
    motor_speed: Mutex<f32>,
    active: AtomicBool,
}

impl ElectricMotorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            energy: Arc::new(InternalEnergyStorage::new(MOTOR_CAPACITY, MOTOR_MAX_IN, 0)),
            motor_speed: Mutex::new(32.0),
            active: AtomicBool::new(false),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.energy.read_nbt(nbt);
        be.active
            .store(nbt.get_bool("active").unwrap_or(false), Ordering::Relaxed);
        if let Some(v) = nbt.get_int("ScrollValue") {
            *be.motor_speed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = v.clamp(-256, 256) as f32;
        }
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }

    pub fn set_speed(&self, world: &Arc<World>, rpm: f32) {
        *self
            .motor_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = rpm.clamp(-256.0, 256.0);
        if let Some(be) = world.get_block_entity(&self.position) {
            kinetics::update_generated_rotation(world, &be);
            world.update_block_entity(&be);
        }
    }
}

impl KineticEntity for ElectricMotorBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn generated_speed(&self, world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        if !self.active.load(Ordering::Relaxed) {
            return 0.0;
        }
        let rpm = *self
            .motor_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = facing(world.get_block_state_id(&self.position)).unwrap_or(BlockDirection::North);
        kinetics::machines::fan::convert_to_direction(rpm, dir)
    }

    fn stress_capacity(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        MAX_STRESS_BASE
    }
}

impl BlockEntity for ElectricMotorBlockEntity {
    fn resource_location(&self) -> &'static str {
        ELECTRIC_MOTOR
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            true,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let powered =
            mods::state_prop(world.get_block_state_id(&self.position), "powered") == Some("true");
        let rpm = *self
            .motor_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let con = motor_consumption(rpm);
        let was_active = self.active.load(Ordering::Relaxed);
        let mut changed = false;
        if was_active {
            let ext = self.energy.internal_consume_energy(con);
            if ext < con || powered {
                self.active.store(false, Ordering::Relaxed);
                changed = true;
            }
        } else if !powered && self.energy.energy_stored() > con * 2 {
            self.active.store(true, Ordering::Relaxed);
            changed = true;
        }
        if changed && let Some(be) = world.get_block_entity(&self.position) {
            kinetics::update_generated_rotation(world, &be);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
        self.energy.write_nbt(nbt);
        nbt.put_bool("active", self.active.load(Ordering::Relaxed));
        nbt.put_int(
            "ScrollValue",
            *self
                .motor_speed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) as i32,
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

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct ElectricMotorBlock;

impl BlockMetadata for ElectricMotorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ELECTRIC_MOTOR])
    }
}

impl BlockBehaviour for ElectricMotorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = if args.player.get_entity().is_sneaking() {
            args.direction.opposite()
        } else {
            args.direction
        };
        let powered = block_receives_redstone_power(args.world, args.position);
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(dir)),
                ("powered", bool_str(powered)),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let powered = block_receives_redstone_power(args.world, args.position);
        let next = set_props(args.block, state_id, &[("powered", bool_str(powered))]);
        if next != state_id {
            kinetics::switch_to_block_state(args.world, args.position, next);
        }
    }

    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        if args.behaviour != 0 {
            return;
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return;
        };
        let Some(motor) = be.as_any().downcast_ref::<ElectricMotorBlockEntity>() else {
            return;
        };
        let val = args.settings.value.clamp(0, 256);
        let signed = if args.settings.row == 0 { -val } else { val };
        motor.set_speed(args.world, signed as f32);
        feedback_sound(args.world, args.position);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct ServoMotorBlockEntity {
    inner: ElectricMotorBlockEntity,
}

impl ServoMotorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            inner: ElectricMotorBlockEntity::new(position),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self {
            inner: ElectricMotorBlockEntity::read(nbt, position),
        }
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        self.inner.energy()
    }
}

impl KineticEntity for ServoMotorBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        self.inner.kinetic()
    }

    fn generated_speed(&self, world: &Arc<World>, entity: &Arc<dyn BlockEntity>) -> f32 {
        self.inner.generated_speed(world, entity)
    }

    fn stress_capacity(&self, world: &Arc<World>, entity: &Arc<dyn BlockEntity>) -> f32 {
        self.inner.stress_capacity(world, entity)
    }
}

impl BlockEntity for ServoMotorBlockEntity {
    fn resource_location(&self) -> &'static str {
        SERVO_MOTOR
    }

    fn get_position(&self) -> BlockPos {
        self.inner.position
    }

    fn tick(&self, world: &Arc<World>) {
        self.inner.tick(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.inner.write_nbt(nbt);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        self.inner.chunk_data_nbt()
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct ServoMotorBlock;

impl BlockMetadata for ServoMotorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[SERVO_MOTOR])
    }
}

impl BlockBehaviour for ServoMotorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        ElectricMotorBlock.on_place(args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        ElectricMotorBlock.on_neighbor_update(args);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// ElectricPump (`createaddition:electric_pump`).
// ---------------------------------------------------------------------------

pub struct ElectricPumpBlockEntity {
    position: BlockPos,
    energy: Arc<InternalEnergyStorage>,
    rpm: AtomicI32,
}

impl ElectricPumpBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            energy: Arc::new(InternalEnergyStorage::new(MOTOR_CAPACITY, MOTOR_MAX_IN, 0)),
            rpm: AtomicI32::new(64),
        }
    }

    #[must_use]
    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        be.energy.read_nbt(nbt);
        be.rpm.store(
            nbt.get_int("ScrollValue").unwrap_or(64).clamp(-256, 256),
            Ordering::Relaxed,
        );
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }
}

impl BlockEntity for ElectricPumpBlockEntity {
    fn resource_location(&self) -> &'static str {
        ELECTRIC_PUMP
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let rpm = self.rpm.load(Ordering::Relaxed);
        if rpm == 0 {
            return;
        }
        let fe_cost = ((120.0 * (f64::from(rpm.abs()) / 256.0)) as i32).max(1);
        if self.energy.energy_stored() < fe_cost {
            return;
        }
        let Some(dir) = facing(world.get_block_state_id(&self.position)) else {
            return;
        };
        let (src_dir, dst_dir) = if rpm > 0 {
            (dir.opposite(), dir)
        } else {
            (dir, dir.opposite())
        };
        let src_pos = self.position.offset(src_dir.to_offset());
        let dst_pos = self.position.offset(dst_dir.to_offset());
        let (Some(src), Some(dst)) = (
            fluids::fluid_handler_at(world, &src_pos, Some(src_dir.opposite())),
            fluids::fluid_handler_at(world, &dst_pos, Some(dst_dir.opposite())),
        ) else {
            return;
        };
        let rate = (rpm.abs() / 2).max(1);
        let probe = src.drain(rate, true);
        if probe.is_empty() {
            return;
        }
        let accepted = dst.fill(&probe, true);
        if accepted > 0 {
            let drained = src.drain(accepted, false);
            if !drained.is_empty() {
                dst.fill(&drained, false);
                self.energy.internal_consume_energy(fe_cost);
            }
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.energy.write_nbt(nbt);
        nbt.put_int("ScrollValue", self.rpm.load(Ordering::Relaxed));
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

pub struct ElectricPumpBlock;

impl BlockMetadata for ElectricPumpBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ELECTRIC_PUMP])
    }
}

impl BlockBehaviour for ElectricPumpBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let dir = args.direction.opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(dir))],
        )
    }

    fn set_value_settings(&self, args: SetValueSettingsArgs<'_>) {
        if args.behaviour != 0 {
            return;
        }
        let Some(be) = args.world.get_block_entity(args.position) else {
            return;
        };
        let Some(pump) = be.as_any().downcast_ref::<ElectricPumpBlockEntity>() else {
            return;
        };
        let val = args.settings.value.clamp(0, 256);
        let signed = if args.settings.row == 0 { -val } else { val };
        pump.rpm.store(signed, Ordering::Relaxed);
        args.world.update_block_entity(&be);
        feedback_sound(args.world, args.position);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// Rotor, Stator, MotorTerminal, GeneratorTerminal.
// ---------------------------------------------------------------------------

fn ring_offset(axis: Axis, index: usize) -> Vector3<i32> {
    let mut x = i32::from((index & 1) == 1);
    let mut y = -1;
    let roll = (index >> 1) & 3;
    for _ in 0..roll {
        let t = x;
        x = -y;
        y = t;
    }
    match axis {
        Axis::Z => Vector3::new(x, y, 0),
        Axis::Y => Vector3::new(x, 0, -y),
        Axis::X => Vector3::new(0, y, x),
    }
}

fn count_stator_ring(world: &World, rotor_pos: BlockPos, axis: Axis) -> i32 {
    let mut count = 0;
    for i in 0..8 {
        let p = rotor_pos.offset(ring_offset(axis, i));
        let (b, st) = world.get_block_and_state(&p);
        if b.name == STATOR && mods::state_prop(st.id, "axis") == Some(axis_name(axis)) {
            count += 1;
        }
    }
    count
}

fn count_rotor_stators_along(world: &World, terminal: BlockPos, axis: Axis) -> i32 {
    let mut total_stators = 0;
    let dirs = match axis {
        Axis::X => [BlockDirection::East, BlockDirection::West],
        Axis::Y => [BlockDirection::Up, BlockDirection::Down],
        Axis::Z => [BlockDirection::South, BlockDirection::North],
    };
    for dir in dirs {
        let mut cur = terminal.offset(dir.to_offset());
        for _ in 0..16 {
            let (b, st) = world.get_block_and_state(&cur);
            if b.name != ROTOR || mods::state_prop(st.id, "axis") != Some(axis_name(axis)) {
                break;
            }
            total_stators += count_stator_ring(world, cur, axis);
            cur = cur.offset(dir.to_offset());
        }
    }
    total_stators
}

pub struct RotorBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
}

impl RotorBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be
    }
}

impl KineticEntity for RotorBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        0.0
    }
}

impl BlockEntity for RotorBlockEntity {
    fn resource_location(&self) -> &'static str {
        ROTOR
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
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
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct RotorBlock;

impl BlockMetadata for RotorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ROTOR])
    }
}

impl BlockBehaviour for RotorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let axis = kinetics::blocks::preferred_axis(args.world, args.position)
            .unwrap_or_else(|| args.direction.opposite().to_axis());
        set_props(
            args.block,
            args.block.default_state.id,
            &[("axis", axis_name(axis))],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        let axis = match mods::state_prop(args.old_state_id, "axis") {
            Some("x") => Axis::X,
            Some("y") => Axis::Y,
            _ => Axis::Z,
        };
        for i in 0..8 {
            let p = args.position.offset(ring_offset(axis, i));
            let (b, st) = args.world.get_block_and_state(&p);
            if b.name == STATOR && mods::state_prop(st.id, "axis") == Some(axis_name(axis)) {
                args.world.break_block(&p, None, BlockFlags::NOTIFY_ALL);
            }
        }
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct StatorBlock;

impl BlockMetadata for StatorBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[STATOR])
    }
}

impl BlockBehaviour for StatorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let against = args.position.offset(args.direction.to_offset());
        for axis in [Axis::X, Axis::Y, Axis::Z] {
            for i in 0..8 {
                let off = ring_offset(axis, i);
                let rotor = BlockPos::new(
                    args.position.0.x - off.x,
                    args.position.0.y - off.y,
                    args.position.0.z - off.z,
                );
                let (b, st) = args.world.get_block_and_state(&rotor);
                if b.name == ROTOR && mods::state_prop(st.id, "axis") == Some(axis_name(axis)) {
                    let typ = if (i & 1) == 1 { "corner" } else { "side" };
                    let roll = ((i >> 1) & 3).to_string();
                    let candidate = set_props(
                        args.block,
                        args.block.default_state.id,
                        &[("axis", axis_name(axis)), ("type", typ), ("roll", &roll)],
                    );
                    if rotor == against {
                        return candidate;
                    }
                    return candidate;
                }
            }
        }
        args.block.default_state.id
    }
}

pub struct MotorTerminalBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    energy: Arc<InternalEnergyStorage>,
    rpm: Mutex<f32>,
    active: AtomicBool,
}

impl MotorTerminalBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            energy: Arc::new(InternalEnergyStorage::new(
                TERMINAL_CAPACITY,
                TERMINAL_MAX_IO,
                0,
            )),
            rpm: Mutex::new(32.0),
            active: AtomicBool::new(false),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.energy.read_nbt(nbt);
        be.active
            .store(nbt.get_bool("active").unwrap_or(false), Ordering::Relaxed);
        if let Some(v) = nbt.get_int("ScrollValue") {
            *be.rpm
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = v.clamp(-256, 256) as f32;
        }
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }

    fn axis(&self, world: &World) -> Axis {
        match mods::state_prop(world.get_block_state_id(&self.position), "axis") {
            Some("x") => Axis::X,
            Some("y") => Axis::Y,
            _ => Axis::Z,
        }
    }
}

impl KineticEntity for MotorTerminalBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn generated_speed(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        if self.active.load(Ordering::Relaxed) {
            *self
                .rpm
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        } else {
            0.0
        }
    }

    fn stress_capacity(&self, world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        let stators = count_rotor_stators_along(world, self.position, self.axis(world));
        (stators as f32 / 8.0) * MAX_STRESS_BASE
    }
}

impl BlockEntity for MotorTerminalBlockEntity {
    fn resource_location(&self) -> &'static str {
        MOTOR_TERMINAL
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            true,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let stators = count_rotor_stators_along(world, self.position, self.axis(world));
        let rpm = *self
            .rpm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let con = ((motor_consumption(rpm) as f64) * (f64::from(stators) / 8.0) * 0.9) as i32;
        let was_active = self.active.load(Ordering::Relaxed);
        let mut changed = false;
        if stators == 0 || con <= 0 {
            if was_active {
                self.active.store(false, Ordering::Relaxed);
                changed = true;
            }
        } else if !was_active {
            if self.energy.energy_stored() > con * 2 {
                self.active.store(true, Ordering::Relaxed);
                changed = true;
            }
        } else if self.energy.internal_consume_energy(con) < con {
            self.active.store(false, Ordering::Relaxed);
            changed = true;
        }
        if changed && let Some(be) = world.get_block_entity(&self.position) {
            kinetics::update_generated_rotation(world, &be);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
        self.energy.write_nbt(nbt);
        nbt.put_bool("active", self.active.load(Ordering::Relaxed));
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
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct MotorTerminalBlock;

impl BlockMetadata for MotorTerminalBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[MOTOR_TERMINAL])
    }
}

impl BlockBehaviour for MotorTerminalBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        RotorBlock.on_place(args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

pub struct GeneratorTerminalBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    energy: Arc<InternalEnergyStorage>,
}

impl GeneratorTerminalBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            energy: Arc::new(InternalEnergyStorage::new(
                TERMINAL_CAPACITY,
                0,
                TERMINAL_MAX_IO,
            )),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.energy.read_nbt(nbt);
        be
    }

    #[must_use]
    pub fn energy(&self) -> Arc<dyn EnergyStorage> {
        Arc::clone(&self.energy) as Arc<dyn EnergyStorage>
    }

    fn axis(&self, world: &World) -> Axis {
        match mods::state_prop(world.get_block_state_id(&self.position), "axis") {
            Some("x") => Axis::X,
            Some("y") => Axis::Y,
            _ => Axis::Z,
        }
    }
}

impl KineticEntity for GeneratorTerminalBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        let stators = count_rotor_stators_along(world, self.position, self.axis(world));
        (stators as f32 / 8.0) * MAX_STRESS_BASE
    }
}

impl BlockEntity for GeneratorTerminalBlockEntity {
    fn resource_location(&self) -> &'static str {
        GENERATOR_TERMINAL
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let speed = kinetics::cell_speed(&self.kinetic).abs();
        let stators = count_rotor_stators_along(world, self.position, self.axis(world));
        if speed > 0.0 && stators > 0 {
            let generated =
                (FE_AT_MAX_RPM * (f64::from(speed) / 256.0) * (f64::from(stators) / 8.0) * 0.9)
                    as i32;
            self.energy.internal_produce_energy(generated);
        }
        for dir in BlockDirection::all() {
            let neighbor = self.position.offset(dir.to_offset());
            if let Some(target) = energy_storage_at(world, &neighbor, Some(dir.opposite())) {
                let want = target.receive_energy(TERMINAL_MAX_IO, true);
                if want > 0 {
                    let ext = self.energy.extract_energy(want, false);
                    if ext > 0 {
                        target.receive_energy(ext, false);
                    }
                }
            }
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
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

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct GeneratorTerminalBlock;

impl BlockMetadata for GeneratorTerminalBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[GENERATOR_TERMINAL])
    }
}

impl BlockBehaviour for GeneratorTerminalBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        RotorBlock.on_place(args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        BlockActionResult::PassToDefaultBlockAction
    }
}

// ---------------------------------------------------------------------------
// RollingMill (`createaddition:rolling_mill`).
// ---------------------------------------------------------------------------

fn rolling_recipe(item: &Item) -> Option<&'static mods::ProcessingRecipe> {
    mods::processing_recipe("createaddition:rolling", item)
}

pub struct RollingMillBlockEntity {
    position: BlockPos,
    kinetic: KineticCell,
    input: SlotBuffer,
    output: SlotBuffer,
    timer: AtomicI32,
}

impl RollingMillBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            kinetic: Mutex::new(KineticData::default()),
            input: SlotBuffer::new(1),
            output: SlotBuffer::new(9),
            timer: AtomicI32::new(0),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        *be.kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinetics::read_nbt(nbt);
        be.timer
            .store(nbt.get_int("Timer").unwrap_or(0), Ordering::Relaxed);
        if let Some(inp) = nbt.get_compound("InputInventory") {
            let loaded = SlotBuffer::from_nbt(inp, 1);
            be.input.set_stack(0, loaded.stack_in_slot(0));
        }
        if let Some(out) = nbt.get_compound("OutputInventory") {
            let loaded = SlotBuffer::from_nbt(out, 9);
            for s in 0..9 {
                be.output.set_stack(s, loaded.stack_in_slot(s));
            }
        }
        be
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }

    fn insert_input(&self, world: &Arc<World>, stack: ItemStack) -> ItemStack {
        if stack.is_empty() || rolling_recipe(stack.item).is_none() {
            return stack;
        }
        let rem = self.input.insert(0, &stack, false);
        self.sync(world);
        rem
    }
}

impl KineticEntity for RollingMillBlockEntity {
    fn kinetic(&self) -> &KineticCell {
        &self.kinetic
    }

    fn stress_impact(&self, _world: &Arc<World>, _entity: &Arc<dyn BlockEntity>) -> f32 {
        ROLLING_STRESS
    }
}

impl BlockEntity for RollingMillBlockEntity {
    fn resource_location(&self) -> &'static str {
        ROLLING_MILL
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        if kinetics::blocks::count_down(
            &mut self
                .kinetic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            false,
        ) {
            world
                .kinetics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attend(self.position);
        }
        let speed = kinetics::cell_speed(&self.kinetic).abs();
        if speed == 0.0 {
            return;
        }
        let step = ((speed / 16.0) as i32).clamp(1, 512);
        let cur_timer = self.timer.load(Ordering::Relaxed);
        if cur_timer > 0 {
            let next = cur_timer - step;
            if next <= 0 {
                self.timer.store(0, Ordering::Relaxed);
                let mut inp = self.input.stack_in_slot(0);
                if !inp.is_empty()
                    && let Some(recipe) = rolling_recipe(inp.item)
                {
                    inp.decrement(1);
                    self.input.set_stack(0, inp);
                    for (res_stack, _) in &recipe.results {
                        let mut to_put = res_stack.clone();
                        for slot in 0..9 {
                            if to_put.is_empty() {
                                break;
                            }
                            to_put = self.output.insert(slot, &to_put, false);
                        }
                    }
                    self.sync(world);
                }
            } else {
                self.timer.store(next, Ordering::Relaxed);
            }
            return;
        }
        let inp = self.input.stack_in_slot(0);
        if inp.is_empty() {
            return;
        }
        if rolling_recipe(inp.item).is_some() {
            self.timer.store(ROLLING_DURATION, Ordering::Relaxed);
        } else {
            self.timer.store(100, Ordering::Relaxed);
        }
        self.sync(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = *self
            .kinetic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kinetics::write_nbt(&data, nbt);
        nbt.put_int("Timer", self.timer.load(Ordering::Relaxed));
        let mut inp = NbtCompound::new();
        self.input.write(&mut inp);
        nbt.put_compound("InputInventory", inp);
        let mut out = NbtCompound::new();
        self.output.write(&mut out);
        nbt.put_compound("OutputInventory", out);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        let entity: Arc<dyn BlockEntity> = Arc::clone(&self) as Arc<dyn BlockEntity>;
        kinetics::removed(world, &entity);
        let at = position.to_centered_f64();
        for stack in self
            .input
            .stacks()
            .into_iter()
            .chain(self.output.stacks())
            .filter(|s| !s.is_empty())
        {
            world.drop_stack_at(at, Vector3::default(), stack);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ItemHandler for RollingMillBlockEntity {
    fn slots(&self) -> usize {
        10
    }

    fn stack_in_slot(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.input.stack_in_slot(0)
        } else {
            self.output.stack_in_slot(slot - 1)
        }
    }

    fn insert(&self, slot: usize, stack: &ItemStack, simulate: bool) -> ItemStack {
        if slot != 0 || stack.is_empty() || rolling_recipe(stack.item).is_none() {
            return stack.clone();
        }
        self.input.insert(0, stack, simulate)
    }

    fn extract(&self, slot: usize, amount: u8, simulate: bool) -> ItemStack {
        if slot == 0 {
            return ItemStack::EMPTY.clone();
        }
        self.output.extract(slot - 1, amount, simulate)
    }

    fn slot_limit(&self, slot: usize) -> u8 {
        if slot == 0 {
            self.input.slot_limit(0)
        } else {
            self.output.slot_limit(slot - 1)
        }
    }

    fn is_item_valid(&self, slot: usize, stack: &ItemStack) -> bool {
        slot == 0 && rolling_recipe(stack.item).is_some()
    }
}

pub struct RollingMillBlock;

impl BlockMetadata for RollingMillBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[ROLLING_MILL])
    }
}

impl BlockBehaviour for RollingMillBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        kinetics::reset(args.world, args.position);
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(mill) = be.as_any().downcast_ref::<RollingMillBlockEntity>()
        {
            let mut extracted = false;
            for slot in 0..9 {
                let s = mill.output.stack_in_slot(slot);
                if !s.is_empty() {
                    mill.output.set_stack(slot, ItemStack::EMPTY.clone());
                    offer_or_drop_stack(args.player.as_ref(), s);
                    extracted = true;
                }
            }
            if !extracted {
                let s = mill.input.stack_in_slot(0);
                if !s.is_empty() {
                    mill.input.set_stack(0, ItemStack::EMPTY.clone());
                    offer_or_drop_stack(args.player.as_ref(), s);
                    extracted = true;
                }
            }
            if extracted {
                mill.sync(args.world);
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(mill) = be.as_any().downcast_ref::<RollingMillBlockEntity>()
            && !args.item_stack.is_empty()
        {
            let before = args.item_stack.item_count;
            let rem = mill.insert_input(args.world, args.item_stack.clone());
            if rem.item_count != before {
                *args.item_stack = rem;
                return BlockActionResult::Success;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        let Some(item_ent) = args.entity.cast_any().downcast_ref::<ItemEntity>() else {
            return;
        };
        let base = args.entity.get_entity();
        if base.is_removed() {
            return;
        }
        let world = base.world.load_full();
        let pos = base.block_pos.load();
        let Some(be) = world.get_block_entity(&pos) else {
            return;
        };
        let Some(mill) = inventory::downcast_block_entity::<RollingMillBlockEntity>(&be) else {
            return;
        };
        let current = item_ent
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let rem = mill.insert_input(&world, current);
        if rem.is_empty() {
            item_ent.set_item_stack(ItemStack::EMPTY.clone());
            base.remove();
        } else {
            item_ent.set_item_stack(rem);
        }
    }
}
