use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::player::statistics::StatisticCategory;
use crate::server::Server;
use crate::world::World;
use core::f32;
use pumpkin_config::world::ItemMergeConfig;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::{BundleContentsImpl, ContainerImpl, DamageResistantImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::Taggable;
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
use pumpkin_util::math::atomic_f32::AtomicF32;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use std::sync::atomic::Ordering::{AcqRel, Relaxed};

use std::sync::{
    Arc, Mutex,
    atomic::{
        AtomicBool, AtomicU8, AtomicU32,
        Ordering::{self},
    },
};

use super::{Entity, EntityBase, living::LivingEntity, player::Player};
use crate::block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION;
use crate::world::entity_islands::{self, AuditedReach};

/// Spatial and environmental context used to decide which `ItemEntity` survives a merge.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MergeAnchor {
    pub(crate) pos: Vector3<f64>,
    pub(crate) block_pos: BlockPos,
    /// `4`: machine/collector, `3`: belt/water/ice transport, `2`: resting on ground, `1`: airborne.
    pub(crate) tier: u8,
    /// True when the item is inside or directly on a destructive hazard (lava, fire, cactus, etc.).
    pub(crate) hazard: bool,
}

impl MergeAnchor {
    pub(crate) const TIER_AIRBORNE: u8 = 1;
    pub(crate) const TIER_GROUND: u8 = 2;
    pub(crate) const TIER_TRANSPORT: u8 = 3;
    pub(crate) const TIER_MACHINE: u8 = 4;

    const LOWER_Y_EPSILON: f64 = 0.05;
    const MAX_SPAWN_UPWARD_PULL: f64 = 0.25;

    #[must_use]
    pub(crate) fn classify(world: &World, pos: Vector3<f64>, on_ground: bool) -> Self {
        let block_pos = BlockPos::floored_v(pos);
        let below = block_pos.down();
        let at_name = world.get_block(&block_pos).name;
        let below_name = world.get_block(&below).name;

        let hazard = Self::is_hazard_at(at_name) || Self::is_hazard_below(below_name);
        let tier = if Self::is_machine_collector(at_name) || Self::is_machine_collector(below_name)
        {
            Self::TIER_MACHINE
        } else if Self::is_transport_at(at_name) || Self::is_transport_below(below_name) {
            Self::TIER_TRANSPORT
        } else if on_ground {
            Self::TIER_GROUND
        } else {
            Self::TIER_AIRBORNE
        };

        Self {
            pos,
            block_pos,
            tier,
            hazard,
        }
    }

    fn is_hazard_at(name: &str) -> bool {
        matches!(
            name,
            "lava"
                | "fire"
                | "soul_fire"
                | "campfire"
                | "soul_campfire"
                | "cactus"
                | "sweet_berry_bush"
                | "wither_rose"
                | "lava_cauldron"
        )
    }

    fn is_hazard_below(name: &str) -> bool {
        matches!(
            name,
            "lava"
                | "fire"
                | "soul_fire"
                | "campfire"
                | "soul_campfire"
                | "cactus"
                | "magma_block"
                | "lava_cauldron"
        )
    }

    fn is_machine_collector(name: &str) -> bool {
        matches!(
            name,
            "hopper"
                | "composter"
                | "create:crushing_wheel_controller"
                | "create:crushing_wheel"
                | "create:millstone"
                | "create:basin"
                | "create:mechanical_saw"
                | "create:depot"
                | "create:weighted_ejector"
                | "create:item_drain"
                | "create:chute"
                | "create:smart_chute"
                | "create:andesite_funnel"
                | "create:brass_funnel"
                | "create:andesite_belt_funnel"
                | "create:brass_belt_funnel"
                | "create_enchantment_industry:mechanical_grindstone"
                | "create_enchantment_industry:grindstone_drain"
                | "createaddition:rolling_mill"
        )
    }

    fn is_transport_at(name: &str) -> bool {
        matches!(
            name,
            "create:belt" | "dndecor:belt" | "water" | "bubble_column"
        )
    }

    fn is_transport_below(name: &str) -> bool {
        matches!(
            name,
            "create:belt" | "dndecor:belt" | "ice" | "packed_ice" | "blue_ice" | "frosted_ice"
        )
    }

    /// Whether two item positions are compatible for merging without crossing hazards,
    /// stealing across parallel belts/machines, or pulling through solid walls.
    #[must_use]
    pub(crate) fn can_merge_with(&self, world: &World, other: &Self) -> bool {
        if self.hazard != other.hazard {
            return false;
        }
        if self.tier >= Self::TIER_TRANSPORT
            && other.tier >= Self::TIER_TRANSPORT
            && (self.block_pos.0.x != other.block_pos.0.x
                || self.block_pos.0.z != other.block_pos.0.z)
        {
            return false;
        }
        if self.block_pos != other.block_pos {
            let mid = BlockPos::floored_v(Vector3::new(
                f64::midpoint(self.pos.x, other.pos.x),
                f64::midpoint(self.pos.y, other.pos.y),
                f64::midpoint(self.pos.z, other.pos.z),
            ));
            if mid != self.block_pos
                && mid != other.block_pos
                && world.get_block_state(&mid).is_full_cube()
            {
                return false;
            }
        }
        true
    }

    /// Whether a newly dropped stack at `self` may be absorbed into an existing item at `candidate`.
    #[must_use]
    pub(crate) fn allows_spawn_absorption_into(&self, candidate: &Self) -> bool {
        if self.tier >= Self::TIER_TRANSPORT && candidate.tier < self.tier {
            return false;
        }
        if candidate.tier < Self::TIER_TRANSPORT
            && candidate.pos.y > self.pos.y + Self::MAX_SPAWN_UPWARD_PULL
        {
            return false;
        }
        true
    }

    /// Whether `self` should be the surviving merge target over `other`.
    #[must_use]
    pub(crate) fn prefer_over(
        &self,
        self_total: u32,
        self_age: u32,
        self_id: i32,
        other: &Self,
        other_total: u32,
        other_age: u32,
        other_id: i32,
    ) -> bool {
        if self.tier != other.tier {
            return self.tier > other.tier;
        }
        let dy = self.pos.y - other.pos.y;
        if dy.abs() > Self::LOWER_Y_EPSILON {
            return dy < 0.0;
        }
        if self_total != other_total {
            return self_total > other_total;
        }
        if self_age != other_age {
            return self_age > other_age;
        }
        self_id < other_id
    }
}

pub struct ItemEntity {
    entity: Entity,
    item_age: AtomicU32,
    thrower: crossbeam::atomic::AtomicCell<Option<uuid::Uuid>>,
    // These cannot be atomic values because we mutate their state based on what they are; we run
    // into the ABA problem
    item_stack: Mutex<ItemStack>,
    /// Overflow items held beyond `item_stack.item_count` when merged past a vanilla stack.
    extra_count: AtomicU32,
    /// Whether this entity's custom name is our synthetic `xN` merged-count label.
    showing_count_name: AtomicBool,
    pickup_delay: AtomicU8,
    health: AtomicF32,
    never_despawn: AtomicBool,
    never_pickup: AtomicBool,
    merge_reserved: AtomicBool,
    /// Create's `CreateData.Processing` (`Type`, `Time`), shared across all fans
    /// blowing on this item entity.
    fan_processing: Mutex<Option<(String, i32)>>,
}

