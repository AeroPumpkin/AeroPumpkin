//! The pack profile: a registry dump of the clients that join, turned into
//! the tables `pumpkin_data::mods` resolves modded ids by.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pumpkin_config::ModsConfig;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::block_properties::{BLOCK_ENTITY_TYPES, COLLISION_SHAPES, NoteblockInstrument};
use pumpkin_data::block_state::{
    BURNABLE, CAN_OCCLUDE, DOWN_CENTER_SOLID, DOWN_SIDE_SOLID, EAST_SIDE_SOLID,
    HAS_ANALOG_OUTPUT_SIGNAL, HAS_RANDOM_TICKS, IS_AIR, IS_FULL_CUBE, IS_LIQUID, IS_SOLID,
    IS_SOLID_BLOCK, IS_SOLID_RENDER, IS_WATERLOGGED, NORTH_SIDE_SOLID, PistonBehavior, REPLACEABLE,
    SIDED_TRANSPARENCY, SOUTH_SIDE_SOLID, TOOL_REQUIRED, UP_CENTER_SOLID, UP_SIDE_SOLID,
    WEST_SIDE_SOLID,
};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    AttributeModifiersImpl, ConsumableImpl, ConsumeAnimation, ConsumeEffect, CookingFuelImpl,
    DamageResistantImpl, DamageResistantType, DataComponentImpl, EquipmentSlot, EquippableImpl,
    FloatProvider, FoodImpl, IdOr, IntProvider, MaxDamageImpl, MaxStackSizeImpl, Modifier,
    Operation, StatusEffectInstance, UseRemainderImpl,
};
use pumpkin_data::entity::{EntityType, MobCategory, SpawnLocation, SpawnRestriction};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::mods::{
    BlockEntityTypes, Blocks, DataComponentTypes, Entities, FluidIngredient, FluidResult,
    HeatCondition, Items, MechanicalCraftingRecipe, Modded, ProcessingRecipe,
    SequencedAssemblyRecipe,
};
use pumpkin_data::sound::Sound;
use pumpkin_data::{AttributeModifierSlot, Block, BlockId, BlockState, BlockStateId, Flammable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::HeightMap;
use pumpkin_util::loot_table::DynamicLootTable;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;
use serde::Deserialize;

use super::static_block::StaticBlockBehaviourSpec;

/// The legacy monolithic dump formats `tools/pumpkin-registry-dump` writes:
/// 3 adds processing recipes; 4 adds every other recipe the mods add or override.
const FORMATS: [u32; 3] = [2, 3, 4];
/// Format 5: minified per-mod files (`mods/<mod_id>.json`) with name-based
/// entries, block-level state defaults, and declarative static block behaviours.
const FORMAT_PER_MOD: u32 = 5;

#[derive(Deserialize)]
struct Dump {
    format: u32,
    #[allow(dead_code)]
    game: Game,
    registries: HashMap<String, Registry>,
    blocks: HashMap<String, DumpBlock>,
    #[serde(default)]
    items: HashMap<String, DumpItem>,
    #[serde(default)]
    entities: HashMap<String, DumpEntity>,
    /// The tags of blocks, entity types and items, by registry: each
    /// tag's id and the ids of its entries. Vanilla's own tags are left out.
    #[serde(default)]
    tags: HashMap<String, Vec<(String, Vec<u32>)>>,
    /// The processing recipes of the mods, in the dump's order.
    #[serde(default)]
    processing: Vec<DumpRecipe>,
    /// The mods' other recipes, in the client's order: a vanilla
    /// serializer's as JSON, any other as the bytes the client would send.
    #[serde(default)]
    recipes: Vec<DumpOtherRecipe>,
    /// The SERVER config files of the pack, by file name.
    #[serde(default, rename = "serverConfigs")]
    server_configs: Vec<String>,
    /// Modded block loot tables (`<ns>:blocks/<path>` -> raw vanilla JSON).
    #[serde(default, rename = "lootTables")]
    loot_tables: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct DumpOtherRecipe {
    id: String,
    serializer: String,
    #[serde(default)]
    json: Option<String>,
    #[serde(default)]
    bytes: Option<String>,
}

#[derive(Deserialize)]
struct DumpRecipe {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    ingredients: Vec<Vec<String>>,
    results: Vec<DumpResult>,
    time: u32,
    /// `heat_requirement`, which a dump of format 4 leaves out (see
    /// `mixing_heat`).
    #[serde(default)]
    heat: Option<u8>,
}

#[derive(Deserialize)]
struct DumpResult {
    item: String,
    count: u8,
    chance: f32,
}

#[derive(Deserialize)]
struct Game {
    #[allow(dead_code)]
    version: String,
}

#[derive(Deserialize)]
struct Registry {
    #[serde(default)]
    sync: bool,
    /// Every entry as `[id, "namespace:path"]`. Ids are as wide as the
    /// game's: registries the server does not read may count past 65535.
    entries: Vec<(u32, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DumpBlock {
    /// The first of the block's state ids; the rest follow.
    base: u32,
    /// The state a fresh placement has.
    #[serde(default)]
    default: Option<u32>,
    /// The block entity type the block holds, if any.
    #[serde(default)]
    block_entity: Option<String>,
    #[serde(default)]
    resistance: f32,
    #[serde(default)]
    behaviour: Option<StaticBlockBehaviourSpec>,
    states: Vec<DumpState>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct DumpState {
    #[serde(default)]
    shape: Vec<[f64; 6]>,
    #[serde(default)]
    outline: Vec<[f64; 6]>,
    #[serde(default)]
    light: u8,
    #[serde(default)]
    opacity: u8,
    #[serde(default)]
    solid_render: bool,
    #[serde(default)]
    solid: bool,
    #[serde(default)]
    full_cube: bool,
    #[serde(default)]
    can_occlude: bool,
    #[serde(default)]
    tool_required: bool,
    #[serde(default)]
    analog: bool,
    /// Down and up.
    #[serde(default)]
    center_sturdy: Vec<bool>,
    /// Down, up, north, south, west, east.
    #[serde(default)]
    sturdy: Vec<bool>,
    #[serde(default)]
    skip: Vec<bool>,
    #[serde(default)]
    liquid: bool,
    #[serde(default)]
    air: bool,
    #[serde(default)]
    replaceable: bool,
    #[serde(default)]
    random_tick: bool,
    #[serde(default)]
    push: Option<String>,
    #[serde(default)]
    hardness: f32,
    #[serde(default)]
    map_color: u8,
    #[serde(default = "slippery")]
    friction: f32,
    #[serde(default)]
    ignite: u16,
    #[serde(default)]
    burn: u16,
    /// The state's properties, by name.
    #[serde(default)]
    props: BTreeMap<String, String>,
}

const fn slippery() -> f32 {
    0.6
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DumpItem {
    #[serde(default = "stack_of")]
    max_stack: u8,
    #[serde(default)]
    max_damage: Option<i32>,
    #[serde(default)]
    fire_resistant: bool,
    #[serde(default)]
    food: Option<DumpFood>,
    #[serde(default)]
    places_block: Option<String>,
    #[serde(default)]
    crafting_remainder: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DumpFood {
    nutrition: i32,
    saturation: f32,
    #[serde(default)]
    can_always_eat: bool,
    #[serde(default = "default_eat_seconds")]
    eat_seconds: f32,
    #[serde(default)]
    animation: Option<String>,
    #[serde(default)]
    converts_to: Option<String>,
    #[serde(default)]
    effects: Vec<DumpFoodEffect>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DumpFoodEffect {
    id: String,
    duration: i32,
    #[serde(default)]
    amplifier: i32,
    #[serde(default = "default_probability")]
    probability: f32,
    #[serde(default)]
    ambient: bool,
    #[serde(default = "default_true")]
    show_particles: bool,
    #[serde(default = "default_true")]
    show_icon: bool,
}

const fn stack_of() -> u8 {
    64
}

const fn default_eat_seconds() -> f32 {
    1.6
}

const fn default_probability() -> f32 {
    1.0
}

const fn default_true() -> bool {
    true
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct DumpEntity {
    width: f32,
    height: f32,
    eye: f32,
    #[serde(default)]
    tracking: u32,
    #[serde(default)]
    interval: u32,
    #[serde(default)]
    fire_immune: bool,
    #[serde(default)]
    summon: bool,
    category: Option<String>,
}

/// A dump, as the server keeps it: the modded registries, the mods they
/// show content of, the server config files their clients expect, the mods'
/// recipes, declarative static block behaviours, optional per-mod WASM paths,
/// and synced registry snapshots for `NeoForge` clients.
pub(crate) struct Profile {
    pub modded: Modded,
    pub namespaces: Box<[String]>,
    pub server_configs: Box<[String]>,
    pub recipes: Box<[ModdedRecipe]>,
    /// Declarative static block behaviours parsed from `"behaviour"` metadata.
    pub static_behaviours: Vec<(String, StaticBlockBehaviourSpec)>,
    /// Optional per-mod `.wasm` files discovered alongside `<mod_id>.json`.
    pub wasm_mods: Vec<(String, PathBuf)>,
    /// Synced built-in registries (`name -> [(id, entry_name)]`) to transmit via
    /// `neoforge:frozen_registry` when loading per-mod JSONs.
    pub synced_registries: Vec<(String, Vec<(u32, String)>)>,
    /// Modded block loot tables (`<ns>:blocks/<path>` -> parsed `DynamicLootTable`).
    pub loot_tables: HashMap<String, Arc<DynamicLootTable>>,
    /// Whether clients should receive `neoforge:frozen_registry` remapping.
    pub sync_registries: bool,
    /// How many of the dump's blocks have more states than a world can
    /// hold; those stay unknown to the server.
    pub unfitted: usize,
}

/// The last block state id a world can hold.
const LAST_STATE: u32 = u16::MAX as u32;

/// An id the server can hold, or `None` past the last one.
const fn fitted(id: u32) -> Option<u16> {
    if id <= LAST_STATE {
        Some(id as u16)
    } else {
        None
    }
}

/// Reads the dump at `path`. The dump's vanilla ids must agree with the
/// server's, or the dump is from another game version and is refused.
pub(crate) fn load(path: &Path) -> Result<Profile, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let dump: Dump = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not a registry dump: {error}", path.display()))?;
    if !FORMATS.contains(&dump.format) {
        return Err(format!(
            "dump format {} is not one of the {} this server reads",
            dump.format,
            FORMATS
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    build_profile(dump, Vec::new(), false)
}

/// Loads all enabled format-5 per-mod JSONs (`<mod_id>.json`) and optional
/// `_vanilla.json` from `dir`, discovering matching `<mod_id>.wasm` binaries.
/// Returns `Ok(None)` when `dir` does not exist or contains no mod JSONs.
pub(crate) fn load_dir(dir: &Path, config: &ModsConfig) -> Result<Option<Profile>, String> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut json_files: Vec<PathBuf> = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("could not read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("could not scan {}: {error}", dir.display()))?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            json_files.push(path);
        }
    }
    json_files.sort();
    if json_files.is_empty() {
        return Ok(None);
    }

    let mut vanilla_dump: Option<ModDump> = None;
    let mut mod_dumps: Vec<(String, PathBuf, ModDump)> = Vec::new();
    let mut legacy_candidates: Vec<PathBuf> = Vec::new();

    for path in json_files {
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        let header: FormatPeek = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
        if header.format == FORMAT_PER_MOD {
            let parsed: ModDump = serde_json::from_slice(&bytes).map_err(|error| {
                format!("{} is not a format-5 mod dump: {error}", path.display())
            })?;
            let mod_id = parsed
                .mod_id
                .clone()
                .or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(ToOwned::to_owned)
                })
                .ok_or_else(|| format!("{} has no mod id", path.display()))?;
            if mod_id == "minecraft" || path.file_name().is_some_and(|n| n == "_vanilla.json") {
                vanilla_dump = Some(parsed);
            } else {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let enabled = config.enabled(&mod_id)
                    && (stem.is_empty() || stem == mod_id || config.enabled(stem))
                    && parsed.mods.iter().all(|sub| config.enabled(sub));
                if enabled {
                    mod_dumps.push((mod_id, path, parsed));
                }
            }
        } else if FORMATS.contains(&header.format) {
            legacy_candidates.push(path);
        }
    }

    if mod_dumps.is_empty() {
        // Fallback: if the directory contains a single legacy monolithic dump (e.g.
        // `pumpkin-registry.json`) and no format-5 files, load it transparently.
        if vanilla_dump.is_none() && legacy_candidates.len() == 1 {
            return load(&legacy_candidates[0]).map(Some);
        }
        return Ok(None);
    }

    let mut wasm_mods = Vec::new();
    for (mod_id, json_path, dump) in &mod_dumps {
        let stem_wasm = json_path.with_extension("wasm");
        let id_wasm = dir.join(format!("{mod_id}.wasm"));
        if stem_wasm.is_file() {
            wasm_mods.push((mod_id.clone(), stem_wasm));
        } else if id_wasm.is_file() {
            wasm_mods.push((mod_id.clone(), id_wasm));
        } else {
            for sub in &dump.mods {
                let sub_wasm = dir.join(format!("{sub}.wasm"));
                if sub_wasm.is_file() {
                    wasm_mods.push((sub.clone(), sub_wasm));
                    break;
                }
            }
        }
    }

    let mut extra_namespaces: Vec<String> = Vec::new();
    for (mod_id, _, dump) in &mod_dumps {
        if !extra_namespaces.contains(mod_id) {
            extra_namespaces.push(mod_id.clone());
        }
        for sub in &dump.mods {
            if !extra_namespaces.contains(sub) {
                extra_namespaces.push(sub.clone());
            }
        }
    }

    let dump = assemble_per_mod_dump(vanilla_dump, mod_dumps)?;
    let mut profile = build_profile(dump, wasm_mods, true)?;
    if !extra_namespaces.is_empty() {
        let mut all: Vec<String> = profile.namespaces.to_vec();
        for ns in extra_namespaces {
            if !all.contains(&ns) {
                all.push(ns);
            }
        }
        profile.namespaces = all.into_boxed_slice();
    }
    Ok(Some(profile))
}

fn build_profile(
    dump: Dump,
    wasm_mods: Vec<(String, PathBuf)>,
    sync_registries: bool,
) -> Result<Profile, String> {
    check_vanilla(&dump)?;
    let block_ids = ids_of(&dump, "minecraft:block")?;
    let types = ids_of(&dump, "minecraft:block_entity_type")?;
    let namespaces = namespaces(&dump);
    let (fitted_blocks, unfitted) = modded_blocks(&dump, &block_ids)?;
    let static_behaviours: Vec<(String, StaticBlockBehaviourSpec)> = fitted_blocks
        .iter()
        .filter_map(|(name, block)| {
            block
                .behaviour
                .as_ref()
                .filter(|spec| !spec.is_empty())
                .map(|spec| ((*name).to_owned(), spec.clone()))
        })
        .collect();
    let synced_registries = if sync_registries {
        collect_synced_registries(&dump)
    } else {
        Vec::new()
    };
    let loot_tables: HashMap<String, Arc<DynamicLootTable>> = dump
        .loot_tables
        .iter()
        .filter_map(|(key, val)| {
            let raw = val.to_string();
            crate::data::datapack::loot_table_loader::parse_loot_table(&raw)
                .map(|parsed| (key.clone(), Arc::new(parsed)))
        })
        .collect();
    let items = items(&dump)?;
    let modded = Modded {
        blocks: blocks(&dump, &block_ids, &types, &fitted_blocks)?,
        block_entity_types: BlockEntityTypes {
            by_id: block_entity_types(&types, &fitted_blocks)?,
        },
        processing: processing(&dump, &items)?,
        mechanical_crafting: mechanical_crafting(&dump, &items),
        sequenced_assembly: sequenced_assembly(&dump, &items),
        recipe_serializers: recipe_serializers(&dump),
        data_component_types: data_component_types(&dump),
        menu_types: menu_types(&dump),
        entity_data_serializers: entity_data_serializers(&dump),
        entities: entities(&dump)?,
        block_tags: tags(&dump, "block", BlockId::new_or_air, BlockId::COUNT)?,
        entity_tags: tags(&dump, "entity_type", |id| id, EntityType::ALL.len() as u16)?,
        item_tags: tags(&dump, "item", |id| id, Item::COUNT)?,
        items,
    };
    Ok(Profile {
        modded,
        namespaces,
        recipes: other_recipes(&dump),
        server_configs: dump.server_configs.into_boxed_slice(),
        static_behaviours,
        wasm_mods,
        synced_registries,
        loot_tables,
        sync_registries,
        unfitted,
    })
}

fn collect_synced_registries(dump: &Dump) -> Vec<(String, Vec<(u32, String)>)> {
    let mut out = Vec::new();
    let mut names: Vec<&String> = dump.registries.keys().collect();
    names.sort();
    for reg_name in names {
        let reg = &dump.registries[reg_name];
        if !reg.sync {
            continue;
        }
        // Only sync registries that contain at least one non-vanilla entry.
        let has_modded = reg
            .entries
            .iter()
            .any(|(_, entry_name)| !entry_name.starts_with("minecraft:"));
        if has_modded {
            out.push((reg_name.clone(), reg.entries.clone()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Format 5 (minified per-mod JSON) deserialization & assembly
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct FormatPeek {
    format: u32,
}

#[derive(Deserialize)]
struct ModDump {
    #[allow(dead_code)]
    format: u32,
    #[serde(default)]
    game: Option<Game>,
    #[serde(default, rename = "mod")]
    mod_id: Option<String>,
    /// Human display name retrieved from `ModList` (e.g. `"Create Aeronautics"`).
    #[allow(dead_code)]
    #[serde(default)]
    name: Option<String>,
    /// Mod version string retrieved from `ModList`.
    #[allow(dead_code)]
    #[serde(default)]
    version: Option<String>,
    /// Bundled Jar-in-Jar sub-mod ids shipped inside this top-level mod jar.
    #[serde(default)]
    mods: Vec<String>,
    /// Optional registration order hint written by `pumpkin-registry-dump` so
    /// full modpacks preserve identical numeric IDs across per-mod JSONs.
    #[serde(default, rename = "loadOrder")]
    load_order: Option<u32>,
    #[serde(default)]
    registries: HashMap<String, ModRegistry>,
    #[serde(default)]
    blocks: BTreeMap<String, ModBlock>,
    #[serde(default)]
    items: BTreeMap<String, DumpItem>,
    #[serde(default)]
    entities: BTreeMap<String, DumpEntity>,
    /// Name-based tags: `kind -> [[tag_id, [member_name, ...]]]`.
    #[serde(default)]
    tags: HashMap<String, Vec<(String, Vec<String>)>>,
    #[serde(default)]
    processing: Vec<DumpRecipe>,
    #[serde(default)]
    recipes: Vec<DumpOtherRecipe>,
    #[serde(default, rename = "serverConfigs")]
    server_configs: Vec<String>,
    #[serde(default, rename = "lootTables")]
    loot_tables: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct ModRegistry {
    #[serde(default = "default_sync")]
    sync: bool,
    entries: Vec<ModRegistryEntry>,
}

const fn default_sync() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ModRegistryEntry {
    Name(String),
    Indexed(u32, String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModBlock {
    /// 0-based default state offset within `states` (default 0).
    #[serde(default)]
    default: Option<u32>,
    #[serde(default)]
    block_entity: Option<String>,
    #[serde(default)]
    resistance: f32,
    #[serde(default)]
    behaviour: Option<StaticBlockBehaviourSpec>,
    /// Block-wide defaults inherited by every entry in `states`.
    #[serde(default)]
    defaults: Option<DumpState>,
    /// Simplified hand-authored properties (used when `states` is empty).
    #[serde(default)]
    properties: BTreeMap<String, Vec<String>>,
    /// Simplified hand-authored collision shape (used when `states` is empty).
    #[serde(default)]
    shape: Option<Vec<[f64; 6]>>,
    /// Simplified hand-authored outline shape (defaults to `shape`).
    #[serde(default)]
    outline: Option<Vec<[f64; 6]>>,
    /// Per-state patches (only fields that differ from `defaults`).
    #[serde(default)]
    states: Vec<ModStatePatch>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ModStatePatch {
    #[serde(default)]
    props: BTreeMap<String, String>,
    shape: Option<Vec<[f64; 6]>>,
    outline: Option<Vec<[f64; 6]>>,
    light: Option<u8>,
    opacity: Option<u8>,
    solid_render: Option<bool>,
    solid: Option<bool>,
    full_cube: Option<bool>,
    can_occlude: Option<bool>,
    tool_required: Option<bool>,
    analog: Option<bool>,
    center_sturdy: Option<Vec<bool>>,
    sturdy: Option<Vec<bool>>,
    skip: Option<Vec<bool>>,
    liquid: Option<bool>,
    air: Option<bool>,
    replaceable: Option<bool>,
    random_tick: Option<bool>,
    push: Option<String>,
    hardness: Option<f32>,
    map_color: Option<u8>,
    friction: Option<f32>,
    ignite: Option<u16>,
    burn: Option<u16>,
}

impl ModStatePatch {
    fn apply(&self, base: &DumpState) -> DumpState {
        let mut s = base.clone();
        s.props = self.props.clone();
        if let Some(v) = &self.shape {
            s.shape = v.clone();
        }
        if let Some(v) = &self.outline {
            s.outline = v.clone();
        }
        if let Some(v) = self.light {
            s.light = v;
        }
        if let Some(v) = self.opacity {
            s.opacity = v;
        }
        if let Some(v) = self.solid_render {
            s.solid_render = v;
        }
        if let Some(v) = self.solid {
            s.solid = v;
        }
        if let Some(v) = self.full_cube {
            s.full_cube = v;
        }
        if let Some(v) = self.can_occlude {
            s.can_occlude = v;
        }
        if let Some(v) = self.tool_required {
            s.tool_required = v;
        }
        if let Some(v) = self.analog {
            s.analog = v;
        }
        if let Some(v) = &self.center_sturdy {
            s.center_sturdy = v.clone();
        }
        if let Some(v) = &self.sturdy {
            s.sturdy = v.clone();
        }
        if let Some(v) = &self.skip {
            s.skip = v.clone();
        }
        if let Some(v) = self.liquid {
            s.liquid = v;
        }
        if let Some(v) = self.air {
            s.air = v;
        }
        if let Some(v) = self.replaceable {
            s.replaceable = v;
        }
        if let Some(v) = self.random_tick {
            s.random_tick = v;
        }
        if let Some(v) = &self.push {
            s.push = Some(v.clone());
        }
        if let Some(v) = self.hardness {
            s.hardness = v;
        }
        if let Some(v) = self.map_color {
            s.map_color = v;
        }
        if let Some(v) = self.friction {
            s.friction = v;
        }
        if let Some(v) = self.ignite {
            s.ignite = v;
        }
        if let Some(v) = self.burn {
            s.burn = v;
        }
        s
    }
}

fn vanilla_core_registry(reg_name: &str) -> Option<Vec<(u32, String)>> {
    match reg_name {
        "minecraft:block" => Some(
            (0..BlockId::COUNT)
                .map(|id| {
                    let blk = Block::from_id(BlockId::new_or_air(id));
                    (u32::from(id), format!("minecraft:{}", blk.name))
                })
                .collect(),
        ),
        "minecraft:item" => Some(
            (0..Item::COUNT)
                .filter_map(|id| {
                    Item::from_id(id)
                        .map(|item| (u32::from(id), format!("minecraft:{}", item.registry_key)))
                })
                .collect(),
        ),
        "minecraft:entity_type" => {
            let mut list: Vec<(u32, String)> = EntityType::ALL
                .iter()
                .map(|ent| {
                    (
                        u32::from(ent.id),
                        format!("minecraft:{}", ent.resource_name),
                    )
                })
                .collect();
            list.sort_by_key(|(id, _)| *id);
            Some(list)
        }
        "minecraft:block_entity_type" => Some(
            BLOCK_ENTITY_TYPES
                .iter()
                .enumerate()
                .map(|(id, name)| (id as u32, format!("minecraft:{name}")))
                .collect(),
        ),
        _ => None,
    }
}

/// Rotates a `[minX, minY, minZ, maxX, maxY, maxZ]` AABB around the Y axis
/// (from north-facing base orientation) to match a `facing` property.
fn rotate_aabb_for_facing(b: [f64; 6], facing: &str) -> [f64; 6] {
    match facing {
        "south" => [1.0 - b[3], b[1], 1.0 - b[5], 1.0 - b[0], b[4], 1.0 - b[2]],
        "west" => [b[2], b[1], 1.0 - b[3], b[5], b[4], 1.0 - b[0]],
        "east" => [1.0 - b[5], b[1], b[0], 1.0 - b[2], b[4], b[3]],
        _ => b,
    }
}

/// Flips an AABB vertically for `half=top` (or `type=top`) blocks.
fn flip_aabb_vertical(b: [f64; 6]) -> [f64; 6] {
    [b[0], 1.0 - b[4], b[2], b[3], 1.0 - b[1], b[5]]
}

/// Rotates a Y-axis pillar AABB to `axis=x` or `axis=z`.
fn rotate_aabb_for_axis(b: [f64; 6], axis: &str) -> [f64; 6] {
    match axis {
        "x" => [b[1], b[0], b[2], b[4], b[3], b[5]],
        "z" => [b[0], b[2], b[1], b[3], b[5], b[4]],
        _ => b,
    }
}

/// Expands a simplified hand-authored `ModBlock` (which provides `properties`
/// and/or `shape` instead of a full `states` array) into concrete `DumpState`s.
fn expand_hand_authored_states(block: &ModBlock) -> Vec<DumpState> {
    let mut base = block.defaults.clone().unwrap_or_else(|| DumpState {
        shape: vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
        outline: vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
        solid: true,
        full_cube: true,
        can_occlude: true,
        solid_render: true,
        hardness: 1.5,
        friction: 0.6,
        ..DumpState::default()
    });
    if let Some(shape) = &block.shape {
        base.shape = shape.clone();
        base.outline = block.outline.clone().unwrap_or_else(|| shape.clone());
        let is_cube = shape.len() == 1 && shape[0] == [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        base.full_cube = is_cube;
        base.can_occlude = is_cube;
        base.solid_render = is_cube;
        base.solid = !shape.is_empty();
    } else if let Some(outline) = &block.outline {
        base.outline = outline.clone();
    }

    if block.properties.is_empty() {
        return vec![base];
    }

    // Cartesian product of all declared properties.
    let mut combos: Vec<BTreeMap<String, String>> = vec![BTreeMap::new()];
    for (prop_name, values) in &block.properties {
        if values.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(combos.len() * values.len());
        for combo in &combos {
            for val in values {
                let mut cloned = combo.clone();
                cloned.insert(prop_name.clone(), val.clone());
                next.push(cloned);
            }
        }
        combos = next;
    }

    combos
        .into_iter()
        .map(|props| {
            let mut st = base.clone();
            let transform = |boxes: &[[f64; 6]]| -> Vec<[f64; 6]> {
                boxes
                    .iter()
                    .copied()
                    .map(|mut b| {
                        if let Some(axis) = props.get("axis") {
                            b = rotate_aabb_for_axis(b, axis);
                        }
                        if let Some(facing) = props.get("facing") {
                            b = rotate_aabb_for_facing(b, facing);
                        }
                        if props.get("half").is_some_and(|v| v == "top")
                            || props.get("type").is_some_and(|v| v == "top")
                        {
                            b = flip_aabb_vertical(b);
                        }
                        b
                    })
                    .collect()
            };
            st.shape = transform(&base.shape);
            st.outline = transform(&base.outline);
            if props.get("type").is_some_and(|v| v == "double") {
                st.shape = vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
                st.outline = vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
                st.full_cube = true;
                st.can_occlude = true;
            }
            st.props = props;
            st
        })
        .collect()
}

/// Assembles an arbitrary set of Format-5 per-mod dumps (plus optional
/// `_vanilla.json`) into a single unified `Dump` with deterministic sequential
/// numeric IDs past vanilla.
fn assemble_per_mod_dump(
    vanilla_dump: Option<ModDump>,
    mut mod_dumps: Vec<(String, PathBuf, ModDump)>,
) -> Result<Dump, String> {
    mod_dumps.sort_by(|(a_id, _, a), (b_id, _, b)| {
        a.load_order
            .unwrap_or(u32::MAX)
            .cmp(&b.load_order.unwrap_or(u32::MAX))
            .then_with(|| a_id.cmp(b_id))
    });
    let version = vanilla_dump
        .as_ref()
        .and_then(|v| v.game.as_ref())
        .or_else(|| mod_dumps.iter().find_map(|(_, _, m)| m.game.as_ref()))
        .map_or_else(|| "1.21.1".to_owned(), |g| g.version.clone());

    // 1. Seed registries from `_vanilla.json` and guaranteed vanilla core tables.
    let mut reg_sync: HashMap<String, bool> = HashMap::new();
    let mut reg_entries: HashMap<String, Vec<(u32, String)>> = HashMap::new();
    let mut reg_seen: HashMap<String, HashSet<String>> = HashMap::new();
    let mut reg_used_ids: HashMap<String, HashSet<u32>> = HashMap::new();

    for core in [
        "minecraft:block",
        "minecraft:item",
        "minecraft:entity_type",
        "minecraft:block_entity_type",
    ] {
        if let Some(base) = vanilla_core_registry(core) {
            reg_sync.insert(core.to_owned(), true);
            let seen: HashSet<String> = base.iter().map(|(_, n)| n.clone()).collect();
            let used: HashSet<u32> = base.iter().map(|(id, _)| *id).collect();
            reg_seen.insert(core.to_owned(), seen);
            reg_used_ids.insert(core.to_owned(), used);
            reg_entries.insert(core.to_owned(), base);
        }
    }

    if let Some(vanilla) = vanilla_dump {
        for (reg_name, reg) in vanilla.registries {
            reg_sync.entry(reg_name.clone()).or_insert(reg.sync);
            if reg_entries.contains_key(&reg_name) {
                continue;
            }
            let mut list = Vec::with_capacity(reg.entries.len());
            let mut seen = HashSet::with_capacity(reg.entries.len());
            let mut used = HashSet::with_capacity(reg.entries.len());
            let mut next_id = 0u32;
            for entry in reg.entries {
                let (id, name) = match entry {
                    ModRegistryEntry::Indexed(id, name) => (id, name),
                    ModRegistryEntry::Name(name) => (next_id, name),
                };
                next_id = next_id.max(id.saturating_add(1));
                if seen.insert(name.clone()) {
                    used.insert(id);
                    list.push((id, name));
                }
            }
            list.sort_by_key(|(id, _)| *id);
            reg_seen.insert(reg_name.clone(), seen);
            reg_used_ids.insert(reg_name.clone(), used);
            reg_entries.insert(reg_name, list);
        }
    }

    // Minimum numeric ID for modded entries in each registry (blocks must pack
    // contiguously from `BlockId::COUNT` so `modded_blocks` has no gaps).
    let min_mod_id = |reg_name: &str| -> u32 {
        match reg_name {
            "minecraft:block" => u32::from(BlockId::COUNT),
            "minecraft:item" => u32::from(Item::COUNT),
            "minecraft:entity_type" => EntityType::ALL.len() as u32,
            "minecraft:block_entity_type" => BLOCK_ENTITY_TYPES.len() as u32,
            _ => 0,
        }
    };

    // Helper to append a modded entry into a registry:
    // - `minecraft:block` always packs contiguously past `BlockId::COUNT`
    // - other registries honor `preferred_id` when free, otherwise fill the
    //   lowest unused ID (so interleaved vanilla entries like `minecraft:milk`
    //   at fluid ID 15 never create holes at IDs 5..14).
    let append_entry = |reg_name: &str,
                        sync: bool,
                        preferred_id: Option<u32>,
                        entry_name: String,
                        reg_sync: &mut HashMap<String, bool>,
                        reg_entries: &mut HashMap<String, Vec<(u32, String)>>,
                        reg_seen: &mut HashMap<String, HashSet<String>>,
                        reg_used_ids: &mut HashMap<String, HashSet<u32>>| {
        reg_sync.entry(reg_name.to_owned()).or_insert(sync);
        let seen = reg_seen.entry(reg_name.to_owned()).or_default();
        if !seen.insert(entry_name.clone()) {
            return;
        }
        let list = reg_entries.entry(reg_name.to_owned()).or_default();
        let used = reg_used_ids.entry(reg_name.to_owned()).or_default();
        let floor = min_mod_id(reg_name);
        let chosen = if reg_name != "minecraft:block"
            && let Some(pref) = preferred_id
            && pref >= floor
            && !used.contains(&pref)
        {
            pref
        } else {
            let mut candidate = floor;
            while used.contains(&candidate) {
                candidate = candidate.saturating_add(1);
            }
            candidate
        };
        used.insert(chosen);
        list.push((chosen, entry_name));
    };

    // 2. Append every enabled mod's registry entries, blocks, items, entities, recipes, configs.
    // Modded `minecraft:block` entries are collected with their preferred dump ID first
    // and then packed contiguously from `BlockId::COUNT` sorted by preferred ID, so
    // bundled jars (e.g. `create-aeronautics.json` containing `simulated`, `aeronautics`,
    // and `offroad`) preserve exact pack order without leaving gaps.
    let mut pending_mod_blocks: Vec<(u32, String)> = Vec::new();
    let mut pending_mod_blocks_seen: HashSet<String> = HashSet::new();
    let mut blocks_raw: Vec<(String, ModBlock)> = Vec::new();
    let mut items_map: HashMap<String, DumpItem> = HashMap::new();
    let mut entities_map: HashMap<String, DumpEntity> = HashMap::new();
    let mut raw_tags: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
    let mut processing = Vec::new();
    let mut recipes = Vec::new();
    let mut server_configs = Vec::new();
    let mut loot_tables: HashMap<String, serde_json::Value> = HashMap::new();

    for (_mod_id, _path, dump) in mod_dumps {
        let mut reg_names: Vec<String> = dump.registries.keys().cloned().collect();
        reg_names.sort();
        for reg_name in reg_names {
            let reg = &dump.registries[&reg_name];
            for entry in &reg.entries {
                let (pref, name) = match entry {
                    ModRegistryEntry::Name(n) => (None, n.clone()),
                    ModRegistryEntry::Indexed(id, n) => (Some(*id), n.clone()),
                };
                if reg_name == "minecraft:block" {
                    if !name.starts_with("minecraft:")
                        && pending_mod_blocks_seen.insert(name.clone())
                    {
                        pending_mod_blocks.push((pref.unwrap_or(u32::MAX), name));
                    }
                    continue;
                }
                append_entry(
                    &reg_name,
                    reg.sync,
                    pref,
                    name,
                    &mut reg_sync,
                    &mut reg_entries,
                    &mut reg_seen,
                    &mut reg_used_ids,
                );
            }
        }

        for (name, blk) in dump.blocks {
            if !name.starts_with("minecraft:") && pending_mod_blocks_seen.insert(name.clone()) {
                pending_mod_blocks.push((u32::MAX, name.clone()));
            }
            // If the mod JSON didn't explicitly declare a matching block item, create a
            // standard 64-stack item automatically for hand-authored static blocks.
            if !dump.items.contains_key(&name)
                && !reg_seen
                    .get("minecraft:item")
                    .is_some_and(|s| s.contains(&name))
                && dump.registries.is_empty()
            {
                append_entry(
                    "minecraft:item",
                    true,
                    None,
                    name.clone(),
                    &mut reg_sync,
                    &mut reg_entries,
                    &mut reg_seen,
                    &mut reg_used_ids,
                );
                items_map.entry(name.clone()).or_insert(DumpItem {
                    max_stack: 64,
                    max_damage: None,
                    fire_resistant: false,
                    food: None,
                    places_block: None,
                    crafting_remainder: None,
                });
            }
            if let Some(be) = &blk.block_entity {
                append_entry(
                    "minecraft:block_entity_type",
                    true,
                    None,
                    be.clone(),
                    &mut reg_sync,
                    &mut reg_entries,
                    &mut reg_seen,
                    &mut reg_used_ids,
                );
            }
            blocks_raw.push((name, blk));
        }

        for (name, item) in dump.items {
            append_entry(
                "minecraft:item",
                true,
                None,
                name.clone(),
                &mut reg_sync,
                &mut reg_entries,
                &mut reg_seen,
                &mut reg_used_ids,
            );
            items_map.insert(name, item);
        }

        // Ensure every modded item in `minecraft:item` has a DumpItem record
        // (hand-authored JSONs may omit `{}` entries for default 64-stack items).
        if let Some(item_reg) = reg_entries.get("minecraft:item") {
            for (id, name) in item_reg {
                if *id >= u32::from(Item::COUNT) {
                    items_map.entry(name.clone()).or_insert(DumpItem {
                        max_stack: 64,
                        max_damage: None,
                        fire_resistant: false,
                        food: None,
                        places_block: None,
                        crafting_remainder: None,
                    });
                }
            }
        }

        for (name, entity) in dump.entities {
            append_entry(
                "minecraft:entity_type",
                true,
                None,
                name.clone(),
                &mut reg_sync,
                &mut reg_entries,
                &mut reg_seen,
                &mut reg_used_ids,
            );
            entities_map.insert(name, entity);
        }

        for (kind, tag_list) in dump.tags {
            let by_tag = raw_tags.entry(kind).or_default();
            for (tag_id, members) in tag_list {
                by_tag.entry(tag_id).or_default().extend(members);
            }
        }

        processing.extend(dump.processing);
        recipes.extend(dump.recipes);
        for cfg in dump.server_configs {
            if !server_configs.contains(&cfg) {
                server_configs.push(cfg);
            }
        }
        for (key, val) in dump.loot_tables {
            loot_tables.insert(key, val);
        }
    }

    // 3. Assign contiguous block IDs past `BlockId::COUNT` sorted by preferred dump ID,
    // then assign sequential BlockStateIds in that exact `minecraft:block` ID order.
    pending_mod_blocks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, name) in pending_mod_blocks {
        append_entry(
            "minecraft:block",
            true,
            None,
            name,
            &mut reg_sync,
            &mut reg_entries,
            &mut reg_seen,
            &mut reg_used_ids,
        );
    }

    let block_order: HashMap<String, u32> = reg_entries
        .get("minecraft:block")
        .map(|list| list.iter().map(|(id, name)| (name.clone(), *id)).collect())
        .unwrap_or_default();
    blocks_raw.sort_by_key(|(name, _)| block_order.get(name).copied().unwrap_or(u32::MAX));

    let mut next_state = BlockStateId::COUNT;
    let mut blocks_map = HashMap::with_capacity(blocks_raw.len());
    for (name, blk) in blocks_raw {
        let states: Vec<DumpState> = if blk.states.is_empty() {
            expand_hand_authored_states(&blk)
        } else {
            let defaults = blk.defaults.unwrap_or_default();
            blk.states
                .iter()
                .map(|patch| patch.apply(&defaults))
                .collect()
        };
        if states.is_empty() {
            return Err(format!("block {name} has no states"));
        }
        let base = next_state;
        let default = base.saturating_add(blk.default.unwrap_or(0));
        next_state = next_state.saturating_add(states.len() as u32);
        blocks_map.insert(
            name,
            DumpBlock {
                base,
                default: Some(default),
                block_entity: blk.block_entity,
                resistance: blk.resistance,
                behaviour: blk.behaviour,
                states,
            },
        );
    }

    // 4. Resolve name-based tags against the newly assigned registry IDs.
    let lookup_id = |reg_name: &str| -> HashMap<&str, u32> {
        reg_entries
            .get(reg_name)
            .map(|list| list.iter().map(|(id, name)| (name.as_str(), *id)).collect())
            .unwrap_or_default()
    };
    let mut resolved_tags: HashMap<String, Vec<(String, Vec<u32>)>> = HashMap::new();
    for (kind, reg_name) in [
        ("block", "minecraft:block"),
        ("item", "minecraft:item"),
        ("entity_type", "minecraft:entity_type"),
    ] {
        if let Some(by_tag) = raw_tags.get(kind) {
            let ids = lookup_id(reg_name);
            let mut out_list = Vec::with_capacity(by_tag.len());
            for (tag_id, members) in by_tag {
                let mut member_ids: Vec<u32> = members
                    .iter()
                    .filter_map(|name| ids.get(name.as_str()).copied())
                    .collect();
                member_ids.sort_unstable();
                member_ids.dedup();
                if !member_ids.is_empty() {
                    out_list.push((tag_id.clone(), member_ids));
                }
            }
            resolved_tags.insert(kind.to_owned(), out_list);
        }
    }

    let registries = reg_entries
        .into_iter()
        .map(|(name, mut entries)| {
            entries.sort_by_key(|(id, _)| *id);
            let sync = reg_sync.get(&name).copied().unwrap_or(false);
            (name, Registry { sync, entries })
        })
        .collect();

    Ok(Dump {
        format: FORMAT_PER_MOD,
        game: Game { version },
        registries,
        blocks: blocks_map,
        items: items_map,
        entities: entities_map,
        tags: resolved_tags,
        processing,
        recipes,
        server_configs,
        loot_tables,
    })
}

/// A recipe of the dump's `recipes`, the way the server uses it.
pub(crate) enum ModdedRecipe {
    /// A vanilla serializer's recipe: the JSON its serializer wrote, which
    /// has no `type` of its own, and that serializer's id.
    Json {
        id: String,
        serializer: String,
        json: String,
    },
    /// A mod's own serializer: the client's bytes for `CUpdateRecipes`.
    Forwarded {
        id: String,
        serializer: String,
        payload: Box<[u8]>,
    },
}

fn other_recipes(dump: &Dump) -> Box<[ModdedRecipe]> {
    dump.recipes
        .iter()
        .filter_map(|recipe| {
            if let Some(json) = &recipe.json {
                return Some(ModdedRecipe::Json {
                    id: recipe.id.clone(),
                    serializer: recipe.serializer.clone(),
                    json: json.clone(),
                });
            }
            let payload = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                recipe.bytes.as_deref()?.as_bytes(),
            )
            .ok()?;
            Some(ModdedRecipe::Forwarded {
                id: recipe.id.clone(),
                serializer: recipe.serializer.clone(),
                payload: payload.into_boxed_slice(),
            })
        })
        .collect()
}

/// The dump's registry `name`, as id and name pairs.
fn entries<'a>(dump: &'a Dump, name: &str) -> Result<&'a [(u32, String)], String> {
    dump.registries
        .get(name)
        .map(|registry| registry.entries.as_slice())
        .ok_or_else(|| format!("dump has no {name} registry"))
}

fn ids_of<'a>(dump: &'a Dump, name: &str) -> Result<HashMap<&'a str, u32>, String> {
    Ok(entries(dump, name)?
        .iter()
        .map(|(id, name)| (name.as_str(), *id))
        .collect())
}

/// The mods the dump shows content of, in the order their first entries
/// appear: the namespace of every block, item and entity type.
fn namespaces(dump: &Dump) -> Box<[String]> {
    let mut found: Vec<String> = Vec::new();
    for name in ["minecraft:block", "minecraft:item", "minecraft:entity_type"]
        .into_iter()
        .filter_map(|registry| dump.registries.get(registry))
        .flat_map(|registry| registry.entries.iter().map(|(_, name)| name))
    {
        if let Some((namespace, _)) = name.split_once(':')
            && namespace != "minecraft"
            && !found.iter().any(|known: &String| known == namespace)
        {
            found.push(namespace.to_owned());
        }
    }
    found.into_boxed_slice()
}

/// The text, kept for as long as the server runs.
fn leaked(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// `namespace:path` of the vanilla namespace without its namespace, as the
/// server's tables name it.
fn bare(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Vanilla ids are fixed: a dump that disagrees with the server's tables
/// was made with another version of the game.
fn check_vanilla(dump: &Dump) -> Result<(), String> {
    let mut wrong: Vec<String> = Vec::new();
    for (id, name) in entries(dump, "minecraft:block")? {
        if let Some(id) = fitted(*id)
            && usize::from(id) < BlockId::COUNT as usize
        {
            let known = Block::from_id(BlockId::new_or_air(id));
            if known.name != bare(name) {
                wrong.push(format!(
                    "block {id} is {name} there and {} here",
                    known.name
                ));
            }
        }
    }
    for (id, name) in entries(dump, "minecraft:item")? {
        if let Some(id) = fitted(*id)
            && id < Item::COUNT
            && let Some(known) = Item::from_id(id)
            && known.registry_key != bare(name)
        {
            wrong.push(format!(
                "item {id} is {name} there and {} here",
                known.registry_key
            ));
        }
    }
    for (id, name) in entries(dump, "minecraft:entity_type")? {
        if let Some(id) = fitted(*id)
            && usize::from(id) < EntityType::ALL.len()
            && let Some(known) = EntityType::from_raw(id)
            && known.resource_name != bare(name)
        {
            wrong.push(format!(
                "entity type {id} is {name} there and {} here",
                known.resource_name
            ));
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} vanilla ids disagree with this server's, among them {}; \
             the dump is from another version of the game",
            wrong.len(),
            wrong[0]
        ))
    }
}

/// The dump's blocks past the vanilla ones, by their first state id.
type DumpBlocks<'a> = Vec<(&'a str, &'a DumpBlock)>;

/// The dump's blocks past the vanilla ones, by their first state id, and
/// how many come after them: the ones whose states would run past the last
/// state a world can hold, which stay unknown.
fn modded_blocks<'a>(
    dump: &'a Dump,
    block_ids: &HashMap<&str, u32>,
) -> Result<(DumpBlocks<'a>, usize), String> {
    let mut found: DumpBlocks<'_> = dump
        .blocks
        .iter()
        .filter(|(name, _)| {
            block_ids
                .get(name.as_str())
                .is_none_or(|id| *id >= u32::from(BlockId::COUNT))
        })
        .map(|(name, block)| (name.as_str(), block))
        .collect();
    found.sort_by_key(|(_, block)| block.base);
    // The mods' ids follow the vanilla ones without a gap, in the dump's
    // tables as in the client's registries.
    let vanilla_blocks = BlockId::COUNT as usize;
    let mut next_state = BlockStateId::COUNT;
    for (index, (name, block)) in found.iter().enumerate() {
        if block.base != next_state {
            return Err(format!(
                "the states of {name} start at {} where {next_state} was expected",
                block.base
            ));
        }
        let id = block_ids[name];
        let next_block = vanilla_blocks + index;
        if id as usize != next_block {
            return Err(format!(
                "block {name} has id {id} where {next_block} was expected"
            ));
        }
        let Some(last) = block.base.checked_add(block.states.len() as u32) else {
            let unfitted = found.len() - index;
            let _rest = found.split_off(index);
            return Ok((found, unfitted));
        };
        if fitted(id).is_none() {
            let unfitted = found.len() - index;
            let _rest = found.split_off(index);
            return Ok((found, unfitted));
        }
        next_state = last;
    }
    Ok((found, 0))
}

fn blocks(
    dump: &Dump,
    block_ids: &HashMap<&str, u32>,
    types: &HashMap<&str, u32>,
    found: &DumpBlocks<'_>,
) -> Result<Blocks, String> {
    let item_ids = ids_of(dump, "minecraft:item")?;
    let mut shapes = Shapes::default();
    let mut built: Vec<&'static Block> = Vec::with_capacity(found.len());
    let mut states = Vec::new();
    let mut state_blocks = Vec::new();
    let mut props = Vec::new();
    for (name, dumped) in found {
        let id = fitted(block_ids[name]).unwrap_or(u16::MAX);
        if dumped.states.is_empty() {
            return Err(format!("block {name} has no states"));
        }
        let kind = dumped
            .block_entity
            .as_deref()
            .and_then(|kind| types.get(kind).copied())
            .and_then(fitted)
            .unwrap_or(u16::MAX);
        let blaze_heater = (*name == "create:blaze_burner")
            .then(|| types.get("create:blaze_heater").copied().and_then(fitted))
            .flatten()
            .unwrap_or(u16::MAX);
        let values: Vec<BlockState> = dumped
            .states
            .iter()
            .enumerate()
            .map(|(offset, state)| {
                let id = BlockStateId::new_or_air(dumped.base + offset as u32);
                state_of(
                    id,
                    state,
                    state_entity_type(state, kind, blaze_heater),
                    &mut shapes,
                )
            })
            .collect();
        let properties: Vec<&'static [(&'static str, &'static str)]> = dumped
            .states
            .iter()
            .map(|state| {
                let props: Box<[_]> = state
                    .props
                    .iter()
                    .map(|(name, value)| (leaked(name), leaked(value)))
                    .collect();
                if props.is_empty() {
                    &[]
                } else {
                    &*Box::leak(props)
                }
            })
            .collect();
        props.extend(properties);
        let states_of: &'static [BlockState] = Box::leak(values.into_boxed_slice());
        let owned: Vec<&'static BlockState> = states_of.iter().collect();
        let default = dumped
            .default
            .and_then(|default| {
                owned
                    .get(usize::try_from(default.saturating_sub(dumped.base)).unwrap_or(usize::MAX))
                    .copied()
            })
            .unwrap_or(owned[0]);
        let first = &dumped.states[0];
        built.push(&*Box::leak(Box::new(Block {
            id: BlockId::new_or_air(id),
            name: leaked(name),
            hardness: first.hardness,
            blast_resistance: dumped.resistance,
            map_color: first.map_color,
            slipperiness: first.friction,
            velocity_multiplier: 1.0,
            jump_velocity_multiplier: 1.0,
            item_id: item_ids
                .get(*name)
                .copied()
                .and_then(fitted)
                .unwrap_or(u16::MAX),
            default_state: default,
            states: states_of,
            property_slots: &[],
            flammable: (first.ignite > 0 || first.burn > 0).then_some(Flammable {
                spread_chance: first.ignite.min(u8::MAX as u16) as u8,
                burn_chance: first.burn.min(u8::MAX as u16) as u8,
            }),
            experience: None,
        })));
        states.extend(owned.iter().copied());
        state_blocks.extend(std::iter::repeat_n(BlockId::new_or_air(id), owned.len()));
    }
    let by_name: HashMap<&str, &Block> = built.iter().map(|block| (block.name, *block)).collect();
    let by_item = block_items(dump, &built, &by_name, &item_ids, fitted);
    Ok(Blocks {
        by_name,
        by_id: built,
        states,
        state_blocks,
        by_item,
        shapes: shapes.owned,
        props,
    })
}

/// `BlazeBurnerBlock.newBlockEntity` returns null for `blaze=none`, so the
/// dump records no block entity on its default state; only lit burner states
/// carry `create:blaze_heater`.
fn state_entity_type(state: &DumpState, default_kind: u16, blaze_heater: u16) -> u16 {
    if blaze_heater != u16::MAX
        && state
            .props
            .get("blaze")
            .is_some_and(|level| level != "none")
    {
        blaze_heater
    } else if state.props.get("entity").is_some_and(|v| v == "false")
        || state.props.get("turn").is_some_and(|v| v == "false")
    {
        u16::MAX
    } else {
        default_kind
    }
}

/// Items mapped to the blocks they place, including items whose name differs
/// from the block's (`placesBlock` from `BlockItem` or `OTHER_NAME_BLOCK_ITEMS`).
fn block_items(
    dump: &Dump,
    built: &[&'static Block],
    by_name: &HashMap<&str, &'static Block>,
    item_ids: &HashMap<&str, u32>,
    fitted: impl Fn(u32) -> Option<u16>,
) -> HashMap<u16, &'static Block> {
    let mut by_item: HashMap<u16, &'static Block> = built
        .iter()
        .filter(|block| block.item_id != u16::MAX)
        .map(|block| (block.item_id, *block))
        .collect();
    for (item_name, dumped) in &dump.items {
        if let Some(block_name) = dumped.places_block.as_deref()
            && let Some(item_id) = item_ids.get(item_name.as_str()).copied().and_then(&fitted)
            && let Some(block) = by_name.get(block_name)
        {
            by_item.insert(item_id, block);
        }
    }
    for (item, block) in OTHER_NAME_BLOCK_ITEMS {
        if let Some(item_id) = item_ids.get(item).copied().and_then(&fitted)
            && let Some(block) = by_name.get(block)
        {
            by_item.insert(item_id, block);
        }
    }
    by_item
}

/// A mod's items that place a block of another name: Create's empty blaze
/// burner places `create:blaze_burner` without a blaze in it, and Create's
/// vertical gearbox places `create:gearbox` on a horizontal axis.
const OTHER_NAME_BLOCK_ITEMS: [(&str, &str); 2] = [
    ("create:empty_blaze_burner", "create:blaze_burner"),
    ("create:vertical_gearbox", "create:gearbox"),
];

/// The dump's tags of the registry `registry`: each tag's id and the
/// entries in it, each id through `of`. Vanilla's own
/// tags are the server's already, except for the mods' entries in them:
/// those are kept, with the vanilla ids `vanilla` and below left out.
fn tags<T>(
    dump: &Dump,
    registry: &str,
    of: impl Fn(u16) -> T,
    vanilla: u16,
) -> Result<HashMap<&'static str, Box<[T]>>, String> {
    let Some(dumped) = dump.tags.get(registry) else {
        return Ok(HashMap::new());
    };
    let mut known: HashSet<&str> = HashSet::new();
    let mut tags = HashMap::with_capacity(dumped.len());
    for (tag, entries) in dumped {
        if !known.insert(tag.as_str()) {
            return Err(format!("dump lists the tag {tag} twice"));
        }
        let modded = |id: u32| id >= u32::from(vanilla);
        let kept: Box<[T]> = if tag.starts_with("minecraft:") {
            entries
                .iter()
                .filter(|id| modded(**id))
                .filter_map(|id| fitted(*id))
                .map(&of)
                .collect()
        } else {
            entries
                .iter()
                .filter_map(|id| fitted(*id))
                .map(&of)
                .collect()
        };
        if !kept.is_empty() {
            tags.insert(leaked(tag), kept);
        }
    }
    Ok(tags)
}

/// One state of a modded block, from what the game reported of it.
fn state_of(
    id: BlockStateId,
    dumped: &DumpState,
    entity_type: u16,
    shapes: &mut Shapes,
) -> BlockState {
    /// The side flags in dump order: down, up, north, south, west, east.
    const SIDES: [u8; 6] = [
        DOWN_SIDE_SOLID,
        UP_SIDE_SOLID,
        NORTH_SIDE_SOLID,
        SOUTH_SIDE_SOLID,
        WEST_SIDE_SOLID,
        EAST_SIDE_SOLID,
    ];
    let mut flags = 0;
    // A block that collides is not air to the server, whatever the client
    // calls it (Create's crushing wheel controller is air that collides).
    for (on, flag) in [
        (dumped.air && dumped.shape.is_empty(), IS_AIR),
        (dumped.burn > 0, BURNABLE),
        (dumped.tool_required, TOOL_REQUIRED),
        (dumped.skip.iter().any(|skip| *skip), SIDED_TRANSPARENCY),
        (dumped.replaceable, REPLACEABLE),
        (dumped.liquid, IS_LIQUID),
        (dumped.solid, IS_SOLID),
        // Vanilla `isRedstoneConductor` defaults to full collision cube && canOcclude;
        // non-occluding or partial blocks (chutes, funnels, glass, slabs) must not
        // conduct redstone or block chests below them.
        (dumped.full_cube && dumped.can_occlude, IS_SOLID_BLOCK),
        (dumped.full_cube, IS_FULL_CUBE),
        (dumped.random_tick, HAS_RANDOM_TICKS),
        (dumped.solid_render, IS_SOLID_RENDER),
        (dumped.can_occlude, CAN_OCCLUDE),
        (dumped.analog, HAS_ANALOG_OUTPUT_SIGNAL),
        (
            dumped.props.get("waterlogged").is_some_and(|v| v == "true"),
            IS_WATERLOGGED,
        ),
    ] {
        if on {
            flags |= flag;
        }
    }
    let mut sides = 0;
    for (index, side) in SIDES.iter().enumerate() {
        if dumped
            .sturdy
            .get(index)
            .copied()
            .unwrap_or(dumped.full_cube)
        {
            sides |= side;
        }
    }
    for (index, side) in [DOWN_CENTER_SOLID, UP_CENTER_SOLID].into_iter().enumerate() {
        if dumped
            .center_sturdy
            .get(index)
            .copied()
            .unwrap_or(dumped.full_cube)
        {
            sides |= side;
        }
    }
    BlockState {
        id,
        state_flags: flags,
        side_flags: sides,
        instrument: NoteblockInstrument::Harp,
        luminance: dumped.light,
        piston_behavior: match dumped.push.as_deref() {
            Some("destroy") => PistonBehavior::Destroy,
            Some("block") => PistonBehavior::Block,
            Some("ignore") => PistonBehavior::Ignore,
            Some("push_only") => PistonBehavior::PushOnly,
            _ => PistonBehavior::Normal,
        },
        hardness: dumped.hardness,
        collision_shapes: shapes.ids(&dumped.shape),
        outline_shapes: shapes.ids(&dumped.outline),
        opacity: dumped.opacity,
        block_entity_type: entity_type,
    }
}

/// The block entity types the mods add, named by their id past the vanilla
/// ones; empty where the dump has no type for an id.
fn block_entity_types(
    types: &HashMap<&str, u32>,
    blocks: &DumpBlocks<'_>,
) -> Result<Vec<&'static str>, String> {
    let vanilla = BLOCK_ENTITY_TYPES.len();
    let mut named: Vec<&'static str> = Vec::new();
    for (&kind, &id) in types {
        let Some(index) = usize::try_from(id)
            .ok()
            .and_then(|id| id.checked_sub(vanilla))
        else {
            continue;
        };
        if named.len() <= index {
            named.resize(index + 1, "");
        }
        if named[index].is_empty() {
            named[index] = leaked(kind);
        }
    }
    for (_, block) in blocks {
        let Some(kind) = block.block_entity.as_deref() else {
            continue;
        };
        let id = types
            .get(kind)
            .copied()
            .ok_or_else(|| format!("dump has no block entity type {kind}"))?;
        if usize::try_from(id)
            .ok()
            .and_then(|id| id.checked_sub(vanilla))
            .is_none()
        {
            return Err(format!("block entity type {kind} is a vanilla one here"));
        }
    }
    Ok(named)
}

fn items(dump: &Dump) -> Result<Items, String> {
    let vanilla = usize::from(Item::COUNT);
    let mut by_id: Vec<Option<&'static Item>> = Vec::new();
    let mut by_name = HashMap::new();
    for (id, name) in entries(dump, "minecraft:item")? {
        let Some(id) = fitted(*id).filter(|id| usize::from(*id) >= vanilla) else {
            continue;
        };
        let Some(dumped) = dump.items.get(name) else {
            return Err(format!("dump has no data for item {name}"));
        };
        let mut components: Vec<(DataComponent, &'static dyn DataComponentImpl)> = Vec::new();
        // Vanilla's items all say how high they stack, 64 included; a
        // stack without the component does not stack at all.
        components.push((
            DataComponent::MaxStackSize,
            Box::leak(
                MaxStackSizeImpl {
                    size: dumped.max_stack,
                }
                .to_dyn(),
            ),
        ));
        if let Some(max_damage) = dumped.max_damage {
            components.push((
                DataComponent::MaxDamage,
                Box::leak(MaxDamageImpl { max_damage }.to_dyn()),
            ));
        }
        if dumped.fire_resistant {
            components.push((
                DataComponent::DamageResistant,
                Box::leak(
                    DamageResistantImpl {
                        res_type: DamageResistantType::Fire,
                    }
                    .to_dyn(),
                ),
            ));
        }
        let mut remainder = dumped.crafting_remainder.as_deref();
        if let Some(food) = &dumped.food {
            components.push((
                DataComponent::Food,
                Box::leak(
                    FoodImpl {
                        nutrition: food.nutrition,
                        saturation: food.saturation,
                        can_always_eat: food.can_always_eat,
                    }
                    .to_dyn(),
                ),
            ));
            let is_drink = food
                .animation
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case("drink"));
            let animation = if is_drink {
                ConsumeAnimation::Drink
            } else {
                ConsumeAnimation::Eat
            };
            let sound_event = if is_drink {
                IdOr::Id(Sound::EntityGenericDrink)
            } else {
                IdOr::Id(Sound::EntityGenericEat)
            };
            let effects: Cow<'static, [ConsumeEffect]> = if food.effects.is_empty() {
                Cow::Borrowed(&[])
            } else {
                let built: Vec<ConsumeEffect> = food
                    .effects
                    .iter()
                    .map(|eff| {
                        let inst: &'static [StatusEffectInstance] =
                            Box::leak(Box::new([StatusEffectInstance {
                                effect_id: Cow::Borrowed(leaked(&eff.id)),
                                amplifier: eff.amplifier,
                                duration: eff.duration,
                                ambient: eff.ambient,
                                show_particles: eff.show_particles,
                                show_icon: eff.show_icon,
                            }]));
                        ConsumeEffect::ApplyEffects((Cow::Borrowed(inst), eff.probability))
                    })
                    .collect();
                Cow::Borrowed(Box::leak(built.into_boxed_slice()))
            };
            // `BuildersTeaItem.getUseDuration` overrides to 42 ticks (2.1s) and
            // returns `minecraft:glass_bottle` in `finishUsingItem`.
            let consume_seconds = if name == "create:builders_tea" {
                2.1
            } else {
                food.eat_seconds
            };
            components.push((
                DataComponent::Consumable,
                Box::leak(
                    ConsumableImpl {
                        consume_seconds,
                        animation,
                        sound_event,
                        consume_particles: !is_drink,
                        effects,
                    }
                    .to_dyn(),
                ),
            ));
            if let Some(conv) = food.converts_to.as_deref() {
                remainder = Some(conv);
            } else if name == "create:builders_tea" {
                remainder = Some("minecraft:glass_bottle");
            }
        }
        if let Some(rem) = remainder {
            components.push((
                DataComponent::UseRemainder,
                Box::leak(
                    UseRemainderImpl {
                        remainder: Some(Cow::Borrowed(leaked(rem))),
                    }
                    .to_dyn(),
                ),
            ));
        }
        attach_create_item_defaults(name, &mut components);
        let item: &'static Item = &*Box::leak(Box::new(Item {
            id,
            registry_key: leaked(name),
            components: Box::leak(components.into_boxed_slice()),
        }));
        while by_id.len() < usize::from(id) - vanilla + 1 {
            by_id.push(None);
        }
        by_id[usize::from(id) - vanilla] = Some(item);
        by_name.insert(item.registry_key, item);
    }
    Ok(Items { by_id, by_name })
}

struct CreateArmorSpec {
    slot: &'static EquipmentSlot,
    mod_slot: AttributeModifierSlot,
    mod_id: &'static str,
    equip_sound: Sound,
    armor: f64,
    toughness: f64,
    kb_res: f64,
    damage_on_hurt: bool,
}

const fn create_armor_spec(name: &str) -> Option<CreateArmorSpec> {
    match name.as_bytes() {
        b"create:copper_diving_helmet" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::HEAD,
            mod_slot: AttributeModifierSlot::Head,
            mod_id: "minecraft:armor.helmet",
            equip_sound: Sound::ItemArmorEquipGeneric,
            armor: 2.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:copper_backtank" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::CHEST,
            mod_slot: AttributeModifierSlot::Chest,
            mod_id: "minecraft:armor.chestplate",
            equip_sound: Sound::ItemArmorEquipGeneric,
            armor: 4.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:copper_diving_boots" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::FEET,
            mod_slot: AttributeModifierSlot::Feet,
            mod_id: "minecraft:armor.boots",
            equip_sound: Sound::ItemArmorEquipGeneric,
            armor: 1.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:netherite_diving_helmet" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::HEAD,
            mod_slot: AttributeModifierSlot::Head,
            mod_id: "minecraft:armor.helmet",
            equip_sound: Sound::ItemArmorEquipNetherite,
            armor: 3.0,
            toughness: 3.0,
            kb_res: 0.1,
            damage_on_hurt: true,
        }),
        b"create:netherite_backtank" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::CHEST,
            mod_slot: AttributeModifierSlot::Chest,
            mod_id: "minecraft:armor.chestplate",
            equip_sound: Sound::ItemArmorEquipNetherite,
            armor: 8.0,
            toughness: 3.0,
            kb_res: 0.1,
            damage_on_hurt: true,
        }),
        b"create:netherite_diving_boots" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::FEET,
            mod_slot: AttributeModifierSlot::Feet,
            mod_id: "minecraft:armor.boots",
            equip_sound: Sound::ItemArmorEquipNetherite,
            armor: 3.0,
            toughness: 3.0,
            kb_res: 0.1,
            damage_on_hurt: true,
        }),
        b"create:cardboard_helmet" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::HEAD,
            mod_slot: AttributeModifierSlot::Head,
            mod_id: "minecraft:armor.helmet",
            equip_sound: Sound::ItemArmorEquipLeather,
            armor: 1.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:cardboard_chestplate" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::CHEST,
            mod_slot: AttributeModifierSlot::Chest,
            mod_id: "minecraft:armor.chestplate",
            equip_sound: Sound::ItemArmorEquipLeather,
            armor: 1.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:cardboard_leggings" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::LEGS,
            mod_slot: AttributeModifierSlot::Legs,
            mod_id: "minecraft:armor.leggings",
            equip_sound: Sound::ItemArmorEquipLeather,
            armor: 1.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:cardboard_boots" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::FEET,
            mod_slot: AttributeModifierSlot::Feet,
            mod_id: "minecraft:armor.boots",
            equip_sound: Sound::ItemArmorEquipLeather,
            armor: 1.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: true,
        }),
        b"create:goggles" => Some(CreateArmorSpec {
            slot: &EquipmentSlot::HEAD,
            mod_slot: AttributeModifierSlot::Head,
            mod_id: "create:goggles",
            equip_sound: Sound::ItemArmorEquipGeneric,
            armor: 0.0,
            toughness: 0.0,
            kb_res: 0.0,
            damage_on_hurt: false,
        }),
        _ => None,
    }
}

