//! Create's potato cannon: the handheld launcher (`create:potato_cannon`),
//! its projectile entity (`create:potato_projectile`), and its built-in ammo
//! table (`PotatoCannonProjectileType`).
//!
//! Ported from `com.simibubi.create.content.equipment.potatoCannon` (Create
//! 6.0.10, MIT licensed).

use std::any::Any;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::EnchantmentsImpl;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::enchantment::Enchantment;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::registry::RegistryEntryData;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::Nbt;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_util::{GameMode, Hand};
use rand::RngExt;

use crate::block::registry::BlockActionResult;
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::projectile::owner::ProjectileOwner;
use crate::entity::projectile::{ProjectileHit, ThrownItemEntity};
use crate::entity::{Entity, EntityBase};
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::mods::create::equipment;
use crate::net::ClientPlatform;
use crate::server::Server;
use crate::world::World;

/// Create's `AllEntityTypes.POTATO_PROJECTILE`.
pub const POTATO_PROJECTILE: &str = "create:potato_projectile";
/// Create's `AllItems.POTATO_CANNON`.
pub const POTATO_CANNON: &str = "create:potato_cannon";
/// Create's `AllPackets.POTATO_CANNON` (S2C recoil, muzzle smoke, and fwoomp sound).
pub const POTATO_CANNON_PACKET: &str = "create:potato_cannon";
/// Create's synced datapack registry `CreateRegistries.POTATO_PROJECTILE_TYPE`.
pub const POTATO_PROJECTILE_TYPE_REGISTRY: &str = "create:potato_projectile/type";

/// Base gravity per tick before `gravity_multiplier` (`PotatoProjectileEntity.tick`).
const BASE_GRAVITY: f64 = 0.05;
/// Base launch speed for the handheld cannon (`PotatoCannonItem.use`: `scale(2.0)`).
const HANDHELD_BASE_SPEED: f64 = 2.0;
/// Maximum lifetime in ticks before despawning without a hit.
const MAX_AGE_TICKS: i32 = 600;

/// Special hit effect for specific built-in potato cannon ammo types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmmoHitEffect {
    None,
    /// `baked_potato`: sets the target on fire for 3 seconds.
    SetOnFire(i32),
    /// `poisonous_potato`: applies Poison for 4 seconds.
    Poison,
    /// `glow_berries`: applies Glowing for 10 seconds.
    Glow,
    /// `golden_apple` / `enchanted_golden_apple`: applies Regeneration.
    Regenerate {
        duration: i32,
        amplifier: u8,
    },
    /// `chorus_fruit`: teleports the hit entity randomly nearby.
    ChorusTeleport,
}

/// Create's `PotatoCannonProjectileType` properties for one ammo item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PotatoAmmo {
    pub damage: f32,
    pub reload_ticks: i32,
    pub velocity_multiplier: f32,
    pub knockback: f32,
    pub gravity_multiplier: f32,
    pub sound_pitch: f32,
    pub split: u8,
    pub sticky: bool,
    pub on_hit: AmmoHitEffect,
}

impl PotatoAmmo {
    const fn basic(
        damage: f32,
        reload_ticks: i32,
        velocity_multiplier: f32,
        knockback: f32,
        sound_pitch: f32,
    ) -> Self {
        Self {
            damage,
            reload_ticks,
            velocity_multiplier,
            knockback,
            gravity_multiplier: 1.0,
            sound_pitch,
            split: 1,
            sticky: false,
            on_hit: AmmoHitEffect::None,
        }
    }
}

