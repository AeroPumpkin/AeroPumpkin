# Create 6.0.10 Non-Static Block Parity Audit (AeroPumpkin vs Create 6.0.10 Java)

Full line-by-line comparison of every non-static Create block, block entity, entity, and packet handler in `crates/pumpkin-core/src/mods/create/` against Create 6.0.10 (`com.simibubi.create.*`, matching `Creators-of-Create/Create` 6.0.10 for Minecraft 1.21.1).

Legend:
- **FIXED**: Verified broken during this audit and fixed in the current working tree.
- **BROKEN**: Core functionality fails, corrupts state, dupes/deletes items, or desyncs client/server.
- **MAJOR GAP**: Primary mechanics partially work, but key vanilla Create features or interactions are missing/wrong.
- **MINOR GAP**: Functional parity mostly holds; polish/sounds/waterlogging/edge cases differ.
- **OK**: Verified against Create 6.0.10 Java.

---

## Cross-Cutting / Systemic Issues

1. **Systemic S1 — Cleanup inside `BlockBehaviour::on_state_replaced` calling `world.get_block_entity()` is dead code** (`crates/pumpkin-core/src/world/mod.rs:5032-5053`)
   - `World::set_block_state` runs `entity.on_block_replaced` and removes the BE *before* calling `BlockBehaviour::on_state_replaced`, so `world.get_block_entity()` inside `on_state_replaced` is **always `None`**.
   - Affects **12 block entities** (must move cleanup into `BlockEntity::on_block_replaced`):
     - `PumpBlockEntity` (`fluids/pipe.rs:1645`), `FluidValveBlockEntity` (`fluids/pipe.rs:1817`), `HosePulleyBlockEntity` (`fluids/hose_pulley.rs:484`), `PoweredShaftBlockEntity` (`fluids/steam.rs:647` -> ghost generator SU), `FlywheelBlockEntity` (`fluids/steam.rs:762`), `FlapDisplayBlockEntity` (`displays.rs:1174`), `BacktankBlockEntity` (`equipment.rs:1686`), `ItemDrainBlockEntity` (`fluids/processing.rs:384` -> held item lost), `RedstoneLinkBlockEntity` (`redstone_link.rs:869` -> ghost wireless power in `NETWORKS`), `LecternControllerBlockEntity` (`redstone_link.rs:1244` -> deletes Linked Controller), `SmartObserverBlockEntity` (`observers.rs:344` -> filter item lost), `ThresholdSwitchBlockEntity` (`observers.rs:897` -> filter item lost).
2. **Systemic S2 — `diode_state_replaced` condition is always false** (`redstone.rs:584-588`)
   - Compares `Block::from_state_id(args.old_state_id) != args.block` where both come from `old_block` -> always false. Breaking any powered Pulse Repeater, Pulse Extender, Pulse Timer, Powered Latch, or Toggle Latch leaves ghost power in front.
3. **Systemic S3 — No `create:sequenced_assembly` recipe support**
   - Neither `press.rs`, `saw.rs`, nor `deployer.rs` resolves `SequencedAssemblyRecipe` steps (breaks Precision Mechanism, Sturdy Sheet, Train Track, etc.).
4. **Systemic S4 — Custom Create damage types unused**
   - `breaking.rs:433` (drill/saw -> `GENERIC`), `crusher.rs:715` (`GENERIC`), `fan.rs:236` (`LAVA`/`IN_FIRE`), `cuckoo.rs:161` (default explosion).
5. **Systemic S5 — Missing waterlogged fluid ticks (`get_state_for_neighbor_update`)**
   - Affects `DrillBlock`, `SmartFluidPipeBlock`, `FluidValveBlock`, `SteamEngineBlock`, `NixieTubeBlock`, `FlapDisplayBlock`, `DeskBellBlock`, `MetalLadderBlock`, `MetalScaffoldingBlock`, `MetalGirderBlock`, `PlacardBlock`, `TrainTrapdoorBlock`, `CopycatBlock`, `ToolboxBlock`, `ClipboardBlock`.

---

