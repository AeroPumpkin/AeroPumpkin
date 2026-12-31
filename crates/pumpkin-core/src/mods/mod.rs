//! Modded content. A pack profile, built once at startup from a registry
//! dump of the clients that join, tells the registries what those clients
//! add to vanilla.
//!
//! The switches in the configuration say which of Pumpkin's ports of those
//! mods run; each port lives in its own module here.

pub mod aeronautics;
pub mod copycats;
pub mod create;
pub mod create_enchantment_industry;
pub mod createaddition;
pub mod dndecor;
pub mod glue;
pub mod interiors;
pub mod offroad;
pub mod packets;
pub mod profile;
pub mod sails;
pub mod simulated;
pub mod static_block;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pumpkin_config::ModsConfig;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockId, BlockStateId, item::Item};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use tracing::{error, info, warn};

use crate::entity::EntityBase;

/// An entity's behaviour, shared as the world keeps it.
type EntityBaseRef = std::sync::Arc<dyn EntityBase>;

/// The installed profile, with what was installed with it.
struct Installed {
    /// The mods the profile shows content of, by namespace.
    namespaces: Box<[String]>,
    config: ModsConfig,
    /// The server config files the pack's clients expect, by file name.
    server_configs: Box<[String]>,
    /// The mods' recipes, vanilla's serializers as JSON and the rest as
    /// the bytes their clients take.
    recipes: Box<[profile::ModdedRecipe]>,
    /// Declarative static block behaviours loaded from JSON `"behaviour"` metadata.
    static_behaviours: Box<[(String, static_block::StaticBlockBehaviourSpec)]>,
    /// Optional per-mod `.wasm` files discovered alongside `<mod_id>.json`.
    wasm_mods: Box<[(String, PathBuf)]>,
    /// Synced registry snapshots to transmit via `neoforge:frozen_registry`.
    synced_registries: Box<[(String, Vec<(u32, String)>)]>,
    /// Modded block loot tables (`<ns>:blocks/<path>` -> parsed `DynamicLootTable`).
    loot_tables: std::collections::HashMap<
        String,
        std::sync::Arc<pumpkin_util::loot_table::DynamicLootTable>,
    >,
    /// Whether clients should receive `neoforge:frozen_registry` remapping.
    sync_registries: bool,
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

/// Installs the pack profile (`[mods] profile`) or per-mod directory
/// (`[mods] dir`, default `"mods"`). It runs before the first registry is
/// built, so that everything after it sees the mods' content.
pub fn install(config: &ModsConfig) {
    let (source_label, profile) = if let Some(name) = config.profile.as_deref() {
        let path = Path::new(name);
        match profile::load(path) {
            Ok(profile) => (path.display().to_string(), profile),
            Err(error) => {
                error!(
                    "Mods: the profile {} was refused: {error}. The server knows vanilla content only, so modded clients will not find their blocks here",
                    path.display()
                );
                return;
            }
        }
    } else if let Some(dir_name) = config.dir.as_deref() {
        let dir = Path::new(dir_name);
        match profile::load_dir(dir, config) {
            Ok(Some(profile)) => (dir.display().to_string(), profile),
            Ok(None) => {
                info!(
                    "Mods: no mod JSONs found in {}, so the server knows vanilla content only",
                    dir.display()
                );
                return;
            }
            Err(error) => {
                error!(
                    "Mods: failed to load mods from {}: {error}. The server knows vanilla content only",
                    dir.display()
                );
                return;
            }
        }
    } else {
        info!(
            "Mods: no profile or mod directory is configured, so the server knows vanilla content only"
        );
        return;
    };
    let blocks = profile.modded.blocks.by_id.len();
    let states = profile.modded.blocks.states.len();
    if profile.unfitted > 0 {
        warn!(
            "Mods: {} blocks of the profile have more states than a world can hold ({} in all) and stay unknown to the server",
            profile.unfitted, states
        );
    }
    let items = profile.modded.items.by_id.iter().flatten().count();
    let entities = profile.modded.entities.by_id.iter().flatten().count();
    let switched: Vec<&str> = profile
        .namespaces
        .iter()
        .map(String::as_str)
        .filter(|namespace| config.enabled(namespace))
        .collect();
    if pumpkin_data::mods::install(profile.modded).is_err() {
        warn!("Mods: a profile is installed already; {source_label} was not read",);
        return;
    }
    let switched = if switched.is_empty() {
        "none of their ports".to_owned()
    } else {
        switched.join(", ")
    };
    let wasm_count = profile.wasm_mods.len();
    let static_count = profile.static_behaviours.len();
    info!(
        "Mods: {blocks} blocks ({states} states, {static_count} static behaviours), {items} items, {entities} entity types, {wasm_count} WASM mod(s) from {source_label}; on: {switched}",
    );
    let _ = INSTALLED.set(Installed {
        namespaces: profile.namespaces,
        config: config.clone(),
        server_configs: profile.server_configs,
        recipes: profile.recipes,
        static_behaviours: profile.static_behaviours.into_boxed_slice(),
        wasm_mods: profile.wasm_mods.into_boxed_slice(),
        synced_registries: profile.synced_registries.into_boxed_slice(),
        loot_tables: profile.loot_tables,
        sync_registries: profile.sync_registries,
    });
}

/// Returns the modded block loot table for `key` (e.g. `"pamhc2crops:blocks/pamagavecrop"`),
/// if any loaded mod JSON provided one.
#[must_use]
pub fn block_loot_table(
    key: &str,
) -> Option<std::sync::Arc<pumpkin_util::loot_table::DynamicLootTable>> {
    INSTALLED.get()?.loot_tables.get(key).cloned()
}

/// Adds the mods' recipes to `recipes`, after the data packs'.
///
/// A vanilla serializer's recipe becomes one the server runs; a mod's own
/// becomes the bytes its clients take, which `CUpdateRecipes` passes on. A
/// data pack's recipe of the same id wins.
pub fn add_modded_recipes(recipes: &mut Vec<pumpkin_protocol::codec::recipe::DynamicRecipe>) {
    use pumpkin_protocol::codec::recipe::{DynamicRecipe, OwnedForwardedRecipe};

    let Some(installed) = INSTALLED.get() else {
        return;
    };
    let taken: Vec<String> = recipes
        .iter()
        .filter_map(DynamicRecipe::recipe_id)
        .map(ToOwned::to_owned)
        .collect();
    let mut added = 0;
    let mut forwarded = 0;
    for recipe in &installed.recipes {
        if let profile::ModdedRecipe::Json {
            id,
            serializer,
            json,
        } = recipe
        {
            if taken.iter().any(|taken| taken == id) {
                continue;
            }
            let Some((namespace, path)) = id.split_once(':') else {
                continue;
            };
            let typed = with_type(json, serializer);
            if let Some(parsed) =
                crate::data::datapack::recipe_loader::parse_recipe(namespace, path, &typed)
            {
                recipes.push(parsed);
                added += 1;
            } else {
                warn!("Mods: recipe {id} is of a kind the server cannot run");
            }
        } else if let profile::ModdedRecipe::Forwarded {
            id,
            serializer,
            payload,
        } = recipe
        {
            let Some(serializer_id) = pumpkin_data::mods::recipe_serializer_id(serializer) else {
                warn!(
                    "Mods: recipe {id} is of serializer {serializer}, which the profile does not list"
                );
                continue;
            };
            if taken.iter().any(|taken| taken == id) {
                continue;
            }
            recipes.push(DynamicRecipe::Forwarded(OwnedForwardedRecipe {
                id: id.clone(),
                serializer_id,
                payload: payload.clone(),
            }));
            forwarded += 1;
        }
    }
    if added + forwarded > 0 {
        info!("Mods: {added} recipes to run and {forwarded} to pass on to the clients");
    }
}

/// The dump's JSON of a recipe with the `type` a data pack's file carries:
/// a serializer's codec writes its own fields only, so the type comes from
/// the dump's serializer column. JSON that has one keeps it.
fn with_type(json: &str, serializer: &str) -> String {
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str(json) else {
        return json.to_owned();
    };
    fields
        .entry("type")
        .or_insert_with(|| serde_json::Value::String(serializer.to_owned()));
    serde_json::Value::Object(fields).to_string()
}

/// Registers the behaviours of the mods' blocks whose ports are
/// switched on; called as the block registry is built.
///
/// Declarative JSON static behaviours are registered first so embedded Rust
/// ports (`create`, `simulated`, `aeronautics`, `offroad`) override them when
/// active, and optional per-mod WASM handlers override them when loaded.
pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    if let Some(installed) = INSTALLED.get() {
        for (name, spec) in &installed.static_behaviours {
            let namespace = name.split(':').next().unwrap_or("");
            if !active(namespace) {
                continue;
            }
            if let Some(block) = Block::from_registry_key(name) {
                let behaviour = std::sync::Arc::new(static_block::StaticBlockBehaviour::new(
                    block,
                    spec.clone(),
                ));
                blocks.register_for_ids(behaviour, &[block.id]);
            }
        }
    }
    create::register_blocks(blocks);
    simulated::register_blocks(blocks);
    aeronautics::register_blocks(blocks);
    offroad::register_blocks(blocks);
    interiors::register_blocks(blocks);
    dndecor::register_blocks(blocks);
    create_enchantment_industry::register_blocks(blocks);
    createaddition::register_blocks(blocks);
    copycats::register_blocks(blocks);
    blocks.register(aeronautics::levitite::LevititeBlendBlock);
    blocks.register(sails::SailBlock);
    blocks.register(sails::SailFrameBlock);
    blocks.register(sails::SymmetricSailBlock);
}

