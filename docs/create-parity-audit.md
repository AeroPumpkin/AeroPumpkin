# Create 6.0.10 Non-Static Block Parity Audit (AeroPumpkin vs Create 6.0.10 Java)

Full line-by-line comparison of every non-static Create block, block entity, entity, and packet handler in `crates/pumpkin-core/src/mods/create/` against Create 6.0.10 (`com.simibubi.create.*`, matching `Creators-of-Create/Create` 6.0.10 for Minecraft 1.21.1).

Legend:
- **FIXED**: Verified broken/gapped during this audit and fixed across Batches 1–6 (remaining edge cases noted explicitly where applicable).
- **BROKEN**: Core functionality fails, corrupts state, dupes/deletes items, or desyncs client/server.
- **MAJOR GAP**: Primary mechanics partially work, but key vanilla Create features or interactions are missing/wrong.
- **MINOR GAP**: Functional parity mostly holds; polish/sounds/waterlogging/edge cases differ.
- **OK**: Verified against Create 6.0.10 Java.

---

## Cross-Cutting / Systemic Issues

1. **Systemic S1 — Cleanup inside `BlockBehaviour::on_state_replaced` calling `world.get_block_entity()`** — **FIXED** *(Batch 2)*
   - Moved BE cleanup into `BlockEntity::on_block_replaced` on all 12 affected block entities (`PumpBlockEntity`, `FluidValveBlockEntity`, `HosePulleyBlockEntity`, `PoweredShaftBlockEntity`, `FlywheelBlockEntity`, `FlapDisplayBlockEntity`, `BacktankBlockEntity`, `ItemDrainBlockEntity`, `RedstoneLinkBlockEntity`, `LecternControllerBlockEntity`, `SmartObserverBlockEntity`, `ThresholdSwitchBlockEntity`) plus `SmartFluidPipeBlockEntity`, `SchematicannonBlockEntity`, and `SchematicTableBlockEntity`.
2. **Systemic S2 — `diode_state_replaced` condition always false** (`redstone.rs`) — **FIXED** *(Batch 2)*
   - Now compares against the replacement block state so breaking any powered Pulse Repeater, Pulse Extender, Pulse Timer, Powered Latch, or Toggle Latch clears front power.
3. **Systemic S3 — `create:sequenced_assembly` recipe support** — **FIXED** *(Batch 4)*
   - Registered `ModdedComponentCodec::SequencedAssembly` (`create:sequenced_assembly`), decoded `SequencedAssemblyRecipe` in `mods/profile.rs`, added `sequenced_assembly_step`/`advance_sequenced_assembly` in `kinetics/processing.rs`, and wired into `Press`, `Deployer`, `Saw`, and `Spout`.
4. **Systemic S4 — Custom Create damage types unused** — **MINOR GAP** *(remaining)*
   - `breaking.rs` (drill/saw), `crusher.rs`, `fan.rs`, and `cuckoo.rs` still use vanilla damage types instead of Create's custom damage type registry entries.
5. **Systemic S5 — Waterlogged fluid ticks (`get_state_for_neighbor_update`)** — **PARTIALLY FIXED** *(Batch 3)*
   - Added waterlog neighbor fluid ticks on `SmartFluidPipeBlock`, `FluidValveBlock`, and `SteamEngineBlock`. Remaining decorative/display blocks still omit waterlog fluid tick scheduling.

---

