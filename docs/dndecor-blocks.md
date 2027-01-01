# Create: Design n' Decor blocks in AeroPumpkin

Every `dndecor:` block is a real block on the server when the `dndecor` port is switched on in the mods config: it has its own registry id and states from the client's registry dump, so it can be placed, broken and saved, and the client renders it with its own mod code. This file tracks which of those blocks also *do* something on the server.

The list is Create: Design n' Decor 2.2b for 1.21.1, checked against the dump's 591 `dndecor:` blocks and 1 non-block item (`dndecor:belt_connector`).

Status:

- **ported**: the server runs the block's behaviour.
- **partial**: some of it; the gap is in the last column.
- **inert**: the block exists and nothing else happens on the server.
- **static**: nothing to port (decoration, or placement/connection properties handled declaratively from the mod JSON).

Ports live in `crates/pumpkin-core/src/mods/dndecor/` (`mod.rs`, `boiler.rs`, `redstone.rs`, `text_plate.rs`, `decor.rs`), wired directly into Create's kinetic, belt, crushing, millstone, flywheel, display board, and item vault systems.

## Summary

| Group | Blocks | Ported | Partial | Inert | Static |
|:--|--:|--:|--:|--:|--:|
| Kinetics and belts | 146 | 146 | 0 | 0 | 0 |
| Logistics and displays | 49 | 49 | 0 | 0 | 0 |
| Decorative boilers | 9 | 9 | 0 | 0 | 0 |
| Redstone and signage | 3 | 3 | 0 | 0 | 0 |
| Structural, lighting and wrenchable decor | 126 | 126 | 0 | 0 | 0 |
| Static decorative blocks | 258 | 0 | 0 | 0 | 258 |
| **All** | **591** | **333** | **0** | **0** | **258** |

All 333 functional `dndecor:` blocks and `dndecor:belt_connector` are ported; the remaining 258 blocks are decorative building variants (whose axis/slab/stair/wall/pane placement and waterlogging run from JSON static block behaviours).

## Kinetics and belts

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `*_cogwheel` (34: 16 dyed + 16 dyed industrial + 2 base), `*_large_cogwheel` (34: 16 dyed + 16 dyed industrial + 2 base) | full Create kinetic small and large cogwheels (`dndecor:cogwheel` BE) with shaft/gear meshing, client-matched placement axis, and wrench rotation | ported | |
| `*_flywheel` (16 dyed), `large_fan`, `*_large_fan` (16 dyed) | Create kinetic flywheels and large fans (`dndecor:flywheel` BE) carrying shaft rotation along their axis | ported | |
| `*_crushing_wheel` (22 stone variants) | full Create crushing wheels with paired crushing controllers and per-stone BE type preservation | ported | |
| `*_millstone` (22 stone variants) | full Create millstones running milling recipes with belt/funnel/hopper/hand I/O and per-stone BE type preservation | ported | |
| `belt` (`dndecor:belt_connector` item) | full-block Create mechanical belt (`dndecor:belt` BE) placed with `belt_connector`, carrying items, casing, dyeing, and contraption gathering | ported | |

## Logistics and displays

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `container`, `<colour>_container` (33 total) | full Create item vaults (`dndecor:dyed_container` BE) with multiblock merging, comparator output, and funnel/chute/hopper I/O | ported | |
| `<colour>_display_board` (16) | full Create flap display boards (`dndecor:flap_display` BE) that form multi-block boards and receive Create display link updates | ported | |

## Decorative boilers

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `*_boiler` (8 metals: `andesite`, `brass`, `copper`, `gold`, `industrial`, `iron`, `netherite`, `zinc`), `boiler_structure` | multi-size decorative boilers (`dndecor:boiler` BE) that place and maintain surrounding `boiler_structure` bounding blocks, rotate with a wrench, and clean up their structure on break | ported | |

## Redstone and signage

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `stepped_lever` | face-attached lever (`dndecor:stepped_lever` BE) whose redstone output steps smoothly across discrete signal levels on right-click with delayed neighbour updates | ported | |
| `breaker_switch` | face-attached redstone toggle switch (`dndecor:breaker_switch` BE) with click toggle and strong/weak redstone power updates | ported | |
| `text_plate` | horizontal waterlogged signage plate (`dndecor:text_plate` BE) storing text and styling in NBT | ported | |

## Structural, lighting and wrenchable decor

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `*_cross_bolt`, `*_dash_bolt`, `*_dot_bolt`, `*_flat_bolt` (32: 8 metals × 4 styles) | directional decorative bolts with face placement and wrench rotation | ported | |
| `large_metal_girder`, `*_large_metal_girder`, `*_sheet_metal` (41) | wrench-rotatable axis pillars and sheet metal blocks | ported | |
| `<colour>_velvet_block` (16) | soft decorative blocks with dye recolouring / placement behaviour | ported | |
| `*_catwalk` (8 metals) | connectable waterlogged catwalk platforms | ported | |
| `*_frontlight` (8 metals), `*_lamp` (8 metals) | directional toggleable/redstone-aware industrial lights and lamps | ported | |
| `large_*_chain` (8 metals) | climbable axis-aligned large chains | ported | |
| `beam`, `diagonal_girder`, `metal_support`, `diagonal_metal_support`, `ornate_grate` | structural girders, beams, supports, and waterlogged ornate grates with face/axis placement and wrench rotation | ported | |

## Static decorative blocks

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| cut/layered/small stone bricks & pillars (`amethyst`, `basalt`, `blackstone`, `dolomite`, `gabbro`, `netherrack`, `packed_mud`, `stone`, `weathered_limestone`), slabs (38), stairs (38), walls (36), dyed `*_dark_metal_*` / `*_stone_metal` / `*_small_deepslate_tiles`, metal/copper floors, `ornate_iron_glass`, `ornate_iron_glass_pane`, `zinc_bricks`, `zinc_checker_tiles`, `industrial_plating_block` (258 total) | decorative building blocks; axis pillars, slabs, stairs, walls, and connecting panes get their placement/waterlogging states from the JSON static block loader | static | |

## Non-block items of the mod

| Item | What it does | Status |
|:--|:--|:--|
| `dndecor:belt_connector` | links two aligned shafts with a `dndecor:belt` | ported |