/// Registers the behaviours of the mods' items whose ports are switched on;
/// called as the item registry is built.
pub fn register_items(items: &mut crate::item::registry::ItemRegistry) {
    create::register_items(items);
    simulated::register_items(items);
    aeronautics::levitite::register_items(items);
    dndecor::register_items(items);
    create_enchantment_industry::register_items(items);
    createaddition::register_items(items);
    copycats::register_items(items);
}

/// Whether `stack` holds the item `name` (`namespace:path`) the profile
/// knows.
#[must_use]
pub(crate) fn is_item(stack: &ItemStack, name: &str) -> bool {
    Item::from_registry_key(name).is_some_and(|item| item.id == stack.item.id)
}

/// Alternate item dropped by a modded block that has no item of its own
/// (`Block.item_id == u16::MAX`), matching Create's `dropOther` loot tables.
#[must_use]
pub(crate) fn fallback_drop_item(block_name: &str) -> Option<&'static Item> {
    let item_name = match block_name {
        create::logistics::funnel::ANDESITE_BELT_FUNNEL => {
            create::logistics::funnel::ANDESITE_FUNNEL
        }
        create::logistics::funnel::BRASS_BELT_FUNNEL => create::logistics::funnel::BRASS_FUNNEL,
        create::kinetics::machines::burner::LIT_BLAZE_BURNER => {
            create::kinetics::machines::burner::EMPTY_BLAZE_BURNER
        }
        create::contraption::piston::PISTON_HEAD => create::contraption::piston::EXTENSION_POLE,
        _ => return None,
    };
    Item::from_registry_key(item_name)
}