## 1. Kinetics & Machines (`mods/create/kinetics/`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Mechanical Crafter** | `kinetics/machines/crafter.rs` | **FIXED** *(minor gaps remain)* | **Fixed:** full-slot click extraction/placement bug, break-time chain eject & `ConnectedInput` group corruption, crafting remaining items (buckets/bottles/bowls), phantom craft on slot cover, belt `can_insert_from_side` bypass, `CrafterUnpackingHandler` in `packager.rs`, `Pointing::next` cycle order, `Redraw` on disk saves & group-1 merge, `4/16` wrench margin. **Remaining:** `DynamicRecipe::Special` (Fireworks/etc.) & `decode_mechanical_crafting` component/custom ingredients (`mods/profile.rs`). |
| **Mechanical Arm** | `kinetics/arm.rs` | **FIXED** *(Batch 4)* | **Fixed:** `Saw`, `Campfire`, `Composter`, `Jukebox`, `RespawnAnchor`, `ItemDrain` insert/extract targets; `ForcedRoundRobin` next-output check in `search_for_item`; goggles removal & break drop. |
| **Mechanical Belt** | `kinetics/belt.rs` | **FIXED** *(Batches 1, 2, 4, 5)* | **Fixed:** vertical downward placement bug & bare-shaft `is_shaft` check; waterlogging & `WOOL_PLACE` sound; sneak-wrench check; dye consumption & water/sponge wash; upright `Saw` in `direct_input_at` & `can_support_belt_funnels`; `PackageEntity` intake; `DivingBoots` belt immunity. |
| **Mechanical Saw** | `kinetics/saw.rs` | **FIXED** *(Batch 4)* | **Fixed:** filtering (`on_short_interact`/`set_value_settings`/break drop), Stonecutter recipes, `PackageItem` unpacking, `SequencedAssemblyRecipe`, upright `SawItemHandler` in `inventory::handler_at` & `belt::direct_input_at`, wrench `FLIPPED` cycling. **Remaining:** `tryExportingToBeltFunnel`. |
| **Crushing Wheel & Controller** | `kinetics/crusher.rs` | **FIXED** *(Batch 2)* | **Fixed:** `CrushingWheelBlock` wrench support, `bypass` cap cleanup (no memory leak), crafting remaining items preserved in `crush_inventory`. |
| **Chain Conveyor** | `kinetics/chain_conveyor.rs` | **FIXED** *(Batch 2)* | **Fixed:** `handle_connect_packet` chain dupe & validation; `can_accept_more_packages` counts total travelling packages. |
| **Water Wheel & Large Water Wheel** | `kinetics/generators.rs` | **FIXED** *(Batch 2)* | **Fixed:** hub wrenching; `bubble_column` & `ice` Pumpkin block names + proper bubble column property check. |
| **Hand Crank & Copper Valve Handle** | `kinetics/generators.rs` | **FIXED** *(Batch 2)* | **Fixed:** wrench handling on both; Valve Handle dyeing consumes dye and preserves BE (`ScrollValue`). |
| **Gearbox & Vertical Gearbox** | `kinetics/blocks.rs` | **FIXED** *(Batch 4)* | **Fixed:** registered `create:vertical_gearbox` in `OTHER_NAME_BLOCK_ITEMS`, vertical `GearboxBlock::on_place`, and vertical sneak-wrench/break drop. |
| **Turntable** | `kinetics/turntable.rs` | **FIXED** *(Batch 2)* | **Fixed:** added `use_with_item` wrench support. |
| **Basin** | `kinetics/machines/basin.rs` | **FIXED** *(minor gap remains, Batch 4)* | **Fixed:** crafting remaining items preserved; `direct_input_at` spouting into funnels; `on_block_replaced` notifies operator above; comparator updates. **Remaining:** vanilla Potion Brewing (`PotionMixingRecipes`). |
| **Blaze Burner** | `kinetics/machines/burner.rs` | **FIXED** *(Batch 4)* | **Fixed:** container fuel remainders (Lava Bucket -> empty bucket) on click & Mechanical Arm; `set_block_heat` notifies Basin above. |
| **Deployer** | `kinetics/machines/deployer.rs` | **FIXED** *(minor gap remains, Batches 2 & 4)* | **Fixed:** Mechanical Arm click pass-through; `SequencedAssemblyRecipe`; creative swap no longer consumes held item; empty-handed punch breaks blocks. **Remaining:** full general item-use block placement beyond `item_application` + `default_state`. |
| **Encased Fan & Nozzle** | `kinetics/machines/fan.rs` | **FIXED** *(Batch 2)* | **Fixed:** resets `fan_processing()` on normal `ItemEntity` for multi-step blasting/smoking. **Remaining:** `find_handlers` Weighted Ejector & custom damage types. |
| **Mechanical Press** | `kinetics/machines/press.rs` | **FIXED** *(Batch 4)* | **Fixed:** `SequencedAssemblyRecipe` in `belt_recipe`; sneaking reversal in `on_place`. |
| **Creative Motor** | `kinetics/blocks.rs` | **FIXED** *(Batch 2)* | **Fixed:** allows 0 RPM in `set_value_settings`; defaults missing `ScrollValue` to 16. |
| **Rotation Speed Controller** | `kinetics/relays.rs` | **FIXED** *(Batch 2)* | **Fixed:** allows 0 RPM in `set_value_settings`; defaults missing `ScrollValue` to 16. |
| **Speedometer & Stressometer** | `kinetics/relays.rs` | **FIXED** *(Batch 2)* | **Fixed:** neighbor/comparator updates on speed/stress changes. |
| **Millstone** | `kinetics/machines/millstone.rs` | **FIXED** *(Batch 2)* | **Fixed:** respects `get_max_stack_size()` instead of hardcoding 64. |
| **Mechanical Mixer** | `kinetics/machines/mixer.rs` | **FIXED** *(minor gap remains, Batch 4)* | **Fixed:** `processing_ticks` defaults to `-1`. **Remaining:** Potion Brewing via `basin.rs`. |
| **Mechanical Drill** | `kinetics/drill.rs`, `breaking.rs` | **MINOR GAP** | Custom damage type & waterlog neighbor tick. Core mining/cobble-gen/stress OK. |
| **Cuckoo Clock** | `kinetics/machines/cuckoo.rs` | **MINOR GAP** | Overworld-only check instead of `dimension.natural()`; custom explosion damage type; `write_nbt` clears `send_animation` on disk saves. |
| **Clutch / Gearshift / Chain Drives / Sequenced Gearshift** | `kinetics/blocks.rs`, `relays.rs` | **OK** | Registration, packet codecs, NBT, comparators, redstone flanks, wrenching, and kinetic modifiers match Java. |

