//! Create's package in the world: a box that stands where it was put or
//! thrown, is picked up with an empty hand, and pops open on the ground
//! with what it held when it breaks.
//!
//! Ported from `com.simibubi.create.content.logistics.box.PackageEntity`
//! and `PackageItem`'s placement and throw (Create 6.0.10, MIT licensed).

use std::any::Any;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::SoundCategory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_util::math::boundingbox::{BoundingBox, EntityDimensions};
use pumpkin_util::math::vector3::Vector3;

use super::package;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::mods::glue::play_named_sound;
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// The package entity's type, as the clients name it.
pub const PACKAGE_ENTITY: &str = "create:package";

/// `AllPackets.PACKAGE_DESTROYED`: the pop's position and box, for the
/// client's particles.
const PACKAGE_DESTROYED: &str = "create:package_destroyed";

/// `PackageEntity.insertionDelay` starts at 30 and counts down to 0 as
/// frogports and the like draw the box in; a box nothing draws in keeps 30.
const INSERTION_DELAY: i32 = 30;

/// `PackageItem.getUseDuration`: a package may be drawn to throw as long as
/// the player holds it, like a bow.
const USE_DURATION: i32 = 72000;

/// Create's `PackageEntity`, a living box in the world.
pub struct PackageEntity {
    entity: Entity,
    /// `box`: the package item this entity is.
    box_stack: Mutex<ItemStack>,
    insertion_delay: AtomicI32,
    /// `PackageEntity` fire/burn health (5 HP before popping).
    health: AtomicI32,
}

impl PackageEntity {
    fn new(entity: Entity, stack: &ItemStack) -> Arc<Self> {
        entity.yaw.store(rand::random::<f32>() * 360.0);
        let package = Arc::new(Self {
            entity,
            box_stack: Mutex::new(ItemStack::EMPTY.clone()),
            insertion_delay: AtomicI32::new(INSERTION_DELAY),
            health: AtomicI32::new(5),
        });
        package.set_box(stack);
        package
    }

    /// `PackageEntity(world, x, y, z)` with `setBox`: a box put at `at`.
    pub fn from_item_stack(
        world: &Arc<World>,
        at: Vector3<f64>,
        stack: &ItemStack,
    ) -> Option<Arc<Self>> {
        let entity_type = EntityType::from_name(PACKAGE_ENTITY)?;
        let entity = Entity::new(Arc::clone(world), at, entity_type);
        let package = Self::new(entity, stack);
        world.spawn_entity(package.clone());
        Some(package)
    }

    /// `fromDroppedItem`: what a package item dropped into the world
    /// becomes, flying a little further than the item would have.
    pub fn from_dropped_item(
        world: &Arc<World>,
        at: Vector3<f64>,
        velocity: Vector3<f64>,
        stack: &ItemStack,
    ) -> Option<Arc<Self>> {
        let entity_type = EntityType::from_name(PACKAGE_ENTITY)?;
        let entity = Entity::new(Arc::clone(world), at, entity_type);
        entity.set_velocity(velocity * 1.5);
        let package = Self::new(entity, stack);
        world.spawn_entity(package.clone());
        Some(package)
    }

    /// The entity behind a package loaded from its NBT.
    pub(crate) fn from_entity(entity: Entity) -> Arc<Self> {
        Arc::new(Self {
            entity,
            box_stack: Mutex::new(ItemStack::EMPTY.clone()),
            insertion_delay: AtomicI32::new(INSERTION_DELAY),
            health: AtomicI32::new(5),
        })
    }

    /// Consumes this package entity when a belt, depot, chute, funnel, or
    /// ejector absorbs it into its block inventory.
    pub fn consume(&self) {
        self.entity.remove();
    }