struct ItemMergeReservation<'a> {
    low: &'a AtomicBool,
    high: &'a AtomicBool,
}

impl<'a> ItemMergeReservation<'a> {
    fn acquire(low: &'a ItemEntity, high: &'a ItemEntity) -> Option<Self> {
        if std::ptr::eq(low, high)
            || low
                .merge_reserved
                .compare_exchange(false, true, AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }

        if high
            .merge_reserved
            .compare_exchange(false, true, AcqRel, Ordering::Acquire)
            .is_err()
        {
            low.merge_reserved.store(false, Ordering::Release);
            return None;
        }

        Some(Self {
            low: &low.merge_reserved,
            high: &high.merge_reserved,
        })
    }
}

impl Drop for ItemMergeReservation<'_> {
    fn drop(&mut self) {
        self.high.store(false, Ordering::Release);
        self.low.store(false, Ordering::Release);
    }
}

/// Vanilla `ItemEntity.LIFETIME`.
const LIFETIME: u32 = 6000; // 5 minutes in ticks
/// Vanilla `ItemEntity.merge(to, from, 64)`: cap on top of `getMaxStackSize`.
const MERGE_MAX_COUNT: u8 = 64;
/// NBT tag storing overflow count beyond `Item.count` for super-stacked merged items.
const EXTRA_COUNT_NBT: &str = "AeroPumpkinExtraCount";

impl ItemEntity {
    pub const DEFAULT_PICKUP_DELAY: u8 = 10;

    pub fn new(entity: Entity, item_stack: ItemStack) -> Self {
        entity.velocity.store(Vector3::new(
            rand::random::<f64>().mul_add(0.2, -0.1),
            0.2,
            rand::random::<f64>().mul_add(0.2, -0.1),
        ));
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self::update_fire_immune(&entity, &item_stack);

        Self {
            entity,
            item_stack: Mutex::new(item_stack),
            extra_count: AtomicU32::new(0),
            showing_count_name: AtomicBool::new(false),
            item_age: AtomicU32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicU8::new(Self::DEFAULT_PICKUP_DELAY),
            health: AtomicF32::new(5.0),
            never_despawn: AtomicBool::new(false),
            never_pickup: AtomicBool::new(false),
            merge_reserved: AtomicBool::new(false),
            fan_processing: Mutex::new(None),
        }
    }

    pub fn new_with_velocity(
        entity: Entity,
        item_stack: ItemStack,
        velocity: Vector3<f64>,
        pickup_delay: u8,
    ) -> Self {
        Self::new_merged_with_velocity(entity, item_stack, 0, velocity, pickup_delay)
    }

    /// Creates an `ItemEntity` carrying `item_stack.item_count + extra_count` total items.
    pub fn new_merged_with_velocity(
        entity: Entity,
        mut item_stack: ItemStack,
        extra_count: u32,
        velocity: Vector3<f64>,
        pickup_delay: u8,
    ) -> Self {
        let vanilla_max = item_stack.get_max_stack_size().max(1);
        let total = u32::from(item_stack.item_count).saturating_add(extra_count);
        let active = total.min(u32::from(vanilla_max)) as u8;
        let overflow = total.saturating_sub(u32::from(active));
        item_stack.item_count = active;

        entity.velocity.store(velocity);
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self::update_fire_immune(&entity, &item_stack);

        Self {
            entity,
            item_stack: Mutex::new(item_stack),
            extra_count: AtomicU32::new(overflow),
            showing_count_name: AtomicBool::new(false),
            item_age: AtomicU32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicU8::new(pickup_delay), // Vanilla pickup delay is 10 ticks
            health: AtomicF32::new(5.0),
            never_despawn: AtomicBool::new(false),
            never_pickup: AtomicBool::new(false),
            merge_reserved: AtomicBool::new(false),
            fan_processing: Mutex::new(None),
        }
    }

    /// Creates an `ItemEntity` for restoring from NBT without random velocity.
    /// The velocity and position will be set by `Entity::read_nbt_non_mut`.
    pub fn new_empty(entity: Entity) -> Self {
        Self {
            entity,
            item_stack: Mutex::new(ItemStack::new(1, &pumpkin_data::item::Item::AIR)),
            extra_count: AtomicU32::new(0),
            showing_count_name: AtomicBool::new(false),
            item_age: AtomicU32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicU8::new(0),
            health: AtomicF32::new(5.0),
            never_despawn: AtomicBool::new(false),
            never_pickup: AtomicBool::new(false),
            merge_reserved: AtomicBool::new(false),
            fan_processing: Mutex::new(None),
        }
    }

    fn merge_config(&self) -> ItemMergeConfig {
        self.entity
            .world
            .load()
            .server
            .upgrade()
            .map(|server| server.advanced_config.world.item_merge)
            .unwrap_or_default()
    }

    pub const fn get_item_stack(&self) -> &Mutex<ItemStack> {
        &self.item_stack
    }

    /// Total items represented by this entity (`item_stack.item_count + extra_count`).
    #[must_use]
    pub fn total_count(&self) -> u32 {
        let stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = if stack.is_empty() {
            0
        } else {
            u32::from(stack.item_count)
        };
        active.saturating_add(self.extra_count.load(Relaxed))
    }

    /// Whether this entity currently holds overflow items beyond one vanilla stack.
    #[must_use]
    pub fn has_extra(&self) -> bool {
        self.extra_count.load(Relaxed) > 0
    }

    /// Cloned stack whose `item_count` is clamped to `item_merge.max_visual_amount` for client rendering.
    #[must_use]
    pub fn visual_item_stack(&self) -> ItemStack {
        let cfg = self.merge_config();
        let mut stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !stack.is_empty() {
            let total = u32::from(stack.item_count).saturating_add(self.extra_count.load(Relaxed));
            stack.item_count = cfg.effective_visual_amount(total, stack.get_max_stack_size());
        }
        stack
    }

    /// Vanilla `ItemEntity.setItem`: replaces the stack, clears overflow, updates fire immunity,
    /// and broadcasts the tracked `ITEM` metadata to observers.
    pub fn set_item_stack(&self, stack: ItemStack) {
        Self::update_fire_immune(&self.entity, &stack);
        self.extra_count.store(0, Relaxed);
        *self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        self.on_count_changed();
    }

