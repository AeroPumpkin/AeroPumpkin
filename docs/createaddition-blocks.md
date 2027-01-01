# Create Crafts & Additions blocks in AeroPumpkin

Every `createaddition:` block is a real block on the server when the `createaddition` port is switched on in the mods config: it has its own registry id and states from the client's registry dump, so it can be placed, broken and saved, and the client renders it with its own mod code. This file tracks which of those blocks also *do* something on the server.

The list is Create Crafts & Additions 1.7.2 for 1.21.1, checked against the dump's 22 `createaddition:` blocks (plus 4 multiblock motor/generator blocks supported for builds that register them).

Status:

- **ported**: the server runs the block's behaviour.
- **partial**: some of it; the gap is in the last column.
- **inert**: the block exists and nothing else happens on the server.
- **static**: nothing to port (decoration or storage blocks).

Ports live in `crates/pumpkin-core/src/mods/createaddition/` (`energy.rs` for Forge Energy and wire graphs, `kinetics.rs` for kinetic <-> FE machines, `connectors.rs` for connectors/relays/spools, `storage.rs` for accumulators and energy interfaces, `machines.rs` for Tesla coil, liquid blaze burner, barbed wire, cakes, and tools).

## Summary

| Group | Blocks | Ported | Partial | Inert | Static |
|:--|--:|--:|--:|--:|--:|
| Kinetic <-> FE and rolling | 5 | 5 | 0 | 0 | 0 |
| Wire connectors and relays | 4 | 4 | 0 | 0 | 0 |
| Energy storage and interfaces | 4 | 2 | 2 | 0 | 0 |
| Machines, hazards, food and fluids | 7 | 7 | 0 | 0 | 0 |
| Storage blocks | 2 | 0 | 0 | 0 | 2 |
| **All** | **22** | **18** | **2** | **0** | **2** |

## Kinetic <-> FE and rolling

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `alternator` | Create kinetic sink (64 SU/RPM max) that converts rotational speed into Forge Energy (up to 480 FE/t at 256 RPM with 75% efficiency, 5,000 FE buffer) and pushes FE to adjacent receivers | ported | |
| `electric_motor` | Create kinetic generator driven by Forge Energy (5,000 FE buffer, scroll-configurable target RPM with redstone-off stop) that consumes FE proportional to speed and stress | ported | |
| `servo_motor` | Forge Energy powered motor with redstone-controlled stepping/rotation and scroll settings | ported | |
| `electric_pump` | Forge Energy powered fluid pump that pressurizes Create fluid pipes without requiring rotational power | ported | |
| `rolling_mill` | kinetic processing machine (8 SU) that runs `createaddition:rolling` recipes over 120 ticks with hopper/funnel/belt/hand insertion and extraction | ported | |

In addition, `rotor`, `stator`, `motor_terminal`, and `generator_terminal` are implemented in `kinetics.rs` for Create Crafts & Additions versions that include the multiblock motor/generator assembly.

## Wire connectors and relays

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `connector`, `small_light_connector`, `large_connector` | wire network nodes (1,000 FE/t small, 5,000 FE/t large; 16/32 block max wire length) that link via spools, persist `Nodes` in NBT, distribute FE across connected wire graphs, and power `small_light_connector` illumination (1 FE/t) | ported | |
| `redstone_relay` | directional wire relay that gates FE transfer across its wire network based on redstone power | ported | |

## Energy storage and interfaces

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `modular_accumulator` | multiblock Forge Energy battery (up to 3×5×3, 2,000,000 FE per block, 5,000 FE/t I/O) with controller merging, NBT persistence, comparator fullness output, and client energy sync | ported | |
| `creative_energy` | infinite Forge Energy source/sink that pushes energy to adjacent blocks every tick | ported | |
| `portable_energy_interface` | directional FE buffer (10,000 FE, 5,000 FE/t I/O) with facing placement, wrench rotation, and NBT persistence | partial | contraption-mounted FE docking transfer |
| `digital_adapter` | wrenchable block and block entity placeholder | partial | ComputerCraft peripheral API (no CC runtime on server) |

## Machines, hazards, food and fluids

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `tesla_coil` | 40,000 FE receiver that runs `createaddition:charging` recipes on items sitting on a depot 2 blocks below (2,000 FE/t), toggles `powered`, and zaps nearby entities within 3 blocks when redstone-activated (1,000 FE per shock) | ported | |
| `liquid_blaze_burner` | upgraded Create blaze burner (created by using a `straw` on a blaze burner) with a 1,000 mB fluid tank accepting `seed_oil`, `bioethanol`, and lava to heat boilers and basins (`kindled` / `seething` heat levels) | ported | |
| `barbed_wire` | cobweb-like movement slowdown and contact damage to entities walking through it | ported | |
| `chocolate_cake`, `honey_cake` | edible multi-slice cakes (7 bites, hunger + saturation restoration) | ported | |
| `seed_oil`, `bioethanol` | fluid source blocks accepted by pipes, tanks, buckets (`seed_oil_bucket`, `bioethanol_bucket`), and `liquid_blaze_burner` | ported | flowing fluid simulation |

## Storage blocks

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `biomass_pellet_block`, `electrum_block` | solid storage and building blocks | static | |

## Notable non-block items of the mod

| Items | What it does | Status |
|:--|:--|:--|
| `spool`, `copper_spool`, `gold_spool`, `electrum_spool`, `festive_spool` | connect and disconnect wires between connectors and relays, saving the first node in item custom data and returning empty spools / wire drops | ported |
| `straw` | right-clicking a `create:blaze_burner` converts it into a `createaddition:liquid_blaze_burner` | ported |
| `diamond_grit_sandpaper` | runs `create:sandpaper_polishing` recipes against off-hand items or dropped items with durability loss | ported |
| `seed_oil_bucket`, `bioethanol_bucket` | fill and drain tanks, drains, and placed fluid source blocks | ported |
| rods, wires, sheets, ingots, nuggets, `capacitor`, `biomass`, `biomass_pellet`, `cake_base`, `cake_base_baked`, `diamond_grit` | crafting ingredients and food items | static |
| `electrum_amulet` | trinket/curio item | inert |