/// Attaches Create 6.0.10 armor `EquippableImpl`/`AttributeModifiersImpl` and
/// furnace `CookingFuelImpl` components that the 1.21.1 registry dump does not
/// serialize directly.
fn attach_create_item_defaults(
    name: &str,
    components: &mut Vec<(DataComponent, &'static dyn DataComponentImpl)>,
) {
    if let Some(spec) = create_armor_spec(name) {
        components.push((
            DataComponent::Equippable,
            Box::leak(
                EquippableImpl {
                    slot: spec.slot,
                    equip_sound: IdOr::Id(spec.equip_sound),
                    asset_id: None,
                    camera_overlay: None,
                    allowed_entities: None,
                    dispensable: true,
                    swappable: true,
                    damage_on_hurt: spec.damage_on_hurt,
                    equip_on_interact: false,
                    can_be_sheared: false,
                    shearing_sound: IdOr::Id(Sound::EntitySheepShear),
                }
                .to_dyn(),
            ),
        ));
        let mut mods_vec = Vec::new();
        if spec.armor > 0.0 {
            mods_vec.push(Modifier {
                r#type: &Attributes::GENERIC_ARMOR,
                id: spec.mod_id,
                amount: spec.armor,
                operation: Operation::AddValue,
                slot: spec.mod_slot.clone(),
            });
        }
        if spec.toughness > 0.0 {
            mods_vec.push(Modifier {
                r#type: &Attributes::GENERIC_ARMOR_TOUGHNESS,
                id: spec.mod_id,
                amount: spec.toughness,
                operation: Operation::AddValue,
                slot: spec.mod_slot.clone(),
            });
        }
        if spec.kb_res > 0.0 {
            mods_vec.push(Modifier {
                r#type: &Attributes::GENERIC_KNOCKBACK_RESISTANCE,
                id: spec.mod_id,
                amount: spec.kb_res,
                operation: Operation::AddValue,
                slot: spec.mod_slot,
            });
        }
        if !mods_vec.is_empty() {
            components.push((
                DataComponent::AttributeModifiers,
                Box::leak(
                    AttributeModifiersImpl {
                        attribute_modifiers: Cow::Borrowed(Box::leak(mods_vec.into_boxed_slice())),
                    }
                    .to_dyn(),
                ),
            ));
        }
    }

    // Create 6.0.10 furnace burn times (`AllItems.java`).
    let burn_ticks: Option<i32> = match name {
        "create:blaze_cake" => Some(6400),
        "create:creative_blaze_cake" => Some(i32::MAX),
        "create:cardboard"
        | "create:cardboard_sword"
        | "create:cardboard_helmet"
        | "create:cardboard_chestplate"
        | "create:cardboard_leggings"
        | "create:cardboard_boots" => Some(1000),
        _ => None,
    };
    if let Some(ticks) = burn_ticks {
        components.push((
            DataComponent::CookingFuel,
            Box::leak(
                CookingFuelImpl {
                    burn_time: IntProvider::Inline(ticks),
                    speed_multiplier: FloatProvider::Inline(1.0),
                }
                .to_dyn(),
            ),
        ));
    }
}

/// The dump's processing recipes, their items and fluids resolved against
/// vanilla's and the modded ones (including `create:filling` and
/// `create:emptying` decoded directly from raw recipe bytes).
fn processing(dump: &Dump, items: &Items) -> Result<Vec<ProcessingRecipe>, String> {
    let item_of = |recipe: &DumpRecipe, name: &str| {
        items
            .by_name
            .get(name)
            .copied()
            .or_else(|| Item::from_registry_key(name))
            .ok_or_else(|| format!("recipe {} names item {name} the dump has no", recipe.id))
    };
    let fluid_names = fluid_registry_names(dump);
    let mut recipes = Vec::with_capacity(dump.processing.len() + 16);
    for dumped in &dump.processing {
        let mut ingredients = Vec::with_capacity(dumped.ingredients.len());
        for slot in &dumped.ingredients {
            let mut items = Vec::with_capacity(slot.len());
            for name in slot {
                items.push(item_of(dumped, name)?);
            }
            ingredients.push(items.into_boxed_slice());
        }
        let mut results = Vec::with_capacity(dumped.results.len());
        for result in &dumped.results {
            results.push((
                ItemStack::new(result.count, item_of(dumped, &result.item)?),
                result.chance,
            ));
        }
        let extras = processing_extras(
            dump,
            &dumped.kind,
            &dumped.id,
            results.is_empty(),
            &fluid_names,
        );
        recipes.push(ProcessingRecipe {
            id: leaked(&dumped.id),
            kind: leaked(&dumped.kind),
            ingredients: ingredients.into_boxed_slice(),
            fluid_ingredients: extras.fluid_ingredients.into_boxed_slice(),
            results: results.into_boxed_slice(),
            fluid_results: extras.fluid_results.into_boxed_slice(),
            time: dumped.time,
            heat: dumped.heat.map_or(extras.heat, heat_condition),
            has_fluids: extras.has_fluids,
            keep_held_item: extras.keep_held_item,
        });
    }
    // Also decode `create:filling` and `create:emptying` directly from raw bytes.
    let item_by_id = |id: u32| -> Option<&'static Item> {
        let id = u16::try_from(id).ok()?;
        if id < Item::COUNT {
            Item::from_id(id)
        } else {
            items
                .by_id
                .get(usize::from(id - Item::COUNT))
                .copied()
                .flatten()
        }
    };
    for entry in &dump.recipes {
        if !matches!(
            entry.serializer.as_str(),
            "create:filling"
                | "create:emptying"
                | "createaddition:rolling"
                | "createaddition:charging"
                | "createaddition:liquid_burning"
                | "create_enchantment_industry:grinding"
        ) {
            continue;
        }
        if recipes.iter().any(|r| r.id == entry.id.as_str()) {
            continue;
        }
        let Some(raw) = entry.bytes.as_deref().and_then(|b64| {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.as_bytes()).ok()
        }) else {
            continue;
        };
        if let Some(decoded) = decode_full_processing(
            &entry.id,
            &entry.serializer,
            &raw,
            &item_by_id,
            &fluid_names,
        ) {
            recipes.push(decoded);
        }
    }
    Ok(recipes)
}

