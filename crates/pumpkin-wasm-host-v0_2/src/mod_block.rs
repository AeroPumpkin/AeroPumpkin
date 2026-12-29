use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_core::block::registry::BlockActionResult;
use pumpkin_core::block::{
    BlockBehaviour, BrokenArgs, EmitsRedstonePowerArgs, GetRedstonePowerArgs,
    GetStateForNeighborUpdateArgs, NormalUseArgs, OnEntityStepArgs, OnPlaceArgs,
    OnScheduledTickArgs,
};
use pumpkin_core::entity::EntityBase;
use pumpkin_core::mods::static_block::sit_player_on_block;
use pumpkin_core::server::Server;
use pumpkin_core::world::World;
use pumpkin_data::{Block, BlockId, BlockStateId, mods};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use wasmtime::component::Resource;

use crate::mob::to_wit_block_direction;
use crate::mod_bindings::ModPlugin;
use crate::mod_bindings::pumpkin::plugin::mod_block::{
    BlockActionResult as WitBlockActionResult, BlockBrokenContext, BlockHooks,
    BlockNeighborContext, BlockPlaceContext, BlockRedstoneContext, BlockStepContext,
    BlockTickContext, BlockUseContext, Host,
};
use crate::pumpkin::plugin::common::BlockPos as WitBlockPos;
use crate::pumpkin::plugin::player::Player as WitPlayer;
use crate::pumpkin::plugin::world::World as WitWorld;
use pumpkin_wasm_host_common::{plugin::WasmPlugin, state::PluginHostState};

const fn to_wit_pos(pos: BlockPos) -> WitBlockPos {
    WitBlockPos {
        x: pos.0.x,
        y: pos.0.y,
        z: pos.0.z,
    }
}

const fn from_wit_pos(pos: WitBlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y, pos.z)
}

const fn from_wit_action_result(result: WitBlockActionResult) -> BlockActionResult {
    match result {
        WitBlockActionResult::Success => BlockActionResult::Success,
        WitBlockActionResult::SuccessServer => BlockActionResult::SuccessServer,
        WitBlockActionResult::Consume => BlockActionResult::Consume,
        WitBlockActionResult::Fail => BlockActionResult::Fail,
        WitBlockActionResult::Pass => BlockActionResult::Pass,
        WitBlockActionResult::PassToDefaultBlockAction => {
            BlockActionResult::PassToDefaultBlockAction
        }
    }
}

fn arc_world(server: &Server, world: &World) -> Option<Arc<World>> {
    server
        .worlds
        .load()
        .iter()
        .find(|candidate| std::ptr::eq(Arc::as_ptr(candidate), world))
        .cloned()
}

/// `BlockBehaviour` backed by a per-mod WASM component (`mods/<mod_id>.wasm`).
pub struct WasmModBlockBehaviour {
    plugin: Arc<WasmPlugin>,
    handler_id: u32,
    hooks: BlockHooks,
}

impl WasmModBlockBehaviour {
    fn block_on<T>(&self, server: &Server, fut: impl std::future::Future<Output = T>) -> T {
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| server.runtime.block_on(fut))
        } else {
            server.runtime.block_on(fut)
        }
    }
}

