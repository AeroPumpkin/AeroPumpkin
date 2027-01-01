# Create: Interiors blocks in AeroPumpkin

Every `interiors:` block is a real block on the server when the `interiors` port is switched on in the mods config: it has its own registry id and states from the client's registry dump, so it can be placed, broken and saved, and the client renders it with its own mod code. This file tracks which of those blocks also *do* something on the server.

The list is Create: Interiors 0.6.1 for 1.21.1, covering all 52 `interiors:` blocks and 1 entity type (`interiors:big_seat`). Rows with `<colour>` stand for all sixteen Minecraft dye colours.

Status:

- **ported**: the server runs the block's behaviour.
- **partial**: some of it; the gap is in the last column.
- **inert**: the block exists and nothing else happens on the server.
- **static**: nothing to port (decoration).

The port lives in `crates/pumpkin-core/src/mods/interiors/mod.rs`, integrated with Create's seat and contraption system (`mods/create/contraption/seat.rs`, `entity.rs`, `collider.rs`).

## Summary

| Group | Blocks | Ported | Partial | Inert | Static |
|:--|--:|--:|--:|--:|--:|
| Cushions | 16 | 16 | 0 | 0 | 0 |
| Big chairs | 17 | 17 | 0 | 0 | 0 |
| Floor chairs | 17 | 17 | 0 | 0 | 0 |
| Directional seats | 1 | 1 | 0 | 0 | 0 |
| Furniture | 1 | 1 | 0 | 0 | 0 |
| **All** | **52** | **52** | **0** | **0** | **0** |

All 52 `interiors:` blocks and `interiors:big_seat` are ported.

## Cushions

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `<colour>_cushion` (16) | halves fall damage on landing and bounces non-sneaking entities (living entities at full seat bounce factor, non-living at 0.8×) | ported | |

## Chairs and seats

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `<colour>_chair` (16), `kelp_chair` | directional waterlogged big chairs that spawn an elevated `interiors:big_seat` (+0.34 Y offset) on click or when mobs fall onto them, halve fall damage and bounce, recolour with dyes (for dyed chairs), toggle left/right `armrests` on wrench click by hit side, toggle `cropped_back` on sneaking wrench click, and keep the elevated rider offset on assembled Create contraptions | ported | |
| `<colour>_floor_chair` (16), `kelp_floor_chair` | directional waterlogged floor chairs with sitting (`create:seat`), mob pickup on fall, fall damage reduction and bounce, dye recolouring, and wrench toggling for `armrests` and `cropped_back` | ported | |
| `kelp_seat` | directional waterlogged Create seat (`facing` opposite player) with sitting, wrench rotation, fall damage reduction, bounce, and player collision height matching Create seats | ported | |

## Furniture

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `wall_mounted_table` | waterlogged tabletop rotated clockwise from the player's horizontal facing on placement, with top-slab collision bounds aligned to `facing` | ported | |

## Entities of the mod

| Entity | What it does | Status |
|:--|:--|:--|
| `interiors:big_seat` | elevated seat entity (+0.34 Y) spawned for big chairs; tracks passenger riding, ejects passengers and removes itself when empty or when the chair block is broken | ported |