/// Alternate item dropped by a modded block whose table goes by its state,
/// matching Create's `dropOther` and property-conditioned loot tables.
pub(crate) fn state_drop_item(
    block_name: &str,
    state: Option<BlockStateId>,
) -> Option<&'static Item> {
    if block_name == create::kinetics::machines::burner::BLAZE_BURNER
        && state.is_some_and(|state| {
            create::kinetics::machines::burner::heat_level(state)
                == Some(pumpkin_data::mods::HeatLevel::None)
        })
    {
        return Item::from_registry_key(create::kinetics::machines::burner::EMPTY_BLAZE_BURNER);
    }
    None
}

/// The block entity of a mod's type `kind` whose logic Pumpkin runs, as a
/// new one at `position`; `None` for any other type.
pub(crate) fn create_block_entity(
    kind: &str,
    position: BlockPos,
) -> Option<std::sync::Arc<dyn crate::block::entities::BlockEntity>> {
    (active("create")
        .then(|| create::kinetics::blocks::create_block_entity(kind, position))
        .flatten())
    .or_else(|| {
        active("simulated")
            .then(|| simulated::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("aeronautics")
            .then(|| aeronautics::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("offroad")
            .then(|| offroad::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("dndecor")
            .then(|| dndecor::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("create_enchantment_industry")
            .then(|| create_enchantment_industry::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("createaddition")
            .then(|| createaddition::create_block_entity(kind, position))
            .flatten()
    })
    .or_else(|| {
        active("copycats")
            .then(|| copycats::create_block_entity(kind, position))
            .flatten()
    })
}

/// The same from the NBT a chunk or a move kept of it.
pub(crate) fn block_entity_from_nbt(
    kind: &str,
    nbt: &NbtCompound,
    position: BlockPos,
) -> Option<std::sync::Arc<dyn crate::block::entities::BlockEntity>> {
    (active("create")
        .then(|| create::kinetics::blocks::block_entity_from_nbt(kind, nbt, position))
        .flatten())
    .or_else(|| {
        active("simulated")
            .then(|| simulated::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("aeronautics")
            .then(|| aeronautics::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("offroad")
            .then(|| offroad::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("dndecor")
            .then(|| dndecor::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("create_enchantment_industry")
            .then(|| create_enchantment_industry::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("createaddition")
            .then(|| createaddition::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
    .or_else(|| {
        active("copycats")
            .then(|| copycats::block_entity_from_nbt(kind, nbt, position))
            .flatten()
    })
}

/// What gives an entity of a mod's type its behaviour (`EntityType.create`),
/// by the type it was saved as; `None` for a vanilla type. What the entity
/// kept is read into it after, by `read_nbt_non_mut`.
pub(crate) fn entity_constructor(
    entity_type: &'static pumpkin_data::entity::EntityType,
) -> Option<fn(crate::entity::Entity) -> EntityBaseRef> {
    match entity_type.resource_name {
        create::contraption::entity::CONTRAPTION_ENTITY
        | create::contraption::entity::GANTRY_CONTRAPTION_ENTITY
        | create::contraption::entity::ORIENTED_CONTRAPTION_ENTITY
        | create::contraption::propeller::PROPELLER_CONTRAPTION_ENTITY
            if active("create") =>
        {
            Some(|entity| {
                create::contraption::entity::ControlledContraptionEntity::from_entity(entity)
                    as EntityBaseRef
            })
        }
        offroad::BOREHEAD_CONTRAPTION_ENTITY if active("offroad") => Some(|entity| {
            create::contraption::entity::ControlledContraptionEntity::from_entity(entity)
                as EntityBaseRef
        }),
        create::contraption::seat::SEAT if active("create") => Some(|entity| {
            create::contraption::seat::SeatEntity::from_entity(entity) as EntityBaseRef
        }),
        interiors::BIG_SEAT if active("interiors") => {
            Some(|entity| interiors::BigSeatEntity::from_entity(entity) as EntityBaseRef)
        }
        create::trains::train::CARRIAGE_CONTRAPTION_ENTITY if active("create") => Some(|entity| {
            create::trains::train::CarriageContraptionEntity::from_entity(entity) as EntityBaseRef
        }),
        "create:super_glue" if active("create") => Some(|entity| {
            glue::GlueEntity::from_entity(entity, glue::GlueKind::Super) as EntityBaseRef
        }),
        "simulated:honey_glue" if active("simulated") => Some(|entity| {
            glue::GlueEntity::from_entity(entity, glue::GlueKind::Honey) as EntityBaseRef
        }),
        aeronautics::gust::GUST if active("aeronautics") => {
            Some(|entity| aeronautics::gust::GustEntity::from_entity(entity) as EntityBaseRef)
        }
        create::potato_cannon::POTATO_PROJECTILE if active("create") => Some(|entity| {
            create::potato_cannon::PotatoProjectileEntity::from_entity(entity) as EntityBaseRef
        }),
        create::logistics::package_entity::PACKAGE_ENTITY if active("create") => Some(|entity| {
            create::logistics::package_entity::PackageEntity::from_entity(entity) as EntityBaseRef
        }),
        _ => None,
    }
}

/// Synced built-in registry snapshots to transmit to `NeoForge` clients via
/// `neoforge:frozen_registry`, when per-mod JSONs were loaded.
#[must_use]
pub fn synced_registries() -> Option<&'static [(String, Vec<(u32, String)>)]> {
    let installed = INSTALLED.get()?;
    if installed.sync_registries && !installed.synced_registries.is_empty() {
        Some(&installed.synced_registries)
    } else {
        None
    }
}

/// Optional per-mod `.wasm` binaries discovered alongside `<mod_id>.json`.
#[must_use]
pub fn wasm_mods() -> &'static [(String, PathBuf)] {
    INSTALLED
        .get()
        .map_or(&[], |installed| &installed.wasm_mods)
}

/// Whether the installed profile shows content of the mod `namespace`.
#[must_use]
pub fn present(namespace: &str) -> bool {
    INSTALLED
        .get()
        .is_some_and(|installed| installed.namespaces.iter().any(|known| known == namespace))
}

/// Whether Pumpkin's port of the mod `namespace` runs: the profile shows
/// its content, and the configuration switches it on.
#[must_use]
pub fn active(namespace: &str) -> bool {
    INSTALLED
        .get()
        .is_some_and(|installed| installed.config.enabled(namespace))
        && present(namespace)
}

/// The ids of the blocks `names` (`namespace:path`) for a port of the mod
/// `namespace` to be registered under; none when the port is switched off,
/// so that the blocks stay inert.
#[must_use]
pub fn ported_blocks(namespace: &str, names: &[&str]) -> Box<[BlockId]> {
    if !active(namespace) {
        return Vec::new().into_boxed_slice();
    }
    names
        .iter()
        .filter_map(|name| Block::from_registry_key(name))
        .map(|block| block.id)
        .collect()
}

/// The ids of all blocks in `namespace` matching `predicate`; none when the
/// port is switched off.
#[must_use]
pub fn ported_blocks_matching(namespace: &str, predicate: impl Fn(&str) -> bool) -> Box<[BlockId]> {
    if !active(namespace) {
        return Vec::new().into_boxed_slice();
    }
    let start = BlockId::COUNT as usize;
    let end = pumpkin_data::mods::block_count();
    (start..end)
        .filter_map(|raw| {
            let id = BlockId::new(raw as u16)?;
            let block = Block::from_id(id);
            predicate(block.name).then_some(id)
        })
        .collect()
}

/// The ids of the items `names` for a port of the mod `namespace`; none
/// when the port is switched off.
#[must_use]
pub fn ported_items(namespace: &str, names: &[&str]) -> Box<[u16]> {
    if !active(namespace) {
        return Vec::new().into_boxed_slice();
    }
    names
        .iter()
        .filter_map(|name| Item::from_registry_key(name))
        .map(|item| item.id)
        .collect()
}

/// The item ids of all block items in `namespace` matching `predicate`; none
/// when the port is switched off.
#[must_use]
pub fn ported_items_matching(namespace: &str, predicate: impl Fn(&str) -> bool) -> Box<[u16]> {
    ported_blocks_matching(namespace, predicate)
        .iter()
        .filter_map(|&block_id| Item::from_registry_key(Block::from_id(block_id).name))
        .map(|item| item.id)
        .collect()
}

/// The server config files to send a modded client: those of the loader and
/// of Sable,
/// then those of the installed profile's pack. A client only loads a mod's
/// server config once the server sends its file.
#[must_use]
pub fn server_config_files() -> Vec<&'static str> {
    let mut files: Vec<&'static str> = crate::net::java::neoforge::SERVER_CONFIG_FILES.to_vec();
    if let Some(installed) = INSTALLED.get() {
        let known: Box<[&str]> = installed
            .server_configs
            .iter()
            .map(String::as_str)
            .filter(|file| !files.contains(file))
            .collect();
        files.extend(known);
    }
    files
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::codec::recipe::DynamicRecipe;
    use serde_json::Value;

    use super::with_type;
    use crate::data::datapack::recipe_loader::parse_recipe;

    /// What `ShapedRecipe.Serializer.codec` writes for Create's andesite
    /// alloy: its own fields, no `type`.
    const DUMPED: &str = r#"{"category":"misc","key":{"A":{"item":"minecraft:iron_nugget"}},"pattern":["A A"," A "],"result":{"id":"create:andesite_alloy","count":1}}"#;

    #[test]
    fn a_dumped_recipe_takes_its_type_from_the_serializer_column() {
        assert!(parse_recipe("create", "crafting/andesite_alloy", DUMPED).is_none());
        let typed = with_type(DUMPED, "minecraft:crafting_shaped");
        assert!(matches!(
            parse_recipe("create", "crafting/andesite_alloy", &typed),
            Some(DynamicRecipe::Crafting(_))
        ));
    }

    #[test]
    fn a_type_the_dump_wrote_is_kept() {
        let typed = r#"{"type":"minecraft:crafting_shapeless","category":"misc","ingredients":[{"item":"minecraft:iron_nugget"}],"result":{"id":"create:andesite_alloy","count":1}}"#;
        let again: Value = serde_json::from_str(&with_type(typed, "minecraft:crafting_shaped"))
            .unwrap_or(Value::Null);
        assert_eq!(again, serde_json::from_str(typed).unwrap_or(Value::Null));
    }
}