impl BlockBehaviour for WasmModBlockBehaviour {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if !self.hooks.contains(BlockHooks::ON_PLACE) {
            return args.block.default_state.id;
        }
        let world = args.player.world();
        let Some(player) = world.get_player_by_id(args.player.entity_id()) else {
            return args.block.default_state.id;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let block_name = args.block.name.to_owned();
        let pos = to_wit_pos(*args.position);
        let direction = to_wit_block_direction(args.direction);
        let cursor = args.use_item_on.cursor_pos;
        let default_state_id = args.block.default_state.id.as_u32();

        self.block_on(args.server, async move {
            let function = plugin.instance::<ModPlugin>().func_handle_block_place();
            let result = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (world_res, player_res) = guest.with(|mut store| {
                            let world_res = store.data_mut().add(world)?;
                            let player_res = store.data_mut().add(player)?;
                            Ok::<_, wasmtime::Error>((world_res, player_res))
                        })?;
                        let ctx = BlockPlaceContext {
                            target_world: world_res,
                            player: player_res,
                            block_name,
                            pos,
                            direction,
                            cursor_x: cursor.x,
                            cursor_y: cursor.y,
                            cursor_z: cursor.z,
                            default_state_id,
                        };
                        let (state_id,) = guest.call(function, (handler_id, ctx)).await?;
                        Ok(state_id)
                    })
                })
                .await;
            match result {
                Ok(id) => BlockStateId::new_or_air(id),
                Err(error) => {
                    tracing::error!(handler_id, %error, "Wasm mod handle_block_place failed");
                    BlockStateId::new_or_air(default_state_id)
                }
            }
        })
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !self.hooks.contains(BlockHooks::ON_USE) {
            return BlockActionResult::Pass;
        }
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let world = Arc::clone(args.world);
        let player = Arc::clone(args.player);
        let block_name = args.block.name.to_owned();
        let state_id = args.world.get_block_state_id(args.position).as_u32();
        let pos = to_wit_pos(*args.position);
        let face = to_wit_block_direction(*args.hit.face);
        let cursor = *args.hit.cursor_pos;
        let sneaking = args.player.get_entity().sneaking.load(Ordering::Relaxed);

        self.block_on(args.server, async move {
            let function = plugin.instance::<ModPlugin>().func_handle_block_use();
            let result = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (world_res, player_res) = guest.with(|mut store| {
                            let world_res = store.data_mut().add(world)?;
                            let player_res = store.data_mut().add(player)?;
                            Ok::<_, wasmtime::Error>((world_res, player_res))
                        })?;
                        let ctx = BlockUseContext {
                            target_world: world_res,
                            player: player_res,
                            block_name,
                            state_id,
                            pos,
                            face,
                            cursor_x: cursor.x,
                            cursor_y: cursor.y,
                            cursor_z: cursor.z,
                            sneaking,
                        };
                        let (action,) = guest.call(function, (handler_id, ctx)).await?;
                        Ok(action)
                    })
                })
                .await;
            match result {
                Ok(action) => from_wit_action_result(action),
                Err(error) => {
                    tracing::error!(handler_id, %error, "Wasm mod handle_block_use failed");
                    BlockActionResult::Pass
                }
            }
        })
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if !self.hooks.contains(BlockHooks::ON_NEIGHBOR_UPDATE) {
            return args.state_id;
        }
        let Some(server) = args.world.server.upgrade() else {
            return args.state_id;
        };
        let Some(world) = arc_world(&server, args.world) else {
            return args.state_id;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let block_name = args.block.name.to_owned();
        let state_id = args.state_id.as_u32();
        let pos = to_wit_pos(*args.position);
        let direction = to_wit_block_direction(args.direction);
        let neighbor_state_id = args.neighbor_state_id.as_u32();

        self.block_on(&server, async move {
            let function = plugin
                .instance::<ModPlugin>()
                .func_handle_block_neighbor_update();
            let result = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let world_res = guest.with(|mut store| store.data_mut().add(world))?;
                        let ctx = BlockNeighborContext {
                            target_world: world_res,
                            block_name,
                            state_id,
                            pos,
                            direction,
                            neighbor_state_id,
                        };
                        let (next_state,) = guest.call(function, (handler_id, ctx)).await?;
                        Ok(next_state)
                    })
                })
                .await;
            match result {
                Ok(id) => BlockStateId::new_or_air(id),
                Err(error) => {
                    tracing::error!(handler_id, %error, "Wasm mod handle_block_neighbor_update failed");
                    BlockStateId::new_or_air(state_id)
                }
            }
        })
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        if !self.hooks.contains(BlockHooks::ON_BROKEN) {
            return;
        }
        let Some(server) = args.world.server.upgrade() else {
            return;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let world = Arc::clone(args.world);
        let block_name = args.block.name.to_owned();
        let state_id = args.state.id.as_u32();
        let pos = to_wit_pos(*args.position);

        self.block_on(&server, async move {
            let function = plugin.instance::<ModPlugin>().func_handle_block_broken();
            if let Err(error) = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let world_res = guest.with(|mut store| store.data_mut().add(world))?;
                        let ctx = BlockBrokenContext {
                            target_world: world_res,
                            block_name,
                            state_id,
                            pos,
                        };
                        guest.call(function, (handler_id, ctx)).await
                    })
                })
                .await
            {
                tracing::error!(handler_id, %error, "Wasm mod handle_block_broken failed");
            }
        });
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        if !self.hooks.contains(BlockHooks::ON_SCHEDULED_TICK) {
            return;
        }
        let Some(server) = args.world.server.upgrade() else {
            return;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let world = Arc::clone(args.world);
        let block_name = args.block.name.to_owned();
        let state_id = args.world.get_block_state_id(args.position).as_u32();
        let pos = to_wit_pos(*args.position);

        self.block_on(&server, async move {
            let function = plugin
                .instance::<ModPlugin>()
                .func_handle_block_scheduled_tick();
            if let Err(error) = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let world_res = guest.with(|mut store| store.data_mut().add(world))?;
                        let ctx = BlockTickContext {
                            target_world: world_res,
                            block_name,
                            state_id,
                            pos,
                        };
                        guest.call(function, (handler_id, ctx)).await
                    })
                })
                .await
            {
                tracing::error!(handler_id, %error, "Wasm mod handle_block_scheduled_tick failed");
            }
        });
    }

    fn on_entity_step(&self, args: OnEntityStepArgs<'_>) {
        if !self.hooks.contains(BlockHooks::ON_STEP) {
            return;
        }
        let Some(server) = args.world.server.upgrade() else {
            return;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let world = Arc::clone(args.world);
        let block_name = args.block.name.to_owned();
        let state_id = args.state.id.as_u32();
        let pos = to_wit_pos(*args.position);

        self.block_on(&server, async move {
            let function = plugin.instance::<ModPlugin>().func_handle_block_step();
            if let Err(error) = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let world_res = guest.with(|mut store| store.data_mut().add(world))?;
                        let ctx = BlockStepContext {
                            target_world: world_res,
                            block_name,
                            state_id,
                            pos,
                        };
                        guest.call(function, (handler_id, ctx)).await
                    })
                })
                .await
            {
                tracing::error!(handler_id, %error, "Wasm mod handle_block_step failed");
            }
        });
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        self.hooks.contains(BlockHooks::REDSTONE_POWER)
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if !self.hooks.contains(BlockHooks::REDSTONE_POWER) {
            return 0;
        }
        let Some(server) = args.world.server.upgrade() else {
            return 0;
        };
        let Some(world) = arc_world(&server, args.world) else {
            return 0;
        };
        let plugin = Arc::clone(&self.plugin);
        let handler_id = self.handler_id;
        let block_name = args.block.name.to_owned();
        let state_id = args.state.id.as_u32();
        let pos = to_wit_pos(*args.position);
        let direction = to_wit_block_direction(args.direction);

        self.block_on(&server, async move {
            let function = plugin
                .instance::<ModPlugin>()
                .func_handle_block_redstone_power();
            let result = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let world_res = guest.with(|mut store| store.data_mut().add(world))?;
                        let ctx = BlockRedstoneContext {
                            target_world: world_res,
                            block_name,
                            state_id,
                            pos,
                            direction,
                        };
                        let (power,) = guest.call(function, (handler_id, ctx)).await?;
                        Ok(power)
                    })
                })
                .await;
            match result {
                Ok(power) => power.min(15),
                Err(error) => {
                    tracing::error!(handler_id, %error, "Wasm mod handle_block_redstone_power failed");
                    0
                }
            }
        })
    }
}

