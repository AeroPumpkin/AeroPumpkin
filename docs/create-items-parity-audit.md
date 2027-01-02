# Create 6.0.10 Non-Block Items Parity Audit (AeroPumpkin vs Create 6.0.10 Java)

Full line-by-line comparison of every non-block Create 6.0.10 item (`com.simibubi.create.AllItems` + `AllFluids` buckets) in AeroPumpkin (`crates/pumpkin-core/src/`, `crates/pumpkin-inventory/src/`, `crates/pumpkin-data/src/`, `tools/pumpkin-registry-dump/`) against Create 6.0.10 Java sources for Minecraft 1.21.1.

*(Purely static crafting ingredients such as ingots, nuggets, sheets, crushed ores, flour, dough, rose quartz, etc. are omitted unless they have fuel/food/special item behavior.)*

Legend:
- **FIXED**: Verified broken/missing/gapped during this audit and fixed across Batches 1–6 (remaining edge cases noted explicitly where applicable).
- **MISSING**: Item exists in the registry profile but has no server-side behavior / registration at all.
- **BROKEN**: Core functionality fails, corrupts the world/items, or exposes an item-duplication/security exploit.
- **MAJOR GAP**: Primary behavior partially works, but key vanilla Create features or interactions are missing/wrong.
- **MINOR GAP**: Functional parity mostly holds; sounds, durability/enchant details, or edge cases differ.
- **OK**: Verified against Create 6.0.10 Java.

---

## Cross-Cutting Systemic Item Bugs

1. **Systemic I1 — Modded armor & wearables equipping + armor attributes** — **FIXED** *(Batch 1)*
   - Attached `EquippableImpl` and `AttributeModifiersImpl` in `profile.rs` and updated `ArmorSlot::can_insert` to recognize modded armor tags so right-click equip, shift-click equip, manual slot drag, and dispenser equip all work for `copper_backtank`, `netherite_backtank`, `copper_diving_helmet`, `netherite_diving_helmet`, `copper_diving_boots`, `netherite_diving_boots`, `goggles`, and all 4 `cardboard_*` pieces.
2. **Systemic I2 — Modded furnace fuels** — **FIXED** *(Batch 1)*
   - Attached `CookingFuelImpl` for Create fuels (`blaze_cake` 6400t, `creative_blaze_cake`, `cardboard` 1000t, `cardboard_sword` 1000t, and all 4 `cardboard_*` armor pieces 1000t) so both vanilla furnaces and Blaze Burners accept them.
3. **Systemic I3 — `GhostSlot` item duplication & item deletion exploit** — **FIXED** *(Batch 1)*
   - Hardened `GhostSlot`, `LockedSlot`, and shared `handle_ghost_slot_click` across `RequesterScreenHandler`, `SetItemScreenHandler`, `LinkedControllerScreenHandler`, and `FilterScreenHandler` (Batch 5).
4. **Systemic I4 — Backtank air cost (`4`) & Unbreaking durability** — **FIXED** *(Batch 1)*
   - Updated `TOOL_BACKTANK_AIR_COST` to `4` (`900 / 200`) and routed tool damage through `player.damage_item_in_inventory_slot` (respecting Unbreaking & break sounds/status).

---

## 1. Tools, Gadgets & World-Editing Items