    /// Atomically takes all items (active stack + merged overflow) from this entity
    /// and removes it from the world. Returns `None` if already empty or removed.
    pub fn take_all(&self) -> Option<(ItemStack, u32)> {
        let taken = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.entity.removed.load(Ordering::SeqCst) || stack.is_empty() {
                return None;
            }
            let extra = self.extra_count.swap(0, Relaxed);
            let out = stack.clone();
            stack.item_count = 0;
            (out, extra)
        };
        self.entity.remove();
        Some(taken)
    }

    /// Returns a cloned template stack and total item count without mutating this entity.
    #[must_use]
    pub fn peek_stack_and_total(&self) -> Option<(ItemStack, u32)> {
        let stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.entity.removed.load(Ordering::SeqCst) || stack.is_empty() {
            return None;
        }
        let total = u32::from(stack.item_count).saturating_add(self.extra_count.load(Relaxed));
        (total > 0).then(|| (stack.clone(), total))
    }

    /// Atomically takes up to `max_count` items from this entity, removing it if emptied.
    /// Returns the template stack and the exact number of items taken.
    pub fn take_up_to(&self, max_count: u32) -> Option<(ItemStack, u32)> {
        if max_count == 0 {
            return None;
        }
        let (template, taken, emptied) = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.entity.removed.load(Ordering::SeqCst) || stack.is_empty() {
                return None;
            }
            let extra = self.extra_count.load(Relaxed);
            let total = u32::from(stack.item_count).saturating_add(extra);
            let taken = total.min(max_count);
            if taken == 0 {
                return None;
            }
            let remaining = total - taken;
            let template = stack.clone();
            if remaining == 0 {
                stack.item_count = 0;
                self.extra_count.store(0, Relaxed);
                (template, taken, true)
            } else {
                let vanilla_max = stack.get_max_stack_size().max(1);
                let active = remaining.min(u32::from(vanilla_max)) as u8;
                stack.item_count = active;
                self.extra_count
                    .store(remaining - u32::from(active), Relaxed);
                (template, taken, false)
            }
        };
        if emptied {
            self.entity.remove();
        } else {
            self.on_count_changed();
        }
        Some((template, taken))
    }

    /// Subtracts `taken` items from this entity, refilling `item_stack` from `extra_count`.
    /// Removes the entity once no items remain. Returns `true` if removed.
    pub fn consume_or_remove(&self, taken: u8) -> bool {
        if taken == 0 {
            return false;
        }
        let empty = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let vanilla_max = stack.get_max_stack_size().max(1);
            let total = u32::from(stack.item_count)
                .saturating_add(self.extra_count.load(Relaxed))
                .saturating_sub(u32::from(taken));
            if total == 0 {
                stack.item_count = 0;
                self.extra_count.store(0, Relaxed);
                true
            } else {
                let active = total.min(u32::from(vanilla_max)) as u8;
                stack.item_count = active;
                self.extra_count.store(total - u32::from(active), Relaxed);
                false
            }
        };
        if empty {
            self.entity.remove();
            true
        } else {
            self.on_count_changed();
            false
        }
    }

    /// Refills `item_stack` from `extra_count` after a caller decremented `item_stack` in place,
    /// removing the entity only once both are exhausted. Returns `true` if removed.
    pub fn refill_or_remove(&self) -> bool {
        let empty = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let vanilla_max = stack.get_max_stack_size().max(1);
            let extra = self.extra_count.load(Relaxed);
            if stack.item_count == 0 && extra == 0 {
                true
            } else {
                let total = u32::from(stack.item_count).saturating_add(extra);
                let active = total.min(u32::from(vanilla_max)) as u8;
                stack.item_count = active;
                self.extra_count.store(total - u32::from(active), Relaxed);
                false
            }
        };
        if empty {
            self.entity.remove();
            true
        } else {
            self.on_count_changed();
            false
        }
    }

    /// Absorbs as much of `incoming` as fits under `item_merge.max_items_per_stack`.
    /// Returns `true` if at least one item was absorbed.
    pub fn try_absorb_stack(&self, incoming: &mut ItemStack, incoming_pickup_delay: u8) -> bool {
        if incoming.is_empty() {
            return false;
        }
        let mut total = u32::from(incoming.item_count);
        let absorbed = self.try_absorb_merged(incoming, &mut total, incoming_pickup_delay);
        if absorbed {
            incoming.item_count = total as u8;
        }
        absorbed
    }

    /// Absorbs as much of `(template, total_incoming)` as fits under `item_merge.max_items_per_stack`.
    /// Decrements `total_incoming` by the absorbed amount and returns `true` if at least 1 item moved.
    pub fn try_absorb_merged(
        &self,
        template: &ItemStack,
        total_incoming: &mut u32,
        incoming_pickup_delay: u8,
    ) -> bool {
        if template.is_empty() || *total_incoming == 0 {
            return false;
        }
        let cfg = self.merge_config();
        if !cfg.enabled || !self.is_mergeable_with_config(&cfg) {
            return false;
        }
        if self
            .merge_reserved
            .compare_exchange(false, true, AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let absorbed = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.entity.removed.load(Ordering::SeqCst)
                || stack.is_empty()
                || !stack.are_items_and_components_equal(template)
            {
                0
            } else {
                let vanilla_max = stack.get_max_stack_size().max(1);
                let limit = cfg.effective_max_items(vanilla_max);
                let current_total =
                    u32::from(stack.item_count).saturating_add(self.extra_count.load(Relaxed));
                let space = limit.saturating_sub(current_total);
                let moved = (*total_incoming).min(space);
                if moved > 0 {
                    let new_total = current_total + moved;
                    let active = new_total.min(u32::from(vanilla_max)) as u8;
                    stack.item_count = active;
                    self.extra_count
                        .store(new_total - u32::from(active), Relaxed);
                    *total_incoming -= moved;
                }
                moved
            }
        };
        if absorbed > 0 {
            self.pickup_delay
                .fetch_max(incoming_pickup_delay, Ordering::Relaxed);
            if cfg.reset_age_on_merge {
                self.item_age.store(0, Ordering::Relaxed);
            }
            self.on_count_changed();
        }
        self.merge_reserved.store(false, Ordering::Release);
        absorbed > 0
    }

    /// Shared Create fan-processing progress (`CreateData.Processing`).
    pub const fn fan_processing(&self) -> &Mutex<Option<(String, i32)>> {
        &self.fan_processing
    }

    pub fn set_thrower(&self, uuid: uuid::Uuid) {
        self.thrower.store(Some(uuid));
    }

    #[must_use]
    pub fn get_thrower(&self) -> Option<uuid::Uuid> {
        self.thrower.load()
    }

    pub fn get_pickup_delay(&self) -> u8 {
        self.pickup_delay.load(Ordering::Relaxed)
    }

    pub fn set_pickup_delay(&self, pickup_delay: u8) {
        self.pickup_delay.store(pickup_delay, Ordering::Relaxed);
    }

    pub const fn get_entity(&self) -> &Entity {
        &self.entity
    }

    /// Vanilla `ItemStack.canBeHurtBy`: the `damage_resistant` tag blocks matching damage.
    fn can_be_hurt_by(stack: &ItemStack, damage_type: DamageType) -> bool {
        stack
            .get_data_component::<DamageResistantImpl>()
            .is_none_or(|res| damage_type.is_tagged_with(res.res_type.as_str()) != Some(true))
    }

    /// Vanilla `ItemEntity.fireImmune`, cached since the item only changes on load.
    fn update_fire_immune(entity: &Entity, stack: &ItemStack) {
        entity.fire_immune.store(
            !Self::can_be_hurt_by(stack, DamageType::IN_FIRE),
            Ordering::Relaxed,
        );
    }

    /// Vanilla `ItemEntity.areMergable`.
    #[must_use]
    pub fn are_mergeable(stack: &ItemStack, other: &ItemStack) -> bool {
        u16::from(stack.item_count) + u16::from(other.item_count)
            <= u16::from(other.get_max_stack_size())
            && stack.are_items_and_components_equal(other)
    }

    /// Merge compatibility check honouring `ItemMergeConfig`.
    fn can_merge_pair(
        stack: &ItemStack,
        other: &ItemStack,
        self_total: u32,
        other_total: u32,
        cfg: &ItemMergeConfig,
    ) -> bool {
        if stack.is_empty() || other.is_empty() || !stack.are_items_and_components_equal(other) {
            return false;
        }
        if !cfg.enabled {
            return self_total.saturating_add(other_total)
                <= u32::from(other.get_max_stack_size());
        }
        let limit = cfg.effective_max_items(other.get_max_stack_size());
        self_total < limit && other_total < limit
    }

    /// Vanilla `ItemEntity.isMergable`, scaled by `ItemMergeConfig`.
    fn is_mergeable_with_config(&self, cfg: &ItemMergeConfig) -> bool {
        if self.entity.removed.load(Ordering::SeqCst)
            || self.never_pickup.load(Ordering::Relaxed)
            || self.never_despawn.load(Ordering::Relaxed)
            || self.item_age.load(Ordering::Relaxed) >= LIFETIME
        {
            return false;
        }
        let Ok(item_stack) = self.item_stack.try_lock() else {
            return false;
        };
        if item_stack.is_empty() {
            return false;
        }
        let limit = cfg.effective_max_items(item_stack.get_max_stack_size());
        let total = u32::from(item_stack.item_count).saturating_add(self.extra_count.load(Relaxed));
        total < limit
    }

    /// Vanilla `ItemEntity.mergeWithNeighbours`, using configured search radius.
    fn merge_with_neighbours(&self) {
        let cfg = self.merge_config();
        if !self.is_mergeable_with_config(&cfg) {
            return;
        }

        let hr = cfg.effective_horizontal_radius();
        let vr = cfg.effective_vertical_radius();
        let bounding_box = self.entity.bounding_box.load().expand(hr, vr, hr);
        let world = self.entity.world.load();
        for other in world.get_entities_of_type_at_box(&bounding_box, |t| t.id == EntityType::ITEM.id)
        {
            let Some(item) = other.get_item_entity() else {
                continue;
            };
            if item.entity.entity_id == self.entity.entity_id
                || !item.is_mergeable_with_config(&cfg)
            {
                continue;
            }

            self.try_merge_with(item, &cfg);
            if self.entity.removed.load(Ordering::SeqCst) || !self.is_mergeable_with_config(&cfg) {
                break;
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn try_merge_with(&self, other: &Self, cfg: &ItemMergeConfig) {
        let anchors = if cfg.enabled {
            let world = self.entity.world.load();
            let self_anchor = MergeAnchor::classify(
                &world,
                self.entity.pos.load(),
                self.entity.on_ground.load(Relaxed),
            );
            let other_anchor = MergeAnchor::classify(
                &world,
                other.entity.pos.load(),
                other.entity.on_ground.load(Relaxed),
            );
            if !self_anchor.can_merge_with(&world, &other_anchor) {
                return;
            }
            Some((self_anchor, other_anchor))
        } else {
            None
        };

        // Always lock in entity_id order to prevent deadlock when two
        // items try to merge with each other concurrently.
        let (low, high) = if self.entity.entity_id < other.entity.entity_id {
            (self, other)
        } else {
            (other, self)
        };
        let Some(_reservation) = ItemMergeReservation::acquire(low, high) else {
            return;
        };

        let pick_target_is_self = |self_total: u32, other_total: u32| -> bool {
            if let Some((self_anchor, other_anchor)) = anchors {
                self_anchor.prefer_over(
                    self_total,
                    self.item_age.load(Relaxed),
                    self.entity.entity_id,
                    &other_anchor,
                    other_total,
                    other.item_age.load(Relaxed),
                    other.entity.entity_id,
                )
            } else {
                other_total < self_total
            }
        };

        let (expected_low, expected_low_extra, expected_high, expected_high_extra, target_is_self) = {
            let low_stack = low
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let high_stack = high
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let low_extra = low.extra_count.load(Relaxed);
            let high_extra = high.extra_count.load(Relaxed);
            let (self_stack, self_total, other_stack, other_total) =
                if self.entity.entity_id < other.entity.entity_id {
                    (
                        &*low_stack,
                        u32::from(low_stack.item_count).saturating_add(low_extra),
                        &*high_stack,
                        u32::from(high_stack.item_count).saturating_add(high_extra),
                    )
                } else {
                    (
                        &*high_stack,
                        u32::from(high_stack.item_count).saturating_add(high_extra),
                        &*low_stack,
                        u32::from(low_stack.item_count).saturating_add(low_extra),
                    )
                };

            if !Self::can_merge_pair(self_stack, other_stack, self_total, other_total, cfg) {
                return;
            }

            (
                low_stack.clone(),
                low_extra,
                high_stack.clone(),
                high_extra,
                pick_target_is_self(self_total, other_total),
            )
        };
        let (target, source) = if target_is_self {
            (self, other)
        } else {
            (other, self)
        };
        if self.entity.removed.load(Ordering::SeqCst) || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let mut event = crate::plugin::api::events::entity::item_merge::ItemMergeEvent {
            entity_id: target.entity.entity_id,
            target_id: source.entity.entity_id,
            cancelled: false,
        };
        let server = self.entity.world.load().server.upgrade();
        if let Some(server) = server {
            server.plugin_manager.fire_blocking(&server, &mut event);
        }
        if event.cancelled
            || self.entity.removed.load(Ordering::SeqCst)
            || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let low_stack = low
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let high_stack = high
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let low_extra = low.extra_count.load(Relaxed);
        let high_extra = high.extra_count.load(Relaxed);
        if low_stack.uid != expected_low.uid
            || !low_stack.are_equal(&expected_low)
            || low_extra != expected_low_extra
            || high_stack.uid != expected_high.uid
            || !high_stack.are_equal(&expected_high)
            || high_extra != expected_high_extra
            || self.entity.removed.load(Ordering::SeqCst)
            || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let low_total = u32::from(low_stack.item_count).saturating_add(low_extra);
        let high_total = u32::from(high_stack.item_count).saturating_add(high_extra);
        let (self_stack, self_total, other_stack, other_total) =
            if self.entity.entity_id < other.entity.entity_id {
                (low_stack, low_total, high_stack, high_total)
            } else {
                (high_stack, high_total, low_stack, low_total)
            };
        if !Self::can_merge_pair(&self_stack, &other_stack, self_total, other_total, cfg)
            || pick_target_is_self(self_total, other_total) != target_is_self
        {
            return;
        }
        let (mut stack1, target_total, mut stack2, source_total) = if target_is_self {
            (self_stack, self_total, other_stack, other_total)
        } else {
            (other_stack, other_total, self_stack, self_total)
        };

        let vanilla_max = stack1.get_max_stack_size().max(1);
        let limit = if cfg.enabled {
            cfg.effective_max_items(vanilla_max)
        } else {
            u32::from(vanilla_max.min(MERGE_MAX_COUNT))
        };
        let moved = source_total.min(limit.saturating_sub(target_total));
        if moved == 0 {
            return;
        }
        let new_target_total = target_total + moved;
        let new_source_total = source_total - moved;

        let target_active = new_target_total.min(u32::from(vanilla_max)) as u8;
        stack1.item_count = target_active;
        target
            .extra_count
            .store(new_target_total - u32::from(target_active), Relaxed);

        let source_empty = new_source_total == 0;
        if source_empty {
            stack2.item_count = 0;
            source.extra_count.store(0, Relaxed);
        } else {
            let source_active = new_source_total.min(u32::from(vanilla_max)) as u8;
            stack2.item_count = source_active;
            source
                .extra_count
                .store(new_source_total - u32::from(source_active), Relaxed);
        }
        drop(stack1);
        drop(stack2);

        // `is_mergeable_with_config` already excluded never-despawn and never-pickup items.
        target.pickup_delay.fetch_max(
            source.pickup_delay.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        if cfg.reset_age_on_merge {
            target
                .item_age
                .fetch_min(source.item_age.load(Ordering::Relaxed), Ordering::Relaxed);
        } else {
            target
                .item_age
                .fetch_max(source.item_age.load(Ordering::Relaxed), Ordering::Relaxed);
        }

        target.on_count_changed();
        if source_empty {
            source.entity.remove();
        } else {
            source.on_count_changed();
        }
    }

    /// Vanilla `Item.onDestroyed`: containers (`BlockItem`, e.g. shulker boxes and bundles
    /// spill their contents where the item died, whatever the damage type was).
    fn on_destroyed(&self, world: &Arc<World>) {
        let contents = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut contents = Vec::new();
            if let Some(container) = stack.get_data_component::<ContainerImpl>()
                && !container.items.is_empty()
            {
                contents.extend(container.items.iter().map(|(_, item)| item.clone()));
                stack.set_data_component(ContainerImpl { items: Vec::new() });
            }
            if let Some(bundle) = stack.get_data_component::<BundleContentsImpl>()
                && !bundle.items.is_empty()
            {
                contents.extend(bundle.items.iter().cloned());
                stack.set_data_component(BundleContentsImpl { items: Vec::new() });
            }
            contents
        };

        // no pickup delay.
        let pos = self.entity.pos.load();
        for item in contents.into_iter().filter(|item| !item.is_empty()) {
            let spilled = Self::new(Entity::new(world.clone(), pos, &EntityType::ITEM), item);
            spilled.set_pickup_delay(0);
            world.spawn_entity(Arc::new(spilled));
        }
    }

    fn on_count_changed(&self) {
        self.init_data_tracker();
    }

    fn decrement_pickup_delay(&self) {
        self.pickup_delay
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |val| {
                Some(val.saturating_sub(1))
            })
            .ok();
    }

    fn apply_fluid_drag_or_gravity(&self, mut velo: Vector3<f64>) -> Vector3<f64> {
        let entity = &self.entity;

        if entity.touching_water.load(Ordering::SeqCst) && entity.water_height.load() > 0.1 {
            velo.x *= 0.99;
            velo.z *= 0.99;
            if velo.y < 0.06 {
                velo.y += 5.0e-4;
            }
        } else if entity.touching_lava.load(Ordering::SeqCst) && entity.lava_height.load() > 0.1 {
            velo.x *= 0.95;
            velo.z *= 0.95;
            if velo.y < 0.06 {
                velo.y += 5.0e-4;
            }
        } else {
            velo.y -= <Self as EntityBase>::get_gravity(self);
        }

        velo
    }

    fn update_no_physics_and_push_out(&self, caller: &dyn EntityBase) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let bounding_box = entity.bounding_box.load();

        let no_physics = !entity
            .world
            .load()
            .is_space_empty_for(bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7), caller);

        entity.no_physics.store(no_physics, Ordering::Relaxed);

        if no_physics {
            entity.push_out_of_blocks(Vector3::new(
                pos.x,
                f64::midpoint(bounding_box.min.y, bounding_box.max.y),
                pos.z,
            ));
        }
    }

    /// a resting item only moves every 4th `tickCount`, offset by its id.
    fn should_tick_move(&self, move_velo: Vector3<f64>) -> bool {
        let entity = &self.entity;

        !entity.on_ground.load(Ordering::SeqCst)
            || move_velo.horizontal_length_squared() > 1.0e-5
            || entity
                .tick_count
                .load(Ordering::Relaxed)
                .wrapping_add(entity.entity_id)
                % 4
                == 0
    }

    fn move_and_apply_friction(&self, caller: &dyn EntityBase, move_velo: Vector3<f64>) {
        let entity = &self.entity;

        entity.move_entity(caller, move_velo);
        entity.tick_block_collisions(caller);

        // air drag
        let air_drag = 0.98;
        let mut friction = air_drag;
        let on_ground = entity.on_ground.load(Ordering::SeqCst);

        let mut velo = entity.velocity.load();
        if on_ground {
            let block_affecting_velo = entity.get_block_with_y_offset(0.999_999).1;
            friction *= f64::from(block_affecting_velo.slipperiness);
        }

        velo = velo.multiply(friction, air_drag, friction);

        // a landing item bounces back up with half its speed
        if on_ground && velo.y < 0.0 {
            velo.y *= -0.5;
        }

        entity.velocity.store(velo);
    }

    fn process_age_and_merge(&self) -> bool {
        if self.never_despawn.load(Ordering::Relaxed) {
            return true;
        }

        let entity = &self.entity;
        let age = self.item_age.fetch_add(1, Ordering::Relaxed) + 1;

        if age >= LIFETIME {
            let entity_id = entity.entity_id;
            let world = entity.world.load_full();
            let mut despawn_event =
                crate::plugin::api::events::entity::item_despawn::ItemDespawnEvent::new(entity_id);
            if let Some(server) = world.server.upgrade() {
                server
                    .plugin_manager
                    .fire_blocking(&server, &mut despawn_event);
            }
            if !despawn_event.cancelled
                && let Some(e) = world.get_entity_by_id(entity_id)
            {
                e.get_entity().remove();
            }
            return false;
        }

        // Merge rate on `tickCount`: configurable intervals when moving vs resting,
        // plus an immediate pass on the first tick when enhanced merging is enabled.
        let cfg = self.merge_config();
        let moved =
            BlockPos::floored_v(entity.last_pos.load()) != BlockPos::floored_v(entity.pos.load());
        let rate = i32::try_from(cfg.effective_merge_interval(moved)).unwrap_or(i32::MAX);
        let tick = entity.tick_count.load(Ordering::Relaxed);
        if (cfg.enabled && tick == 1) || tick % rate == 0 {
            self.merge_with_neighbours();
        }

        true
    }

    /// Vanilla `ItemEntity.tick` `needsSync`: fluid contact or velocity change.
    fn mark_needs_sync(&self, caller: &dyn EntityBase, original_velo: Vector3<f64>) {
        let entity = &self.entity;

        // Vanilla runs `updateFluidInteraction` again here, but the fluid damage only
        // comes from the block effects, so it must not be applied a second time.
        let in_fluid = !entity.update_fluid_interaction(caller).is_empty();

        if in_fluid || entity.velocity.load().sub(&original_velo).length_squared() > 0.01 {
            entity.velocity_dirty.store(true, Ordering::SeqCst);
        }
    }
}