impl Host for PluginHostState {
    fn register_block_behaviour(
        &mut self,
        block_names: Vec<String>,
        handler_id: u32,
        hooks: BlockHooks,
    ) -> wasmtime::Result<Result<u32, String>> {
        let Some(mod_id) = self.mod_id.as_deref() else {
            return Ok(Err(
                "register-block-behaviour is only available to per-mod WASM modules in mods/"
                    .to_owned(),
            ));
        };
        let Some(server) = self.server.clone() else {
            return Ok(Err("server is not initialized".to_owned()));
        };
        let Some(plugin) = self.plugin.as_ref().and_then(std::sync::Weak::upgrade) else {
            return Ok(Err("mod WASM instance is not available".to_owned()));
        };

        let mut ids: Vec<BlockId> = Vec::with_capacity(block_names.len());
        for name in &block_names {
            let Some(block) = Block::from_registry_key(name) else {
                continue;
            };
            // Keep mods scoped to their own namespace (or explicitly loaded modded blocks).
            if block.id.as_u16() < BlockId::COUNT {
                return Ok(Err(format!(
                    "mod '{mod_id}' cannot override vanilla block '{name}'"
                )));
            }
            if !block.name.starts_with(&format!("{mod_id}:")) {
                return Ok(Err(format!(
                    "mod '{mod_id}' cannot register behaviour for foreign block '{name}'"
                )));
            }
            ids.push(block.id);
        }

        if !ids.is_empty() {
            let behaviour = Arc::new(WasmModBlockBehaviour {
                plugin,
                handler_id,
                hooks,
            });
            server.block_registry.register_dynamic(behaviour, &ids);
        }
        Ok(Ok(u32::try_from(ids.len()).unwrap_or(u32::MAX)))
    }