| Item(s) | Rust File(s) | Verdict | Key Findings |
|---|---|---|---|
| **`create:super_glue`** | `mods/create/super_glue.rs`, `mods/glue.rs` | **FIXED** *(minor gap remains, Batch 1)* | **Fixed:** `take_glue` damages by `charges.min(required)` instead of full remaining durability; right-click block-use suppression added. **Remaining:** offhand auto-glue (`SuperGlueHandler`). |
| **`create:wrench`** | `mods/create/wrench.rs`, `entity/player.rs` | **FIXED** *(Batch 4)* | **Fixed:** instant-kill on minecarts; `#create:wrench_pickup` support; offhand slot detection; horizontal side-wrench fallback `.or(Some(state))`; `#c:tools/wrench` tag matching. |
| **`create:potato_cannon`** | `mods/create/potato_cannon.rs` | **FIXED** *(minor gaps remain, Batches 1 & 5)* | **Fixed:** 4-air Backtank cost & Unbreaking (I4); safe `ChorusTeleport` search within ±8 blocks with teleport sound; block-hit planting/placing (potato/carrot/beetroot on farmland, melon/pumpkin); `create:potato_hit` sound. **Remaining:** custom `create:potato_cannon` damage source, `create:potato_recovery`/`Flame`/`Looting` enchant hooks, and minor food table tweaks. |
| **`create:wand_of_symmetry`** | `mods/create/symmetry.rs` | **FIXED** *(minor gaps remain, Batch 5)* | **Fixed:** `may_build()` check on place & break; survival tool durability damage per mirrored break; world-bounds validation `[-30M, 30M]` in configure packet. **Remaining:** dropping mirrored loot directly at player's position & multi-wand support. |
| **`create:handheld_worldshaper`** | `mods/create/worldshaper.rs` | **FIXED** *(minor gap remains, Batch 5)* | **Fixed:** `may_build()` + Creative-only + `hardness >= 0.0` (bedrock protection); `Surface` brush constrained to 2D plane perpendicular to `face.to_axis()`; `create:confirm`/`create:deny` sounds. **Remaining:** BE NBT preservation & blockstate normalization on `try_select`. |
| **`create:extendo_grip`** | `mods/create/equipment.rs`, `entity/player.rs` | **FIXED** *(minor gap remains, Batch 1)* | **Fixed:** 4-air Backtank cost & Unbreaking (I4); `+2.0` attack knockback verified in `player.rs:1114`. **Remaining:** non-logistics entity hit-point forwarding & line-of-sight reach penalty. |
| **`create:schematic`, `create:schematic_and_quill`, `create:empty_schematic`** | `mods/create/schematics.rs` | **FIXED** *(Batch 6)* | **Fixed:** `transform_pos` + `transform_block_state` (mirror & rotation); BE NBT capture & placement; hotbar slot sync on instant/sync packets; 256-block distance guard on instant capture; 60s idle timeout cleanup on `ACTIVE_UPLOADS`. |
| **`create:sand_paper`, `create:red_sand_paper`** | `mods/create/equipment.rs` | **FIXED** *(minor gap remains, Batch 1)* | **Fixed:** Unbreaking & break status via `damage_item_in_inventory_slot` (I4); crafting remainder preserved. **Remaining:** `create:sanding_short`/`long` sounds & recipe chance/multi-output. |
| **`create:cardboard_sword`** | `mods/create/equipment.rs`, `entity/player.rs` | **FIXED** *(minor gap remains, Batches 1 & 5)* | **Fixed:** `create:cardboard_sword` sound; skips bosses for Slowness X; `0.6x` sprinting attacker horizontal damping; 1000t burn time (I2). **Remaining:** `stopRiding()` dismount & Knockback-only enchant restriction. |
| **`create:tree_fertilizer`** | `mods/create/equipment.rs`, `mods/create/mod.rs` | **FIXED** *(Batch 4)* | **Fixed:** registered `TreeFertilizerItem` (grows saplings with growth particles/sound & consumes in survival). |
| **`create:crafting_blueprint`** | *(none)* | **MISSING** | Unimplemented (`BlueprintItem`, `BlueprintEntity`, `BlueprintMenu`, `BlueprintAssignCompleteRecipePacket`). |

---

## 2. Armor, Wearables, Consumables, Fuels, Buckets & Special Materials