    /// `getBox`.
    #[must_use]
    pub fn box_stack(&self) -> ItemStack {
        self.box_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `setBox`: the box, and the entity's size with it.
    pub fn set_box(&self, stack: &ItemStack) {
        *self
            .box_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack.copy_with_count(1);
        self.refresh_box();
    }

    fn refresh_box(&self) {
        let (width, height) = package::box_size(&self.box_stack());
        let dimensions = EntityDimensions {
            width,
            height,
            eye_height: height,
        };
        self.entity.entity_dimension.store(dimensions);
        let pos = self.entity.pos.load();
        self.entity
            .bounding_box
            .store(BoundingBox::new_from_pos(pos.x, pos.y, pos.z, &dimensions));
    }

    /// Whether `entity` is a package in the world.
    pub fn is_package(entity: &Arc<dyn EntityBase>) -> bool {
        entity.cast_any().downcast_ref::<Self>().is_some()
    }

    /// `destroy`: the pop, its packet, and what the box held on the ground.
    fn destroy(&self, world: &Arc<World>) {
        let stack = self.box_stack();
        let box_bounds = self.entity.bounding_box.load();
        let centre = Vector3::new(
            f64::midpoint(box_bounds.min.x, box_bounds.max.x),
            f64::midpoint(box_bounds.min.y, box_bounds.max.y),
            f64::midpoint(box_bounds.min.z, box_bounds.max.z),
        );
        // `PackageDestroyPacket`: the pop's centre and the box.
        if !stack.is_empty() {
            let mut body = Vec::new();
            for value in [centre.x, centre.y, centre.z] {
                let _ = body.write_f64_be(value);
            }
            let _ = ItemStackSerializer::from(stack.clone()).write(&mut body);
            let packet = CCustomPayload::new(PACKAGE_DESTROYED, &body);
            let chunk = self.entity.block_pos.load().chunk_position();
            for player in world.players.load().iter() {
                let player_chunk = player.get_entity().block_pos.load().chunk_position();
                let view = i32::from(player.config.load().view_distance.get()) + 2;
                if (player_chunk.x - chunk.x).abs() > view
                    || (player_chunk.y - chunk.y).abs() > view
                {
                    continue;
                }
                if let ClientPlatform::Java(client) = &*player.client
                    && client.has_mod_channel(PACKAGE_DESTROYED)
                    && let Ok(bytes) = client.serialize_packet(&packet)
                {
                    client.try_enqueue_packet(bytes);
                }
            }
        }
        play_named_sound(
            world,
            "create:package_pop",
            SoundCategory::Blocks,
            &self.entity.block_pos.load().to_centered_f64(),
            1.0,
            1.0,
            None,
        );
        // `dropAllDeathLoot`: what the box held, each stack on its own.
        let at = self.entity.pos.load();
        for stack in package::get_contents(&stack) {
            world.drop_stack_at(at, Vector3::default(), stack);
        }
    }
}

/// `PackageItem.getPackageVelocity`: how hard a box is thrown after `ticks`.
#[must_use]
fn package_velocity(ticks: i32) -> f32 {
    let mut f = ticks as f32 / 20.0;
    f = (f * f + f * 2.0) / 3.0;
    f.min(1.0)
}

/// `PackageItem.releaseUsing`: the box leaves the player's hand along the
/// look, after a short draw.
pub fn release_throw(player: &Player, stack: &ItemStack) {
    let used = USE_DURATION - player.living_entity.item_use_time.load(Ordering::Relaxed);
    if used < 0 {
        return;
    }
    let speed = package_velocity(used);
    if speed < 0.1 {
        return;
    }
    let entity = &player.get_entity();
    let world = entity.world.load_full();
    play_named_sound(
        &world,
        "minecraft:entity.snowball.throw",
        SoundCategory::Players,
        &entity.pos.load(),
        0.5,
        0.5,
        None,
    );
    if player.gamemode.load() != pumpkin_util::GameMode::Creative {
        let inventory = player.inventory();
        let hand = if package::is_package(&inventory.held_item()) {
            pumpkin_util::Hand::Right
        } else {
            pumpkin_util::Hand::Left
        };
        let mut held = inventory.get_stack_in_hand(hand);
        held.decrement(1);
        inventory.set_stack_in_hand(hand, held);
    }
    let look = Vector3::from_yaw_pitch(entity.yaw.load(), entity.pitch.load());
    let motion = look * f64::from(speed * 2.0);
    let bounds = entity.bounding_box.load();
    let at = Vector3::new(entity.pos.load().x, bounds.min.y, entity.pos.load().z)
        + Vector3::new(0.0, (bounds.max.y - bounds.min.y) / 2.0, 0.0)
        + motion;
    let _ = PackageEntity::from_item_stack(&world, at, stack).map(|package| {
        package.entity.set_velocity(motion);
    });
}

impl EntityBase for PackageEntity {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    /// `tick`: a box that is no package goes; one in water pops; the rest
    /// falls and comes to rest like a dropped item.
    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        if !package::is_package(&self.box_stack()) {
            self.entity.remove();
            return;
        }
        self.insertion_delay
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                Some((left + 1).min(INSERTION_DELAY))
            })
            .ok();

        self.entity.tick(caller, server);
        if self.entity.removed.load(Ordering::SeqCst) {
            return;
        }

        // `onInsideBlock`: water dissolves the cardboard.
        if self.entity.touching_water.load(Ordering::SeqCst) {
            let world = self.entity.world.load_full();
            self.destroy(&world);
            self.entity.remove();
            return;
        }

        let mut velo = self.entity.velocity.load();
        velo.y -= 0.04;
        self.entity.velocity.store(velo);
        self.entity.move_entity(caller, velo);
        self.entity.tick_block_collisions(caller);
        let on_ground = self.entity.on_ground.load(Ordering::SeqCst);
        let mut velo = self.entity.velocity.load();
        let mut friction = 0.98;
        if on_ground {
            let world = self.entity.world.load();
            let mut below = self.entity.block_pos.load();
            below.0.y = (self.entity.pos.load().y - 0.999_999).floor() as i32;
            friction *= f64::from(
                pumpkin_data::Block::from_state_id(world.get_block_state_id(&below)).slipperiness,
            );
        }
        velo = velo.multiply(friction, 0.98, friction);
        if on_ground && velo.y < 0.0 {
            velo.y *= -0.5;
        }
        self.entity.velocity.store(velo);
    }

    fn is_pushable(&self) -> bool {
        true
    }

    /// `hurt`: falls/walls ignored, void discards without dropping, fire burns
    /// over 5 HP, and player attacks require `may_build()`.
    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_invulnerable_to(&damage_type, cause)
            || matches!(
                damage_type,
                DamageType::FALL | DamageType::IN_WALL | DamageType::OUTSIDE_BORDER
            )
        {
            return false;
        }
        if let Some(player) = cause.and_then(EntityBase::get_player)
            && !player.may_build()
        {
            return false;
        }
        if damage_type == DamageType::OUT_OF_WORLD {
            self.entity.remove();
            return true;
        }
        if matches!(
            damage_type,
            DamageType::IN_FIRE | DamageType::ON_FIRE | DamageType::LAVA | DamageType::CACTUS
        ) {
            let dmg = amount.ceil().max(1.0) as i32;
            let left = self.health.fetch_sub(dmg, Ordering::Relaxed) - dmg;
            if left > 0 {
                return true;
            }
        }
        let world = self.entity.world.load_full();
        self.destroy(&world);
        self.entity.remove();
        true
    }

    /// `interact`: an empty hand picks the box up.
    fn interact(&self, _player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        if !item_stack.is_empty() {
            return false;
        }
        *item_stack = self.box_stack();
        let world = self.entity.world.load_full();
        play_named_sound(
            &world,
            "minecraft:entity.item.pickup",
            SoundCategory::Players,
            &self.entity.block_pos.load().to_centered_f64(),
            0.2,
            0.75 + rand::random::<f32>() * 0.5,
            None,
        );
        self.entity.remove();
        true
    }

    /// `addAdditionalSaveData`: the box.
    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let mut box_nbt = NbtCompound::new();
        self.box_stack().write_item_stack(&mut box_nbt);
        nbt.put_compound("Box", box_nbt);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        if let Some(box_nbt) = nbt.get_compound("Box")
            && let Some(stack) = ItemStack::read_item_stack(box_nbt)
        {
            self.set_box(&stack);
        }
    }

    /// `writeSpawnData`: the box, then the motion it starts with, wrapped in
    /// NeoForge's `AdvancedAddEntityPayload` (`VarInt(entity_id)`,
    /// `VarInt(payload.len())`, `payload`).
    fn neoforge_spawn_data(&self) -> Option<Vec<u8>> {
        encode_spawn_data(
            self.entity.entity_id,
            &self.box_stack(),
            self.entity.velocity.load(),
        )
    }
}