## 1. Kinetics & Machines (`mods/create/kinetics/`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Mechanical Crafter** | `kinetics/machines/crafter.rs` | **FIXED** *(minor gaps remain)* | **Fixed:** full-slot click extraction/placement bug, break-time chain eject & `ConnectedInput` group corruption, crafting remaining items (buckets/bottles/bowls), phantom craft on slot cover, belt `can_insert_from_side` bypass, `CrafterUnpackingHandler` in `packager.rs`, `Pointing::next` cycle order, `Redraw` on disk saves & group-1 merge, `4/16` wrench margin. **Remaining:** `DynamicRecipe::Special` (Fireworks/etc.) & `decode_mechanical_crafting` component/custom ingredients (`mods/profile.rs:2476`). |
| **Mechanical Arm** | `kinetics/arm.rs` | **BROKEN** | `Saw`, `Campfire`, `Composter`, `Jukebox`, `RespawnAnchor` selectable but `insert`/`extract` return `None` (`arm.rs:321-380`); `ForcedRoundRobin` ignored in `search_for_item` (`arm.rs:647`); missing `Spout`/`ItemDrain` targets; goggles cannot be removed/dropped. |
| **Mechanical Belt** | `kinetics/belt.rs` | **BROKEN** | Sneak-wrench returns `PassToDefaultBlockAction` before checking `wrench::is_wrench` (`belt.rs:3138`); dyeing never consumes dye & no water/sponge wash (`belt.rs:3154`); `direct_input_at` omits upright Saw; `can_support_belt_funnels` omits Ejector & upright Saw. |
| **Mechanical Saw** | `kinetics/saw.rs` | **BROKEN** | Filter read/written to NBT but never applied or settable (`on_short_interact`/`set_value_settings` missing); missing Stonecutter recipes, `PackageItem` unpacking, `SequencedAssembly`; missing `tryExportingToBeltFunnel`; not in `inventory::handler_at` / `belt::direct_input_at`; wrench doesn't flip `FLIPPED`. |
| **Crushing Wheel & Controller** | `kinetics/crusher.rs` | **BROKEN** | `CrushingWheelBlock` has no `use_with_item` wrench support (`crusher.rs:885`); `bypass: Vec<i32>` leaks memory forever (`crusher.rs:254,640`); `crush_inventory` drops `crafting_remaining_item`. |
| **Chain Conveyor** | `kinetics/chain_conveyor.rs` | **BROKEN** | `handle_connect_packet` (`chain_conveyor.rs:1441`) refunds chains before checking connection existence (infinite chain dupe!) and consumes before checking already-connected without validating item is a chain; `can_accept_more_packages` counts map keys instead of total travelling packages. |
| **Water Wheel & Large Water Wheel** | `kinetics/generators.rs` | **BROKEN** | Hubs lack `wrench::is_wrench` handling (`generators.rs:1110,1244`); `fluid_flow`/`solid_face` check `"minecraft:bubble_column"` / `"minecraft:ice"` (Pumpkin vanilla names have no `minecraft:` prefix) & wrong property `"drag_down"` -> bubble columns never spin water wheels. |
| **Hand Crank & Copper Valve Handle** | `kinetics/generators.rs` | **BROKEN** | Neither calls `wrench::use_on` (`generators.rs:451-475`); dyeing Valve Handle never consumes dye and destroys BE (wiping `ScrollValue` angle). |
| **Gearbox & Vertical Gearbox** | `kinetics/blocks.rs` | **BROKEN** | `create:vertical_gearbox` item is not registered (`GearboxBlock::on_place` always places `axis="y"`). |
| **Turntable** | `kinetics/turntable.rs` | **BROKEN** | Missing `use_with_item` wrench support (`turntable.rs:21`). |
| **Basin** | `kinetics/machines/basin.rs` | **BROKEN** | `apply` destroys crafting remaining items (`basin.rs:250`); vanilla Potion Brewing (`PotionMixingRecipes`) completely missing (`basin.rs:1330`); `accept_outputs` misses `direct_input_at` (cannot spout sideways into funnels); `on_block_replaced` doesn't notify operator above; no comparator updates. |
| **Blaze Burner** | `kinetics/machines/burner.rs` | **BROKEN** | Feeding container fuels (Lava Bucket) destroys empty bucket (`burner.rs:480,583`); `set_block_heat` doesn't notify Basin above (Press/Mixer stalls up to 200 ticks). |
| **Deployer** | `kinetics/machines/deployer.rs` | **BROKEN** | Clicking with Mechanical Arm puts Arm in hand instead of selecting (`deployer.rs:1240`); missing `SequencedAssemblyRecipe`; creative swap consumes held item; `activate_punch` deals flat `2.0` damage & won't break blocks empty-handed; `activate_use` only supports `item_application` + raw `default_state`. |
| **Encased Fan & Nozzle** | `kinetics/machines/fan.rs` | **BROKEN** | `apply_item_entity` (`fan.rs:412`) doesn't reset `fan_processing()` on normal `ItemEntity`, blocking multi-step blasting/smoking (e.g. Cobblestone -> Stone -> Smooth Stone); `find_handlers` omits Weighted Ejector. |
| **Mechanical Press** | `kinetics/machines/press.rs` | **BROKEN** *(cross-cutting)* | `belt_recipe` omits `SequencedAssemblyRecipe`; `on_place` ignores sneaking reversal. Core pressing/world/belt/basin modes OK. |
| **Creative Motor** | `kinetics/blocks.rs` | **MAJOR GAP** | `set_value_settings` clamps `value.max(1)` (cannot set 0 RPM); `read` defaults missing `ScrollValue` to 0 instead of 16. |
| **Rotation Speed Controller** | `kinetics/relays.rs` | **MAJOR GAP** | `set_value_settings` clamps `value.max(1)` (cannot set 0 RPM); `read_extra` defaults missing `ScrollValue` to 0 instead of 16. |
| **Speedometer & Stressometer** | `kinetics/relays.rs` | **MAJOR GAP** | Never call `world.update_comparators` on speed/stress changes. |
| **Millstone** | `kinetics/machines/millstone.rs` | **MAJOR GAP** | `tick_millstone` checks `item_count == 64` instead of `get_max_stack_size()` -> 1-stack / 16-stack outputs overflow & void. |
| **Mechanical Mixer** | `kinetics/machines/mixer.rs` | **MAJOR GAP** | Missing Potion Brewing via `basin.rs`; `processing_ticks` defaults to 0 instead of -1. Core mixing OK. |
| **Mechanical Drill** | `kinetics/drill.rs`, `breaking.rs` | **MINOR GAP** | Custom damage type & waterlog neighbor tick. Core mining/cobble-gen/stress OK. |
| **Cuckoo Clock** | `kinetics/machines/cuckoo.rs` | **MINOR GAP** | Overworld-only check instead of `dimension.natural()`; custom explosion damage type; `write_nbt` clears `send_animation` on disk saves. |
| **Clutch / Gearshift / Chain Drives / Sequenced Gearshift** | `kinetics/blocks.rs`, `relays.rs` | **OK** | Registration, packet codecs, NBT, comparators, redstone flanks, wrenching, and kinetic modifiers match Java. |