| Item(s) | Rust File(s) | Verdict | Key Findings |
|---|---|---|---|
| **`create:copper_backtank`, `create:netherite_backtank` (+ `*_placeable`)** | `mods/create/equipment.rs` | **FIXED** *(Batches 1, 2, 5)* | **Fixed:** survival equipping & armor attributes (I1); preserves `EnchantmentsImpl` (extracting `create:capacity` level) & `CustomNameImpl` across place/break/quick-equip; syncs when charging finishes; clamps air to `max_air`; `4`-air tool cost (I4); S1 BE cleanup. |
| **`create:copper_diving_helmet`, `create:netherite_diving_helmet`** | `mods/create/equipment.rs` | **FIXED** *(minor gap remains, Batches 1 & 5)* | **Fixed:** survival equipping & armor attributes (I1); Netherite lava diving requires full 4-piece fire-resistant armor; skips air drain in Creative; calls `breath_manager.reset(player)` to sync air bubbles to client. **Remaining:** inherent Aqua Affinity I. |
| **`create:goggles`** | `mods/profile.rs`, `kinetics/machines/burner.rs`, `kinetics/arm.rs`, `logistics/frogport.rs` | **FIXED** *(Batch 1)* | **Fixed:** equippable in Head slot via `EquippableImpl` & modded armor tag check (I1); Blaze Burner / Mechanical Arm / Frogport dressing works. |
| **`create:copper_diving_boots`, `create:netherite_diving_boots`** | `mods/profile.rs`, `kinetics/belt.rs` | **FIXED** *(minor gap remains, Batches 1 & 5)* | **Fixed:** survival equipping & armor attributes (I1); belt transport immunity in `belt.rs::can_be_transported`; counts toward full-set Netherite lava diving. **Remaining:** server-side underwater sinking/seafloor movement physics (client-authoritative in Pumpkin). |
| **`create:cardboard_helmet`, `cardboard_chestplate`, `cardboard_leggings`, `cardboard_boots`** | `mods/profile.rs` | **MAJOR GAP** *(equip & fuel fixed, Batch 1)* | **Fixed:** survival equipping & armor attributes (I1) + 1000t burn time (I2). **Remaining:** `CardboardArmorHandler` crouch-box stealth hitbox & mob target clearing. |
| **`create:builders_tea`** | `mods/profile.rs`, `entity/living.rs` | **FIXED** *(Batch 1)* | **Fixed:** returns `minecraft:glass_bottle` on drink; 42-tick drink duration. |
| **`create:honey_bucket`, `create:chocolate_bucket`** | `mods/create/fluids/processing.rs`, `item/items/bucket.rs`, `block/blocks/redstone/dispenser.rs`, `fluids/tank.rs` | **FIXED** *(Batch 3)* | **Fixed:** empty bucket & dispensers scoop/place `create:honey` and `create:chocolate` source blocks; Fluid Tank properly decrements/returns stacked buckets. |
| **`create:blaze_cake`, `create:creative_blaze_cake`, `create:cardboard`** (fuels) | `mods/profile.rs`, `kinetics/machines/burner.rs`, `furnace_like_block_entity.rs` | **FIXED** *(Batch 1)* | **Fixed:** all Create furnace fuels work in vanilla furnaces and Blaze Burners (I2). |
| **`create:experience_nugget`** | `mods/create/equipment.rs`, `mods/create/mod.rs` | **FIXED** *(Batch 4)* | **Fixed:** registered `ExperienceNuggetItem` (consumes 1 or full stack when sneaking, spawns XP orbs with velocity & amethyst break sound). |
| **`create:chromatic_compound`, `create:shadow_steel`, `create:refined_radiance`** | *(none)* | **MISSING** | Unimplemented (`NoGravMagicalDohickyItem`/`ChromaticCompoundItem`: zero-gravity float, void -> Shadow Steel, light absorption -> Refined Radiance). |
| **`create:incomplete_precision_mechanism`, `create:unprocessed_obsidian_sheet`, `create:incomplete_track`** | `mods/create/kinetics/processing.rs`, `mods/profile.rs` | **FIXED** *(Batch 4)* | **Fixed:** `create:sequenced_assembly` component codec registered & `SequencedAssemblyRecipe` progression wired into Press, Deployer, Saw, and Spout. |
| **`create:bar_of_chocolate`, `create:sweet_roll`, `create:chocolate_glazed_berries`, `create:honeyed_apple`** | `mods/profile.rs`, `entity/living.rs` | **OK** | Food nutrition, saturation, eat duration, sounds, and consumption work via profile dump. |
| **`create:crafter_slot_cover`** | `kinetics/machines/crafter.rs` | **OK** | Apply, empty-hand remove, survival consume/return, and break drop match Create 6.0.10. |

---

## 3. Logistics, Contraption, Kinetic & Train Items