    fn resolve_block_state_id(
        &mut self,
        block_name: String,
        properties: Vec<(String, String)>,
    ) -> wasmtime::Result<Option<u32>> {
        let Some(block) = Block::from_registry_key(&block_name) else {
            return Ok(None);
        };
        if properties.is_empty() {
            return Ok(Some(block.default_state.id.as_u32()));
        }
        let borrowed: Vec<(&str, &str)> = properties
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Ok(mods::state_with(block, &borrowed).map(|s| s.id.as_u32()))
    }

    fn get_block_state_prop(
        &mut self,
        state_id: u32,
        key: String,
    ) -> wasmtime::Result<Option<String>> {
        Ok(mods::state_prop(BlockStateId::new_or_air(state_id), &key).map(ToOwned::to_owned))
    }

    fn with_block_state_props(
        &mut self,
        state_id: u32,
        properties: Vec<(String, String)>,
    ) -> wasmtime::Result<Option<u32>> {
        let id = BlockStateId::new_or_air(state_id);
        let block = Block::from_state_id(id);
        let current = mods::state_props(id);
        if current.is_empty() {
            return Ok(None);
        }
        let next: Vec<(&str, &str)> = current
            .iter()
            .map(|&(k, v)| {
                let updated = properties
                    .iter()
                    .find(|(pk, _)| pk == k)
                    .map_or(v, |(_, pv)| pv.as_str());
                (k, updated)
            })
            .collect();
        Ok(mods::state_with(block, &next).map(|s| s.id.as_u32()))
    }

    fn set_block_state_id(
        &mut self,
        target_world: Resource<WitWorld>,
        pos: WitBlockPos,
        state_id: u32,
    ) -> wasmtime::Result<()> {
        let world = self.get(&target_world)?.clone();
        world.set_block_state(
            &from_wit_pos(pos),
            BlockStateId::new_or_air(state_id),
            BlockFlags::NOTIFY_ALL,
        );
        Ok(())
    }

    fn get_block_state_id(
        &mut self,
        target_world: Resource<WitWorld>,
        pos: WitBlockPos,
    ) -> wasmtime::Result<u32> {
        let world = self.get(&target_world)?;
        Ok(world.get_block_state_id(&from_wit_pos(pos)).as_u32())
    }

    fn seat_player(
        &mut self,
        target_world: Resource<WitWorld>,
        pos: WitBlockPos,
        player: Resource<WitPlayer>,
        y_offset: f64,
        yaw: Option<f32>,
    ) -> wasmtime::Result<bool> {
        let world = self.get(&target_world)?.clone();
        let player = self.get(&player)?.clone();
        Ok(sit_player_on_block(
            &world,
            from_wit_pos(pos),
            &player,
            y_offset,
            yaw,
        ))
    }
}