fn fluid_registry_names(dump: &Dump) -> HashMap<u32, &'static str> {
    dump.registries
        .get("minecraft:fluid")
        .map(|reg| {
            reg.entries
                .iter()
                .map(|(id, name)| (*id, leaked(name)))
                .collect()
        })
        .unwrap_or_default()
}

struct ProcessingExtras {
    heat: HeatCondition,
    has_fluids: bool,
    keep_held_item: bool,
    fluid_ingredients: Vec<FluidIngredient>,
    fluid_results: Vec<FluidResult>,
}

const fn heat_condition(heat: u8) -> HeatCondition {
    match heat {
        1 => HeatCondition::Heated,
        2 => HeatCondition::Superheated,
        _ => HeatCondition::None,
    }
}

/// Reads the fields a format-4 dump's typed processing entry leaves out:
/// `HeatCondition`, fluid ingredients/results for basin recipes, and
/// `keep_held_item` for deploying / item application recipes.
fn processing_extras(
    dump: &Dump,
    kind: &str,
    id: &str,
    empty_item_results: bool,
    fluid_names: &HashMap<u32, &'static str>,
) -> ProcessingExtras {
    let raw_bytes = |id: &str| {
        dump.recipes
            .iter()
            .find(|recipe| recipe.id == id)
            .and_then(|recipe| recipe.bytes.as_deref())
            .and_then(|raw| {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, raw.as_bytes())
                    .ok()
            })
    };
    if matches!(kind, "create:deploying" | "create:item_application") {
        let keep = raw_bytes(id).and_then(|bytes| bytes.last().copied()) == Some(1);
        return ProcessingExtras {
            heat: HeatCondition::None,
            has_fluids: false,
            keep_held_item: keep,
            fluid_ingredients: Vec::new(),
            fluid_results: Vec::new(),
        };
    }
    if !matches!(
        kind,
        "create:mixing"
            | "create:compacting"
            | "create:filling"
            | "create:emptying"
            | "create_enchantment_industry:grinding"
            | "createaddition:liquid_burning"
    ) {
        return ProcessingExtras {
            heat: HeatCondition::None,
            has_fluids: false,
            keep_held_item: false,
            fluid_ingredients: Vec::new(),
            fluid_results: Vec::new(),
        };
    }
    let Some(bytes) = raw_bytes(id) else {
        return ProcessingExtras {
            heat: HeatCondition::None,
            has_fluids: empty_item_results,
            keep_held_item: false,
            fluid_ingredients: Vec::new(),
            fluid_results: Vec::new(),
        };
    };
    let heat = heat_condition(bytes.last().copied().unwrap_or(0));
    let (fluid_ingredients, fluid_results) =
        decode_processing_fluids(&bytes, fluid_names).unwrap_or_default();
    let has_fluids =
        !fluid_ingredients.is_empty() || !fluid_results.is_empty() || empty_item_results;
    ProcessingExtras {
        heat,
        has_fluids,
        keep_held_item: false,
        fluid_ingredients,
        fluid_results,
    }
}