---

## 2. Logistics (`mods/create/logistics/`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Factory Gauge** | `logistics/factory_panel.rs` | **FIXED** | **Fixed:** `LogisticallyLinkedItem` dispatch, floor/ceiling facing parity (`FLOOR` flipped, `CEILING` kept), 4-quadrant targeting, `canBeReplaced` sneak-add, `tryDestroySubPanelFirst` single-quadrant breaking, `can_place_at`/`on_neighbor_update` support checks, `use_with_item` click consumption, `arrow_bending = -1` auto-pathfinding, `"Redraw"` marker, `SetItemScreenHandler` ghost-slot hardening & save, Restocker `ignored_inventory` & live `RequestPromiseQueue`, atomic multi-network recipe requests, `handle_configure` (`reset`/`redstoneReset`/one-way disconnect), `send_panel_effect` channel-checked 64-block range, gauge `relocate` with support link reconnection, and full bidirectional Redstone Link & Display Link `FactoryPanelSupportBehaviour` (`LinkedGauges`). |
| **Stock Link / Global Logistics** | `logistics/stock_link.rs` | **FIXED** | **Fixed:** `LogisticallyLinkedItem` dispatch, live `RequestPromiseQueue`, `ignored_inventory`, `unloaded_link_count`, tuning from Redstone Requester, `plan_package_request_ignoring` + `execute` returning `false` when `per_packager` is empty (preventing phantom promises). |
| **Packager & Repackager** | `logistics/packager.rs` | **FIXED** *(minor gap remains)* | **Fixed:** `on_neighbor_update` edge trigger & `trigger_stock_check`, `submit_new_arrivals`, `CrafterUnpackingHandler`. **Remaining:** `BasinUnpackingHandler`. |
| **Depot** | `logistics/depot.rs` | **FIXED** *(Batch 5)* | **Fixed:** `on_use` `output` Vec shrinkage; `on_landed` now accepts `PackageEntity`. |
| **Package Frogport** | `logistics/frogport.rs` | **FIXED** *(minor gap remains)* | **Fixed:** `try_pulling_outgoing` recognizes `create:repackager`. **Remaining:** `on_block_replaced` dropping in-flight `animated_package`. |
| **Redstone Requester** | `logistics/redstone_requester.rs` | **FIXED** *(minor gap remains, Batch 1)* | **Fixed:** placement dispatch & `axis` rotation; hardened `GhostSlot` + `handle_ghost_slot_click` (prevents item dupe/loss) & `RequesterScreenHandler::on_closed` save. **Remaining:** `AutoRequestData` applied on place / written by Stock Ticker. |
| **Andesite & Brass Tunnel** | `logistics/tunnel.rs` | **FIXED** *(minor gap remains, Batch 5)* | **Fixed:** `ConnectedLeft`/`ConnectedRight` swap; reads/writes Java `SidedFilteringBehaviour` per-direction compounds alongside `Filters`; `on_neighbor_update` breaks when belt below is removed; `ForcedRoundRobin` & `ForcedSplit` wait on blocked outputs; `Synchronize` group `synced_output_active` state. **Remaining:** Andesite Tunnel `ItemHandler` belt delegation. |
| **Table Cloth (Shop)** | `logistics/table_cloth.rs` | **MAJOR GAP** *(partially fixed, Batch 5)* | **Fixed:** `is_shop()` no longer false-positives on Java-saved decorative cloths (checks non-empty `encoded_request.ordered_stacks.entries`). **Remaining:** Shop checkout mode (`useShop`, `ShoppingListItem`). |
| **Stock Ticker** | `logistics/stock_ticker.rs` | **MAJOR GAP** | Ordering & categories work; missing `encode_requester` (`programRequester`) and `ShoppingListItem` checkout. |
| **Package Postbox** | `logistics/postbox.rs` | **MINOR GAP** *(partially fixed, Batch 6)* | Inventory/GUI/lid work; station `run_mail_transfer` now invoked on train arrival. **Remaining:** `PostboxItem` placement suppression on `create:track_station` & full package exchange loop. |
| **Weighted Ejector** | `logistics/ejector.rs` | **FIXED** *(minor gap remains, Batches 2 & 5)* | **Fixed:** `handle_ejector_elytra` checks worn Elytra; `switch_to_block_state` preserves kinetics; `PackageEntity` landing intake. **Remaining:** `EarlyTarget` raycast. |
| **Andesite & Brass Funnel** | `logistics/funnel.rs` | **FIXED** *(Batch 5)* | **Fixed:** `on_entity_collision` accepts `PackageEntity` into attached inventory. |
| **Chute & Smart Chute** | `logistics/chute.rs` | **FIXED** *(minor gap remains, Batch 5)* | **Fixed:** `item_lands` accepts `PackageEntity`. **Remaining:** `onAdded` / `blockBelowChanged` airflow edge triggers. |
| **Item Vault** | `logistics/vault.rs` | **OK** | Multiblock connectivity, item placement, `CombinedVaultHandler`, wrenching, comparators, and NBT match Java. |

