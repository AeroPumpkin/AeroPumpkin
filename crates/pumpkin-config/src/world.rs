use serde::{Deserialize, Deserializer, Serialize};

use crate::{chunk::ChunkConfig, lighting::LightingEngineConfig};

/// Configuration for world and level-specific settings.
///
/// Currently, it includes chunk-related options; more settings may be added later.
#[derive(Deserialize, Serialize, Clone)]
pub struct LevelConfig {
    /// Configuration for chunk behaviour and management.
    pub chunk: ChunkConfig,
    /// Configuration for lighting engine propagation mode.
    #[serde(default)]
    pub lighting: LightingEngineConfig,
    /// Number of ticks between autosave checks. If 0, autosave is disabled.
    #[serde(default = "default_autosave_ticks")]
    pub autosave_ticks: u64,
    /// Threads that read and write region files; 0 picks the core count, at least 16.
    /// Raise it for storage with high latency, such as network volumes.
    #[serde(default = "default_chunk_io_threads")]
    pub chunk_io_threads: usize,
    /// Margins for ticking entities in parallel islands.
    #[serde(default)]
    pub entity_islands: EntityIslandsConfig,
    /// Configuration for merging nearby dropped item entities.
    #[serde(default)]
    pub item_merge: ItemMergeConfig,
    // TODO: More options
}

/// Configuration for merging nearby dropped item entities to reduce entity lag.
#[derive(Deserialize, Serialize, Clone, Copy, Debug)]
#[serde(default)]
pub struct ItemMergeConfig {
    /// Enables enhanced item merging (larger radius and super-stacked counts).
    /// When `false`, vanilla item merging (`0.5` block horizontal radius, vanilla max stack size) is used.
    pub enabled: bool,
    /// Horizontal merge search radius in blocks (vanilla is `0.5`; recommended `1.0` to `3.0`).
    #[serde(deserialize_with = "ItemMergeConfig::deserialize_radius")]
    pub radius: f64,
    /// Vertical merge search radius in blocks (vanilla is `0.0`; recommended `0.5` to `1.5`).
    #[serde(deserialize_with = "ItemMergeConfig::deserialize_vertical_radius")]
    pub vertical_radius: f64,
    /// Maximum total items allowed inside a single merged item entity.
    /// `0` uses each item's vanilla max stack size (e.g. `64`, `16`, or `1`).
    pub max_items_per_stack: u32,
    /// Maximum item count sent to clients for rendering one dropped item entity (`1` to `64`).
    /// Lower values (e.g. `1`) render fewer overlapping 3D models per entity, reducing client lag.
    pub max_visual_amount: u8,
    /// Whether unstackable items (vanilla max stack size `1` with identical components) may merge
    /// up to `max_items_per_stack`.
    pub merge_unstackable: bool,
    /// Immediately absorb newly dropped items into a compatible nearby item entity before spawning
    /// a new entity, preventing entity spikes when thousands of items drop at once.
    pub merge_on_spawn: bool,
    /// Ticks between merge checks while an item entity is moving (vanilla is `2`).
    pub moving_merge_interval: u32,
    /// Ticks between merge checks while an item entity is resting (vanilla is `40`).
    pub idle_merge_interval: u32,
    /// Display a floating custom-name count tag (e.g. `x256`) above merged entities exceeding one
    /// vanilla stack.
    pub show_merged_count: bool,
    /// Reset a merged entity's despawn age to the younger item (vanilla behaviour).
    /// When `false`, keeps the older item's age.
    pub reset_age_on_merge: bool,
}

impl ItemMergeConfig {
    /// Vanilla horizontal merge distance (`ItemEntity.mergeWithNeighbours`).
    pub const VANILLA_RADIUS: f64 = 0.5;
    /// Hard upper bound on configured merge radius to keep spatial queries bounded.
    pub const MAX_RADIUS: f64 = 16.0;

    fn deserialize_radius<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        let value = deserialize_margin(deserializer, Self::default().radius)?;
        Ok(value.min(Self::MAX_RADIUS))
    }

    fn deserialize_vertical_radius<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<f64, D::Error> {
        let value = deserialize_margin(deserializer, Self::default().vertical_radius)?;
        Ok(value.min(Self::MAX_RADIUS))
    }

    /// Horizontal search radius currently in effect.
    #[must_use]
    pub const fn effective_horizontal_radius(&self) -> f64 {
        if self.enabled {
            self.radius.clamp(0.0, Self::MAX_RADIUS)
        } else {
            Self::VANILLA_RADIUS
        }
    }

    /// Vertical search radius currently in effect.
    #[must_use]
    pub const fn effective_vertical_radius(&self) -> f64 {
        if self.enabled {
            self.vertical_radius.clamp(0.0, Self::MAX_RADIUS)
        } else {
            0.0
        }
    }

    /// Maximum total items allowed in one entity for an item with `vanilla_max` stack size.
    #[must_use]
    pub fn effective_max_items(&self, vanilla_max: u8) -> u32 {
        let base = u32::from(vanilla_max.max(1));
        if !self.enabled || self.max_items_per_stack == 0 {
            return base;
        }
        if vanilla_max <= 1 && !self.merge_unstackable {
            return base;
        }
        self.max_items_per_stack.max(base)
    }

    /// Clamped item count sent to clients for rendering an entity holding `total` items.
    #[must_use]
    pub fn effective_visual_amount(&self, total: u32, vanilla_max: u8) -> u8 {
        let max_stack = u32::from(vanilla_max.max(1));
        let visual_cap = if self.enabled {
            u32::from(self.max_visual_amount.clamp(1, 64)).min(max_stack)
        } else {
            max_stack
        };
        total.clamp(1, visual_cap) as u8
    }

    /// Tick cadence for merge checks when moving vs resting.
    #[must_use]
    pub fn effective_merge_interval(&self, moved: bool) -> u32 {
        if !self.enabled {
            return if moved { 2 } else { 40 };
        }
        if moved {
            self.moving_merge_interval.max(1)
        } else {
            self.idle_merge_interval.max(1)
        }
    }
}