/// The most entries a recipe list may hold: Create's widest recipe is far below.
const MAX_RECIPE_LIST: u32 = 64;

/// `FluidIngredient.decode`: a non-negative count of `FluidStack`s, or `-1`
/// followed by the `neoforge:fluid_ingredient_type` dispatch (`type` varint,
/// then the type's NBT). Returns the fluid names the ingredient accepts.
fn read_fluid_ingredient(
    bytes: &[u8],
    at: &mut usize,
    fluid_names: &HashMap<u32, &'static str>,
) -> Option<Vec<&'static str>> {
    let size = read_varint(bytes, at)?;
    if size == u32::MAX {
        // `ByteBufCodecs.registry`: the ingredient type's registry id.
        let kind = read_varint(bytes, at)?;
        let nbt = read_nbt_blob(bytes, at)?;
        return match kind {
            // `neoforge:single` / `neoforge:components`: `{ fluid: "id", ... }`.
            0 | 4 => {
                let name = nbt.get_string("fluid")?;
                fluid_names
                    .values()
                    .copied()
                    .find(|f| *f == name)
                    .map(|f| vec![f])
            }
            // `neoforge:tag`: `{ tag: "ns:path" }`. The dump carries no fluid
            // tags, so Create's three `c:` fluid tags are listed here.
            1 => {
                let tag = nbt.get_string("tag")?;
                let members: &[&str] = match tag {
                    "c:honey" => &["create:honey", "create:flowing_honey"],
                    "c:chocolate" => &["create:chocolate", "create:flowing_chocolate"],
                    "c:milk" => &["minecraft:milk", "minecraft:flowing_milk"],
                    "c:experience" => &[
                        "create_enchantment_industry:experience",
                        "create_enchantment_industry:flowing_experience",
                    ],
                    "c:plantoil" => &["createaddition:seed_oil", "createaddition:flowing_seed_oil"],
                    "c:biofuel" => &[
                        "createaddition:bioethanol",
                        "createaddition:flowing_bioethanol",
                    ],
                    _ => &[],
                };
                Some(
                    members
                        .iter()
                        .filter_map(|m| fluid_names.values().copied().find(|f| *f == *m))
                        .collect(),
                )
            }
            _ => Some(Vec::new()),
        };
    }
    if size > MAX_RECIPE_LIST {
        return None;
    }
    let mut fluids = Vec::with_capacity(size as usize);
    for _ in 0..size {
        // `FluidStack.OPTIONAL_STREAM_CODEC`: amount, then the fluid holder.
        let amount = read_varint(bytes, at)?;
        let fluid_id = read_varint(bytes, at)?;
        let added = read_varint(bytes, at)?;
        let removed = read_varint(bytes, at)?;
        if added != 0 || removed != 0 || amount == 0 {
            continue;
        }
        if let Some(&name) = fluid_names.get(&fluid_id) {
            fluids.push(name);
        }
    }
    Some(fluids)
}

