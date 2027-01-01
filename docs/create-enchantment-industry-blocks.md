# Create: Enchantment Industry blocks in AeroPumpkin

Every `create_enchantment_industry:` block is a real block on the server when the `create_enchantment_industry` port is switched on in the mods config: it has its own registry id and states from the client's registry dump, so it can be placed, broken and saved, and the client renders it with its own mod code. This file tracks which of those blocks also *do* something on the server.

The list is Create: Enchantment Industry 2.4.2 for 1.21.1, checked against the dump's 10 `create_enchantment_industry:` blocks and 8 non-block items. Companion dye and dragon breath fluids from Create: Dragons Plus (`create_dragons_plus`) are also wired into Create's fluid system for Printer colouring and bucket handling.

Status:

- **ported**: the server runs the block's behaviour.
- **partial**: some of it; the gap is in the last column.
- **inert**: the block exists and nothing else happens on the server.
- **static**: nothing to port (storage/decoration blocks).

Ports live in `crates/pumpkin-core/src/mods/create_enchantment_industry/` (`mod.rs`, `experience.rs`, `grindstone.rs`, `printer.rs`, `blaze.rs`).

## Summary

| Group | Blocks | Ported | Partial | Inert | Static |
|:--|--:|--:|--:|--:|--:|
| Experience handling | 3 | 3 | 0 | 0 | 0 |
| Mechanical grinding | 2 | 2 | 0 | 0 | 0 |
| Printing | 1 | 1 | 0 | 0 | 0 |
| Blaze enchanting and forging | 3 | 3 | 0 | 0 | 0 |
| Storage blocks | 1 | 0 | 0 | 0 | 1 |
| **All** | **10** | **9** | **0** | **0** | **1** |

All 9 functional `create_enchantment_industry:` blocks are ported.

## Experience handling

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `experience_hatch` | attaches to fluid tanks/handlers and lets players deposit or withdraw experience points as liquid `create_enchantment_industry:experience` (scroll-configurable transfer rate, filter slot, sneaking transfers all, wrench rotatable) | ported | |
| `experience_lantern` | 1,000 mB liquid experience tank that pulls nearby experience orbs (10-block radius), absorbs them into liquid XP, and glows while containing liquid experience | ported | |
| `experience` | liquid experience source block; supported by pipes, open pipes (dispensing XP orbs), tanks, drains, buckets (`experience_bucket`), and all CEI machines | ported | flowing fluid simulation |

## Mechanical grinding

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `mechanical_grindstone` | kinetic block (4 SU) that runs `create_enchantment_industry:grinding` and `create:sandpaper_polishing` recipes and disenchants items (stripping non-curse enchantments into XP orbs while preserving curses); right-clicking a `create:item_drain` upgrades it into a `grindstone_drain` | ported | |
| `grindstone_drain` | combined mechanical grindstone and item drain (4 SU, 5,000 mB tank, 4 slots) that accepts items from belts, funnels, chutes, hoppers, and hand clicks, stalls belt input while grinding, outputs disenchanted/ground/polished items, and collects the resulting liquid experience into its internal tank | ported | |

## Printing

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `printer` | 4,000 mB fluid tank + template slot that processes items on belts or depots below over 50 ticks: duplicates enchanted books and enchanting templates (liquid XP), copies written books (black dye), stamps custom names with dye colour styling (`create_dragons_plus:*_dye`), copies Create copiable items, prints package addresses/patterns, and runs `create_enchantment_industry:printing` recipes; supports comparator output and wrench rotation | ported | |

## Blaze enchanting and forging

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `blaze_enchanter` | 4,000 mB liquid XP tank with blaze heat states (`smouldering`/`fading`/`kindled`/`seething`), scroll-selectable target enchanting level (up to 30, or 60 when super-enchanting with `experience_cake` / super templates), filter slot, belt/hopper/hand item handling, and comparator heat output | ported | |
| `classic_blaze_enchanter` | classic enchantment-table style blaze enchanter with liquid XP tank, blaze heat states, and item enchanting | ported | |
| `blaze_forger` | 4,000 mB liquid XP tank that merges enchantments and repairs items (including super-enchanting `+1` level extension above vanilla max, respecting Mending/Infinity caps) with belt/hopper/hand I/O and comparator output | ported | |

## Storage blocks

| Blocks | What it does | Status | Needs |
|:--|:--|:--|:--|
| `super_experience_block` | solid storage block (also accepted as blaze super-fuel) | static | |

## Non-block items of the mod

| Items | What it does | Status |
|:--|:--|:--|
| `super_experience_nugget` | right-click consumes 1 (or whole stack while sneaking) and spawns 3 XP per nugget | ported |
| `experience_bucket` | places `create_enchantment_industry:experience` and fills/drains fluid handlers | ported |
| `enchanting_template`, `super_enchanting_template` | store enchantments for `printer`, `blaze_enchanter`, and `blaze_forger` | ported |
| `experience_cake`, `experience_cake_slice` | fuel blaze enchanters/forgers into super-enchanting (`seething`) state | ported |
| `experience_cake_base` | crafting intermediate | static |
| `blazes_enchanting_handbook` | client guidebook item | static |

## Companion Create: Dragons Plus integration

`create_dragons_plus` (1.11.10) is a required library dependency of Create: Enchantment Industry. AeroPumpkin wires all 16 `create_dragons_plus:<colour>_dye` fluids, `create_dragons_plus:dragon_breath`, and their 17 buckets into Create's fluid system (`mods/create/fluids/mod.rs`) and `printer.rs` dye-colour styling. Its 4 standalone blocks (`fluid_hatch`, `fragile_fluid_tank`, `levitite_fragile_fluid_tank`, `dragon_breath_cauldron`) are not yet ported separately.