---

## 3. Fluids, Redstone, Displays, Observers, Rails/Bells, Decoration & Equipment

| Area | Block / BE | File | Verdict | Key Findings |
|---|---|---|---|---|
| **Fluids** | Fluid Pipe / Encased / Glass | `fluids/pipe.rs` | **FIXED** *(Batch 3)* | **Fixed:** bracket storage/NBT/drops/wrench-remove; elbow/tee wrench-to-glass; `flowing_fluid()` exposed for Content Observer (Batch 5). |
| **Fluids** | Mechanical Pump | `fluids/pipe.rs` | **FIXED** *(Batches 2 & 3)* | **Fixed:** S1 BE cleanup; per-open-end `HashMap<BlockPos, FluidStack>` buffers; `fill_open_end` no longer voids into existing source blocks. |
| **Fluids** | Fluid Valve | `fluids/pipe.rs` | **FIXED** *(Batches 2 & 3)* | **Fixed:** S1 BE cleanup; accurate `ValvePointer` chase & `switch_to_block_state`; pipe-aware placement; waterlog neighbor tick. |
| **Fluids** | Smart Fluid Pipe | `fluids/pipe.rs` | **FIXED** *(Batches 2, 3, 5)* | **Fixed:** S1 filter drop on break; `filter::test_fluid` matching; flow visual NBT & `flowing_fluid()`; waterlog neighbor tick. |
| **Fluids** | Fluid Tank / Creative Tank / Boiler | `fluids/tank.rs` | **FIXED** *(Batch 3)* | **Fixed:** creative tank empty with empty bucket + proper stack decrement/return; boiler syncs on any field change while active; `notify_comparators` across all `w x w x h` tank blocks; `supply_over_time` initialized on read; `fluid_in_tank` empty in boiler mode. |
| **Fluids** | Steam Engine & Powered Shaft | `fluids/steam.rs` | **FIXED** *(Batches 2 & 3)* | **Fixed:** S1 `PoweredShaft` cleanup; clears PoweredShaft SU on tank removal; `convertToDirection` + auto-flip `rotation_dir`; waterlog neighbor tick. |
| **Fluids** | Flywheel | `fluids/steam.rs` | **FIXED** *(Batch 2)* | **Fixed:** S1 `kinetics::removed` moved to `on_block_replaced`. |
| **Fluids** | Steam Whistle & Extension | `fluids/steam.rs` | **FIXED** *(Batch 3)* | **Fixed:** non-consuming extend + xylophone sound; removed overlapping server flute loop; breaks on tank removal; extension wrench/sneak-wrench/`single` support check. |
| **Fluids** | Item Drain | `fluids/processing.rs` | **FIXED** *(Batches 2 & 3)* | **Fixed:** S1 drops held item on break; holds when target full & stops at solid blocks; dropped-item pickup; comparator updates. |
| **Fluids** | Spout | `fluids/processing.rs` | **FIXED** *(Batches 3 & 4)* | **Fixed:** `HOLD` when fillable item has empty/low tank; `"Splash"` NBT & `create:spouting` sound; cauldron levels 1->2->3; `IFluidHandler` block spouting; single tick decrement; `SequencedAssemblyRecipe` filling. |
| **Fluids** | Hose Pulley | `fluids/hose_pulley.rs` | **FIXED** *(Batches 2 & 3)* | **Fixed:** S1 cleanup; 1500 mB `fill` simulate deadlock; retracted `offset == 0.0` guard; internal-tank buffering while moving; cached `CachedDrainPool` BFS. |
| **Redstone** | Pulse Repeater / Extender / Timer / Powered & Toggle Latch | `redstone.rs` | **FIXED** *(Batch 2)* | **Fixed:** S2 `diode_state_replaced` clears front power when broken. |
| **Redstone** | Redstone Link | `redstone_link.rs` | **FIXED** | **Fixed:** S1 unregisters from `NETWORKS` on break; sneak-with-item passes through without toggling mode; full `LinkedGauges` (`FactoryPanelSupportBehaviour`) bidirectional support (receivers pause linked factory gauges; satisfied gauges power transmitters). |
| **Redstone** | Lectern & Linked Controller | `redstone_link.rs` | **FIXED** *(Batches 1 & 2)* | **Fixed:** S1 returns Linked Controller on break; hardened `GhostSlot` menu & locked held slot; bind reach check, offhand support, `sync_hand_slot`; sneak-lectern mount fix. |
| **Redstone** | Analog Lever / Rose Quartz Lamp / Redstone Contact | `redstone.rs`, `contraption/elevator.rs` | **OK** | Verified parity with Create 6.0.10. |
| **Displays** | Nixie Tube (16 colors) | `displays.rs` | **FIXED** *(Batch 5)* | **Fixed:** re-syncs restored BE to clients after dyeing row. |
| **Displays** | Display Board (Flap Display) | `displays.rs` | **FIXED** *(Batches 2 & 5)* | **Fixed:** S1 cleanup; fixed `is_ctrl` check to prevent overlapping controllers; `is_display_board` supports `dndecor` boards in Display Link target resolution. |
| **Displays** | Display Link | `displays.rs` | **FIXED** | **Fixed:** writes `"TargetType"` & `"LinkedGauges"` to NBT/client sync; `configure()` always syncs; Stopwatch resets `StartTime` on rising redstone edge; `source_pos` & `gauge_status` (`FactoryGaugeDisplaySource`) read linked Factory Gauges accurately. |
| **Observers** | Content Observer (`SmartObserver`) | `observers.rs` | **FIXED** *(Batches 2 & 5)* | **Fixed:** S1 filter drop on break; fluid pipe flow observation via `flowing_fluid()` + `filter::test_fluid`. |
| **Observers** | Threshold Switch (`StockpileSwitch`) | `observers.rs` | **FIXED** *(Batch 2)* | **Fixed:** removed duplicate 64x multiplication when `in_stacks=true`; S1 filter drop on break. |
| **Rails/Bells** | Peculiar & Haunted Bell | `rails_bells.rs` | **FIXED** *(Batch 5)* | **Fixed:** `bell_can_ring_from` face/height check; clicked horizontal face ring direction; attachment support check in `get_state_for_neighbor_update`. |
| **Rails/Bells** | Controller Rail | `rails_bells.rs` | **FIXED** *(Batch 5)* | **Fixed:** `can_place_at` solid-below check; flat-rail wrenching cycles all 4 `shape`+`backwards` orientations. |
| **Rails/Bells** | Desk Bell | `rails_bells.rs` | **MINOR GAP** | Vanilla bell sound; rings while holding blocks; missing waterlog tick. |
| **Decoration** | Brackets | `decoration.rs`, `fluids/pipe.rs` | **FIXED** *(Batch 3)* | **Fixed:** brackets attach to `create:fluid_pipe`, persist in NBT, wrench off cleanly, and drop on break. |
| **Decoration** | Placard | `decoration.rs` | **FIXED** *(Batch 5)* | **Fixed:** evaluates `create:filter`/`create:package_filter` held inside placard via `test_filter_stack_public`. |
| **Decoration** | Copycats (Step / Panel / Bars) | `decoration.rs` | **FIXED** *(minor gaps remain, Batch 5)* | **Fixed:** creative no-drop on wrench removal and offhand auto-apply when main hand empty. **Remaining:** `cycleMaterial`, neighbor copy, face/axis material orientation. |
| **Decoration** | Sliding Doors / Cardboard | `decoration.rs` | **OK** | Verified parity with Create 6.0.10. |
| **Equipment** | Toolbox (16 colors) | `equipment.rs` | **FIXED** *(Batch 5)* | **Fixed:** `chunk_data_nbt` includes full `Inventory` & `UniqueId`; `apply_item_components`/`collect_item_components` + `player_placed` preserve items; `TOOLBOX_PLAYER_LINKS` enables unequip; `handle_toolbox_dispose_all` scans full 36-slot inventory; open/close syncs lid state. |
| **Equipment** | Clipboard | `equipment.rs` | **FIXED** *(Batch 5)* | **Fixed:** `player_placed` checks offhand & syncs BE; `handle_clipboard_edit` syncs hotbar slot; wrench support & sneak-empty-hand pickup preserving `CLIPBOARD_CONTENT`. |
| **Equipment** | Backtank | `equipment.rs` | **FIXED** *(Batches 1, 2, 5)* | **Fixed:** S1 cleanup; preserves `EnchantmentsImpl` (extracting `create:capacity` level) & `CustomNameImpl`; syncs when charging completes; clamps air to `max_air`; `4`-air tool cost. |