/// `ByteBufCodecs.COMPOUND_TAG`: a varint byte length, then raw unnamed NBT.
fn read_nbt_blob(bytes: &[u8], at: &mut usize) -> Option<NbtCompound> {
    let len = usize::try_from(read_varint(bytes, at)?).ok()?;
    if len > 64 * 1024 {
        return None;
    }
    let end = at.checked_add(len)?;
    let blob = bytes.get(*at..end)?;
    let mut cursor = std::io::Cursor::new(blob);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    let doc = pumpkin_nbt::Nbt::read_unnamed(&mut reader).ok()?;
    *at = end;
    Some(doc.root_tag)
}

/// Decodes fluid ingredients and fluid results from `ProcessingRecipeParams` bytes.
fn decode_processing_fluids(
    bytes: &[u8],
    fluid_names: &HashMap<u32, &'static str>,
) -> Option<(Vec<FluidIngredient>, Vec<FluidResult>)> {
    let mut at = 0;
    // Skip NonNullList<Ingredient>.
    let item_ings = read_varint(bytes, &mut at)?;
    if item_ings > MAX_RECIPE_LIST {
        return None;
    }
    for _ in 0..item_ings {
        let stacks = read_varint(bytes, &mut at)?;
        if stacks > MAX_RECIPE_LIST {
            return None;
        }
        for _ in 0..stacks {
            let _count = read_varint(bytes, &mut at)?;
            let _item = read_varint(bytes, &mut at)?;
            let added = read_varint(bytes, &mut at)?;
            let removed = read_varint(bytes, &mut at)?;
            if added != 0 || removed != 0 {
                return None;
            }
        }
    }
    // Read NonNullList<SizedFluidIngredient>.
    let fluid_ings_count = read_varint(bytes, &mut at)?;
    if fluid_ings_count > MAX_RECIPE_LIST {
        return None;
    }
    let mut fluid_ingredients = Vec::with_capacity(fluid_ings_count as usize);
    for _ in 0..fluid_ings_count {
        let fluids = read_fluid_ingredient(bytes, &mut at, fluid_names)?;
        let amount = i32::try_from(read_varint(bytes, &mut at)?).ok()?;
        fluid_ingredients.push(FluidIngredient {
            fluids: fluids.into_boxed_slice(),
            amount,
        });
    }
    // Skip NonNullList<ProcessingOutput>.
    let item_outs = read_varint(bytes, &mut at)?;
    if item_outs > MAX_RECIPE_LIST {
        return None;
    }
    for _ in 0..item_outs {
        let _item = read_varint(bytes, &mut at)?;
        let added = read_varint(bytes, &mut at)?;
        let removed = read_varint(bytes, &mut at)?;
        if added != 0 || removed != 0 {
            return None;
        }
        let _has_compat = *bytes.get(at)?;
        at += 1;
        let _count = read_varint(bytes, &mut at)?;
        let _has_compat2 = *bytes.get(at)?;
        at += 1;
        let _has_chance_tag = *bytes.get(at)?;
        at += 1;
        at = at.checked_add(4)?; // float chance
        if at > bytes.len() {
            return None;
        }
    }
    let fluid_results = read_fluid_results(bytes, &mut at, fluid_names)?;
    Some((fluid_ingredients, fluid_results))
}

/// `NonNullList<FluidStack>`: `amount`, then the fluid holder and an empty
/// component patch (`added`/`removed` counts).
fn read_fluid_results(
    bytes: &[u8],
    at: &mut usize,
    fluid_names: &HashMap<u32, &'static str>,
) -> Option<Vec<FluidResult>> {
    let count = read_varint(bytes, at)?;
    if count > MAX_RECIPE_LIST {
        return None;
    }
    let mut results = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let amount = i32::try_from(read_varint(bytes, at)?).ok()?;
        if amount == 0 {
            continue;
        }
        let fluid_id = read_varint(bytes, at)?;
        let added = read_varint(bytes, at)?;
        let removed = read_varint(bytes, at)?;
        if added != 0 || removed != 0 {
            return None;
        }
        if let Some(&name) = fluid_names.get(&fluid_id) {
            results.push(FluidResult { id: name, amount });
        }
    }
    Some(results)
}

/// Decodes a `ProcessingRecipe` from raw `ProcessingRecipeParams` bytes at `at`.
fn read_processing_recipe_at(
    id: &str,
    kind: &str,
    bytes: &[u8],
    at: &mut usize,
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
    fluid_names: &HashMap<u32, &'static str>,
) -> Option<ProcessingRecipe> {
    let item_ings_count = read_varint(bytes, at)?;
    if item_ings_count > MAX_RECIPE_LIST {
        return None;
    }
    let mut ingredients = Vec::with_capacity(item_ings_count as usize);
    for _ in 0..item_ings_count {
        ingredients.push(read_item_ingredient(bytes, at, item_by_id)?.into_boxed_slice());
    }
    let fluid_ings_count = read_varint(bytes, at)?;
    if fluid_ings_count > MAX_RECIPE_LIST {
        return None;
    }
    let mut fluid_ingredients = Vec::with_capacity(fluid_ings_count as usize);
    for _ in 0..fluid_ings_count {
        let fluids = read_fluid_ingredient(bytes, at, fluid_names)?;
        let amount = i32::try_from(read_varint(bytes, at)?).ok()?;
        fluid_ingredients.push(FluidIngredient {
            fluids: fluids.into_boxed_slice(),
            amount,
        });
    }
    let item_outs_count = read_varint(bytes, at)?;
    if item_outs_count > MAX_RECIPE_LIST {
        return None;
    }
    let mut results = Vec::with_capacity(item_outs_count as usize);
    for _ in 0..item_outs_count {
        results.push(read_processing_output(bytes, at, item_by_id)?);
    }
    let fluid_results = read_fluid_results(bytes, at, fluid_names)?;
    let mut time = read_varint(bytes, at)?;
    let mut heat = heat_condition(u8::try_from(read_varint(bytes, at)?).unwrap_or(0));
    let mut keep_held_item = false;
    if matches!(kind, "create:deploying" | "create:item_application") {
        keep_held_item = *bytes.get(*at)? != 0;
        *at += 1;
    } else if kind == "createaddition:charging"
        && let Some(energy_bytes) = bytes.get(*at..*at + 4)
        && let Ok(arr) = <[u8; 4]>::try_from(energy_bytes)
    {
        let energy = i32::from_be_bytes(arr);
        if energy > 0 {
            time = energy as u32;
        }
        *at += 4;
    } else if kind == "createaddition:liquid_burning"
        && let Some(burn_bytes) = bytes.get(*at..*at + 4)
        && let Ok(arr) = <[u8; 4]>::try_from(burn_bytes)
    {
        let burn_time = i32::from_be_bytes(arr);
        if burn_time > 0 {
            time = burn_time as u32;
        }
        if bytes.get(*at + 4).copied() == Some(1) {
            heat = HeatCondition::Superheated;
        }
        *at = (*at + 5).min(bytes.len());
    }
    let has_fluids = !fluid_ingredients.is_empty() || !fluid_results.is_empty();
    Some(ProcessingRecipe {
        id: leaked(id),
        kind: leaked(kind),
        ingredients: ingredients.into_boxed_slice(),
        fluid_ingredients: fluid_ingredients.into_boxed_slice(),
        results: results.into_boxed_slice(),
        fluid_results: fluid_results.into_boxed_slice(),
        time,
        heat,
        has_fluids,
        keep_held_item,
    })
}

fn read_item_ingredient(
    bytes: &[u8],
    at: &mut usize,
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
) -> Option<Vec<&'static Item>> {
    let stacks = read_varint(bytes, at)?;
    if stacks > MAX_RECIPE_LIST {
        return None;
    }
    let mut choices = Vec::with_capacity(stacks as usize);
    for _ in 0..stacks {
        let count = read_varint(bytes, at)?;
        if count == 0 {
            continue;
        }
        let item_id = read_varint(bytes, at)?;
        let added = read_varint(bytes, at)?;
        let removed = read_varint(bytes, at)?;
        if added != 0 || removed != 0 {
            return None;
        }
        choices.push(item_by_id(item_id)?);
    }
    Some(choices)
}

fn read_processing_output(
    bytes: &[u8],
    at: &mut usize,
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
) -> Option<(ItemStack, f32)> {
    let item_id = read_varint(bytes, at)?;
    let added = read_varint(bytes, at)?;
    let removed = read_varint(bytes, at)?;
    if added != 0 || removed != 0 {
        return None;
    }
    let _pad0 = *bytes.get(*at)?;
    *at += 1;
    let count = u8::try_from(read_varint(bytes, at)?).ok()?;
    let _pad1 = *bytes.get(*at)?;
    *at += 1;
    let _pad2 = *bytes.get(*at)?;
    *at += 1;
    let chance_bytes: [u8; 4] = bytes.get(*at..*at + 4)?.try_into().ok()?;
    *at += 4;
    let chance = f32::from_be_bytes(chance_bytes);
    Some((ItemStack::new(count, item_by_id(item_id)?), chance))
}

/// Decodes a complete `ProcessingRecipe` (`create:filling` / `create:emptying`)
/// from raw `ProcessingRecipeParams` network bytes.
fn decode_full_processing(
    id: &str,
    kind: &str,
    bytes: &[u8],
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
    fluid_names: &HashMap<u32, &'static str>,
) -> Option<ProcessingRecipe> {
    let mut at = 0;
    read_processing_recipe_at(id, kind, bytes, &mut at, item_by_id, fluid_names)
}

