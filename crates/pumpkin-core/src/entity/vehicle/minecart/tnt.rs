use std::sync::atomic::{AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::entity::EntityStatus;
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::Entity;

pub(super) struct TntMinecart {
    fuse: AtomicI32,
    explosion_power: AtomicCell<f32>,
    explosion_speed_factor: AtomicCell<f32>,
}

impl TntMinecart {
    pub(super) const fn new() -> Self {
        Self {
            fuse: AtomicI32::new(-1),
            explosion_power: AtomicCell::new(4.0),
            explosion_speed_factor: AtomicCell::new(1.0),
        }
    }

    pub(super) fn prime(&self, entity: &Entity, fuse: i32) {
        if self.fuse.load(Ordering::Relaxed) >= 0
            || !entity
                .world
                .load()
                .level_info
                .load()
                .game_rules
                .tnt_explodes
        {
            return;
        }

        self.fuse.store(fuse, Ordering::Relaxed);
        let world = entity.world.load();
        world.send_entity_status(entity, EntityStatus::TntPrime);
        world.play_sound(
            Sound::EntityTntPrimed,
            SoundCategory::Blocks,
            &entity.pos.load(),
        );
    }

    /// Vanilla `MinecartTNT.tick` (after `super.tick()`).
    pub(super) fn tick(&self, entity: &Entity) -> bool {
        let fuse = self.fuse.load(Ordering::Relaxed);
        if fuse > 0 {
            self.fuse.store(fuse - 1, Ordering::Relaxed);
            let mut smoke_pos = entity.pos.load();
            smoke_pos.y += 0.5;
            entity.world.load().spawn_particle(
                smoke_pos,
                Vector3::new(0.0, 0.0, 0.0),
                0.0,
                1,
                Particle::Smoke,
            );
        } else if fuse == 0 {
            let velocity = entity.velocity.load();
            self.explode(
                entity,
                velocity.x.mul_add(velocity.x, velocity.z * velocity.z),
            );
            return true;
        }

        if entity.horizontal_collision.load(Ordering::Relaxed) {
            let velocity = entity.velocity.load();
            let d0 = velocity.x.mul_add(velocity.x, velocity.z * velocity.z);
            if d0 >= f64::from(0.01f32) {
                self.explode(entity, d0);
                return true;
            }
        }
        false
    }

    /// Vanilla `MinecartTNT.causeFallDamage`: falling >= 3 blocks detonates immediately.
    pub(super) fn on_fall(&self, entity: &Entity, fall_distance: f32) -> bool {
        if fall_distance >= 3.0 {
            let f = f64::from(fall_distance / 10.0);
            self.explode(entity, f * f);
            return true;
        }
        false
    }

    pub(super) fn explode(&self, entity: &Entity, horizontal_speed_squared: f64) {
        let world = entity.world.load();
        if !world.level_info.load().game_rules.tnt_explodes {
            if self.fuse.load(Ordering::Relaxed) > -1 {
                entity.remove();
            }
            return;
        }

        let power = Self::explosion_strength(
            self.explosion_power.load(),
            self.explosion_speed_factor.load(),
            horizontal_speed_squared,
            rand::rng().random_range(0.0..1.0),
        );
        let pos = entity.pos.load();
        let primed = self.fuse.load(Ordering::Relaxed) > -1;
        entity.remove();
        if primed {
            world.explode_tnt_minecart(pos, power);
        } else {
            world.explode(pos, power, crate::world::ExplosionInteraction::Tnt);
        }
    }

    pub(super) fn set_fuse(&self, fuse: i32) {
        self.fuse.store(fuse, Ordering::Relaxed);
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("TNTFuse", self.fuse.load(Ordering::Relaxed));
        let power = self.explosion_power.load();
        if power != 4.0 {
            nbt.put_float("explosion_power", power);
        }
        let speed_factor = self.explosion_speed_factor.load();
        if speed_factor != 1.0 {
            nbt.put_float("explosion_speed_factor", speed_factor);
        }
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        let fuse = nbt
            .get_int("TNTFuse")
            .or_else(|| nbt.get_int("fuse"))
            .unwrap_or(-1);
        self.fuse.store(fuse, Ordering::Relaxed);
        self.explosion_power.store(
            nbt.get_float("explosion_power")
                .unwrap_or(4.0)
                .clamp(0.0, 128.0),
        );
        self.explosion_speed_factor.store(
            nbt.get_float("explosion_speed_factor")
                .unwrap_or(1.0)
                .clamp(0.0, 128.0),
        );
    }

    fn explosion_strength(
        base: f32,
        speed_factor: f32,
        horizontal_speed_squared: f64,
        random: f32,
    ) -> f32 {
        let speed = horizontal_speed_squared.sqrt().min(5.0) as f32;
        base + speed_factor * random * 1.5 * speed
    }
}

#[cfg(test)]
mod tests {
    use super::TntMinecart;
    use pumpkin_nbt::compound::NbtCompound;
    use std::sync::atomic::Ordering;

    #[test]
    fn tnt_minecart_explosion_bonus_is_speed_capped() {
        assert_eq!(TntMinecart::explosion_strength(4.0, 1.0, 100.0, 1.0), 11.5);
        assert_eq!(TntMinecart::explosion_strength(4.0, 1.0, 100.0, 0.0), 4.0);
    }

    #[test]
    fn tnt_minecart_nbt_uses_vanilla_tnt_fuse_key() {
        let cart = TntMinecart::new();
        cart.set_fuse(42);
        let mut nbt = NbtCompound::new();
        cart.write_nbt(&mut nbt);
        assert_eq!(nbt.get_int("TNTFuse"), Some(42));

        let restored = TntMinecart::new();
        restored.read_nbt(&nbt);
        assert_eq!(restored.fuse.load(Ordering::Relaxed), 42);
    }

    #[tokio::test]
    async fn tnt_minecart_explodes_on_horizontal_collision_and_fall()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::Entity;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);

        // High-speed horizontal collision triggers immediate detonation.
        let cart = TntMinecart::new();
        let entity = Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::TNT_MINECART,
        );
        entity.horizontal_collision.store(true, Ordering::Relaxed);
        entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
        assert!(cart.tick(&entity));
        assert!(entity.is_removed());

        // Slow bump below 0.01 speed^2 does not detonate.
        let slow_cart = TntMinecart::new();
        let slow_entity = Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 0.5),
            &EntityType::TNT_MINECART,
        );
        slow_entity
            .horizontal_collision
            .store(true, Ordering::Relaxed);
        slow_entity.velocity.store(Vector3::new(0.05, 0.0, 0.0));
        assert!(!slow_cart.tick(&slow_entity));
        assert!(!slow_entity.is_removed());

        // Falling >= 3 blocks detonates immediately on landing.
        let fall_cart = TntMinecart::new();
        let fall_entity = Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::TNT_MINECART,
        );
        assert!(!fall_cart.on_fall(&fall_entity, 2.5));
        assert!(!fall_entity.is_removed());
        assert!(fall_cart.on_fall(&fall_entity, 3.5));
        assert!(fall_entity.is_removed());

        Ok(())
    }
}