impl EntityBase for ItemEntity {
    fn dampens_vibrations(&self) -> bool {
        self.item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .item
            .has_tag(&pumpkin_data::tag::Item::MINECRAFT_DAMPENS_VIBRATIONS)
    }

    /// Vanilla `ItemEntity.getOwner`: the thrower.
    fn get_owner_entity(&self) -> Option<Arc<dyn EntityBase>> {
        let uuid = self.thrower.load()?;
        let world = self.entity.world.load();
        world.get_entity_by_uuid(uuid).or_else(|| {
            world
                .get_player_by_uuid(uuid)
                .map(|player| player as Arc<dyn EntityBase>)
        })
    }

    fn audited_reach(&self) -> Option<AuditedReach> {
        let entity = &self.entity;
        let world = entity.world.load();
        let pushes =
            super::MAX_PUSH_OUT_SPEED + super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let cfg = self.merge_config();
        let merge_reach = cfg
            .effective_horizontal_radius()
            .max(cfg.effective_vertical_radius());
        let mut reach = AuditedReach {
            bounding_box: entity.bounding_box.load(),
            motion: (
                velocity.x.hypot(velocity.z) + pushes,
                velocity.y.abs() + pushes + self.get_gravity() + SURFACE_UPWARD_ACCELERATION,
            ),
            entities: merge_reach,
            players: 0.0,
            block_reads: 1.0,
            route: None,
            changes_blocks: false,
            global: false,
            pushable: false,
            links: entity_islands::links_of(self),
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }
    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = &self.entity;
        if self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            entity.remove();
            return;
        }