/// Decodes Create's `create:sequenced_assembly` recipes from the dump's raw
/// `SequencedAssemblyRecipeSerializer.STREAM_CODEC` bytes.
fn sequenced_assembly(dump: &Dump, items: &Items) -> Vec<SequencedAssemblyRecipe> {
    let item_by_id = |id: u32| -> Option<&'static Item> {
        let id = u16::try_from(id).ok()?;
        if id < Item::COUNT {
            Item::from_id(id)
        } else {
            items
                .by_id
                .get(usize::from(id - Item::COUNT))
                .copied()
                .flatten()
        }
    };
    let fluid_names: HashMap<u32, &'static str> = dump
        .registries
        .get("minecraft:fluid")
        .map(|reg| {
            reg.entries
                .iter()
                .map(|(id, name)| (*id, leaked(name)))
                .collect()
        })
        .unwrap_or_default();
    let serializer_names: HashMap<u32, &'static str> = dump
        .registries
        .get("minecraft:recipe_serializer")
        .map(|reg| {
            reg.entries
                .iter()
                .map(|(id, name)| (*id, leaked(name)))
                .collect()
        })
        .unwrap_or_default();

    let mut recipes = Vec::new();
    for entry in &dump.recipes {
        if entry.serializer != "create:sequenced_assembly" {
            continue;
        }
        let Some(raw) = entry.bytes.as_deref().and_then(|b64| {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.as_bytes()).ok()
        }) else {
            continue;
        };
        if let Some(decoded) = decode_sequenced_assembly(
            &entry.id,
            &raw,
            &item_by_id,
            &fluid_names,
            &serializer_names,
        ) {
            recipes.push(decoded);
        }
    }
    recipes
}

fn decode_sequenced_assembly(
    id: &str,
    bytes: &[u8],
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
    fluid_names: &HashMap<u32, &'static str>,
    serializer_names: &HashMap<u32, &'static str>,
) -> Option<SequencedAssemblyRecipe> {
    let mut at = 0;
    let ingredient = read_item_ingredient(bytes, &mut at, item_by_id)?;
    let seq_len = read_varint(bytes, &mut at)?;
    if seq_len == 0 || seq_len > MAX_RECIPE_LIST {
        return None;
    }
    let mut sequence = Vec::with_capacity(seq_len as usize);
    for _ in 0..seq_len {
        let ser_id = read_varint(bytes, &mut at)?;
        let kind = *serializer_names.get(&ser_id)?;
        let step = read_processing_recipe_at(id, kind, bytes, &mut at, item_by_id, fluid_names)?;
        sequence.push(step);
    }
    let res_len = read_varint(bytes, &mut at)?;
    if res_len > MAX_RECIPE_LIST {
        return None;
    }
    let mut results = Vec::with_capacity(res_len as usize);
    for _ in 0..res_len {
        results.push(read_processing_output(bytes, &mut at, item_by_id)?);
    }
    let (transitional_item, _) = read_processing_output(bytes, &mut at, item_by_id)?;
    let loops = read_varint(bytes, &mut at)?.max(1);
    Some(SequencedAssemblyRecipe {
        id: leaked(id),
        ingredient: ingredient.into_boxed_slice(),
        transitional_item,
        sequence: sequence.into_boxed_slice(),
        results: results.into_boxed_slice(),
        loops,
    })
}

/// Decodes Create's `create:mechanical_crafting` recipes from the dump's raw
/// network bytes (`ShapedRecipe.Serializer.STREAM_CODEC` + `accept_mirrored`).
fn mechanical_crafting(dump: &Dump, items: &Items) -> Vec<MechanicalCraftingRecipe> {
    let item_by_id = |id: u32| -> Option<&'static Item> {
        let id = u16::try_from(id).ok()?;
        if id < Item::COUNT {
            Item::from_id(id)
        } else {
            items
                .by_id
                .get(usize::from(id - Item::COUNT))
                .copied()
                .flatten()
        }
    };
    let mut recipes = Vec::new();
    for entry in &dump.recipes {
        if entry.serializer != "create:mechanical_crafting" {
            continue;
        }
        let Some(raw) = entry.bytes.as_deref().and_then(|b64| {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.as_bytes()).ok()
        }) else {
            continue;
        };
        if let Some(decoded) = decode_mechanical_crafting(&entry.id, &raw, &item_by_id) {
            recipes.push(decoded);
        }
    }
    recipes
}

fn decode_mechanical_crafting(
    id: &str,
    bytes: &[u8],
    item_by_id: &impl Fn(u32) -> Option<&'static Item>,
) -> Option<MechanicalCraftingRecipe> {
    let mut at = 0;
    // group string + category varint
    let group_len = usize::try_from(read_varint(bytes, &mut at)?).ok()?;
    at = at.checked_add(group_len)?;
    if at > bytes.len() {
        return None;
    }
    let _category = read_varint(bytes, &mut at)?;
    let width = usize::try_from(read_varint(bytes, &mut at)?).ok()?;
    let height = usize::try_from(read_varint(bytes, &mut at)?).ok()?;
    let slots = width.checked_mul(height)?;
    if slots == 0 || slots > 81 {
        return None;
    }
    let mut ingredients = Vec::with_capacity(slots);
    for _ in 0..slots {
        let count = usize::try_from(read_varint(bytes, &mut at)?).ok()?;
        let mut choices = Vec::with_capacity(count);
        for _ in 0..count {
            let stack_count = read_varint(bytes, &mut at)?;
            if stack_count == 0 {
                continue;
            }
            let item_id = read_varint(bytes, &mut at)?;
            let added = read_varint(bytes, &mut at)?;
            let removed = read_varint(bytes, &mut at)?;
            if added != 0 || removed != 0 {
                return None;
            }
            choices.push(item_by_id(item_id)?);
        }
        ingredients.push(choices.into_boxed_slice());
    }
    let res_count = u8::try_from(read_varint(bytes, &mut at)?).ok()?;
    let res_item = item_by_id(read_varint(bytes, &mut at)?)?;
    let added = read_varint(bytes, &mut at)?;
    let removed = read_varint(bytes, &mut at)?;
    if added != 0 || removed != 0 {
        return None;
    }
    let _show_notification = *bytes.get(at)?;
    at += 1;
    let accept_mirrored = *bytes.get(at)? != 0;
    at += 1;
    if at != bytes.len() {
        return None;
    }
    Some(MechanicalCraftingRecipe {
        id: leaked(id),
        width,
        height,
        ingredients: ingredients.into_boxed_slice(),
        result: ItemStack::new(res_count, res_item),
        accept_mirrored,
    })
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 35 {
            return None;
        }
    }
}

/// `minecraft:recipe_serializer` ids from the dump, so `CUpdateRecipes` can
/// sync Create's processing recipes using the client's exact serializer ids.
fn recipe_serializers(dump: &Dump) -> HashMap<&'static str, i32> {
    dump.registries
        .get("minecraft:recipe_serializer")
        .map(|registry| {
            registry
                .entries
                .iter()
                .filter_map(|(id, name)| i32::try_from(*id).ok().map(|id| (leaked(name), id)))
                .collect()
        })
        .unwrap_or_default()
}

/// The data component types the mods add, from `minecraft:data_component_type`
/// in the dump, each by the id the client's registry gives it.
fn data_component_types(dump: &Dump) -> DataComponentTypes {
    let mut types = DataComponentTypes::default();
    let Some(entries) = dump
        .registries
        .get("minecraft:data_component_type")
        .map(|registry| &registry.entries)
    else {
        return types;
    };
    for (id, name) in entries {
        if name.starts_with("minecraft:") {
            continue;
        }
        let Ok(id) = u16::try_from(*id) else {
            continue;
        };
        let name = leaked(name);
        if types.by_id.len() <= usize::from(id) {
            types.by_id.resize(usize::from(id) + 1, None);
        }
        types.by_id[usize::from(id)] = Some(name);
        types.by_name.insert(name, id);
    }
    types
}

/// Menu type ids from `minecraft:menu` in the dump (`create:package_port`, etc.).
fn menu_types(dump: &Dump) -> HashMap<&'static str, u16> {
    let mut types = HashMap::new();
    let Some(entries) = dump
        .registries
        .get("minecraft:menu")
        .map(|registry| &registry.entries)
    else {
        return types;
    };
    for (id, name) in entries {
        if name.starts_with("minecraft:") {
            continue;
        }
        if let Ok(id) = u16::try_from(*id) {
            types.insert(leaked(name), id);
        }
    }
    types
}

/// Serializer ids from `neoforge:entity_data_serializers` (`create:carriage_data`, etc.).
fn entity_data_serializers(dump: &Dump) -> HashMap<&'static str, u16> {
    let mut types = HashMap::new();
    let Some(entries) = dump
        .registries
        .get("neoforge:entity_data_serializers")
        .map(|registry| &registry.entries)
    else {
        return types;
    };
    for (id, name) in entries {
        if let Ok(id) = u16::try_from(*id) {
            types.insert(leaked(name), id);
        }
    }
    types
}

fn entities(dump: &Dump) -> Result<Entities, String> {
    let vanilla = EntityType::ALL.len();
    let mut by_id: Vec<Option<&'static EntityType>> = Vec::new();
    let mut by_name = HashMap::new();
    for (id, name) in entries(dump, "minecraft:entity_type")? {
        let Some(id) = fitted(*id).filter(|id| usize::from(*id) >= vanilla) else {
            continue;
        };
        let dumped = dump.entities.get(name).cloned().unwrap_or_default();
        let entity: &'static EntityType = &*Box::leak(Box::new(EntityType {
            id,
            attributes: &[],
            experience_reward: 0,
            hurt_sound: None,
            death_sound: None,
            attackable: None,
            // What the mod's mobs are and drop is the mod's to say; none
            // of them spawn from Pumpkin.
            mob: false,
            saveable: true,
            limit_per_chunk: 0,
            summonable: dumped.summon,
            fire_immune: dumped.fire_immune,
            category: match dumped.category.as_deref() {
                Some("monster") => &MobCategory::MONSTER,
                Some("creature") => &MobCategory::CREATURE,
                Some("ambient") => &MobCategory::AMBIENT,
                Some("axolotls") => &MobCategory::AXOLOTLS,
                Some("underground_water_creature") => &MobCategory::UNDERGROUND_WATER_CREATURE,
                Some("water_creature") => &MobCategory::WATER_CREATURE,
                Some("water_ambient") => &MobCategory::WATER_AMBIENT,
                _ => &MobCategory::MISC,
            },
            can_spawn_far_from_player: false,
            client_tracking_range: dumped.tracking,
            update_interval: dumped.interval,
            track_deltas: true,
            dimension: [dumped.width, dumped.height],
            eye_height: dumped.eye,
            spawn_dimensions_scale: 1.0,
            spawn_restriction: SpawnRestriction {
                location: SpawnLocation::Unrestricted,
                heightmap: HeightMap::MotionBlockingNoLeaves,
            },
            resource_name: leaked(name),
        }));
        while by_id.len() < usize::from(id) - vanilla + 1 {
            by_id.push(None);
        }
        by_id[usize::from(id) - vanilla] = Some(entity);
        by_name.insert(entity.resource_name, entity);
    }
    Ok(Entities { by_id, by_name })
}

/// The collision boxes of the mods' states: vanilla boxes keep their ids,
/// new ones follow past them.
#[derive(Default)]
struct Shapes {
    known: Option<HashMap<[u64; 6], u16>>,
    owned: Vec<BoundingBox>,
}

impl Shapes {
    fn ids(&mut self, boxes: &[[f64; 6]]) -> &'static [u16] {
        let known = self.known.get_or_insert_with(|| {
            COLLISION_SHAPES
                .iter()
                .enumerate()
                .map(|(id, shape)| (key(*shape), id as u16))
                .collect()
        });
        let ids = boxes
            .iter()
            .map(|boxed| {
                let shape = BoundingBox::new(
                    Vector3::new(boxed[0], boxed[1], boxed[2]),
                    Vector3::new(boxed[3], boxed[4], boxed[5]),
                );
                if let Some(id) = known.get(&key(shape)) {
                    return *id;
                }
                let id = (COLLISION_SHAPES.len() + self.owned.len()) as u16;
                self.owned.push(shape);
                known.insert(key(shape), id);
                id
            })
            .collect::<Vec<_>>();
        Box::leak(ids.into_boxed_slice())
    }
}