---

## 2. Logistics (`mods/create/logistics/`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Factory Gauge** | `logistics/factory_panel.rs` | **FIXED** *(minor/P2 gaps remain)* | **Fixed:** split `LogisticallyLinkedItem::use_on_block` (no longer hijacked as Stock Link), floor/ceiling placement facing, 4-quadrant `get_targeted_slot_local` placement/add/sneak-wrench/break-drop/disconnect, passed `packet.behaviour` into `on_short_interact` + wrench arrow bend + tuning held linked items, `SetItemScreenHandler::on_closed` save, `"Redraw"` client NBT marker, removed bogus `POWERED=true` that powered Restocker Packagers, live network `RequestPromiseQueue` + `PackagerBlockEntity::submit_new_arrivals`, Restocker `ignored_inventory` anti-self-order, consolidated recipe requests with `PackageOrderWithCrafts`, `redstoneReset` 10th packet field, and gauge `relocate` (`moveTo`). **Remaining:** Redstone Link `FactoryPanelSupportBehaviour` bidirectional power (`LinkedGauges`). |
| **Stock Link / Global Logistics** | `logistics/stock_link.rs` | **FIXED** *(minor gap remains)* | **Fixed:** `LogisticallyLinkedItem::use_on_block` properly dispatches `STOCK_LINK`/`STOCK_TICKER`/`REDSTONE_REQUESTER`/`FACTORY_GAUGE`, live network `RequestPromiseQueue`, `ignored_inventory` overloads, `unloaded_link_count`, tuning from Redstone Requester. **Remaining:** Stock Link `placement_state` floor/ceiling facing inversion (`stock_link.rs:931`), `broadcast_package_request` returning `true` when `per_packager` is empty. |
| **Packager & Repackager** | `logistics/packager.rs` | **FIXED** *(minor gap remains)* | **Fixed:** `on_neighbor_update` activation moved inside `previously_powered != now_powered`, `submit_new_arrivals` promise deduction, `CrafterUnpackingHandler` in `unwrap_box`. **Remaining:** `BasinUnpackingHandler` & neighbor-change `trigger_stock_check`. |
| **Depot** | `logistics/depot.rs` | **FIXED** *(major gap remains)* | **Fixed:** `on_use` `std::mem::take` bug that permanently shrank `output` Vec to length 0. **Remaining:** `on_landed` ignores `PackageEntity`. |
| **Package Frogport** | `logistics/frogport.rs` | **FIXED** *(minor gap remains)* | **Fixed:** `try_pulling_outgoing` now recognizes `create:repackager` in addition to `create:packager`. **Remaining:** `on_block_replaced` doesn't drop in-flight `animated_package`. |
| **Redstone Requester** | `logistics/redstone_requester.rs` | **BROKEN** *(placement fixed)* | **Fixed:** placement no longer hijacked by Stock Link, fixed `axis` 90° rotation. **Remaining:** `RequesterScreenHandler::on_closed` empty (non-JEI GUI slot edits don't save), `GhostSlot` moves real items instead of cloning, `AutoRequestData` not applied on place / written by Stock Ticker. |
| **Andesite & Brass Tunnel** | `logistics/tunnel.rs` | **BROKEN** | `ConnectedLeft`/`ConnectedRight` swapped (`tunnel.rs:297`); `Filters` NBT schema mismatch vs `SidedFilteringBehaviour` (`tunnel.rs:193,718`); missing `on_neighbor_update` break when belt removed; `ForcedRoundRobin` skips blocked outputs; `Synchronize` stalls; Andesite Tunnel `ItemHandler` rejects instead of delegating to belt. |
| **Table Cloth (Shop)** | `logistics/table_cloth.rs` | **MAJOR GAP** | Decorative works, Shop mode unimplemented (`AutoRequestData`, `useShop`, `ShoppingListItem`); `is_shop()` false-positives on Java-saved decorative cloths. |
| **Stock Ticker** | `logistics/stock_ticker.rs` | **MAJOR GAP** | Ordering & categories work; missing `encode_requester` (`programRequester`) and `ShoppingListItem` checkout. |
| **Package Postbox** | `logistics/postbox.rs` | **MAJOR GAP** | Inventory/GUI/lid work; `PostboxItem` doesn't suppress placement on `create:track_station`; train station mail transfer unwired (`trains/station.rs:629`). |
| **Weighted Ejector** | `logistics/ejector.rs` | **MAJOR GAP** | `handle_ejector_elytra` sets `fall_flying` without checking worn Elytra (`ejector.rs:858`); `handle_place_ejector` skips `kinetics::reset`; missing `EarlyTarget` raycast & `PackageEntity` landing. |
| **Andesite & Brass Funnel** | `logistics/funnel.rs` | **MAJOR GAP** | `on_entity_collision` ignores `PackageEntity`; belt funnel placement/mode caching edge cases. |
| **Chute & Smart Chute** | `logistics/chute.rs` | **MAJOR GAP** | `item_lands` ignores `PackageEntity`; missing `onAdded` / `blockBelowChanged` airflow triggers. |
| **Item Vault** | `logistics/vault.rs` | **OK** | Multiblock connectivity, item placement, `CombinedVaultHandler`, wrenching, comparators, and NBT match Java. |

---

## 3. Fluids, Redstone, Displays, Observers, Rails/Bells, Decoration & Equipment

| Area | Block / BE | File | Verdict | Key Findings |
|---|---|---|---|---|
| **Fluids** | Fluid Pipe / Encased / Glass | `fluids/pipe.rs` | **BROKEN** | Brackets cannot attach (`decoration.rs:820` requires `KineticEntity`); wrench fails on elbows/tees; missing cross-stream fluid reactions; single-branch flow visual only. |
| **Fluids** | Mechanical Pump | `fluids/pipe.rs` | **BROKEN** | S1 (`kinetics::removed` dead); single shared `open_end_buffer` corrupts drain+fill (`pipe.rs:425`); `fill_open_end` voids fluid into existing source blocks (`pipe.rs:1027`). |
| **Fluids** | Fluid Valve | `fluids/pipe.rs` | **BROKEN** | S1 (`kinetics::removed` dead); pointer writes `Speed=0` & syncs every tick; placement ignores adjacent pipes. |
| **Fluids** | Smart Fluid Pipe | `fluids/pipe.rs` | **BROKEN** | Filter item never dropped on break; list/attribute filters return `true` (allow all fluids); no flow visual NBT. |
| **Fluids** | Fluid Tank / Creative Tank / Boiler | `fluids/tank.rs` | **BROKEN** | Creative tank cannot be emptied with bucket (`tank.rs:1333`); boiler changes don't sync while active (`tank.rs:412`); comparators on non-controller blocks never update (`tank.rs:949`); `supply_over_time` zeroed on read. |
| **Fluids** | Steam Engine & Powered Shaft | `fluids/steam.rs` | **BROKEN** | Breaking tank leaves Powered Shaft generating forever (`steam.rs:149`); missing `convertToDirection` & auto direction flip (`steam.rs:163`); S1 on `PoweredShaft`; missing Shaft `PlacementHelper`. |
| **Fluids** | Flywheel | `fluids/steam.rs` | **BROKEN** | S1 (`kinetics::removed` dead in `on_state_replaced`). |
| **Fluids** | Steam Whistle & Extension | `fluids/steam.rs` | **BROKEN** | Extending consumes whistle in survival (`steam.rs:1029`); server plays overlapping flute sound (`steam.rs:829`); floats when tank removed; extension missing wrench/sneak-wrench. |
| **Fluids** | Item Drain | `fluids/processing.rs` | **BROKEN** | S1 (held item never dropped on break); ejects through solid blocks & drops items when target full (`processing.rs:194`); no dropped-item pickup; missing comparator update. |
| **Fluids** | Spout | `fluids/processing.rs` | **BROKEN** | Passes fillable items when tank empty/low instead of `HOLD` (`processing.rs:621`); missing `"Splash"` NBT & spouting sound; cauldron stuck at level 1; doesn't fill tanks/basins; double-decrements ticks at tick 5. |
| **Fluids** | Hose Pulley | `fluids/hose_pulley.rs` | **BROKEN** | S1 (`kinetics::removed` dead); `fill` simulate deadlocks at 1500 mB (`hose_pulley.rs:182`); uncached 10k-node BFS runs twice/tick (`hose_pulley.rs:212`); drains at `y-1` when retracted (`offset == 0`, line 124). |
| **Redstone** | Pulse Repeater / Extender / Timer / Powered & Toggle Latch | `redstone.rs` | **BROKEN** | S2 (`diode_state_replaced` always false -> ghost power in front on break). Core diode/latch state machines OK. |
| **Redstone** | Redstone Link | `redstone_link.rs` | **BROKEN** | S1 (never unregistered from `NETWORKS` -> ghost wireless power); sneaking w/ item toggles mode (`redstone_link.rs:922`); `LinkedGauges` ignored. |
| **Redstone** | Lectern & Linked Controller | `redstone_link.rs` | **BROKEN** | S1 (breaking/reverting deletes Linked Controller); hotbar bind/menu save doesn't sync slot (`redstone_link.rs:1458,1703`); detach range 8m vs 1.8m. |
| **Redstone** | Analog Lever / Rose Quartz Lamp / Redstone Contact | `redstone.rs`, `contraption/elevator.rs` | **OK** | Verified parity with Create 6.0.10. |
| **Displays** | Nixie Tube (16 colors) | `displays.rs` | **BROKEN** | Dyeing row doesn't re-sync restored BE to clients (`displays.rs:550`); doesn't notify Display Links. |
| **Displays** | Display Board (Flap Display) | `displays.rs` | **BROKEN** | S1 (`kinetics::removed` dead); `is_ctrl` vs `x_size` mismatch allows overlapping controllers (`displays.rs:845`); missing `updateShape`; `write_to_display_target` skips `dndecor` boards. |
| **Displays** | Display Link | `displays.rs` | **BROKEN** | `"TargetType"` never written to `chunk_data_nbt` (`displays.rs:1583,1889`); `configure()` skips sync when inactive/powered; Stopwatch redstone reset broken (`displays.rs:1808`); 7 advertised default sources unimplemented. |
| **Observers** | Content Observer (`SmartObserver`) | `observers.rs` | **BROKEN** | S1 (filter item never dropped on break); Fluid Pipe flow observation completely missing (`observers.rs:206`). |
| **Observers** | Threshold Switch (`StockpileSwitch`) | `observers.rs` | **BROKEN** | Multiplies `off_below`/`on_above` by 64 AGAIN when `in_stacks=true` (64x too high, `observers.rs:647`); S1 (filter item lost on break). |
| **Rails/Bells** | Peculiar & Haunted Bell | `rails_bells.rs` | **BROKEN** | Missing `canRingFrom` face/height check, uses player facing instead of hit dir (`rails_bells.rs:815`); missing support/break check & `double_wall`; vanilla sound. |
| **Rails/Bells** | Controller Rail | `rails_bells.rs` | **MAJOR GAP** | Missing `can_place_at` / auto-slope; wrench can't reverse flat rail (`backwards` never flipped). |
| **Rails/Bells** | Desk Bell | `rails_bells.rs` | **MINOR GAP** | Vanilla bell sound; rings while holding blocks; missing waterlog tick. |
| **Decoration** | Brackets | `decoration.rs` | **BROKEN** | Cannot attach to `create:fluid_pipe` (`decoration.rs:820`). |
| **Decoration** | Placard | `decoration.rs` | **MAJOR GAP** | Doesn't evaluate `create:filter` / `create:attribute_filter` held inside placard (`decoration.rs:1203`). |
| **Decoration** | Copycats (Step / Panel / Bars) | `decoration.rs` | **MAJOR GAP** | Missing `cycleMaterial`, face/axis orientation on apply, offhand auto-apply, creative no-drop, neighbor copy. |
| **Decoration** | Sliding Doors / Cardboard | `decoration.rs` | **OK** | Verified parity with Create 6.0.10. |
| **Equipment** | Toolbox (16 colors) | `equipment.rs` | **BROKEN** | `chunk_data_nbt` omits `Inventory` & `UniqueId` (radial menu always empty, `equipment.rs:669`); `player_toolbox_links` stubbed (unequip no-op); placing/breaking wipes all items; no `ToolboxHandler.syncData`; `dispose_all` only scans linked hotbar slots. |
| **Equipment** | Clipboard | `equipment.rs` | **BROKEN** | Missing sneak-click/left-click pickup, `can_place_at`, `updateShape`, wrench; `player_placed` doesn't sync BE or check offhand; held edit doesn't sync slot. |
| **Equipment** | Backtank | `equipment.rs` | **BROKEN** | S1 (`kinetics::removed` dead in `on_state_replaced`). |

---

## 4. Contraptions, Trains & Schematics (`mods/create/{contraption,trains,schematics.rs,equipment.rs}`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Schematicannon** | `equipment.rs:2154` | **BROKEN** | Stub: `tick()` only burns gunpowder; never loads `.nbt`, scans inventories, launches `FlyingBlocks`, places blocks, or prints checklists; drops nothing on break. |
| **Track Signal** | `trains/station.rs:942` | **BROKEN** | No signal-block graph splitting or train occupancy detection (`tick()` only checks redstone); trains never stop at red signals; wrenching type desyncs graph. |
| **Train Assembly / Disassembly / Schedules** | `trains/train.rs`, `trains/station.rs` | **BROKEN** | Disassembly discards all BE NBT & mangles rotation (`train.rs:1244`); assembly only scans East/South & 1 single-bogey carriage (`train.rs:1001`); schedule edit is a stub (`train.rs:2488`); relocation collapses multi-bogey/carriage trains; collision packet is a no-op. |
| **Train Track Placement** | `trains/track.rs` | **BROKEN** | Forces all 2-click placements to Bezier curves with wrong start/tangents (`track.rs:584`); 1 track builds arbitrary-length curves in survival; curved destruction drops nothing & lacks reach check; fake tracks delayed up to 100 ticks. |
| **Sticker** | `contraption/sticker.rs` | **BROKEN** *(bounce)* | `updateEntityAfterFallOn` reads `block_pos` instead of `block_pos.down()` -> bounce never triggers (`sticker.rs:148`). Redstone/sticky OK. |
| **Windmill & Mechanical Bearing** | `contraption/bearing.rs` | **BROKEN** *(wrench)* | `use_bearing_with_item` checks `== Success` while `wrench::use_on` returns `SuccessServer` -> wrenching a running bearing never disassembles (`bearing.rs:730`); Windmill disassemble snaps to 90° instead of 0° (`bearing.rs:344`). |
| **Cart Assembler** | `contraption/cart.rs` | **MAJOR GAP** | `horizontal_direction` inverted 180° (`cart.rs:344`); wrench doesn't cycle `backwards`; breaking drops no rail; missing player collision cutout & coupled carts. |
| **Track Station** | `trains/station.rs` | **MAJOR GAP** | Places bogeys without an assembling station (`station.rs:766`); ignores `drop_schedule`; postbox mail transfer stubbed; name not restored from `GlobalStation`. |
| **Track Observer** | `trains/station.rs` | **MAJOR GAP** | Ignores filter against train cargo; coarse 2-block center check (`train.rs:1277`); filter change doesn't update `RAILWAYS`. |
| **Train Controls / Carriage Entity** | `trains/train.rs` | **MAJOR GAP** | `try_handle_carriage_interact` blocks all non-controls clicks on trains (seats, chests, doors, burners); unvalidated control/honk packets. |
| **Contraption Entity** | `contraption/entity.rs` | **MAJOR GAP** | `handle_interact` mutates contraption state & Deployer items *before* reach check (`entity.rs:4377-4465`); Z-axis omitted from reach bounds (`entity.rs:4356`); missing door/lever/button/burner moving interactions. |
| **Schematic Table & Packets** | `equipment.rs`, `schematics.rs` | **MAJOR GAP** | Creative `handle_place_schematic` has broken mirror/rotation math, doesn't rotate blockstates, drops BE NBT & entities (`schematics.rs:197,480`); instant schematic omits BEs/entities. |
| **Mechanical Piston** | `contraption/piston.rs` | **MAJOR GAP** | Collision rounds forward into obstacle (`piston.rs:498`); breaking while moving leaves poles/head; `on_stall` omits `force_move = true`. |
| **Rope Pulley** | `contraption/pulley.rs` | **MAJOR GAP** | Same collision & `on_stall` bugs; `initial_offset` not reset on disassemble; `create_ropes` overwrites solid blocks; `clear_rope_column` removes water. |
| **Elevator Pulley & Contact** | `contraption/elevator.rs` | **MAJOR GAP** | No mirror elevator pulleys; `ElevatorPulleyBlock` not wrenchable; moves 3x while `arrived == true`; door controls never actuate cabin doors. |
| **Gantry Shaft & Carriage** | `contraption/gantry.rs` | **MAJOR GAP** | Breaking middle shaft leaves split halves stuck powered (`gantry.rs:407`); Carriage doesn't drop when shaft removed. |
| **Portable Storage / Fluid Interface** | `contraption/psi.rs` | **MAJOR GAP** | Fluid PSI actor never reconnects if `connected_entity_id` cleared (`psi.rs:1093`); `notify_contraptions` misses trains. |
| **Mechanical Roller** | `contraption/roller.rs` | **MAJOR GAP** | `soul_sand` misclassified as falling; `try_fill` overwrites tracks/fragile blocks without breaking; `search_for_shared_values` doesn't bridge two rows; missing `can_place_at`. |
| **Linear & Radial Chassis** | `contraption/chassis.rs` | **MINOR GAP** | Radial chassis propagates laterally instead of axis-only; `included_linear` ignores `forcedMovement`. |
| **Clockwork Bearing** | `contraption/clockwork.rs` | **MINOR GAP** | Missing from `contraption::on_stall` dispatch (`contraption/mod.rs:155`). |
| **Contraption Controls** | `contraption/controls.rs` | **MINOR GAP** | Missing actionbar status message on toggle. |
| **Standard Bogey** | `trains/station.rs` | **MINOR GAP** | No straight-track validation on station targeting; upright standard bogeys only. |
| **Seat / Harvester / Plough** | `contraption/seat.rs`, `actors.rs` | **OK** | Verified parity with Create 6.0.10. |

---

## Recommended Next Fix Batches

1. **Batch A — Systemic S1 + S2 + High-Impact Quick Fixes** (fixes ~25 broken blocks in one clean sweep):
   - Move BE cleanup out of `on_state_replaced` into `on_block_replaced` for all 12 S1 block entities.
   - Fix `diode_state_replaced` (5 diodes/latches), `ThresholdSwitch` 64x stacks bug, `Sticker` bounce `block_pos.down()`, `WindmillBearing` `SuccessServer` wrench check, `ChainConveyor` chain dupe, `WaterWheel` bubble column/ice name check + wrench, `HandCrank`/`CrushingWheel`/`Turntable`/`ElevatorPulley` wrenching, `Belt` sneak-wrench, `Fan` multi-step reset, `Deployer` Mechanical Arm pass, `ContraptionEntity` reach-before-mutate + Z-axis, `Ejector` Elytra check.
2. **Batch B — Fluids Overhaul**:
   - Per-open-end `Pump` buffers + source-block check, `FluidTank` creative empty + boiler sync + non-controller comparators, `SteamEngine` ghost SU cleanup + `convertToDirection`, `Whistle` non-consuming extend + no duplicate flute, `ItemDrain` solid-block stop & hold-on-full, `Spout` HOLD-when-empty + cauldron levels 2-3 + Splash NBT, `HosePulley` simulate deadlock + retracted `offset==0` + cached BFS, Brackets on `FluidPipe`, `SmartFluidPipe` filter matching.
3. **Batch C — Processing & Machines**:
   - `SequencedAssemblyRecipe` support in `Press`/`Saw`/`Deployer`, `Basin` Potion Brewing + crafting remaining items + funnel spouting, `BlazeBurner` container fuel remainder, `Saw` filtering + Stonecutter + Package unpacking, `MechanicalArm` extra targets + ForcedRoundRobin, `Millstone` `get_max_stack_size()`, `VerticalGearbox` item registration.
4. **Batch D — Displays, Equipment & Logistics Remaining**:
   - `Toolbox` full client sync + item component persistence + unequip, `Clipboard` pickup/sync, `DisplayLink` `TargetType` + config sync + Stopwatch reset, `BrassTunnel` left/right + filter NBT, `RedstoneRequester` GUI save + `AutoRequestData`, `TableCloth` Shop mode, `PackageEntity` intake on Depot/Chute/Funnel/Ejector.
5. **Batch E — Trains & Schematics**:
   - `Track` straight/diagonal/slope placement + survival cost, `Train` assembly/disassembly NBT & rotation + multi-carriage/2-bogey + `CarriageContraptionEntity` interactions, `TrackSignal` graph splitting & occupancy, `Schematicannon` printer implementation.
