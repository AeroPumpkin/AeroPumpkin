//! The magnets on sub-levels and in the world: what pairs the physics is
//! fed every tick.

use std::sync::Arc;

use pumpkin_sublevel::{MagnetEnd, MagnetPair};
use pumpkin_util::math::vector3::Vector3;

use super::{SubLevelManager, World};
use crate::block::entities::BlockEntity;
use crate::mods::simulated::magnet::{self, RedstoneMagnetBlockEntity};

/// `MagnetMap.findNearby` looks a section either way about the magnet, from
/// eight blocks off: everything within these many blocks is found, and
/// `MagnetPair.canConnect` keeps those less than eight apart.
const REACH: f64 = 24.0;

/// A magnet the tick has found: its sub-level, if any, where its block's
/// middle is in the world, and the end the physics takes it as.
struct Found {
    sublevel: Option<u32>,
    at: Vector3<f64>,
    end: MagnetEnd,
}

impl World {
    /// The magnet pairs the physics takes this tick:
    /// `RedstoneMagnetBlockEntity.tick` has every magnet on a sub-level pair
    /// with the magnets within reach that stand elsewhere, on another
    /// sub-level or in the world.
    pub(super) fn magnet_pairs(&self) -> Vec<MagnetPair> {
        if !magnet::any_loaded() {
            return Vec::new();
        }
        let manager = self.lock_sublevels();
        if manager.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for chunk in &self.block_entities {
            for entity in chunk.value().values() {
                found.extend(found_magnet(&manager, entity, self));
            }
        }
        pair_magnets(&found)
    }
}

/// Pairs every two active magnets within reach that do not share the same
/// sub-level (and are not both in the world), independent of iteration order.
fn pair_magnets(found: &[Found]) -> Vec<MagnetPair> {
    let mut pairs = Vec::new();
    for (index, first) in found.iter().enumerate() {
        for second in &found[index + 1..] {
            // `None == None` skips world-world pairs; `Some(a) == Some(a)`
            // skips pairs on the same sub-level.
            if first.sublevel == second.sublevel || !within_reach(first, second) {
                continue;
            }
            pairs.push(MagnetPair {
                first: first.end,
                second: second.end,
            });
        }
    }
    pairs
}

/// The magnet behind `entity` as the physics takes it: the middle of its
/// block in its sub-level's own frame, and where that is in the world.
fn found_magnet(
    manager: &SubLevelManager,
    entity: &Arc<dyn BlockEntity>,
    world: &World,
) -> Option<Found> {
    let magnet = RedstoneMagnetBlockEntity::of(entity)?;
    if !magnet.is_active() {
        return None;
    }
    let position = entity.get_position();
    let moment = magnet.moment(world.get_block_state_id(&position));
    let centre = position.to_centered_f64();
    Some(match manager.containing(&position) {
        Some(sublevel) => {
            let pivot = manager.pivot_of(sublevel)?;
            Found {
                sublevel: Some(sublevel),
                at: manager.parked_to_world(centre).unwrap_or(centre),
                end: MagnetEnd::SubLevel {
                    sublevel,
                    centre: coords(&centre.sub(&pivot)),
                    moment,
                },
            }
        }
        None => Found {
            sublevel: None,
            at: centre,
            end: MagnetEnd::World {
                centre: coords(&centre),
                moment,
            },
        },
    })
}

/// `at` as the physics takes it.
const fn coords(at: &Vector3<f64>) -> [f32; 3] {
    [at.x as f32, at.y as f32, at.z as f32]
}

/// `findNearby`: whether the two magnets lie within a section either way of
/// each other.
fn within_reach(first: &Found, second: &Found) -> bool {
    let apart = first.at.sub(&second.at);
    [apart.x, apart.y, apart.z]
        .iter()
        .all(|distance| distance.abs() < REACH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_magnet(x: f64) -> Found {
        Found {
            sublevel: None,
            at: Vector3::new(x, 0.0, 0.0),
            end: MagnetEnd::World {
                centre: [x as f32, 0.0, 0.0],
                moment: [1.0, 0.0, 0.0],
            },
        }
    }

    fn sublevel_magnet(id: u32, x: f64) -> Found {
        Found {
            sublevel: Some(id),
            at: Vector3::new(x, 0.0, 0.0),
            end: MagnetEnd::SubLevel {
                sublevel: id,
                centre: [0.0, 0.0, 0.0],
                moment: [1.0, 0.0, 0.0],
            },
        }
    }

    #[test]
    fn pairs_world_and_sublevel_regardless_of_iteration_order() {
        let world_first = pair_magnets(&[world_magnet(0.0), sublevel_magnet(1, 3.0)]);
        assert_eq!(world_first.len(), 1);
        let sublevel_first = pair_magnets(&[sublevel_magnet(1, 3.0), world_magnet(0.0)]);
        assert_eq!(sublevel_first.len(), 1);
        assert!(pair_magnets(&[world_magnet(0.0), world_magnet(3.0)]).is_empty());
        assert!(pair_magnets(&[sublevel_magnet(1, 0.0), sublevel_magnet(1, 3.0)]).is_empty());
    }
}
