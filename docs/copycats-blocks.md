# Create: Copycats+ blocks in AeroPumpkin

Every `copycats:` block is a real block on the server when the `copycats` port is switched on in the mods config: it has its own registry id and states from the client's registry dump, so it can be placed, broken and saved, and the client renders it with its own mod code. This file tracks which of those blocks also *do* something on the server.

The list is Create: Copycats+ 3.0.11 for 1.21.1, checked against the dump's 46 `copycats:` blocks and 2 non-block items.

Status:

- **ported**: the server runs the block's behaviour.
- **partial**: some of it; the gap is in the last column.
- **inert**: the block exists and nothing else happens on the server.
- **static**: nothing to port (internal model/wrapper blocks or pure decoration).

The port lives in `crates/pumpkin-core/src/mods/copycats/mod.rs`.

## Summary

| Group | Blocks | Ported | Partial | Inert | Static |
|:--|--:|--:|--:|--:|--:|
| Single-material copycats | 30 | 30 | 0 | 0 | 0 |
| Multi-state copycats | 7 | 7 | 0 | 0 | 0 |
| Sliding and folding doors | 2 | 2 | 0 | 0 | 0 |
| Kinetic copycats | 3 | 3 | 0 | 0 | 0 |
| Fluid pipes | 2 | 2 | 0 | 0 | 0 |
| Internal blocks | 2 | 0 | 0 | 0 | 2 |
| **All** | **46** | **44** | **0** | **0** | **2** |

All 44 placeable `copycats:` blocks and both non-block placement items are ported.

## Single-material copycats

All blocks below hold a `copycats:copycat` block entity storing `Material`, `Item`, and `EnableCT`: right-clicking with a valid material paints the block (consuming one item in survival), right-clicking with a wrench clears the material and returns the item (or rotates when unpainted), and breaking drops the stored material alongside the copycat block. Material sync survives chunk loads and sub-level assembly/disassembly.

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_block`, `copycat_ghost_block`, `copycat_beam`, `copycat_half_panel` | full cube, non-solid ghost cube, axis-aligned beam, and half-width panel with placement orientation and material painting | ported | |
| `copycat_layer`, `copycat_slice`, `copycat_corner_slice`, `copycat_vertical_slice`, `copycat_vertical_step` | stackable layer/slice/step shapes that increment `layers` when clicked with the same item and orient to the clicked face/edge | ported | |
| `copycat_stairs`, `copycat_vertical_stairs`, `copycat_slope`, `copycat_vertical_slope`, `copycat_slope_layer` | stairs, vertical stairs, slopes, and stackable slope layers with facing, half/shape updates, and waterlogging | ported | |
| `copycat_fence`, `copycat_wall`, `copycat_pane`, `copycat_flat_pane`, `copycat_ladder` | neighbour-connecting fences, walls, panes, flat panes, and climbable ladders with waterlogging | ported | |
| `copycat_wooden_button`, `copycat_stone_button`, `copycat_wooden_pressure_plate`, `copycat_stone_pressure_plate`, `copycat_heavy_weighted_pressure_plate`, `copycat_light_weighted_pressure_plate` | face-attached buttons and pressure plates with redstone output and timed release | ported | |
| `copycat_fence_gate`, `copycat_trapdoor`, `copycat_iron_trapdoor`, `copycat_door`, `copycat_iron_door` | openable fence gates, trapdoors, and two-block hinged doors with redstone control, hinge/facing placement, and painting (including door materials on copycat doors) | ported | |

## Multi-state copycats

All blocks below hold a `copycats:multistate_copycat` block entity with per-part `material_data` slots, per-part painting, per-part wrench clearing, and multi-placement into empty slots of the same block.

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_slab` | bottom/top/double slab with independent materials per half | ported | |
| `copycat_board` | up to 6 independent face panels (`down`/`up`/`north`/`south`/`east`/`west`), each separately paintable and removable | ported | |
| `copycat_byte`, `copycat_byte_panel` | 8-subvoxel byte cube and 4-quadrant byte panel with per-slot stacking and painting | ported | |
| `copycat_half_layer`, `copycat_vertical_half_layer`, `copycat_stacked_half_layer` | split-axis stackable half layers with independent positive/negative slot counts and materials | ported | |

## Sliding and folding doors

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_sliding_door`, `copycat_folding_door` | two-block Create-style sliding and folding doors (`copycats:copycat_sliding_door` block entity) that open/close on click or redstone, mirror adjacent double doors, and carry their painted material across both halves | ported | |

## Kinetic copycats

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_shaft` | Create kinetic shaft (`copycats:copycat_shaft`) that joins rotational networks along its axis, paints with full blocks or shafts, and matches client placement orientation | ported | |
| `copycat_cogwheel`, `copycat_large_cogwheel` | Create kinetic small and large cogwheels (`copycats:copycat_cogwheel`) with independent `shaft` and `cogwheel` material slots, full network meshing, and wrench clearing per slot | ported | |

## Fluid pipes

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_fluid_pipe`, `copycat_glass_fluid_pipe` | Create fluid pipes (`copycats:copycat_fluid_pipe` / `copycats:copycat_glass_fluid_pipe`) that connect to pipes, tanks, pumps, and fluid handlers, carry fluid pressure/flow visuals, toggle windowed glass form on wrench, and accept painted materials | ported | |

## Internal blocks

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `copycat_base`, `wrapped_copycat` | internal fallback material and wrapper blocks used by the client renderer; not placed directly by players | static | |

## Non-block items of the mod

| Item | What it does | Status |
|:--|:--|:--|
| `copycats:copycat_box` | places a `copycats:copycat_board` with all 6 faces enabled | ported |
| `copycats:copycat_catwalk` | places a `copycats:copycat_board` with the `down` face enabled | ported |
