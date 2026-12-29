use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Modded content: which mods the server mirrors and what it knows of them.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct ModsConfig {
    /// Directory containing per-mod minified JSON dumps (`<mod_id>.json`)
    /// and optional per-mod WASM logic (`<mod_id>.wasm`), relative to the
    /// server directory. Used whenever `profile` is unset.
    ///
    /// Example:
    ///
    /// ```toml
    /// [mods]
    /// dir = "mods"
    ///
    /// [mods.mods.create]
    /// enabled = true
    ///
    /// [mods.mods.aeronautics]
    /// enabled = false
    /// ```
    pub dir: Option<String>,
    /// Legacy single-file registry dump (format 2/3/4), relative to the server
    /// directory. When set, takes precedence over `dir`.
    pub profile: Option<String>,
    /// Per-mod switches keyed by mod id (namespace). A mod whose JSON is
    /// present in `dir` (or `profile`) is on by default unless explicitly set
    /// to `enabled = false` here. If a mod's JSON is not present, its logic
    /// stays disabled regardless of this map.
    pub mods: HashMap<String, ModConfig>,
}

impl Default for ModsConfig {
    fn default() -> Self {
        Self {
            dir: Some("mods".to_owned()),
            profile: None,
            mods: HashMap::new(),
        }
    }
}

impl ModsConfig {
    /// Whether Pumpkin's port/runtime for mod `id` is switched on.
    #[must_use]
    pub fn enabled(&self, id: &str) -> bool {
        self.mods.get(id).is_none_or(|switch| switch.enabled)
    }
}

/// The switch of one mod.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct ModConfig {
    /// Whether Pumpkin's port/WASM logic for the mod runs.
    pub enabled: bool,
}

impl Default for ModConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}