        // Vanilla `super.tick()`: `xo/yo/zo`, fluids, fire, portals and the void.
        entity.tick(caller, server);
        if entity.removed.load(Ordering::SeqCst) {
            return;
        }

        self.decrement_pickup_delay();

        let original_velo = entity.velocity.load();
        entity
            .velocity
            .store(self.apply_fluid_drag_or_gravity(original_velo));

        self.update_no_physics_and_push_out(caller);

        let move_velo = entity.velocity.load(); // In case push_out_of_blocks modifies it

        if self.should_tick_move(move_velo) {
            self.move_and_apply_friction(caller, move_velo);
        }

        if self.process_age_and_merge() {
            self.mark_needs_sync(caller, original_velo);
        }
    }

    fn init_data_tracker(&self) {
        self.entity.set_synced_data(
            tracked_data::item::ITEM,
            ItemStackSerializer::from(self.visual_item_stack()),
        );
        let cfg = self.merge_config();
        let extra = self.extra_count.load(Relaxed);
        if cfg.enabled && cfg.show_merged_count && extra > 0 {
            if self.showing_count_name.load(Relaxed) || self.entity.custom_name.load().is_none() {
                let total = self.total_count();
                self.showing_count_name.store(true, Relaxed);
                self.entity
                    .set_custom_name(TextComponent::text(format!("x{total}")));
                self.entity.set_custom_name_visible(true);
            }
        } else if self.showing_count_name.swap(false, Relaxed) {
            self.entity.custom_name.store(Arc::new(None));
            self.entity
                .set_synced_data(tracked_data::entity::DATA_CUSTOM_NAME, None::<TextComponent>);
            self.entity.set_custom_name_visible(false);
        }
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        // Vanilla `ItemEntity.hurtServer`.
        let entity = &self.entity;
        if entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }
        let world = entity.world.load_full();
        if !world.level_info.load().game_rules.mob_griefing
            && cause.is_some_and(|cause| cause.get_mob().is_some())
        {
            return false;
        }
        // E.g. netherite ignores fire, the nether star explosions.
        let can_be_hurt = Self::can_be_hurt_by(
            &self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            damage_type,
        );
        if !can_be_hurt {
            return false;
        }

        let mut event = crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::new(
            entity.entity_id,
            damage_type,
            amount,
        );
        if let Some(server) = world.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, &mut event);
        }
        if event.cancelled {
            return false;
        }

        // Vanilla `markHurt`: resend the motion.
        entity.velocity_dirty.store(true, Ordering::SeqCst);

        // Vanilla keeps item health as an int: `(int)(health - damage)`.
        let destroyed = loop {
            let current = self.health.load(Relaxed);
            let new = (current - event.damage).trunc();
            if self
                .health
                .compare_exchange(current, new, AcqRel, Relaxed)
                .is_ok()
            {
                break current > 0.0 && new <= 0.0;
            }
        };

        world.emit_game_event(GameEvent::EntityDamage.name(), entity.pos.load());
        if destroyed {
            self.on_destroyed(&world);
            entity.remove();
        }
        true
    }

    #[expect(clippy::too_many_lines)]
    fn on_player_collision(&self, player: &Arc<Player>) {
        if self.pickup_delay.load(Ordering::Relaxed) > 0
            || player.living_entity.health.load() <= 0.0
            || player.is_spectator()
        {
            return;
        }

        let (item_id, vanilla_max, template, total_before) = {
            let stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stack.is_empty() {
                return;
            }
            let total = u32::from(stack.item_count).saturating_add(self.extra_count.load(Relaxed));
            (
                stack.item.id,
                stack.get_max_stack_size().max(1),
                stack.clone(),
                total,
            )
        };

        let mut remaining = total_before;
        let mut any_inserted = false;
        while remaining > 0 {
            let take = remaining.min(u32::from(vanilla_max)) as u8;
            let mut slice = template.copy_with_count(take);
            let inserted = player.inventory.insert_stack_anywhere(&mut slice);
            let taken = take.saturating_sub(slice.item_count);
            if taken > 0 {
                any_inserted = true;
                remaining = remaining.saturating_sub(u32::from(taken));
            } else if inserted {
                any_inserted = true;
                remaining = remaining.saturating_sub(u32::from(take));
            } else {
                break;
            }
            if !slice.is_empty() {
                break;
            }
        }

        let creative = player.is_creative();
        if creative {
            remaining = 0;
        }
        let is_empty = remaining == 0;
        {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if is_empty {
                stack.item_count = 0;
                self.extra_count.store(0, Relaxed);
            } else {
                let active = remaining.min(u32::from(vanilla_max)) as u8;
                stack.item_count = active;
                self.extra_count
                    .store(remaining - u32::from(active), Relaxed);
            }
        }

        if any_inserted || creative {
            player.inventory_changed.store(true, Ordering::Relaxed);

            let amount_picked_up = total_before.saturating_sub(remaining);

            if amount_picked_up > 0 {
                if any_inserted
                    && let Some(thrower) = self
                        .thrower
                        .load()
                        .and_then(|uuid| self.entity.world.load().get_entity_by_uuid(uuid))
                {
                    player.trigger_advancement(AdvancementTrigger::ThrownItemPickedUpByPlayer {
                        thrower_type: format!(
                            "minecraft:{}",
                            thrower.get_entity().entity_type.resource_name
                        ),
                    });
                }
                player.increment_stat(
                    StatisticCategory::PickedUp,
                    item_id as i32,
                    i32::try_from(amount_picked_up).unwrap_or(i32::MAX),
                );
            }

            player
                .living_entity
                .pickup(&self.entity, amount_picked_up.min(u32::from(u8::MAX)));

            player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_content_updates();

            if is_empty {
                self.entity.remove();
            } else {
                self.on_count_changed();
            }
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn get_item_entity(&self) -> Option<&ItemEntity> {
        Some(self)
    }

    fn get_gravity(&self) -> f64 {
        0.04
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let item = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut item_compound = NbtCompound::new();
        item.write_item_stack(&mut item_compound);
        nbt.put_compound("Item", item_compound);
        drop(item);

        let extra = self.extra_count.load(Relaxed);
        if extra > 0 {
            nbt.put_int(EXTRA_COUNT_NBT, i32::try_from(extra).unwrap_or(i32::MAX));
        }
        if self.showing_count_name.load(Relaxed) {
            nbt.child_tags.remove("CustomName");
            nbt.child_tags.remove("CustomNameVisible");
        }

        nbt.put_short("Age", self.item_age.load(Ordering::Relaxed) as i16);
        nbt.put_short(
            "PickupDelay",
            self.pickup_delay.load(Ordering::Relaxed) as i16,
        );
        nbt.put_short("Health", self.health.load(Relaxed) as i16);
        if let Some(thrower) = self.thrower.load() {
            nbt.put_uuid("Thrower", thrower);
        }
        if let Some((kind, time)) = self
            .fan_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            let mut processing = NbtCompound::new();
            processing.put_string("Type", kind.clone());
            processing.put_int("Time", *time);
            let mut create_data = NbtCompound::new();
            create_data.put_compound("Processing", processing);
            let mut neoforge = NbtCompound::new();
            neoforge.put_compound("CreateData", create_data);
            nbt.put_compound("NeoForgeData", neoforge);
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.thrower.store(nbt.get_uuid("Thrower"));
        // Restore the item stack from the "Item" compound
        if let Some(item_compound) = nbt.get_compound("Item")
            && let Some(stack) = ItemStack::read_item_stack(item_compound)
        {
            // `new_empty` had no item yet to derive this from.
            Self::update_fire_immune(&self.entity, &stack);
            *self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }

        let extra = nbt
            .get_int(EXTRA_COUNT_NBT)
            .map_or(0, |v| u32::try_from(v).unwrap_or(0));
        self.extra_count.store(extra, Relaxed);
        if extra > 0 {
            self.on_count_changed();
        }

        // Vanilla stores Age as a short
        self.item_age
            .store(nbt.get_short("Age").unwrap_or(0) as u32, Ordering::Relaxed);

        // Vanilla stores PickupDelay as a short
        if let Some(delay) = nbt.get_short("PickupDelay") {
            self.pickup_delay.store(delay as u8, Ordering::Relaxed);
        }

        // Vanilla stores Health as a short
        if let Some(health) = nbt.get_short("Health") {
            self.health.store(health as f32, Relaxed);
        }

        if let Some(processing) = nbt
            .get_compound("NeoForgeData")
            .and_then(|nf| nf.get_compound("CreateData"))
            .and_then(|cd| cd.get_compound("Processing"))
            && let Some(kind) = processing.get_string("Type")
            && let Some(time) = processing.get_int("Time")
        {
            *self
                .fan_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((kind.to_owned(), time));
        }
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn send_java_spawn_packet(&self, client: &crate::net::java::JavaClient) {
        let mut packets = Vec::with_capacity(3);
        let spawn_packet = self.entity.create_spawn_packet();
        if let Ok(data) = client.serialize_packet(&spawn_packet) {
            packets.push(data);
        }

        let mut data = Vec::new();
        let metadata = Metadata::new(
            tracked_data::item::ITEM,
            ItemStackSerializer::from(self.visual_item_stack()),
        );
        let mut ok = metadata
            .write(&mut data, &pumpkin_data::packet::CURRENT_MC_VERSION)
            .is_ok();
        if ok && let Some(name) = self.entity.custom_name.load().as_ref() {
            ok = Metadata::new(tracked_data::entity::DATA_CUSTOM_NAME, Some(name.clone()))
                .write(&mut data, &pumpkin_data::packet::CURRENT_MC_VERSION)
                .is_ok()
                && Metadata::new(
                    tracked_data::entity::DATA_CUSTOM_NAME_VISIBLE,
                    self.entity.custom_name_visible.load(Relaxed),
                )
                .write(&mut data, &pumpkin_data::packet::CURRENT_MC_VERSION)
                .is_ok();
        }
        if ok {
            data.push(255);
            let meta_packet = CSetEntityMetadata::new(self.entity.entity_id.into(), data.into());
            if let Ok(meta_data) = client.serialize_packet(&meta_packet) {
                packets.push(meta_data);
            }
        }
        client.enqueue_entity_spawn(&self.entity, packets);
    }
}

#[cfg(test)]
mod tests {
    use super::ItemEntity;
    use pumpkin_data::data_component_impl::{CustomDataImpl, CustomNameImpl};
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_data::{Enchantment, damage::DamageType};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn different_counts_merge_up_to_max_stack() {
        let stone = |count| ItemStack::new(count, &Item::STONE);
        assert!(ItemEntity::are_mergeable(&stone(1), &stone(5)));
        assert!(ItemEntity::are_mergeable(&stone(32), &stone(32)));
        assert!(!ItemEntity::are_mergeable(&stone(33), &stone(32)));
    }

    #[test]
    fn unstackable_items_never_merge() {
        let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        assert!(!ItemEntity::are_mergeable(&sword, &sword.clone()));
    }

    #[test]
    fn different_components_never_merge() {
        let plain = ItemStack::new(1, &Item::STONE);

        let mut named = plain.clone();
        named.set_data_component(CustomNameImpl {
            name: TextComponent::text("a"),
        });
        let mut renamed = plain.clone();
        renamed.set_data_component(CustomNameImpl {
            name: TextComponent::text("b"),
        });
        assert!(!ItemEntity::are_mergeable(&plain, &named));
        assert!(!ItemEntity::are_mergeable(&named, &renamed));
        assert!(ItemEntity::are_mergeable(&named, &named.clone()));

        let mut enchanted = plain.clone();
        enchanted.add_enchantment(&Enchantment::UNBREAKING, 1);
        let mut stronger = plain.clone();
        stronger.add_enchantment(&Enchantment::UNBREAKING, 2);
        assert!(!ItemEntity::are_mergeable(&plain, &enchanted));
        assert!(!ItemEntity::are_mergeable(&enchanted, &stronger));

        let mut data = NbtCompound::new();
        data.put_string("id", "a".to_string());
        let mut tagged = plain.clone();
        tagged.set_data_component(CustomDataImpl::new(data));
        assert!(!ItemEntity::are_mergeable(&plain, &tagged));
    }

    #[test]
    fn damage_resistant_items() {
        let sword = ItemStack::new(1, &Item::NETHERITE_SWORD);
        assert!(!ItemEntity::can_be_hurt_by(&sword, DamageType::LAVA));
        assert!(ItemEntity::can_be_hurt_by(&sword, DamageType::CACTUS));

        let star = ItemStack::new(1, &Item::NETHER_STAR);
        assert!(!ItemEntity::can_be_hurt_by(&star, DamageType::EXPLOSION));
        assert!(ItemEntity::can_be_hurt_by(&star, DamageType::LAVA));
    }

    #[tokio::test]
    async fn super_stacked_merge_absorbs_ten_thousand_and_drains_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, EntityBase};
        use pumpkin_config::world::ItemMergeConfig;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);

        let entity = ItemEntity::new(
            Entity::new(world.clone(), Vector3::new(0.5, 64.0, 0.5), &EntityType::ITEM),
            ItemStack::new(64, &Item::COBBLESTONE),
        );

        // Absorb up to 512 items into a single entity (default max_items_per_stack = 512).
        let mut dropped = 64u32;
        while dropped < 512 {
            let batch = (512 - dropped).min(64) as u8;
            let mut incoming = ItemStack::new(batch, &Item::COBBLESTONE);
            assert!(entity.try_absorb_stack(&mut incoming, 10));
            assert!(incoming.is_empty());
            dropped += u32::from(batch);
        }
        assert_eq!(entity.total_count(), 512);
        assert!(entity.has_extra());

        // Attempting to absorb beyond 512 leaves the excess untouched.
        let mut overflow = ItemStack::new(10, &Item::COBBLESTONE);
        assert!(!entity.try_absorb_stack(&mut overflow, 10));
        assert_eq!(overflow.item_count, 10);

        // Visual stack stays within vanilla/config limits.
        let visual = entity.visual_item_stack();
        assert_eq!(visual.item_count, 64);

        // NBT round-trip preserves full 512 count and excludes synthetic custom name.
        let mut saved = NbtCompound::new();
        entity.write_custom_nbt(&mut saved);
        assert_eq!(saved.get_int(super::EXTRA_COUNT_NBT), Some(512 - 64));
        assert!(saved.get_string("CustomName").is_none());

        let restored = ItemEntity::new_empty(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ITEM,
        ));
        restored.read_custom_nbt(&saved);
        assert_eq!(restored.total_count(), 512);

        // Partial merge caps at max_items_per_stack and preserves remainder in source.
        let cfg = ItemMergeConfig {
            max_items_per_stack: 100,
            ..ItemMergeConfig::default()
        };
        let a = ItemEntity::new(
            Entity::new(world.clone(), Vector3::new(0.5, 64.0, 0.5), &EntityType::ITEM),
            ItemStack::new(60, &Item::STONE),
        );
        let b = ItemEntity::new(
            Entity::new(world.clone(), Vector3::new(0.5, 64.0, 0.5), &EntityType::ITEM),
            ItemStack::new(55, &Item::STONE),
        );
        a.try_merge_with(&b, &cfg);
        assert_eq!(a.total_count(), 100);
        assert_eq!(b.total_count(), 15);
        assert!(!b.get_entity().is_removed());

        // Consuming drains through extra_count and removes only at zero.
        assert!(!a.consume_or_remove(64));
        assert_eq!(a.total_count(), 36);
        assert!(!a.has_extra());
        assert!(a.consume_or_remove(36));
        assert_eq!(a.total_count(), 0);
        assert!(a.get_entity().is_removed());

        Ok(())
    }

    #[tokio::test]
    async fn merge_priority_prefers_machines_belts_lower_y_and_respects_boundaries()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::MergeAnchor;
        use crate::entity::Entity;
        use pumpkin_config::world::ItemMergeConfig;
        use pumpkin_data::Block;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::chunk::ChunkData;
        use pumpkin_world::world::BlockFlags;
        use std::sync::atomic::Ordering::Relaxed;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let cfg = ItemMergeConfig::default();

        // 1. Lower stack wins over a larger higher stack on the same ground tier.
        let high_big = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 66.0, 0.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(64, &Item::COBBLESTONE),
        );
        high_big.get_entity().on_ground.store(true, Relaxed);
        let low_small = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(2, &Item::COBBLESTONE),
        );
        low_small.get_entity().on_ground.store(true, Relaxed);
        high_big.try_merge_with(&low_small, &cfg);
        assert_eq!(low_small.total_count(), 66);
        assert!(high_big.get_entity().is_removed());

        // 2. Hopper/machine beats a larger nearby ground stack even when higher.
        world.set_block_state(
            &BlockPos::new(4, 65, 4),
            Block::HOPPER.default_state.id,
            BlockFlags::empty(),
        );
        let in_hopper = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(4.5, 65.5, 4.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(1, &Item::IRON_INGOT),
        );
        let floor_pile = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(5.5, 64.0, 4.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(64, &Item::IRON_INGOT),
        );
        floor_pile.get_entity().on_ground.store(true, Relaxed);
        floor_pile.try_merge_with(&in_hopper, &cfg);
        assert_eq!(in_hopper.total_count(), 65);
        assert!(floor_pile.get_entity().is_removed());

        // 3. Adjacent hoppers do not steal items from each other.
        world.set_block_state(
            &BlockPos::new(5, 65, 4),
            Block::HOPPER.default_state.id,
            BlockFlags::empty(),
        );
        let hopper_a = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(4.5, 65.5, 4.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(10, &Item::GOLD_INGOT),
        );
        let hopper_b = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(5.5, 65.5, 4.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(10, &Item::GOLD_INGOT),
        );
        hopper_a.try_merge_with(&hopper_b, &cfg);
        assert_eq!(hopper_a.total_count(), 10);
        assert_eq!(hopper_b.total_count(), 10);

        // 4. Safe stack never merges across a lava hazard boundary.
        world.set_block_state(
            &BlockPos::new(8, 64, 8),
            Block::LAVA.default_state.id,
            BlockFlags::empty(),
        );
        let in_lava = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(8.5, 64.2, 8.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(32, &Item::STONE),
        );
        let safe_item = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(9.5, 64.2, 8.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(4, &Item::STONE),
        );
        safe_item.try_merge_with(&in_lava, &cfg);
        assert_eq!(in_lava.total_count(), 32);
        assert_eq!(safe_item.total_count(), 4);

        // 5. Solid full-cube wall blocks merging across rooms.
        world.set_block_state(
            &BlockPos::new(12, 64, 12),
            Block::STONE.default_state.id,
            BlockFlags::empty(),
        );
        let side_a = MergeAnchor::classify(&world, Vector3::new(11.5, 64.2, 12.5), true);
        let side_b = MergeAnchor::classify(&world, Vector3::new(13.5, 64.2, 12.5), true);
        assert!(!side_a.can_merge_with(&world, &side_b));

        Ok(())
    }
}
