#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Dedicated WASM host for optional per-mod logic (`mods/<mod_id>.wasm`).
//!
//! Kept separate from `./plugins/*.wasm` so server plugins remain independent
//! of client-side mods, while mod WASM components only load when their
//! matching `<mod_id>.json` is present and enabled in `pumpkin.toml`.

use std::{any::Any, fs, path::Path, sync::Arc};

use pumpkin_core::server::Server;
use pumpkin_wasm_host_common::{
    concurrent_store::{self, LegacySyncReentry, TokioSpawner},
    plugin::{PluginApiVersion, PluginInitError, WasmPlugin},
    scheduler::TaskScheduler,
    state::PluginHostState,
};
use tracing::{error, info};
use wasmtime::{Cache, CacheConfig, Engine, component::Component, component::Linker};

/// Holds all loaded per-mod WASM instances for the lifetime of the server.
pub struct WasmModRuntime {
    loaded: Vec<(String, Arc<WasmPlugin>)>,
    legacy_sync_reentry: LegacySyncReentry,
    task_scheduler: Arc<TaskScheduler>,
}

impl WasmModRuntime {
    #[must_use]
    pub fn new(task_scheduler: Arc<TaskScheduler>) -> Self {
        Self {
            loaded: Vec::new(),
            legacy_sync_reentry: LegacySyncReentry::new(),
            task_scheduler,
        }
    }

    /// Loads every `(mod_id, wasm_path)` discovered alongside enabled
    /// `mods/<mod_id>.json` profiles.
    pub async fn load_all(&mut self, server: &Arc<Server>) {
        let wasm_mods = pumpkin_core::mods::wasm_mods();
        if wasm_mods.is_empty() {
            return;
        }
        for (mod_id, path) in wasm_mods {
            if !pumpkin_core::mods::active(mod_id) {
                continue;
            }
            match self.load_one(mod_id, path, server).await {
                Ok(plugin) => {
                    info!(
                        "Mods: loaded WASM logic for '{}' from {}",
                        mod_id,
                        path.display()
                    );
                    self.loaded.push((mod_id.clone(), plugin));
                }
                Err(error) => {
                    error!(
                        "Mods: failed to load WASM logic for '{}' from {}: {error}",
                        mod_id,
                        path.display()
                    );
                }
            }
        }
    }

    async fn load_one(
        &self,
        mod_id: &str,
        path: &Path,
        server: &Arc<Server>,
    ) -> Result<Arc<WasmPlugin>, PluginInitError> {
        let mut config = wasmtime::Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        config.gc_support(true);
        config.wasm_gc(true);
        config.wasm_exceptions(true);
        config.wasm_function_references(true);

        let mut cache_dir =
            std::path::absolute(path).map_err(PluginInitError::PathResolutionFailed)?;
        cache_dir.pop();
        cache_dir.push("cache");
        let mut cache_config = CacheConfig::new();
        cache_config.with_directory(&cache_dir);
        let cache = Cache::new(cache_config).map_err(PluginInitError::CacheCreationFailed)?;
        config.cache(Some(cache));

        let engine = Engine::new(&config).map_err(PluginInitError::EngineCreationFailed)?;

        let mut linker = Linker::<PluginHostState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(PluginInitError::LinkerSetupFailed)?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
            .map_err(PluginInitError::LinkerSetupFailed)?;
        wasmtime_wasi::p3::add_to_linker(&mut linker)
            .map_err(PluginInitError::LinkerSetupFailed)?;
        wasmtime_wasi_http::p3::add_to_linker(&mut linker)
            .map_err(PluginInitError::LinkerSetupFailed)?;
        pumpkin_wasm_host_v0_2::add_mod_to_linker(&mut linker)
            .map_err(PluginInitError::LinkerSetupFailed)?;

        let wasm_bytes = fs::read(path).map_err(PluginInitError::FileReadFailed)?;
        let component =
            Component::new(&engine, &wasm_bytes).map_err(PluginInitError::ComponentNewFailed)?;

        let instance_pre = linker
            .instantiate_pre(&component)
            .map_err(PluginInitError::ApiMismatch)?;
        let mod_pre = pumpkin_wasm_host_v0_2::prepare_mod_plugin(&instance_pre)
            .map_err(PluginInitError::ApiMismatch)?;

        let (mod_plugin, store) = pumpkin_wasm_host_v0_2::init_mod_plugin(
            &engine,
            mod_pre,
            mod_id,
            &self.legacy_sync_reentry,
        )
        .await?;

        let spawner = Arc::new(TokioSpawner::new(tokio::runtime::Handle::current()));
        let store =
            concurrent_store::start_legacy_store(store, self.legacy_sync_reentry.clone(), spawner)
                .await
                .map_err(PluginInitError::InstantiationFailed)?;

        let wasm_plugin = Arc::new(WasmPlugin {
            plugin_instance: Arc::new(mod_plugin) as Arc<dyn Any + Send + Sync>,
            api_version: PluginApiVersion::ModV0_2,
            store,
            task_scheduler: Arc::clone(&self.task_scheduler),
        });

        let weak_plugin = Arc::downgrade(&wasm_plugin);
        let server_clone = Arc::clone(server);
        let mod_id_owned = mod_id.to_owned();
        let context = server
            .plugin_manager
            .new_mod_context(mod_id, Arc::clone(server));

        let plugin_instance = Arc::clone(&wasm_plugin.plugin_instance);
        let on_load_result = wasm_plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move {
                    guest.with(|mut store| {
                        store.data_mut().plugin = Some(weak_plugin);
                        store.data_mut().server = Some(server_clone);
                        store.data_mut().mod_id = Some(mod_id_owned.clone());
                        store.data_mut().name = Some(mod_id_owned.clone());
                    });
                    let instance = plugin_instance
                        .downcast_ref::<pumpkin_wasm_host_v0_2::ModPlugin>()
                        .ok_or_else(|| wasmtime::Error::msg("unexpected mod WASM instance"))?;
                    let context_res = guest.with(|mut store| store.data_mut().add(context))?;
                    let (res,) = guest
                        .call(instance.func_on_load(), (mod_id_owned, context_res))
                        .await?;
                    Ok(res)
                })
            })
            .await
            .map_err(PluginInitError::InstantiationFailed)?;

        if let Err(msg) = on_load_result {
            return Err(PluginInitError::InstantiationFailed(wasmtime::Error::msg(
                msg,
            )));
        }

        Ok(wasm_plugin)
    }

    #[must_use]
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }
}
