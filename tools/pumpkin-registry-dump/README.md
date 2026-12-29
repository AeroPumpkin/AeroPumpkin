# Pumpkin registry dump

Generates **minified per-mod JSON profiles** (format 5) for a Pumpkin server:
one `<mod_id>.json` per non-vanilla mod namespace (plus `_vanilla.json` for
vanilla synced-registry IDs). Each mod file holds only that mod's registries,
deduplicated block states with auto-detected static block behaviours, items,
entity types, tags, server config files, Create processing recipes, and modded
recipes.

Pumpkin scans the configured `mods/` directory (`[mods] dir = "mods"` in
`pumpkin.toml`), assigns deterministic numeric IDs for whichever mod JSONs
are present, and synchronizes those IDs to NeoForge clients on join via
`neoforge:frozen_registry`. Optional `<mod_id>.wasm` files placed alongside
`<mod_id>.json` attach custom WASM block logic for non-embedded mods.

Tags only exist once a world's data packs are loaded, so dumping runs inside a
singleplayer world.

## The mod

`mod/` is a small NeoForge 1.21.1 mod that runs with any pack.

1. Build it with `gradle build` in `mod/` (JDK 21). Create's jar goes in
   `mod/libs/create.jar` (or `-PcreateJar=<path>`): it is only needed to
   compile; the dump reads Create's recipes and every other modded recipe from
   the running game. The jar lands in
   `mod/build/libs/pumpkin_registry_dump-<version>.jar`.
2. Drop the jar into `<instance>/mods/`. It registers no network channels, so
   the client still joins any server it joined before.
3. Start the game and open (or create) any singleplayer world once. The log
   says `wrote N minified mod dump(s) to <instance>/pumpkin-mods`.
4. Copy the per-mod `.json` files you want (plus `_vanilla.json` if needed)
   into Pumpkin's `mods/` directory.

## The KubeJS script

`pumpkin_registry_dump.js` writes the legacy monolithic format 2 file for a
pack that already has KubeJS with Rhino, minus the processing recipes: copy it
to `<instance>/kubejs/client_scripts/`, join any singleplayer world once, and
find the file in `<instance>/local/kubejs/export/pumpkin-registry.json`.