| Item(s) | Rust File(s) | Verdict | Key Findings |
|---|---|---|---|
| **`create:linked_controller`** | `mods/create/redstone_link.rs` | **FIXED** *(Batch 1)* | **Fixed:** closed `GhostSlot` item dupe/loss exploit (I3); locked edited hotbar slot; bind reach check, offhand support & `sync_hand_slot`; sneak-lectern mount fix. |
| **`create:belt_connector`** | `mods/create/kinetics/belt.rs` | **FIXED** *(Batch 1)* | **Fixed:** downward vertical belt direction bug (no longer builds 1001 belts into the sky); `is_shaft` restricted to bare `create:shaft`; waterlogging & `WOOL_PLACE` sound; dye consumption & water/sponge wash. |
| **`create:schedule`** | `mods/create/trains/train.rs`, `trains/mod.rs` | **FIXED** *(minor gap remains, Batch 6)* | **Fixed:** registered `ScheduleItem` in `ItemRegistry`; `handle_configure_schedule` decodes & saves NBT schedule payload + syncs hotbar slot; applying schedule to train controls attaches it; station `drop_schedule` returns it. **Remaining:** full autonomous `ScheduleRuntime` execution loop. |
| **`create:filter`, `create:attribute_filter`, `create:package_filter`** | `mods/create/logistics/filter.rs`, `mods/create/mod.rs`, `net/java/mod.rs` | **FIXED** *(attribute filter remaining, Batch 5)* | **Fixed:** registered `FilterItem` (`create:filter` + `create:package_filter`), implemented `FilterScreenHandler` (18 ghost slots + locked held slot) & `handle_configure_filter` (`create:configure_filter`), `PackageFilter` address matching, package style+address matching in `test_direct`, and fluid filtering via `test_fluid`. **Remaining:** `create:attribute_filter` & 28 `AllItemAttributeTypes`. |
| **`create:cardboard_package_*` & `create:rare_*_package`** (14 styles) | `mods/create/logistics/package.rs`, `package_entity.rs`, `chute.rs`, `depot.rs`, `funnel.rs`, `ejector.rs`, `belt.rs` | **FIXED** *(minor gaps remain, Batch 5)* | **Fixed:** `PackageEntity` intake on Chutes, Depots, Funnels, Belts, and Weighted Ejectors; offhand open/place/throw support; 5 HP fire burn before popping; void discard without loot; `may_build()` hurt check. **Remaining:** Spawn Egg entity spawning on unpack. |
| **`create:empty_blaze_burner`** | `kinetics/machines/burner.rs` | **FIXED** *(Batch 4)* | **Fixed:** plays `BLAZE_HURT` + `FIRE_EXTINGUISH` sounds; added `is_alive()` double-capture guard. |
| **`create:vertical_gearbox`** | `kinetics/blocks.rs`, `mods/profile.rs` | **FIXED** *(Batch 4)* | **Fixed:** registered in `OTHER_NAME_BLOCK_ITEMS`; places vertical axis and drops `create:vertical_gearbox` on vertical sneak-wrench/break. |
| **`create:shopping_list`** | *(none)* | **MISSING** | Unimplemented (`ShoppingListItem` & Stock Keeper shop checkout). |
| **`create:minecart_coupling`** | *(none)* | **MISSING** | Unimplemented (`MinecartCouplingItem`, `CouplingCreationPacket`, `CouplingHandler`, `CouplingPhysics`). |
| **`create:minecart_contraption`, `create:furnace_minecart_contraption`, `create:chest_minecart_contraption`** | *(none)* | **MISSING** | Unimplemented (`MinecartContraptionItem`, `create:minecart_contraption_data` codec, rail/dispenser placement, wrench pickup). |

---

## Completed Priority Batches Summary

All P0, P1, and core P2 item gaps from this audit were fixed across Batches 1–6:
- **P0 (Batch 1 — `e82af3b17`)**: Closed `GhostSlot` dupe/loss exploit (`I3`), fixed `LinkedController` reach/lock/sync, fixed `BeltConnectorItem` vertical downward corruption & bare-shaft check, fixed `SuperGlueItem::take_glue`, enabled systemic modded armor equipping (`I1`) and furnace fuels (`I2`), fixed `BuildersTea` bottle return + 42t duration, and fixed Backtank `4`-air cost & Unbreaking (`I4`).
- **P1 (Batches 3–5 — `e19caf4f7`, `9a4fca8d4`, `24e134f82`)**: Implemented `FilterItem` + `FilterScreenHandler` (`create:filter` + `create:package_filter`), `PackageEntity` intake on all 5 logistics carriers + offhand/burn/void/may_build, `VerticalGearbox`, `ExperienceNugget`, `TreeFertilizer`, `SequencedAssembly` items/progression, `Backtank` NBT/enchant preservation, `DivingHelmet` bubble sync + full-set Netherite lava diving, `DivingBoots` belt immunity, honey/chocolate bucket & dispenser scooping, `WrenchItem` minecart instant-kill + `#create:wrench_pickup` + `#c:tools/wrench`, and `EmptyBlazeBurner` sounds/guard.
- **P2 (Batches 5–6 — `24e134f82`, `f1f51d91d`)**: Fixed `PotatoCannon` safe chorus teleport + block-hit planting + sound, `SymmetryWand` durability/may_build/bounds, `Worldshaper` Creative/bedrock guard + 2D surface brush + sounds, `CardboardSword` sound/bosses/damping, `Schematic` rotation/mirror/BE NBT/slot sync/distance guard/upload timeout, and `ScheduleItem` + `handle_configure_schedule` + train attachment/drop.
- **Remaining unimplemented P2 niche items**: `create:crafting_blueprint`, `create:attribute_filter` (28 attribute types), `create:shopping_list`, `create:minecart_coupling`, `create:minecart_contraption` (x3), `create:chromatic_compound`/`shadow_steel`/`refined_radiance`, and `CardboardArmorHandler` stealth hitbox.