/// Built-in `PotatoCannonProjectileType` lookup matching Create 6.0.10's
/// `data/create/create/potato_projectile/type/*.json` registry.
#[must_use]
pub fn ammo_for_item(item: &Item) -> Option<PotatoAmmo> {
    let key = item
        .registry_key
        .strip_prefix("minecraft:")
        .unwrap_or(item.registry_key);
    Some(match key {
        "potato" => PotatoAmmo::basic(5.0, 15, 1.25, 1.5, 1.25),
        "baked_potato" => PotatoAmmo {
            on_hit: AmmoHitEffect::SetOnFire(3),
            ..PotatoAmmo::basic(5.0, 15, 1.25, 1.5, 1.1)
        },
        "poisonous_potato" => PotatoAmmo {
            on_hit: AmmoHitEffect::Poison,
            ..PotatoAmmo::basic(5.0, 15, 1.25, 1.5, 1.25)
        },
        "carrot" => PotatoAmmo::basic(4.0, 12, 1.45, 0.3, 1.5),
        "golden_carrot" => PotatoAmmo::basic(12.0, 15, 1.45, 0.5, 1.5),
        "beetroot" => PotatoAmmo::basic(2.0, 5, 1.6, 0.1, 1.6),
        "apple" => PotatoAmmo::basic(5.0, 10, 1.45, 0.5, 1.1),
        "golden_apple" => PotatoAmmo {
            on_hit: AmmoHitEffect::Regenerate {
                duration: 100,
                amplifier: 1,
            },
            ..PotatoAmmo::basic(8.0, 10, 1.45, 0.5, 1.0)
        },
        "enchanted_golden_apple" => PotatoAmmo {
            on_hit: AmmoHitEffect::Regenerate {
                duration: 400,
                amplifier: 1,
            },
            ..PotatoAmmo::basic(12.0, 10, 1.45, 0.5, 1.0)
        },
        "sweet_berries" => PotatoAmmo {
            split: 3,
            ..PotatoAmmo::basic(2.0, 10, 1.05, 0.1, 1.25)
        },
        "glow_berries" => PotatoAmmo {
            split: 3,
            on_hit: AmmoHitEffect::Glow,
            ..PotatoAmmo::basic(2.0, 10, 1.05, 0.1, 1.25)
        },
        "melon_slice" => PotatoAmmo::basic(3.0, 8, 1.45, 0.1, 1.5),
        "glistering_melon_slice" => PotatoAmmo::basic(5.0, 8, 1.45, 0.5, 1.5),
        "chorus_fruit" => PotatoAmmo {
            on_hit: AmmoHitEffect::ChorusTeleport,
            ..PotatoAmmo::basic(3.0, 15, 1.2, 0.05, 1.0)
        },
        "pumpkin_pie" => PotatoAmmo {
            sticky: true,
            ..PotatoAmmo::basic(7.0, 15, 1.1, 0.05, 1.1)
        },
        "cake" => PotatoAmmo {
            sticky: true,
            ..PotatoAmmo::basic(8.0, 15, 1.1, 0.1, 1.0)
        },
        "create:blaze_cake" => PotatoAmmo {
            sticky: true,
            on_hit: AmmoHitEffect::SetOnFire(12),
            ..PotatoAmmo::basic(15.0, 20, 1.1, 0.3, 1.0)
        },
        "cod" | "cooked_cod" | "salmon" | "cooked_salmon" | "tropical_fish" => PotatoAmmo {
            sticky: true,
            ..PotatoAmmo::basic(4.0, 10, 1.3, 0.6, 1.3)
        },
        "pufferfish" => PotatoAmmo {
            sticky: true,
            on_hit: AmmoHitEffect::Poison,
            ..PotatoAmmo::basic(4.0, 10, 1.1, 0.4, 1.1)
        },
        "melon" => PotatoAmmo::basic(8.0, 20, 0.95, 2.0, 0.9),
        "pumpkin" => PotatoAmmo::basic(6.0, 15, 0.95, 2.0, 0.9),
        "suspicious_stew" => PotatoAmmo::basic(3.0, 40, 0.8, 0.2, 1.0),
        "create:chocolate_glazed_berries" => PotatoAmmo {
            split: 3,
            ..PotatoAmmo::basic(4.0, 10, 1.05, 0.2, 1.25)
        },
        "create:honeyed_apple" => PotatoAmmo {
            sticky: true,
            ..PotatoAmmo::basic(6.0, 15, 1.35, 0.1, 1.1)
        },
        "create:sweet_roll" => PotatoAmmo {
            sticky: true,
            ..PotatoAmmo::basic(6.0, 15, 1.1, 0.1, 1.0)
        },
        _ => return None,
    })
}