---

## 4. Contraptions, Trains & Schematics (`mods/create/{contraption,trains,schematics.rs,equipment.rs}`)

| Block / BE | File | Verdict | Key Findings |
|---|---|---|---|
| **Schematicannon** | `equipment.rs` | **FIXED** *(Batch 6)* | **Fixed:** loads deployed `.nbt` schematic, extracts required blocks from adjacent inventories, consumes gunpowder, places blocks tick-by-tick respecting `replace_mode`/`skip_missing`/`replace_block_entities`, updates `Progress`/`AmountPlaced`/`AmountToPlace`/`Status`, moves completed schematic to output slot, and drops contents on break (`on_block_replaced`). |
| **Track Signal** | `trains/station.rs`, `trains/train.rs` | **FIXED** *(minor gap remains, Batch 6)* | **Fixed:** detects train occupancy near signal track, updates graph `EdgePointData::Signal` states, and stops navigating trains ahead of red signals. **Remaining:** full graph-wide block-section partitioning across switches. |
| **Train Assembly / Disassembly / Schedules** | `trains/train.rs`, `trains/station.rs` | **FIXED** *(minor gaps remain, Batch 6)* | **Fixed:** scans both track directions and assembles multi-carriage & 2-bogey trains with exact spacing; disassembly snaps 90° rotation of positions/blockstates and restores BE NBT; `ScheduleItem` registered & `handle_configure_schedule` decodes/persists schedule NBT + syncs slot; station `drop_schedule` works. **Remaining:** full autonomous `ScheduleRuntime` loop & multi-carriage relocation. |
| **Train Track Placement** | `trains/track.rs` | **FIXED** *(Batch 6)* | **Fixed:** 2-click placement supports straight, 45° diagonal, and 45° slope runs before Bezier curves; enforces survival track item cost; calls `refresh_fake_tracks` immediately; curved break checks reach/`may_build` and refunds tracks in survival. |
| **Sticker** | `contraption/sticker.rs` | **FIXED** *(Batch 2)* | **Fixed:** `updateEntityAfterFallOn` reads `block_pos.down()` so slime bounce triggers properly. |
| **Windmill & Mechanical Bearing** | `contraption/bearing.rs` | **FIXED** *(Batches 2 & 6)* | **Fixed:** `use_bearing_with_item` checks `Success | SuccessServer` so wrenching a running bearing disassembles; Windmill disassemble snaps angle to `0°`. |
| **Cart Assembler** | `contraption/cart.rs` | **FIXED** *(minor gap remains, Batch 6)* | **Fixed:** `horizontal_direction` matches Java (`WEST`/`NORTH` default); wrench cycles all 4 `shape`+`backwards` orientations; breaking drops embedded rail in survival. **Remaining:** coupled minecarts & `MinecartContraptionItem`. |
| **Track Station** | `trains/station.rs` | **FIXED** *(Batch 6)* | **Fixed:** guards bogey placement behind active assembling station; handles `drop_schedule`; triggers `run_mail_transfer` on train presence & tracks `train_has_schedule`. |
| **Track Observer** | `trains/station.rs`, `trains/train.rs` | **FIXED** *(Batch 6)* | **Fixed:** `any_train_near_filtered` checks train carriage container inventories against `FilteringBehaviour`. |
| **Train Controls / Carriage Entity** | `trains/train.rs` | **FIXED** *(minor gap remains, Batch 6)* | **Fixed:** non-controls clicks allow seating on mounted seats and applying `create:schedule` items to controls. **Remaining:** mounted chest/door GUIs on moving trains. |
| **Contraption Entity** | `contraption/entity.rs` | **FIXED** *(minor gap remains, Batch 2)* | **Fixed:** `handle_interact` checks reach (including Z-axis) before mutating state/items. **Remaining:** door/lever/button moving interactions. |
| **Schematic Table & Packets** | `equipment.rs`, `schematics.rs` | **FIXED** *(Batch 6)* | **Fixed:** `transform_pos` + `transform_block_state` (mirror & rotation); BE NBT capture & placement in instant/place schematic; hotbar slot sync; distance check on instant schematic; 60s idle cleanup on `ACTIVE_UPLOADS`; table drops inventory on break. |
| **Mechanical Piston** | `contraption/piston.rs` | **FIXED** *(Batch 6)* | **Fixed:** collision snaps to `offset - movement_speed`; `on_stall` sets `force_move = true`; breaking while moving/extended cleans up extension chain. |
| **Rope Pulley** | `contraption/pulley.rs` | **FIXED** *(Batch 6)* | **Fixed:** collision snaps to `offset - movement_speed`; `on_stall` sets `force_move = true`; resets `initial_offset` on disassemble; `create_ropes` skips solid blocks; `clear_rope_column` preserves water. |
| **Elevator Pulley & Contact** | `contraption/elevator.rs` | **FIXED** *(minor gap remains, Batch 6)* | **Fixed:** wrench support on `ElevatorPulleyBlock`; early-return while `arrived == true` at target floor. **Remaining:** mirror elevator pulleys & cabin door actuation. |
| **Gantry Shaft & Carriage** | `contraption/gantry.rs` | **FIXED** *(Batch 6)* | **Fixed:** breaking middle shaft re-syncs redstone power on both split halves. |
| **Portable Storage / Fluid Interface** | `contraption/psi.rs` | **FIXED** *(Batch 6)* | **Fixed:** Fluid PSI actor reconnects if `connected_entity_id` was cleared mid-transfer. |
| **Mechanical Roller** | `contraption/roller.rs` | **FIXED** *(Batch 6)* | **Fixed:** removed `soul_sand` from falling blocks; skips tracks & bedrock and breaks fragile blocks properly; `search_for_shared_values` bridges two rows laterally. |
| **Linear & Radial Chassis** | `contraption/chassis.rs` | **FIXED** *(Batch 6)* | **Fixed:** radial chassis group propagation constrained to axis-only. |
| **Clockwork Bearing** | `contraption/clockwork.rs`, `contraption/mod.rs` | **FIXED** *(Batch 6)* | **Fixed:** wired into `contraption::on_stall` dispatch. |
| **Contraption Controls** | `contraption/controls.rs` | **FIXED** *(Batch 6)* | **Fixed:** sends actionbar status message (`actor_toggle.on`/`off`) on toggle. |
| **Standard Bogey** | `trains/station.rs` | **MINOR GAP** | Upright standard bogeys only. |
| **Seat / Harvester / Plough** | `contraption/seat.rs`, `actors.rs` | **OK** | Verified parity with Create 6.0.10. |