/// Encodes NeoForge's `AdvancedAddEntityPayload` for `PackageEntity.writeSpawnData`.
fn encode_spawn_data(entity_id: i32, stack: &ItemStack, motion: Vector3<f64>) -> Option<Vec<u8>> {
    // Create's `PackageEntity.writeSpawnData` uses non-optional `ItemStack.STREAM_CODEC`.
    if stack.is_empty() {
        return None;
    }
    let mut inner = Vec::new();
    ItemStackSerializer::from(stack.clone())
        .write(&mut inner)
        .ok()?;
    for value in [motion.x, motion.y, motion.z] {
        inner.write_f32_be(value as f32).ok()?;
    }
    let mut out = Vec::new();
    out.write_var_int(&VarInt(entity_id)).ok()?;
    out.write_var_int(&VarInt(i32::try_from(inner.len()).ok()?))
        .ok()?;
    out.extend_from_slice(&inner);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_protocol::ser::NetworkReadExt;

    #[test]
    fn spawn_data_includes_neoforge_length_prefix() {
        let stack = ItemStack::new(1, &Item::STICK);
        let motion = Vector3::new(0.25, -0.5, 1.0);
        let encoded = encode_spawn_data(77, &stack, motion);
        assert!(encoded.is_some());
        if let Some(encoded) = encoded {
            let mut cursor = std::io::Cursor::new(encoded.as_slice());
            let entity_id = cursor.get_var_int().ok().map(|v| v.0);
            let payload_len = cursor
                .get_var_int()
                .ok()
                .and_then(|v| usize::try_from(v.0).ok());
            assert_eq!(entity_id, Some(77));
            assert_eq!(
                payload_len,
                Some(encoded.len() - usize::try_from(cursor.position()).unwrap_or(0)),
            );
            let tail = &encoded[encoded.len() - 12..];
            assert_eq!(&tail[0..4], &0.25f32.to_be_bytes());
            assert_eq!(&tail[4..8], &(-0.5f32).to_be_bytes());
            assert_eq!(&tail[8..12], &1.0f32.to_be_bytes());
        }
        assert!(encode_spawn_data(77, &ItemStack::EMPTY, motion).is_none());
    }
}