impl Default for ItemMergeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            radius: 2.0,
            vertical_radius: 1.0,
            max_items_per_stack: 10_000,
            max_visual_amount: 64,
            merge_unstackable: false,
            merge_on_spawn: true,
            moving_merge_interval: 2,
            idle_merge_interval: 20,
            show_merged_count: true,
            reset_age_on_merge: true,
        }
    }
}

/// Safety margins for ticking entities in parallel islands. Lower values tick more entities in
/// parallel but can let interactions run out of tick order.
#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(default)]
pub struct EntityIslandsConfig {
    /// Blocks an entity whose tick is not audited can reach beyond its follow range.
    #[serde(deserialize_with = "EntityIslandsConfig::deserialize_unaudited_reach")]
    pub unaudited_reach: f64,
    /// Blocks a hit from such an entity can throw an audited one in a tick. Raise it for TNT
    /// cannons.
    #[serde(deserialize_with = "EntityIslandsConfig::deserialize_knockback_reach")]
    pub knockback_reach: f64,
}

impl EntityIslandsConfig {
    fn deserialize_unaudited_reach<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<f64, D::Error> {
        deserialize_margin(deserializer, Self::default().unaudited_reach)
    }

    fn deserialize_knockback_reach<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<f64, D::Error> {
        deserialize_margin(deserializer, Self::default().knockback_reach)
    }
}

fn deserialize_margin<'de, D: Deserializer<'de>>(
    deserializer: D,
    fallback: f64,
) -> Result<f64, D::Error> {
    let value = f64::deserialize(deserializer)?;
    Ok(if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    })
}

impl Default for EntityIslandsConfig {
    fn default() -> Self {
        Self {
            unaudited_reach: 16.0,
            knockback_reach: 4.0,
        }
    }
}

const fn default_autosave_ticks() -> u64 {
    6000 // Default to 5 minutes at 20 TPS
}

const fn default_chunk_io_threads() -> usize {
    0
}

impl Default for LevelConfig {
    fn default() -> Self {
        Self {
            chunk: ChunkConfig::default(),
            lighting: LightingEngineConfig::default(),
            autosave_ticks: default_autosave_ticks(),
            chunk_io_threads: 0,
            entity_islands: EntityIslandsConfig::default(),
            item_merge: ItemMergeConfig::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_level_config_enables_autosave() {
        assert_eq!(LevelConfig::default().autosave_ticks, 6000);
    }

    #[test]
    fn generated_config_round_trip_keeps_autosave_enabled() {
        let generated = toml::to_string(&LevelConfig::default()).unwrap();
        let reloaded: LevelConfig = toml::from_str(&generated).unwrap();
        assert_eq!(reloaded.autosave_ticks, 6000);
    }

    #[test]
    fn an_explicit_zero_still_disables_autosave() {
        let disabled = LevelConfig {
            autosave_ticks: 0,
            ..LevelConfig::default()
        };
        let generated = toml::to_string(&disabled).unwrap();
        let reloaded: LevelConfig = toml::from_str(&generated).unwrap();
        assert_eq!(reloaded.autosave_ticks, 0);
    }

    #[test]
    fn item_merge_config_round_trips_and_clamps() {
        let cfg = ItemMergeConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.effective_horizontal_radius(), 2.0);
        assert_eq!(cfg.effective_vertical_radius(), 1.0);
        assert_eq!(cfg.effective_max_items(64), 10_000);
        assert_eq!(cfg.effective_max_items(1), 1);

        let custom = toml::from_str::<ItemMergeConfig>(
            r"
            enabled = true
            radius = 999.0
            vertical_radius = -5.0
            max_items_per_stack = 2048
            max_visual_amount = 1
            merge_unstackable = true
            ",
        )
        .unwrap();
        assert_eq!(custom.effective_horizontal_radius(), ItemMergeConfig::MAX_RADIUS);
        assert_eq!(custom.effective_vertical_radius(), 0.0);
        assert_eq!(custom.effective_max_items(1), 2048);
        assert_eq!(custom.effective_visual_amount(500, 64), 1);

        let disabled = ItemMergeConfig {
            enabled: false,
            ..cfg
        };
        assert_eq!(disabled.effective_horizontal_radius(), 0.5);
        assert_eq!(disabled.effective_vertical_radius(), 0.0);
        assert_eq!(disabled.effective_max_items(64), 64);
    }
}