/// Synced `create:potato_projectile/type` datapack registry entries matching
/// Create 6.0.10's `data/create/create/potato_projectile/type/*.json`.
///
/// NeoForge clients require this registry (including `create:fallback`) to be
/// synced during Configuration; without it, `PotatoProjectileEntity.setItem`
/// throws `IllegalStateException` on spawn and rendering crashes with NPE.
#[must_use]
#[expect(clippy::too_many_lines)]
pub fn projectile_type_registry_entries() -> Vec<RegistryEntryData> {
    #[derive(Clone, Copy)]
    enum RenderMode {
        Billboard,
        Tumble,
        TowardMotion { spin: f32, angle_offset: i32 },
    }

    struct Spec {
        id: &'static str,
        items: &'static [&'static str],
        damage: i32,
        reload_ticks: i32,
        split: i32,
        knockback: f32,
        velocity: f32,
        sound_pitch: f32,
        sticky: bool,
        render: RenderMode,
    }

    const SPECS: &[Spec] = &[
        Spec {
            id: "create:fallback",
            items: &[],
            damage: 0,
            reload_ticks: 10,
            split: 1,
            knockback: 1.0,
            velocity: 1.0,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::Billboard,
        },
        Spec {
            id: "create:potato",
            items: &["minecraft:potato"],
            damage: 5,
            reload_ticks: 15,
            split: 1,
            knockback: 1.5,
            velocity: 1.25,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:baked_potato",
            items: &["minecraft:baked_potato"],
            damage: 5,
            reload_ticks: 15,
            split: 1,
            knockback: 0.5,
            velocity: 1.25,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:poison_potato",
            items: &["minecraft:poisonous_potato"],
            damage: 5,
            reload_ticks: 15,
            split: 1,
            knockback: 0.05,
            velocity: 1.25,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:carrot",
            items: &["minecraft:carrot"],
            damage: 4,
            reload_ticks: 12,
            split: 1,
            knockback: 0.3,
            velocity: 1.45,
            sound_pitch: 1.5,
            sticky: false,
            render: RenderMode::TowardMotion {
                spin: 1.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:golden_carrot",
            items: &["minecraft:golden_carrot"],
            damage: 12,
            reload_ticks: 15,
            split: 1,
            knockback: 0.5,
            velocity: 1.45,
            sound_pitch: 1.5,
            sticky: false,
            render: RenderMode::TowardMotion {
                spin: 2.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:beetroot",
            items: &["minecraft:beetroot"],
            damage: 2,
            reload_ticks: 5,
            split: 1,
            knockback: 0.1,
            velocity: 1.6,
            sound_pitch: 1.6,
            sticky: false,
            render: RenderMode::TowardMotion {
                spin: 2.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:apple",
            items: &["minecraft:apple"],
            damage: 5,
            reload_ticks: 10,
            split: 1,
            knockback: 0.5,
            velocity: 1.45,
            sound_pitch: 1.1,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:golden_apple",
            items: &["minecraft:golden_apple"],
            damage: 1,
            reload_ticks: 100,
            split: 1,
            knockback: 0.05,
            velocity: 1.45,
            sound_pitch: 1.1,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:enchanted_golden_apple",
            items: &["minecraft:enchanted_golden_apple"],
            damage: 1,
            reload_ticks: 100,
            split: 1,
            knockback: 0.05,
            velocity: 1.45,
            sound_pitch: 1.1,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:sweet_berry",
            items: &["minecraft:sweet_berries"],
            damage: 3,
            reload_ticks: 10,
            split: 3,
            knockback: 0.1,
            velocity: 1.05,
            sound_pitch: 1.25,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:glow_berry",
            items: &["minecraft:glow_berries"],
            damage: 2,
            reload_ticks: 10,
            split: 2,
            knockback: 0.05,
            velocity: 1.05,
            sound_pitch: 1.2,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:melon_slice",
            items: &["minecraft:melon_slice"],
            damage: 3,
            reload_ticks: 8,
            split: 1,
            knockback: 0.1,
            velocity: 1.45,
            sound_pitch: 1.5,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:glistering_melon",
            items: &["minecraft:glistering_melon_slice"],
            damage: 5,
            reload_ticks: 8,
            split: 1,
            knockback: 0.1,
            velocity: 1.45,
            sound_pitch: 1.5,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:melon_block",
            items: &["minecraft:melon"],
            damage: 8,
            reload_ticks: 20,
            split: 1,
            knockback: 2.0,
            velocity: 0.95,
            sound_pitch: 0.9,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:pumpkin_block",
            items: &["minecraft:pumpkin"],
            damage: 6,
            reload_ticks: 15,
            split: 1,
            knockback: 2.0,
            velocity: 0.95,
            sound_pitch: 0.9,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:pumpkin_pie",
            items: &["minecraft:pumpkin_pie"],
            damage: 7,
            reload_ticks: 15,
            split: 1,
            knockback: 0.05,
            velocity: 1.1,
            sound_pitch: 1.1,
            sticky: true,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:cake",
            items: &["minecraft:cake"],
            damage: 8,
            reload_ticks: 15,
            split: 1,
            knockback: 0.1,
            velocity: 1.1,
            sound_pitch: 1.0,
            sticky: true,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:blaze_cake",
            items: &["create:blaze_cake"],
            damage: 15,
            reload_ticks: 20,
            split: 1,
            knockback: 0.3,
            velocity: 1.1,
            sound_pitch: 1.0,
            sticky: true,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:chorus_fruit",
            items: &["minecraft:chorus_fruit"],
            damage: 3,
            reload_ticks: 15,
            split: 1,
            knockback: 0.05,
            velocity: 1.2,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:fish",
            items: &[
                "minecraft:cod",
                "minecraft:cooked_cod",
                "minecraft:salmon",
                "minecraft:cooked_salmon",
                "minecraft:tropical_fish",
            ],
            damage: 4,
            reload_ticks: 10,
            split: 1,
            knockback: 0.6,
            velocity: 1.3,
            sound_pitch: 1.3,
            sticky: true,
            render: RenderMode::TowardMotion {
                spin: 1.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:pufferfish",
            items: &["minecraft:pufferfish"],
            damage: 4,
            reload_ticks: 10,
            split: 1,
            knockback: 0.4,
            velocity: 1.1,
            sound_pitch: 1.1,
            sticky: true,
            render: RenderMode::TowardMotion {
                spin: 1.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:suspicious_stew",
            items: &["minecraft:suspicious_stew"],
            damage: 3,
            reload_ticks: 40,
            split: 1,
            knockback: 0.2,
            velocity: 0.8,
            sound_pitch: 1.0,
            sticky: false,
            render: RenderMode::TowardMotion {
                spin: 1.0,
                angle_offset: 140,
            },
        },
        Spec {
            id: "create:chocolate_berry",
            items: &["create:chocolate_glazed_berries"],
            damage: 4,
            reload_ticks: 10,
            split: 3,
            knockback: 0.2,
            velocity: 1.05,
            sound_pitch: 1.25,
            sticky: false,
            render: RenderMode::Tumble,
        },
        Spec {
            id: "create:honeyed_apple",
            items: &["create:honeyed_apple"],
            damage: 6,
            reload_ticks: 15,
            split: 1,
            knockback: 0.1,
            velocity: 1.35,
            sound_pitch: 1.1,
            sticky: false,
            render: RenderMode::Tumble,
        },
    ];

    SPECS
        .iter()
        .map(|spec| {
            let mut nbt = NbtCompound::new();
            let items: Vec<NbtTag> = spec
                .items
                .iter()
                .map(|id| NbtTag::String((*id).into()))
                .collect();
            nbt.put_list("items", items);
            nbt.put_int("damage", spec.damage);
            nbt.put_int("reload_ticks", spec.reload_ticks);
            nbt.put_int("split", spec.split);
            nbt.put_float("knockback", spec.knockback);
            nbt.put_float("velocity_multiplier", spec.velocity);
            nbt.put_float("sound_pitch", spec.sound_pitch);
            nbt.put_bool("sticky", spec.sticky);
            let mut render_nbt = NbtCompound::new();
            match spec.render {
                RenderMode::Billboard => {
                    render_nbt.put_string("type", "create:billboard".to_owned());
                }
                RenderMode::Tumble => {
                    render_nbt.put_string("type", "create:tumble".to_owned());
                }
                RenderMode::TowardMotion { spin, angle_offset } => {
                    render_nbt.put_string("type", "create:toward_motion".to_owned());
                    render_nbt.put_float("spin", spin);
                    render_nbt.put_int("sprite_angle_offset", angle_offset);
                }
            }
            nbt.put_compound("render_mode", render_nbt);
            RegistryEntryData {
                entry_id: spec.id.to_owned(),
                data: Some(Nbt::from(nbt).write_unnamed().to_vec().into_boxed_slice()),
            }
        })
        .collect()
}

/// Whether `item` is valid potato cannon ammunition.
#[must_use]
pub fn is_ammo(item: &Item) -> bool {
    ammo_for_item(item).is_some()
}

/// Create's `PotatoProjectileEntity`.
pub struct PotatoProjectileEntity {
    pub thrown: ThrownItemEntity,
    stack: Mutex<ItemStack>,
    ammo: Mutex<PotatoAmmo>,
    recovery_chance: f32,
    age: AtomicI32,
}

impl PotatoProjectileEntity {
    /// Spawns a potato projectile in `world` at `origin` with `velocity`.
    pub fn spawn(
        world: &Arc<World>,
        origin: Vector3<f64>,
        velocity: Vector3<f64>,
        owner: Option<&Entity>,
        stack: ItemStack,
        ammo: PotatoAmmo,
        recovery_chance: f32,
    ) -> Option<Arc<Self>> {
        let entity_type = EntityType::from_name(POTATO_PROJECTILE)?;
        let entity = Entity::new(Arc::clone(world), origin, entity_type);
        let gravity = BASE_GRAVITY * f64::from(ammo.gravity_multiplier);
        let thrown = if let Some(shooter) = owner {
            ThrownItemEntity::owned(entity, shooter, gravity)
        } else {
            ThrownItemEntity {
                entity,
                owner: ProjectileOwner::none(),
                collides_with_projectiles: false,
                has_hit: AtomicBool::new(false),
                gravity,
            }
        };
        thrown.entity.velocity.store(velocity);
        let horiz = velocity.horizontal_length();
        thrown.entity.set_rotation(
            velocity.x.atan2(velocity.z) as f32 * 57.295_776,
            velocity.y.atan2(horiz) as f32 * 57.295_776,
        );
        let projectile = Arc::new(Self {
            thrown,
            stack: Mutex::new(stack),
            ammo: Mutex::new(ammo),
            recovery_chance,
            age: AtomicI32::new(0),
        });
        world.spawn_entity(projectile.clone());
        Some(projectile)
    }

    /// Reconstructs a `PotatoProjectileEntity` from a saved entity (`EntityType.create`).
    pub(crate) fn from_entity(entity: Entity) -> Arc<Self> {
        let default_ammo =
            ammo_for_item(&Item::POTATO).unwrap_or(PotatoAmmo::basic(5.0, 15, 1.25, 1.5, 1.25));
        let thrown = ThrownItemEntity {
            entity,
            owner: ProjectileOwner::none(),
            collides_with_projectiles: false,
            has_hit: AtomicBool::new(false),
            gravity: BASE_GRAVITY * f64::from(default_ammo.gravity_multiplier),
        };
        Arc::new(Self {
            thrown,
            stack: Mutex::new(ItemStack::new(1, &Item::POTATO)),
            ammo: Mutex::new(default_ammo),
            recovery_chance: 0.0,
            age: AtomicI32::new(0),
        })
    }

    fn apply_hit_effect(effect: AmmoHitEffect, target: &Arc<dyn EntityBase>) {
        let entity = target.get_entity();
        match effect {
            AmmoHitEffect::None => {}
            AmmoHitEffect::SetOnFire(seconds) => {
                entity.set_on_fire_for(seconds as f32);
            }
            AmmoHitEffect::Poison => {
                if let Some(living) = target.get_living_entity() {
                    living.add_effect(Effect {
                        effect_type: &StatusEffect::POISON,
                        duration: 80,
                        amplifier: 0,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: false,
                    });
                }
            }
            AmmoHitEffect::Glow => {
                if let Some(living) = target.get_living_entity() {
                    living.add_effect(Effect {
                        effect_type: &StatusEffect::GLOWING,
                        duration: 200,
                        amplifier: 0,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: false,
                    });
                }
            }
            AmmoHitEffect::Regenerate {
                duration,
                amplifier,
            } => {
                if let Some(living) = target.get_living_entity() {
                    living.add_effect(Effect {
                        effect_type: &StatusEffect::REGENERATION,
                        duration,
                        amplifier,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: false,
                    });
                }
            }
            AmmoHitEffect::ChorusTeleport => {
                let mut rng = rand::rng();
                let base = entity.pos.load();
                let world = entity.world.load();
                for _ in 0..16 {
                    let tx = base.x + rng.random_range(-8.0..=8.0);
                    let ty = (base.y + rng.random_range(-8.0..=8.0)).clamp(
                        f64::from(world.get_bottom_y() + 1),
                        f64::from(world.get_top_y() - 2),
                    );
                    let tz = base.z + rng.random_range(-8.0..=8.0);
                    let feet = BlockPos::floored(tx, ty, tz);
                    if world.get_block_state(&feet.down()).is_solid()
                        && world.get_block_state(&feet).replaceable()
                        && world.get_block_state(&feet.up()).replaceable()
                    {
                        entity.set_pos(Vector3::new(tx, f64::from(feet.0.y), tz));
                        world.play_sound_fine(
                            Sound::ItemChorusFruitTeleport,
                            SoundCategory::Players,
                            &Vector3::new(tx, f64::from(feet.0.y), tz),
                            1.0,
                            1.0,
                        );
                        break;
                    }
                }
            }
        }
    }

    fn play_pop_sound(&self, world: &World, sticky: bool, pitch: f32) {
        let pos = self.thrown.entity.pos.load();
        if sticky {
            world.play_sound_fine(
                Sound::BlockSlimeBlockBreak,
                SoundCategory::Players,
                &pos,
                0.75,
                pitch,
            );
        } else {
            crate::mods::glue::play_named_sound(
                world,
                "create:potato_hit",
                SoundCategory::Players,
                &pos,
                0.75,
                pitch,
                None,
            );
        }
    }

    fn try_plant_or_place_on_block(
        &self,
        world: &Arc<World>,
        hit_pos: BlockPos,
        face: BlockDirection,
    ) {
        let item_key = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .item
            .registry_key;
        let place_pos = hit_pos.offset(face.to_offset());
        if !world.get_block_state(&place_pos).replaceable() {
            return;
        }
        let target = match item_key {
            "minecraft:potato"
                if face == BlockDirection::Up
                    && world.get_block(&hit_pos).id == Block::FARMLAND.id =>
            {
                Some(Block::POTATOES.default_state.id)
            }
            "minecraft:carrot"
                if face == BlockDirection::Up
                    && world.get_block(&hit_pos).id == Block::FARMLAND.id =>
            {
                Some(Block::CARROTS.default_state.id)
            }
            "minecraft:beetroot"
                if face == BlockDirection::Up
                    && world.get_block(&hit_pos).id == Block::FARMLAND.id =>
            {
                Some(Block::BEETROOTS.default_state.id)
            }
            "minecraft:melon" => Some(Block::MELON.default_state.id),
            "minecraft:pumpkin" => Some(Block::PUMPKIN.default_state.id),
            _ => None,
        };
        if let Some(state_id) = target {
            world.set_block_state(
                &place_pos,
                state_id,
                pumpkin_world::world::BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn maybe_recover_item(&self, world: &Arc<World>) {
        if self.recovery_chance <= 0.0 || rand::random::<f32>() >= self.recovery_chance {
            return;
        }
        let stack = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !stack.is_empty() {
            world.drop_stack(&self.thrown.entity.block_pos.load(), stack);
        }
    }
}

impl EntityBase for PotatoProjectileEntity {
    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.thrown.owner)
    }

    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        let age = self.age.fetch_add(1, Ordering::Relaxed) + 1;
        if age > MAX_AGE_TICKS {
            self.thrown.entity.remove();
            return;
        }
        self.thrown.process_tick(caller);
    }

    fn get_entity(&self) -> &Entity {
        &self.thrown.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn on_hit(&self, hit: ProjectileHit) {
        let world = self.thrown.entity.world.load();
        let ammo = *self
            .ammo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        match hit {
            ProjectileHit::Entity { ref entity, .. } => {
                let owner = self.thrown.owner.get(&world);
                let dealt = entity.damage_with_context(
                    entity.as_ref(),
                    ammo.damage,
                    DamageType::THROWN,
                    None,
                    Some(self),
                    owner.as_deref(),
                );
                if dealt {
                    if ammo.knockback > 0.0 {
                        let vel = self.thrown.entity.velocity.load();
                        let horiz = Vector3::new(vel.x, 0.0, vel.z);
                        let len = horiz.length();
                        if len > 1.0e-5 {
                            let scale = f64::from(ammo.knockback) * 0.6 / len;
                            let target_ent = entity.get_entity();
                            let prev = target_ent.velocity.load();
                            target_ent.set_velocity(Vector3::new(
                                prev.x + horiz.x * scale,
                                prev.y + 0.1,
                                prev.z + horiz.z * scale,
                            ));
                        }
                    }
                    Self::apply_hit_effect(ammo.on_hit, entity);
                }
                self.play_pop_sound(&world, ammo.sticky, ammo.sound_pitch);
                self.maybe_recover_item(&world);
            }
            ProjectileHit::Block { pos, face, .. } => {
                self.try_plant_or_place_on_block(&world, pos, face);
                self.play_pop_sound(&world, ammo.sticky, ammo.sound_pitch);
                self.maybe_recover_item(&world);
            }
        }
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let stack = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !stack.is_empty() {
            let mut item_nbt = NbtCompound::new();
            stack.write_item_stack(&mut item_nbt);
            nbt.put_compound("Item", item_nbt);
        }
        nbt.put_float("AdditionalDamage", 1.0);
        nbt.put_float("AdditionalKnockback", 0.0);
        nbt.put_float("Recovery", self.recovery_chance);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        if let Some(item_nbt) = nbt.get_compound("Item")
            && let Some(stack) = ItemStack::read_item_stack(item_nbt)
        {
            if let Some(ammo) = ammo_for_item(stack.item) {
                *self
                    .ammo
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = ammo;
            }
            *self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }
    }

    /// `PotatoProjectileEntity.writeSpawnData(RegistryFriendlyByteBuf)`:
    /// writes `addAdditionalSaveData` as a single unnamed network NBT compound
    /// (`buf.writeNbt(tag)`).
    fn neoforge_spawn_data(&self) -> Option<Vec<u8>> {
        let mut nbt = NbtCompound::new();
        self.write_custom_nbt(&mut nbt);
        let mut payload = Vec::new();
        payload
            .write_compound_nbt_with_version(Some(&nbt), &JavaMinecraftVersion::V_1_21)
            .ok()?;

        let mut data = Vec::with_capacity(payload.len() + 10);
        data.write_var_int(&VarInt(self.thrown.entity.entity_id))
            .ok()?;
        data.write_var_int(&VarInt(i32::try_from(payload.len()).ok()?))
            .ok()?;
        data.extend_from_slice(&payload);
        Some(data)
    }
}

/// Fires a volley (`ammo.split` projectiles) from `origin` along unit vector `direction`.
pub fn fire_volley(
    world: &Arc<World>,
    origin: Vector3<f64>,
    direction: Vector3<f64>,
    base_velocity: Vector3<f64>,
    speed: f64,
    owner: Option<&Entity>,
    ammo_item: &'static Item,
    ammo: PotatoAmmo,
    recovery_chance: f32,
) -> usize {
    let dir = direction.normalize();
    let count = ammo.split.max(1);
    let spread = if count > 1 { 0.08 } else { 0.015 };
    let mut rng = rand::rng();
    let mut spawned = 0;
    for _ in 0..count {
        let jitter = Vector3::new(
            rng.random_range(-spread..=spread),
            rng.random_range(-spread..=spread),
            rng.random_range(-spread..=spread),
        );
        let velocity = (dir + jitter).normalize() * speed + base_velocity;
        if PotatoProjectileEntity::spawn(
            world,
            origin,
            velocity,
            owner,
            ItemStack::new(1, ammo_item),
            ammo,
            recovery_chance,
        )
        .is_some()
        {
            spawned += 1;
        }
    }
    world.play_sound_fine(
        Sound::EntityFireworkRocketLaunch,
        SoundCategory::Players,
        &origin,
        0.55,
        ammo.sound_pitch,
    );
    spawned
}

/// `ShootableGadgetItemMethods.getGunBarrelVec`: barrel world position offset
/// from `player`'s eye position rotated by yaw/pitch.
#[must_use]
pub(crate) fn gun_barrel_vec(
    player: &Player,
    main_hand: bool,
    offset: Vector3<f64>,
) -> Vector3<f64> {
    let entity = player.get_entity();
    let eye = entity.pos.load() + Vector3::new(0.0, entity.get_eye_height(), 0.0);
    let (yaw_deg, pitch_deg) = player.rotation();
    let yaw = -f64::from(yaw_deg).to_radians();
    let pitch = -f64::from(pitch_deg).to_radians();
    // Vanilla `mainHand == (getMainArm() == RIGHT) ? -1 : 1`
    let right_hand = matches!(player.config.load().main_hand, Hand::Right);
    let flip = if main_hand == right_hand { -1.0 } else { 1.0 };
    let v = Vector3::new(flip * offset.x, offset.y, offset.z);
    // Vec3.xRot(pitch)
    let (sp, cp) = pitch.sin_cos();
    let rx = Vector3::new(v.x, v.y * cp + v.z * sp, v.z * cp - v.y * sp);
    // Vec3.yRot(yaw)
    let (sy, cy) = yaw.sin_cos();
    let ry = Vector3::new(rx.x * cy + rx.z * sy, rx.y, rx.z * cy - rx.x * sy);
    eye + ry
}

/// Encodes Create's S2C `PotatoCannonPacket` (`create:potato_cannon`).
#[must_use]
pub fn encode_potato_cannon_packet(
    location: Vector3<f64>,
    motion: Vector3<f64>,
    ammo_stack: &ItemStack,
    main_hand: bool,
    pitch: f32,
    self_shot: bool,
) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    buf.write_f64_be(location.x).ok()?;
    buf.write_f64_be(location.y).ok()?;
    buf.write_f64_be(location.z).ok()?;
    buf.write_f64_be(motion.x).ok()?;
    buf.write_f64_be(motion.y).ok()?;
    buf.write_f64_be(motion.z).ok()?;
    ItemStackSerializer(Cow::Borrowed(ammo_stack))
        .write_with_version(&mut buf, &JavaMinecraftVersion::V_1_21)
        .ok()?;
    // CatnipStreamCodecs.HAND: bool (true = MAIN_HAND, false = OFF_HAND).
    buf.write_bool(main_hand).ok()?;
    buf.write_f32_be(pitch).ok()?;
    buf.write_bool(self_shot).ok()?;
    Some(buf)
}

fn broadcast_potato_cannon_packet(
    shooter: &Player,
    location: Vector3<f64>,
    motion: Vector3<f64>,
    ammo_stack: &ItemStack,
    main_hand: bool,
    pitch: f32,
) {
    let Some(self_bytes) =
        encode_potato_cannon_packet(location, motion, ammo_stack, main_hand, pitch, true)
    else {
        return;
    };
    let Some(other_bytes) =
        encode_potato_cannon_packet(location, motion, ammo_stack, main_hand, pitch, false)
    else {
        return;
    };
    let shooter_id = shooter.entity_id();
    let shooter_pos = shooter.get_entity().pos.load();
    let world = shooter.world();
    for player in world.players.load().iter() {
        let is_self = player.entity_id() == shooter_id;
        if !is_self
            && player
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&shooter_pos)
                > 64.0 * 64.0
        {
            continue;
        }
        let payload = if is_self { &self_bytes } else { &other_bytes };
        let packet = CCustomPayload::new(POTATO_CANNON_PACKET, payload);
        if let ClientPlatform::Java(client) = &*player.client
            && client.has_mod_channel(POTATO_CANNON_PACKET)
            && let Ok(encoded) = client.serialize_packet(&packet)
        {
            client.try_enqueue_packet(encoded);
        }
    }
}

/// Create's handheld `PotatoCannonItem` (`create:potato_cannon`).
pub struct PotatoCannonItem;

impl ItemMetadata for PotatoCannonItem {
    fn ids() -> Box<[u16]> {
        crate::mods::ported_items("create", &[POTATO_CANNON])
    }
}

impl PotatoCannonItem {
    /// Finds the first valid ammo stack in `player`'s offhand or main inventory
    /// and optionally consumes 1 item from it, syncing the updated slot.
    fn take_ammo(player: &Player, consume: bool) -> Option<(&'static Item, PotatoAmmo)> {
        let offhand = player.inventory.off_hand_item();
        if !offhand.is_empty()
            && let Some(ammo) = ammo_for_item(offhand.item)
        {
            let item = offhand.item;
            if consume {
                let mut updated = offhand;
                updated.decrement(1);
                player
                    .inventory
                    .set_stack_in_hand(Hand::Left, updated.clone());
                player.sync_hand_slot(PlayerInventory::OFF_HAND_SLOT, updated);
            }
            return Some((item, ammo));
        }

        let main_len = player
            .inventory
            .main_inventory
            .read()
            .map(|inv| inv.len())
            .unwrap_or(0);
        for slot in 0..main_len {
            let stack = player.inventory.get_stack(slot);
            if !stack.is_empty()
                && let Some(ammo) = ammo_for_item(stack.item)
            {
                let item = stack.item;
                if consume {
                    let mut updated = stack;
                    updated.decrement(1);
                    player.inventory.set_stack(slot, updated.clone());
                    player.sync_hand_slot(slot, updated);
                }
                return Some((item, ammo));
            }
        }
        None
    }

    /// Fires the potato cannon held in `hand`. Returns `true` if a shot was fired.
    fn fire(player: &Player, hand: Hand, yaw: f32, pitch: f32) -> bool {
        if player.has_item_cooldown(POTATO_CANNON) {
            return false;
        }
        let creative = player.gamemode.load() == GameMode::Creative;
        let Some((ammo_item, mut ammo)) = Self::take_ammo(player, !creative) else {
            return false;
        };

        let cannon = player.inventory.get_stack_in_hand(hand);
        if let Some(enchants) = cannon.get_data_component::<EnchantmentsImpl>() {
            for (enchant, level) in enchants.enchantment.iter() {
                if **enchant == Enchantment::POWER {
                    ammo.damage *= 1.0 + 0.2 * (*level as f32);
                } else if **enchant == Enchantment::PUNCH {
                    ammo.knockback += 0.5 * (*level as f32);
                }
            }
        }

        if !creative
            && !equipment::consume_backtank_air(player, equipment::TOOL_BACKTANK_AIR_COST)
            && !cannon.is_empty()
            && cannon.item.registry_key == POTATO_CANNON
        {
            let (slot_index, equip_slot) = match hand {
                Hand::Right => (
                    player.inventory.get_selected_slot() as usize,
                    pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND,
                ),
                Hand::Left => (
                    PlayerInventory::OFF_HAND_SLOT,
                    pumpkin_data::data_component_impl::EquipmentSlot::OFF_HAND,
                ),
            };
            player.damage_item_in_inventory_slot(slot_index, 1, &equip_slot);
        }

        let main_hand = matches!(hand, Hand::Right);
        let entity = player.get_entity();
        let yaw_rad = f64::from(yaw).to_radians();
        let pitch_rad = f64::from(pitch).to_radians();
        let look = Vector3::new(
            -yaw_rad.sin() * pitch_rad.cos(),
            -pitch_rad.sin(),
            yaw_rad.cos() * pitch_rad.cos(),
        );
        let barrel = gun_barrel_vec(player, main_hand, Vector3::new(0.75, -0.15, 1.5));
        let speed = HANDHELD_BASE_SPEED * f64::from(ammo.velocity_multiplier);

        fire_volley(
            &player.world(),
            barrel,
            look,
            Vector3::default(),
            speed,
            Some(entity),
            ammo_item,
            ammo,
            0.0,
        );
        let sound_pitch = ammo.sound_pitch + (rand::random::<f32>() - 0.5) / 4.0;
        broadcast_potato_cannon_packet(
            player,
            barrel,
            look.normalize(),
            &ItemStack::new(1, ammo_item),
            main_hand,
            sound_pitch,
        );
        player.set_item_cooldown(POTATO_CANNON, ammo.reload_ticks);
        true
    }
}

impl ItemBehaviour for PotatoCannonItem {
    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) {
        Self::fire(player, hand, yaw, pitch);
    }

    fn use_on_block(
        &self,
        _item: &mut ItemStack,
        player: &Player,
        _location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let (yaw, pitch) = player.rotation();
        let hand = if player.inventory.held_item().item.registry_key == POTATO_CANNON {
            Hand::Right
        } else {
            Hand::Left
        };
        if Self::fire(player, hand, yaw, pitch) {
            BlockActionResult::Success
        } else {
            BlockActionResult::Pass
        }
    }

    fn can_mine(&self, _player: &Player) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ammo_table_covers_vanilla_potato_cannon_foods() {
        let potato = ammo_for_item(&Item::POTATO).expect("potato is ammo");
        assert_eq!(potato.damage, 5.0);
        assert_eq!(potato.reload_ticks, 15);
        assert_eq!(potato.split, 1);

        let baked = ammo_for_item(&Item::BAKED_POTATO).expect("baked potato is ammo");
        assert_eq!(baked.on_hit, AmmoHitEffect::SetOnFire(3));

        let poison = ammo_for_item(&Item::POISONOUS_POTATO).expect("poisonous potato is ammo");
        assert_eq!(poison.on_hit, AmmoHitEffect::Poison);

        let berries = ammo_for_item(&Item::SWEET_BERRIES).expect("sweet berries are ammo");
        assert_eq!(berries.split, 3);

        let cake = ammo_for_item(&Item::CAKE).expect("cake is ammo");
        assert!(cake.sticky);

        assert!(ammo_for_item(&Item::COBBLESTONE).is_none());
    }

    #[test]
    fn potato_cannon_packet_matches_create_stream_codec_layout() {
        let ammo = ItemStack::new(1, &Item::POTATO);
        let bytes = encode_potato_cannon_packet(
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.0, 0.0, 1.0),
            &ammo,
            true,
            1.25,
            true,
        )
        .expect("encode");
        // 24 bytes location + 24 bytes motion + ItemStack + 1 byte hand + 4 bytes pitch + 1 byte self
        assert_eq!(&bytes[0..8], &1.0f64.to_be_bytes());
        assert_eq!(&bytes[40..48], &1.0f64.to_be_bytes());
        let tail = &bytes[bytes.len() - 6..];
        assert_eq!(tail[0], 1); // MAIN_HAND = true
        assert_eq!(&tail[1..5], &1.25f32.to_be_bytes());
        assert_eq!(tail[5], 1); // self_shot = true
    }

    #[test]
    fn projectile_type_registry_includes_fallback_and_potato_with_valid_nbt() {
        let entries = projectile_type_registry_entries();
        assert!(entries.len() >= 25);
        assert!(entries.iter().any(|e| e.entry_id == "create:fallback"));
        let potato = entries
            .iter()
            .find(|e| e.entry_id == "create:potato")
            .expect("create:potato entry");
        let bytes = potato.data.as_ref().expect("nbt bytes");
        assert_eq!(bytes[0], 0x0A); // TAG_Compound (unnamed network NBT)
    }
}