/// A box as bits, so equal boxes hash equal whatever their origin.
const fn key(shape: BoundingBox) -> [u64; 6] {
    [
        shape.min.x.to_bits(),
        shape.min.y.to_bits(),
        shape.min.z.to_bits(),
        shape.max.x.to_bits(),
        shape.max.y.to_bits(),
        shape.max.z.to_bits(),
    ]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pumpkin_data::tag::Taggable;
    use std::sync::OnceLock;

    /// The states of a block, each by its properties.
    type AeroStates = &'static [&'static [(&'static str, &'static str)]];

    /// What the aerodynamics need from the mods, after `test:slab`: blocks
    /// by the names the mods give them, each state by its properties.
    const AERO_BLOCKS: &[(&str, AeroStates)] = &[
        ("aeronautics:white_envelope", &[&[]]),
        ("aeronautics:adjustable_burner", &[&[]]),
        ("aeronautics:steam_vent", &[&[]]),
        ("aeronautics:levitite", &[&[]]),
        (
            "simulated:white_symmetric_sail",
            &[&[("axis", "x")], &[("axis", "y")], &[("axis", "z")]],
        ),
        (
            "create:white_sail",
            &[
                &[("facing", "north")],
                &[("facing", "south")],
                &[("facing", "west")],
                &[("facing", "east")],
                &[("facing", "up")],
                &[("facing", "down")],
            ],
        ),
        (
            "simulated:iron_handle",
            &[
                &[("facing", "north"), ("axis_along_first", "false")],
                &[("facing", "west"), ("axis_along_first", "true")],
                &[("facing", "down"), ("axis_along_first", "false")],
            ],
        ),
        (
            "simulated:spring",
            &[
                &[("facing", "north"), ("size", "medium")],
                &[("facing", "east"), ("size", "large")],
                &[("facing", "up"), ("size", "small")],
            ],
        ),
        (
            "simulated:velocity_sensor",
            &[
                &[
                    ("facing", "north"),
                    ("axis_along_first", "false"),
                    ("powered", "0"),
                ],
                &[
                    ("facing", "east"),
                    ("axis_along_first", "false"),
                    ("powered", "0"),
                ],
                &[
                    ("facing", "east"),
                    ("axis_along_first", "true"),
                    ("powered", "0"),
                ],
                &[
                    ("facing", "down"),
                    ("axis_along_first", "false"),
                    ("powered", "0"),
                ],
                &[
                    ("facing", "north"),
                    ("axis_along_first", "true"),
                    ("powered", "0"),
                ],
            ],
        ),
        (
            "simulated:gimbal_sensor",
            &[&[("axis", "x")], &[("axis", "z")]],
        ),
        (
            "simulated:redstone_magnet",
            &[
                &[("facing", "east"), ("powered", "true")],
                &[("facing", "west"), ("powered", "false")],
                &[("facing", "up"), ("powered", "true")],
            ],
        ),
        // Create's contraption blocks, after the ones the tags count.
        (
            "create:mechanical_saw",
            &[
                &[
                    ("facing", "up"),
                    ("axis_along_first", "true"),
                    ("flipped", "false"),
                ],
                &[
                    ("facing", "up"),
                    ("axis_along_first", "false"),
                    ("flipped", "true"),
                ],
                &[
                    ("facing", "up"),
                    ("axis_along_first", "true"),
                    ("flipped", "true"),
                ],
                &[
                    ("facing", "up"),
                    ("axis_along_first", "false"),
                    ("flipped", "false"),
                ],
                &[
                    ("facing", "north"),
                    ("axis_along_first", "true"),
                    ("flipped", "false"),
                ],
                &[
                    ("facing", "west"),
                    ("axis_along_first", "false"),
                    ("flipped", "false"),
                ],
            ],
        ),
        (
            "create:linear_chassis",
            &[
                &[
                    ("axis", "y"),
                    ("sticky_top", "true"),
                    ("sticky_bottom", "false"),
                ],
                &[
                    ("axis", "x"),
                    ("sticky_top", "false"),
                    ("sticky_bottom", "true"),
                ],
                &[
                    ("axis", "y"),
                    ("sticky_top", "false"),
                    ("sticky_bottom", "false"),
                ],
                &[
                    ("axis", "x"),
                    ("sticky_top", "true"),
                    ("sticky_bottom", "false"),
                ],
            ],
        ),
        (
            "create:radial_chassis",
            &[
                &[
                    ("axis", "y"),
                    ("sticky_north", "false"),
                    ("sticky_south", "false"),
                    ("sticky_east", "true"),
                    ("sticky_west", "false"),
                ],
                &[
                    ("axis", "y"),
                    ("sticky_north", "true"),
                    ("sticky_south", "false"),
                    ("sticky_east", "false"),
                    ("sticky_west", "false"),
                ],
                &[
                    ("axis", "y"),
                    ("sticky_north", "false"),
                    ("sticky_south", "true"),
                    ("sticky_east", "false"),
                    ("sticky_west", "false"),
                ],
                &[
                    ("axis", "x"),
                    ("sticky_north", "false"),
                    ("sticky_south", "false"),
                    ("sticky_east", "false"),
                    ("sticky_west", "false"),
                ],
            ],
        ),
        (
            "create:andesite_encased_cogwheel",
            &[
                &[
                    ("axis", "y"),
                    ("top_shaft", "true"),
                    ("bottom_shaft", "false"),
                ],
                &[
                    ("axis", "z"),
                    ("top_shaft", "false"),
                    ("bottom_shaft", "true"),
                ],
                &[
                    ("axis", "z"),
                    ("top_shaft", "true"),
                    ("bottom_shaft", "false"),
                ],
            ],
        ),
        (
            "simulated:rope_connector",
            &[
                &[("facing", "up"), ("axis_along_first", "true")],
                &[("facing", "down"), ("axis_along_first", "true")],
                &[("facing", "north"), ("axis_along_first", "true")],
                &[("facing", "south"), ("axis_along_first", "true")],
                &[("facing", "west"), ("axis_along_first", "true")],
                &[("facing", "east"), ("axis_along_first", "true")],
            ],
        ),
    ];

    /// A dump of one modded block, item and entity type over a stub of
    /// vanilla, with `state_offset` applied to the block's first state id,
    /// and with `aero` the blocks of [`AERO_BLOCKS`] after them.
    fn dump(state_offset: u16, vanilla_first_block: &str, aero: bool) -> serde_json::Value {
        let block = BlockId::COUNT;
        let state = BlockStateId::COUNT + u32::from(state_offset);
        let item = Item::COUNT;
        let entity = EntityType::ALL.len() as u16;
        let mut block_entries = vec![
            serde_json::json!([0, vanilla_first_block]),
            serde_json::json!([block, "test:slab"]),
        ];
        let mut blocks = serde_json::Map::new();
        blocks.insert(
            "minecraft:air".to_owned(),
            serde_json::json!({ "base": 0, "default": 0, "resistance": 0.0, "states": [ { "air": true } ] }),
        );
        blocks.insert(
            "test:slab".to_owned(),
            serde_json::json!({
                "base": state,
                "default": state,
                "blockEntity": "test:holder",
                "resistance": 3.5,
                "states": [
                    { "shape": [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]], "solid": true, "solidRender": true,
                      "fullCube": true, "canOcclude": true, "sturdy": [true, true, true, true, true, true],
                      "light": 3, "opacity": 15, "push": "normal", "hardness": 1.5, "mapColor": 8,
                      "friction": 0.6, "burn": 20, "ignite": 5, "props": { "facing": "north", "half": "top" } },
                    { "shape": [[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]], "outline": [[0.1, 0.2, 0.3, 0.9, 0.7, 0.9]],
                      "solid": true, "fullCube": false, "sturdy": [true, false, true, true, true, true],
                      "opacity": 0, "push": "destroy", "hardness": 0.5, "toolRequired": true, "props": { "facing": "south", "half": "top" } }
                ]
            }),
        );
        // Vanilla ids in a vanilla tag are the server's own; only the mod's
        // block in `mineable/pickaxe` is news.
        let mut block_tags = vec![
            serde_json::json!(["test:sticky", [block]]),
            serde_json::json!(["minecraft:mineable/pickaxe", [0, block]]),
        ];
        if aero {
            let mut base = state + 2;
            for (index, (name, states)) in AERO_BLOCKS.iter().enumerate() {
                let id = block + 1 + index as u16;
                block_entries.push(serde_json::json!([id, name]));
                let states: Vec<_> = states
                    .iter()
                    .map(|props| {
                        serde_json::json!({
                            "shape": [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]], "solid": true, "fullCube": true,
                            "hardness": 1.0, "push": "normal", "props": props.iter().map(|(key, value)| ((*key).to_owned(), serde_json::json!(value))).collect::<serde_json::Map<String, serde_json::Value>>()
                        })
                    })
                    .collect();
                blocks.insert(
                    (*name).to_owned(),
                    serde_json::json!({ "base": base, "default": base, "resistance": 1.0, "states": states }),
                );
                base += states.len() as u32;
            }
            for (tag, of) in [
                ("aeronautics:envelope", 0),
                ("aeronautics:airtight", 0),
                ("sable:super_light", 0),
                ("sable:bouncy", 0),
                ("aeronautics:levitite", 3),
                ("simulated:symmetric_sails", 4),
                ("create:windmill_sails", 5),
                ("simulated:handles", 6),
            ] {
                block_tags.push(serde_json::json!([tag, [block + 1 + of]]));
            }
        }
        serde_json::json!({
            "format": 3,
            "game": { "version": "test" },
            "registries": {
                "minecraft:block": { "sync": true, "entries": block_entries },
                "minecraft:item": { "sync": true, "entries": [[0, "minecraft:air"], [item, "test:slab"], [item + 1, "test:dust"], [item + 2, "create:cardboard_package_12x12"]] },
                "minecraft:entity_type": { "sync": true, "entries": [[0, "minecraft:allay"], [entity, "test:glue"]] },
                "minecraft:block_entity_type": { "sync": true, "entries": [[BLOCK_ENTITY_TYPES.len() as u16 + 3, "test:holder"]] },
                "minecraft:data_component_type": { "sync": true, "entries": [[0, "minecraft:custom_data"], [57, "test:first_shaft"], [59, "test:second"], [60, "create:package_address"], [61, "create:package_contents"], [62, "create:package_order_data"], [63, "create:package_order_context"]] },
            },
            "blocks": blocks,
            "items": { "test:slab": { "maxStack": 16, "maxDamage": 250 }, "test:dust": { "maxStack": 64 }, "create:cardboard_package_12x12": { "maxStack": 1 } },
            "processing": test_processing_recipes(),
            "recipes": [
                { "id": "create:mixing/heated", "serializer": "create:mixing", "bytes": "ZAE=" }
            ],
            "entities": { "test:glue": { "width": 0.5, "height": 0.5, "eye": 0.25, "tracking": 10, "interval": 2147483647u32, "summon": true } },
            "tags": {
                "block": block_tags,
                "entity_type": [["test:keeps", [entity]]],
                "item": [["test:brush", [0, item]]]
            },
            "serverConfigs": ["test-server.toml", "sable-server.toml"]
        })
    }

    /// The dump with the mods' blocks, written once.
    fn test_processing_recipes() -> serde_json::Value {
        serde_json::json!([
            { "type": "create:crushing", "id": "create:crushing/gravel", "ingredients": [["minecraft:gravel"]],
              "results": [{ "item": "minecraft:sand", "count": 1, "chance": 1.0 }, { "item": "minecraft:flint", "count": 1, "chance": 0.25 }], "time": 150 },
            { "type": "create:crushing", "id": "create:crushing/cobblestone", "ingredients": [["minecraft:cobblestone", "test:slab"]],
              "results": [{ "item": "minecraft:gravel", "count": 1, "chance": 1.0 }], "time": 100 },
            { "type": "create:cutting", "id": "create:cutting/oak_log", "ingredients": [["minecraft:oak_log"]],
              "results": [{ "item": "minecraft:stripped_oak_log", "count": 1, "chance": 1.0 }], "time": 50 },
            { "type": "create:mixing", "id": "create:mixing/heated", "ingredients": [["minecraft:gravel"]],
              "results": [{ "item": "minecraft:sand", "count": 1, "chance": 1.0 }], "time": 100 },
            { "type": "create:mixing", "id": "create:mixing/seething", "ingredients": [["minecraft:gravel"]],
              "results": [{ "item": "minecraft:flint", "count": 1, "chance": 1.0 }], "time": 100, "heat": 2 }
        ])
    }

    fn test_profile_path() -> &'static std::path::Path {
        static PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
        PATH.get_or_init(|| write(&dump(0, "minecraft:air", true), "pumpkin-profile-test.json"))
    }

    /// Installs the test dump into the global tables, once per test
    /// process. A test that looks the mods' blocks up calls this first.
    pub fn install_test_profile() {
        static INSTALLED: OnceLock<()> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            if let Ok(profile) = load(test_profile_path()) {
                let _ = pumpkin_data::mods::install(profile.modded);
            }
        });
    }

    fn write(dump: &serde_json::Value, name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, dump.to_string()).ok();
        path
    }

    /// Every lookup a server makes into the installed tables ends at the
    /// dump's entries.
    fn processing_recipes_resolve() {
        let crushing =
            pumpkin_data::mods::processing_recipes("create:crushing", &Item::COBBLESTONE)
                .collect::<Vec<_>>();
        assert_eq!(crushing.len(), 1);
        assert_eq!(crushing[0].time, 100);
        let (result, chance) = &crushing[0].results[0];
        assert_eq!(
            (result.item.registry_key, result.item_count, *chance),
            ("gravel", 1, 1.0)
        );
        assert!(pumpkin_data::mods::processing_recipe("create:cutting", &Item::OAK_LOG).is_some());
        assert!(pumpkin_data::mods::processing_recipe("create:crushing", &Item::DIRT).is_none());
        let heats = pumpkin_data::mods::processing_recipes("create:mixing", &Item::GRAVEL)
            .map(|recipe| (recipe.id, recipe.heat))
            .collect::<Vec<_>>();
        assert_eq!(
            heats,
            [
                ("create:mixing/heated", HeatCondition::Heated),
                ("create:mixing/seething", HeatCondition::Superheated)
            ]
        );
        assert_eq!(crushing[0].heat, HeatCondition::None);
    }

    fn data_component_types_resolve() {
        assert_eq!(
            (
                pumpkin_data::mods::data_component_type(57),
                pumpkin_data::mods::data_component_type(58),
                pumpkin_data::mods::data_component_type_id("test:second"),
                pumpkin_data::mods::data_component_type_id("minecraft:custom_data"),
            ),
            (Some("test:first_shaft"), None, Some(59), None)
        );
    }

    fn every_way_in_resolves(
        slab: &'static Block,
        first: &'static BlockState,
        half: &'static BlockState,
        item: &'static Item,
        glue: &'static EntityType,
        entity_type: u16,
    ) {
        let entity = EntityType::ALL.len() as u16;
        assert_eq!(
            BlockStateId::new_or_air(first.id.as_u32() + 1)
                .to_block()
                .name,
            "test:slab"
        );
        assert_eq!(Block::from_registry_key("test:slab"), Some(slab));
        assert_eq!(Block::from_item_id(Item::COUNT), Some(slab));
        assert_eq!(Item::from_id(Item::COUNT), Some(item));
        // Modded items say how high they stack, 64 included: a stack without
        // the component does not stack at all.
        let dust = Item::from_registry_key("test:dust").map(|dust| ItemStack::new(2, dust));
        assert_eq!(dust.map(|dust| dust.get_max_stack_size()), Some(64));
        assert_eq!(ItemStack::new(2, item).get_max_stack_size(), 16);
        assert_eq!(
            pumpkin_data::mods::block_entity_type(entity_type),
            Some("test:holder")
        );
        assert_eq!(
            pumpkin_data::mods::block_entity_type_id("test:holder"),
            Some(entity_type)
        );
        assert_eq!(EntityType::from_raw(entity), Some(glue));
        assert_eq!(EntityType::from_name("test:glue"), Some(glue));
        // The shape ids past the vanilla boxes reach the new boxes.
        let boxed: Vec<_> = half.get_block_outline_shapes().collect();
        assert_eq!(boxed.len(), 1);
        assert_eq!((boxed[0].min.x, boxed[0].max.y), (0.1, 0.7));
        let collision: Vec<_> = half.get_block_collision_shapes().collect();
        assert_eq!(collision[0].max.y, 0.5);
    }

    /// The states' properties and the mod's tags are read back; vanilla's
    /// own tags are the server's already.
    fn properties_and_tags_resolve(
        slab: &'static Block,
        first: &'static BlockState,
        half: &'static BlockState,
        glue: &'static EntityType,
    ) {
        assert_eq!(
            pumpkin_data::mods::state_props(first.id),
            [("facing", "north"), ("half", "top")]
        );
        assert_eq!(
            pumpkin_data::mods::state_with(slab, &[("facing", "south"), ("half", "top")])
                .map(|s| s.id),
            Some(half.id)
        );
        assert!(pumpkin_data::mods::block_has_tag(slab, "test:sticky"));
        // The mod's block sits in a vanilla tag; vanilla's own entries of it
        // are not repeated, nor is the block in another vanilla tag.
        assert!(pumpkin_data::mods::block_has_tag(
            slab,
            "minecraft:mineable/pickaxe"
        ));
        assert!(!pumpkin_data::mods::block_has_tag(
            &Block::STONE,
            "minecraft:mineable/pickaxe"
        ));
        assert!(!pumpkin_data::mods::block_has_tag(slab, "minecraft:doors"));
        // The tool rules ask a block by tag, in any spelling.
        assert_eq!(
            slab.is_tagged_with("minecraft:mineable/pickaxe"),
            Some(true)
        );
        assert_eq!(
            slab.is_tagged_with("#minecraft:mineable/pickaxe"),
            Some(true)
        );
        assert_eq!(slab.is_tagged_with("mineable/pickaxe"), Some(true));
        assert_eq!(slab.is_tagged_with("test:sticky"), Some(true));
        assert_eq!(Block::STONE.is_tagged_with("mineable/pickaxe"), Some(true));
        assert_eq!(slab.is_tagged_with("test:none"), Some(false));
        assert!(pumpkin_data::mods::entity_has_tag(glue, "test:keeps"));
        // A turn moves a mod's block by its properties, as vanilla's does;
        // with no state for the turned properties, it stays as it is.
        assert_eq!(
            first
                .rotate(pumpkin_data::block_rotation::Rotation::Rotate180)
                .id,
            half.id
        );
        assert_eq!(
            first
                .rotate(pumpkin_data::block_rotation::Rotation::Clockwise90)
                .id,
            first.id
        );
    }

    #[test]
    fn a_dump_becomes_the_modded_registries() -> Result<(), &'static str> {
        install_test_profile();
        let profile = load(test_profile_path())
            .map_err(|error| -> &'static str { Box::leak(error.into_boxed_str()) })?;
        let Profile {
            modded,
            namespaces,
            server_configs,
            ..
        } = profile;
        assert_eq!(
            namespaces.iter().map(String::as_str).collect::<Vec<_>>(),
            ["test", "aeronautics", "simulated", "create"]
        );
        assert_eq!(
            server_configs
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["test-server.toml", "sable-server.toml"]
        );
        assert_eq!(modded.block_entity_types.by_id, ["", "", "", "test:holder"]);
        // A mod's data component types resolve by the client's id and by name; vanilla's stay out.
        assert_eq!(modded.data_component_types.by_id.len(), 64);
        data_component_types_resolve();
        // The recipes keep the dump's order and take modded items as well as vanilla's.
        processing_recipes_resolve();
        // The collision boxes are vanilla's; the odd outline is a new one.
        assert_eq!(modded.blocks.shapes.len(), 1);
        let entity_type = BLOCK_ENTITY_TYPES.len() as u16 + 3;
        let [first, half] = [
            modded.blocks.states[0],
            modded.blocks.states[BlockStateId::COUNT as usize + 1 - BlockStateId::COUNT as usize],
        ];
        assert!(first.is_solid_render() && first.is_full_cube() && first.can_occlude());
        assert!(first.is_solid() && first.is_solid_block());
        assert!(half.is_solid() && !half.is_solid_block());
        assert!(first.is_side_solid(pumpkin_data::BlockDirection::Up));
        assert_eq!(
            (first.luminance, first.opacity, first.block_entity_type),
            (3, 15, entity_type)
        );
        assert!(!half.is_full_cube() && half.is_solid());
        assert!(!half.is_side_solid(pumpkin_data::BlockDirection::Up));
        assert!(half.is_side_solid(pumpkin_data::BlockDirection::Down));
        assert!(half.tool_required() && !half.replaceable());
        assert_eq!(half.outline_shapes, [COLLISION_SHAPES.len() as u16]);
        let slab = modded.blocks.by_name["test:slab"];
        assert_eq!(
            (slab.hardness, slab.blast_resistance, slab.slipperiness),
            (1.5, 3.5, 0.6)
        );
        assert_eq!(slab.item_id, Item::COUNT);
        assert_eq!(slab.default_state.id, first.id);
        assert_eq!(slab.states.len(), 2);
        let flammable = slab.flammable.as_ref().ok_or("flammable")?;
        assert_eq!((flammable.spread_chance, flammable.burn_chance), (5, 20));
        // The mods' tags, without vanilla's own.
        let mut tags: Vec<&str> = modded.block_tags.keys().copied().collect();
        tags.sort_unstable();
        assert_eq!(
            tags,
            [
                "aeronautics:airtight",
                "aeronautics:envelope",
                "aeronautics:levitite",
                "create:windmill_sails",
                "minecraft:mineable/pickaxe",
                "sable:bouncy",
                "sable:super_light",
                "simulated:handles",
                "simulated:symmetric_sails",
                "test:sticky"
            ]
        );
        let item = modded.items.by_id[0].ok_or("item")?;
        assert_eq!(item.registry_key, "test:slab");
        assert_eq!(item.components.len(), 2);
        assert!(pumpkin_data::mods::item_has_tag(item, "test:brush"));
        assert!(!pumpkin_data::mods::item_has_tag(item, "test:none"));
        let glue = modded.entities.by_id[0].ok_or("entity")?;
        assert_eq!(
            (glue.width(), glue.height(), glue.eye_height),
            (0.5, 0.5, 0.25)
        );
        assert!(glue.summonable && glue.client_tracking_range == 10);

        drop(modded);
        every_way_in_resolves(slab, first, half, item, glue, entity_type);
        properties_and_tags_resolve(slab, first, half, glue);
        Ok(())
    }

    #[test]
    fn a_dump_of_another_game_version_is_refused() {
        let path = write(
            &dump(0, "minecraft:stone", false),
            "pumpkin-profile-wrong.json",
        );
        let error = load(&path).err().unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        assert!(error.contains("another version"), "{error}");
    }

    #[test]
    fn states_that_leave_a_gap_are_refused() {
        let path = write(&dump(1, "minecraft:air", false), "pumpkin-profile-gap.json");
        let error = load(&path).err().unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        assert!(error.contains("was expected"), "{error}");
    }

    #[test]
    fn states_past_u16_max_fit_without_truncation() {
        let block = BlockId::COUNT;
        let first_state = BlockStateId::COUNT;
        let filler_states = (u32::from(u16::MAX) - first_state + 1) as usize;
        let overflow_base = first_state + filler_states as u32;
        assert!(overflow_base > u32::from(u16::MAX));

        let empty_state = serde_json::json!({ "solid": true, "hardness": 1.0 });
        let raw = serde_json::json!({
            "format": 3,
            "game": { "version": "test" },
            "registries": {
                "minecraft:block": {
                    "sync": true,
                    "entries": [
                        [0, "minecraft:air"],
                        [block, "test:filler"],
                        [block + 1, "offroad:wheel_mount"]
                    ]
                },
                "minecraft:item": { "sync": true, "entries": [[0, "minecraft:air"]] },
                "minecraft:entity_type": { "sync": true, "entries": [[0, "minecraft:allay"]] },
                "minecraft:block_entity_type": { "sync": true, "entries": [[0, "minecraft:furnace"]] },
                "minecraft:data_component_type": { "sync": true, "entries": [[0, "minecraft:custom_data"]] }
            },
            "blocks": {
                "minecraft:air": { "base": 0, "default": 0, "resistance": 0.0, "states": [{ "air": true }] },
                "test:filler": {
                    "base": first_state,
                    "default": first_state,
                    "resistance": 1.0,
                    "states": vec![empty_state; filler_states]
                },
                "offroad:wheel_mount": {
                    "base": overflow_base,
                    "default": overflow_base,
                    "resistance": 2.0,
                    "states": [
                        { "solid": true, "hardness": 1.0, "props": { "facing": "north" } },
                        { "solid": true, "hardness": 1.0, "props": { "facing": "south" } }
                    ]
                }
            },
            "items": {},
            "entities": {},
            "tags": {},
            "serverConfigs": []
        });
        let path = write(&raw, "pumpkin-profile-u32-states.json");
        let profile = load(&path).expect("dump exceeding u16::MAX states should load");
        let _ = std::fs::remove_file(&path);
        assert_eq!(profile.unfitted, 0);
        let wheel = profile.modded.blocks.by_name["offroad:wheel_mount"];
        assert_eq!(wheel.default_state.id.as_u32(), overflow_base);
        assert_eq!(wheel.states[1].id.as_u32(), overflow_base + 1);
    }

    #[test]
    fn format5_per_mod_dir_loads_hand_authored_static_blocks_and_respects_switches() {
        let dir = std::env::temp_dir().join(format!("pumpkin-mods-format5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Hand-authored furniture mod with non-cube shape, properties, sittable & row_connect
        // behaviour, plus a companion `.wasm` file.
        let chairs_json = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "chairs",
            "blocks": {
                "chairs:oak_chair": {
                    "resistance": 2.0,
                    "shape": [[0.125, 0.0, 0.125, 0.875, 0.5, 0.875], [0.125, 0.5, 0.75, 0.875, 1.0, 0.875]],
                    "properties": {
                        "facing": ["north", "south", "east", "west"],
                        "waterlogged": ["false", "true"]
                    },
                    "behaviour": {
                        "facing": "horizontal",
                        "waterlogged": true,
                        "sittable": { "y": 0.45, "rotateWithFacing": true },
                        "shape": "row_connect"
                    }
                }
            },
            "tags": {
                "block": [["chairs:seating", ["chairs:oak_chair"]]]
            }
        });
        std::fs::write(
            dir.join("chairs.json"),
            serde_json::to_string(&chairs_json).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("chairs.wasm"), b"dummy-wasm").unwrap();

        // Disabled mod should be ignored completely (including its `.wasm`).
        let disabled_json = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "disabled_mod",
            "blocks": {
                "disabled_mod:block": {
                    "defaults": { "solid": true, "fullCube": true, "canOcclude": true },
                    "states": [{ "props": {} }]
                }
            }
        });
        std::fs::write(
            dir.join("disabled_mod.json"),
            serde_json::to_string(&disabled_json).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("disabled_mod.wasm"), b"dummy-wasm").unwrap();

        let mut cfg = ModsConfig::default();
        cfg.mods.insert(
            "disabled_mod".to_owned(),
            pumpkin_config::mods::ModConfig { enabled: false },
        );

        let profile = load_dir(&dir, &cfg)
            .expect("format-5 directory should load")
            .expect("profile should be present");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(profile.sync_registries);
        assert!(
            profile
                .modded
                .blocks
                .by_name
                .contains_key("chairs:oak_chair")
        );
        assert!(
            !profile
                .modded
                .blocks
                .by_name
                .contains_key("disabled_mod:block")
        );
        assert!(
            profile
                .modded
                .items
                .by_name
                .contains_key("chairs:oak_chair")
        );

        // 4 facings * 2 waterlogged states = 8 auto-expanded states.
        let chair = profile.modded.blocks.by_name["chairs:oak_chair"];
        assert_eq!(chair.states.len(), 8);
        assert!(!chair.default_state.is_full_cube());

        // Static behaviour spec extracted & companion `.wasm` discovered only for enabled mod.
        assert_eq!(profile.static_behaviours.len(), 1);
        assert_eq!(profile.static_behaviours[0].0, "chairs:oak_chair");
        assert!(profile.static_behaviours[0].1.sittable.is_some());
        assert_eq!(profile.wasm_mods.len(), 1);
        assert_eq!(profile.wasm_mods[0].0, "chairs");

        // Name-based tag resolved to the newly assigned runtime BlockId.
        let seating = profile
            .modded
            .block_tags
            .get("chairs:seating")
            .expect("tag resolved");
        assert_eq!(seating.as_ref(), &[chair.id]);

        // Synced registries include vanilla + modded entries for NeoForge FrozenRegistry sync.
        let block_sync = profile
            .synced_registries
            .iter()
            .find(|(name, _)| name == "minecraft:block")
            .expect("minecraft:block synced");
        assert!(block_sync.1.iter().any(|(_, n)| n == "minecraft:air"));
        assert!(block_sync.1.iter().any(|(_, n)| n == "chairs:oak_chair"));
    }

    #[test]
    fn format5_preserves_interleaved_fluid_ids_without_gaps() {
        let dir = std::env::temp_dir().join(format!("pumpkin-mods-fluids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let vanilla = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "minecraft",
            "registries": {
                "minecraft:fluid": {
                    "sync": true,
                    "entries": [
                        [0, "minecraft:empty"],
                        [1, "minecraft:flowing_water"],
                        [2, "minecraft:water"],
                        [3, "minecraft:flowing_lava"],
                        [4, "minecraft:lava"],
                        [7, "minecraft:milk"],
                        [8, "minecraft:flowing_milk"]
                    ]
                }
            }
        });
        let create_mod = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "create",
            "name": "Create",
            "registries": {
                "minecraft:fluid": {
                    "sync": true,
                    "entries": [
                        [5, "create:honey"],
                        [6, "create:flowing_honey"]
                    ]
                }
            }
        });
        std::fs::write(
            dir.join("_vanilla.json"),
            serde_json::to_string(&vanilla).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("create.json"),
            serde_json::to_string(&create_mod).unwrap(),
        )
        .unwrap();

        let profile = load_dir(&dir, &ModsConfig::default())
            .expect("fluid dump should load")
            .expect("profile present");
        let _ = std::fs::remove_dir_all(&dir);

        let fluids = profile
            .synced_registries
            .iter()
            .find(|(name, _)| name == "minecraft:fluid")
            .expect("minecraft:fluid synced");
        let ids: Vec<u32> = fluids.1.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(fluids.1[5].1, "create:honey");
        assert_eq!(fluids.1[6].1, "create:flowing_honey");
        assert_eq!(fluids.1[7].1, "minecraft:milk");
    }

    #[test]
    fn format5_bundled_jarjar_mods_pack_blocks_in_order_and_honor_submod_disable() {
        let dir = std::env::temp_dir().join(format!("pumpkin-mods-bundled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let base_id = u32::from(BlockId::COUNT);
        let create_json = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "create",
            "name": "Create",
            "mods": ["create", "ponder", "flywheel"],
            "loadOrder": 0,
            "registries": {
                "minecraft:block": {
                    "sync": true,
                    "entries": [[base_id + 1, "create:cogwheel"]]
                }
            },
            "blocks": {
                "create:cogwheel": {
                    "defaults": { "solid": true },
                    "states": [{ "props": {} }]
                }
            }
        });
        let aero_json = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "aeronautics_bundled",
            "name": "Create Aeronautics",
            "mods": ["aeronautics_bundled", "aeronautics", "simulated", "offroad"],
            "loadOrder": 1,
            "registries": {
                "minecraft:block": {
                    "sync": true,
                    "entries": [
                        [base_id, "simulated:bearing"],
                        [base_id + 2, "aeronautics:helm"],
                        [base_id + 3, "offroad:tire"]
                    ]
                }
            },
            "blocks": {
                "simulated:bearing": { "defaults": { "solid": true }, "states": [{ "props": {} }] },
                "aeronautics:helm": { "defaults": { "solid": true }, "states": [{ "props": {} }] },
                "offroad:tire": { "defaults": { "solid": true }, "states": [{ "props": {} }] }
            }
        });
        std::fs::write(
            dir.join("create.json"),
            serde_json::to_string(&create_json).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("create-aeronautics.json"),
            serde_json::to_string(&aero_json).unwrap(),
        )
        .unwrap();

        let profile = load_dir(&dir, &ModsConfig::default())
            .expect("bundled jars should load")
            .expect("profile present");
        // All bundled sub-mod IDs are reported in `namespaces`.
        for expected in ["create", "ponder", "aeronautics", "simulated", "offroad"] {
            assert!(
                profile.namespaces.iter().any(|ns| ns == expected),
                "missing namespace {expected}"
            );
        }
        // Interleaved preferred block IDs pack contiguously in exact original order.
        assert_eq!(
            profile.modded.blocks.by_name["simulated:bearing"]
                .id
                .as_u16(),
            BlockId::COUNT
        );
        assert_eq!(
            profile.modded.blocks.by_name["create:cogwheel"].id.as_u16(),
            BlockId::COUNT + 1
        );
        assert_eq!(
            profile.modded.blocks.by_name["aeronautics:helm"]
                .id
                .as_u16(),
            BlockId::COUNT + 2
        );
        assert_eq!(
            profile.modded.blocks.by_name["offroad:tire"].id.as_u16(),
            BlockId::COUNT + 3
        );

        // Disabling a bundled sub-mod id (`aeronautics`) disables the whole bundle cleanly
        // and packs remaining blocks contiguously.
        let mut cfg = ModsConfig::default();
        cfg.mods.insert(
            "aeronautics".to_owned(),
            pumpkin_config::mods::ModConfig { enabled: false },
        );
        let filtered = load_dir(&dir, &cfg)
            .expect("filtered bundled load")
            .expect("create still loaded");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            filtered
                .modded
                .blocks
                .by_name
                .contains_key("create:cogwheel")
        );
        assert!(!filtered.modded.blocks.by_name.contains_key("offroad:tire"));
        assert_eq!(
            filtered.modded.blocks.by_name["create:cogwheel"]
                .id
                .as_u16(),
            BlockId::COUNT
        );
    }

    #[test]
    fn format5_item_food_drink_effects_and_crafting_remainder_attach_components() {
        let dir = std::env::temp_dir().join(format!("pumpkin-mods-food-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let food_mod = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "pamtest",
            "name": "Pam Test",
            "items": {
                "pamtest:soup": {
                    "maxStack": 16,
                    "food": {
                        "nutrition": 8,
                        "saturation": 9.6,
                        "canAlwaysEat": true,
                        "eatSeconds": 2.0,
                        "animation": "drink",
                        "convertsTo": "minecraft:bowl",
                        "effects": [{
                            "id": "minecraft:regeneration",
                            "duration": 200,
                            "amplifier": 1,
                            "probability": 0.5
                        }]
                    }
                },
                "pamtest:skillet": {
                    "fireResistant": true,
                    "craftingRemainder": "pamtest:skillet"
                }
            }
        });
        std::fs::write(
            dir.join("pam-test.json"),
            serde_json::to_string(&food_mod).unwrap(),
        )
        .unwrap();

        let profile = load_dir(&dir, &ModsConfig::default())
            .expect("food mod should load")
            .expect("profile present");
        let _ = std::fs::remove_dir_all(&dir);

        let soup = profile.modded.items.by_name["pamtest:soup"];
        let soup_stack = ItemStack::new(1, soup);
        let food = soup_stack
            .get_data_component::<FoodImpl>()
            .expect("soup should have FoodImpl");
        assert_eq!(food.nutrition, 8);
        assert!((food.saturation - 9.6).abs() < 1e-4);
        assert!(food.can_always_eat);
        let consumable = soup_stack
            .get_data_component::<ConsumableImpl>()
            .expect("soup should have ConsumableImpl");
        assert_eq!(consumable.animation, ConsumeAnimation::Drink);
        assert!((consumable.consume_seconds - 2.0).abs() < 1e-4);
        assert!(!consumable.consume_particles);
        assert_eq!(consumable.effects.len(), 1);
        let rem = soup_stack
            .get_data_component::<UseRemainderImpl>()
            .expect("soup should have UseRemainderImpl");
        assert_eq!(rem.remainder.as_deref(), Some("minecraft:bowl"));

        let skillet = profile.modded.items.by_name["pamtest:skillet"];
        let skillet_stack = ItemStack::new(1, skillet);
        assert!(skillet_stack.get_data_component::<FoodImpl>().is_none());
        assert_eq!(
            skillet_stack
                .get_data_component::<UseRemainderImpl>()
                .and_then(|r| r.remainder.as_deref()),
            Some("pamtest:skillet")
        );
        assert_eq!(
            skillet_stack
                .get_data_component::<DamageResistantImpl>()
                .map(|r| r.res_type),
            Some(DamageResistantType::Fire)
        );
    }

    #[test]
    fn format5_crop_places_block_behaviour_and_loot_table_load() {
        let dir = std::env::temp_dir().join(format!("pumpkin-mods-crop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let crop_mod = serde_json::json!({
            "format": 5,
            "game": { "version": "1.21.1" },
            "mod": "croptest",
            "name": "Crop Test",
            "blocks": {
                "croptest:tomato_crop": {
                    "properties": { "age": ["0", "1", "2", "3"] },
                    "behaviour": { "crop": { "maxAge": 3 } }
                }
            },
            "items": {
                "croptest:tomato_seeds": {
                    "placesBlock": "croptest:tomato_crop"
                },
                "croptest:tomato": {
                    "food": { "nutrition": 4, "saturation": 2.4 }
                }
            },
            "lootTables": {
                "croptest:blocks/tomato_crop": {
                    "type": "minecraft:block",
                    "pools": [{
                        "rolls": 1.0,
                        "entries": [{
                            "type": "minecraft:alternatives",
                            "children": [
                                {
                                    "type": "minecraft:item",
                                    "name": "croptest:tomato",
                                    "conditions": [{
                                        "condition": "minecraft:block_state_property",
                                        "block": "croptest:tomato_crop",
                                        "properties": { "age": "3" }
                                    }]
                                },
                                {
                                    "type": "minecraft:item",
                                    "name": "croptest:tomato_seeds"
                                }
                            ]
                        }]
                    }]
                }
            }
        });
        std::fs::write(
            dir.join("crop-test.json"),
            serde_json::to_string(&crop_mod).unwrap(),
        )
        .unwrap();

        let profile = load_dir(&dir, &ModsConfig::default())
            .expect("crop mod should load")
            .expect("profile present");
        let _ = std::fs::remove_dir_all(&dir);

        let seed = profile.modded.items.by_name["croptest:tomato_seeds"];
        let crop_block = profile.modded.blocks.by_name["croptest:tomato_crop"];
        assert_eq!(
            profile.modded.blocks.by_item.get(&seed.id).map(|b| b.id),
            Some(crop_block.id)
        );
        let (_, spec) = profile
            .static_behaviours
            .iter()
            .find(|(name, _)| name == "croptest:tomato_crop")
            .expect("crop behaviour registered");
        assert_eq!(spec.crop.as_ref().map(|c| c.max_age), Some(3));
        let table = profile
            .loot_tables
            .get("croptest:blocks/tomato_crop")
            .expect("loot table parsed");
        assert_eq!(table.pools.len(), 1);
        assert_eq!(table.pools[0].entries.len(), 2);
        // The fallback entry inside `alternatives` must negate the first entry's condition.
        assert!(matches!(
            table.pools[0].entries[1].condition,
            pumpkin_util::loot_table::DynamicLootCondition::Inverted(_)
        ));
    }

    #[test]
    fn cei_grinding_recipe_decodes_experience_fluid_result() {
        // Real dumped bytes for `create_enchantment_industry:grinding/experience_nugget`.
        let raw = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            b"AQEBmg8AAAAAAQMxAAAAAA==",
        )
        .unwrap();
        let mut fluid_names = HashMap::new();
        fluid_names.insert(49, "create_enchantment_industry:experience");

        let (fluid_ings, fluid_outs) =
            decode_processing_fluids(&raw, &fluid_names).expect("CEI grinding bytes decode");
        assert!(fluid_ings.is_empty());
        assert_eq!(fluid_outs.len(), 1);
        assert_eq!(fluid_outs[0].id, "create_enchantment_industry:experience");
        assert_eq!(fluid_outs[0].amount, 3);
    }
}