---

## Completed Fix Batches Summary

All 6 planned parity batches have been implemented, checked with `cargo check` / `cargo clippy` (0 new warnings), and verified with `cargo test -p pumpkin-core --lib mods::create::` (112/112 passing):

1. **Batch 1 (`e82af3b17`)** — P0 item security/corruption fixes (`GhostSlot` dupe/loss, `LinkedController`, `BeltConnectorItem` downward vertical bug, `SuperGlueItem::take_glue`), systemic modded armor equipping (`I1`) & furnace fuels (`I2`), `BuildersTea`, `Backtank` 4-air cost & Unbreaking (`I4`).
2. **Batch 2 (`a881058f0`)** — Systemic S1 BE cleanup across all 12 BEs + `SmartFluidPipe`, Systemic S2 `diode_state_replaced`, and kinetics/contraption quick fixes (`ThresholdSwitch`, `Sticker`, `WindmillBearing`, `ChainConveyor`, `WaterWheel`, `Crank`/`ValveHandle`, `CrushingWheel`, `Turntable`, `Fan`, `Deployer`, `Millstone`, `CreativeMotor`, `SpeedController`, `Gauges`, `ContraptionEntity`, `Ejector`, `RedstoneLink`).
3. **Batch 3 (`e19caf4f7`)** — Fluids overhaul (`Pump` per-open-end buffers + source check, `SmartFluidPipe`, `FluidValve`, `FluidPipe` brackets & wrench, `FluidTank`/Boiler, `SteamEngine`/`Whistle`, `ItemDrain`, `Spout`, `HosePulley`, honey/chocolate bucket & dispenser scooping).
4. **Batch 4 (`9a4fca8d4`)** — `SequencedAssemblyRecipe` (`S3`), `Basin`/`Mixer`/`BlazeBurner`, `Saw` filtering/Stonecutter/unpacking, `MechanicalArm` targets & `ForcedRoundRobin`, `VerticalGearbox`, `ExperienceNugget`, `TreeFertilizer`, and `WrenchItem` minecart instant-kill / `#create:wrench_pickup` / `#c:tools/wrench`.
5. **Batch 5 (`24e134f82`)** — `FilterItem` & `FilterScreenHandler` (`create:filter` + `create:package_filter`), `PackageEntity` intake on Belt/Chute/Depot/Funnel/Ejector + offhand/burn/void/may_build, `DivingBoots` belt immunity, `Tunnel` fixes, `TableCloth::is_shop`, `Displays`/`DisplayLink` sources, `SmartObserver` pipe flow, `ControllerRail`/`Bells`, `Placard`/`Copycat`, `Toolbox`/`Clipboard`/`Backtank`/`DivingHelmet`/`CardboardSword`, `PotatoCannon`, `SymmetryWand`, and `Worldshaper`.
6. **Batch 6 (`f1f51d91d`)** — Contraptions (`Piston`, `Pulley`, `Elevator`, `Gantry`, `Fluid PSI`, `Roller`, `Chassis`, `Clockwork`, `Windmill`, `Controls`, `CartAssembler`), Schematics (`transform_pos`/`transform_block_state`, BE NBT, slot sync, timeout, `Schematicannon` block-by-block printing & drops), and Trains (straight/diagonal/slope track placement & cost, curved track refund/reach, multi-carriage/2-bogey assembly, rotated disassembly + BE NBT, seats/schedule interaction, red-signal occupancy & stopping, filtered `TrackObserver`, `ScheduleItem` + `ScheduleEditPacket`).
