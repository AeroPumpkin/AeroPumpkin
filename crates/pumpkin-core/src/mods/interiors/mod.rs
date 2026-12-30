//! Pumpkin's port of Create: Interiors (`interiors`).
//!
//! Adds cushions, wall-mounted tables, kelp seats, floor chairs, and big chairs
//! with wrench-configurable armrests and cropped backs plus the elevated
//! `interiors:big_seat` entity.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::mods;
use pumpkin_data::{Block, BlockId, BlockState, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetEntityCollisionShapeArgs, OnLandedUponArgs, OnPlaceArgs,
    PathComputationType, UpdateEntityMovementAfterFallOnArgs, UseWithItemArgs,
    stop_vertical_movement_after_fall,
};
use crate::entity::Entity;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::mods::create::contraption::seat::{
    self, SEAT_BOUNCE, SEAT_COLOURS, can_be_picked_up, dye_colour, interact_seat,
    is_any_seat_block, seats_at, sit_down,
};
use crate::mods::create::decoration::{bool_str, direction_name, horizontal_facing, set_props};
use crate::mods::create::wrench;
use crate::server::Server;
use crate::world::World;

/// `CIEntities.BIG_SEAT`.
pub const BIG_SEAT: &str = "interiors:big_seat";
/// `BigSeatEntity` / `SeatBlockMixin` vertical offset above a normal Create seat.
pub const BIG_SEAT_Y_OFFSET: f64 = 0.34;
/// `CIBlocks.WALL_MOUNTED_TABLE`.
pub const WALL_MOUNTED_TABLE: &str = "interiors:wall_mounted_table";
/// `CIBlocks.KELP_SEAT`.
pub const KELP_SEAT: &str = "interiors:kelp_seat";
/// `CIBlocks.KELP_CHAIR`.
pub const KELP_CHAIR: &str = "interiors:kelp_chair";
/// `CIBlocks.KELP_FLOOR_CHAIR`.
pub const KELP_FLOOR_CHAIR: &str = "interiors:kelp_floor_chair";

/// Whether `block` is a Create: Interiors `BigChairBlock` (`*_chair` except `*_floor_chair`).
#[must_use]
pub fn is_big_chair(block: &Block) -> bool {
    let Some(path) = block.name.strip_prefix("interiors:") else {
        return false;
    };
    path == "kelp_chair" || (path.ends_with("_chair") && !path.ends_with("_floor_chair"))
}

/// Whether `block` is a Create: Interiors `FloorChairBlock`.
#[must_use]
pub fn is_floor_chair(block: &Block) -> bool {
    let Some(path) = block.name.strip_prefix("interiors:") else {
        return false;
    };
    path == "kelp_floor_chair" || path.ends_with("_floor_chair")
}

/// Whether `block` is any seat or chair block from Create: Interiors.
#[must_use]
pub fn is_seat_block(block: &Block) -> bool {
    block.name == KELP_SEAT || is_big_chair(block) || is_floor_chair(block)
}

/// Registers the behaviours of Create: Interiors' blocks.
pub fn register_blocks(blocks: &mut crate::block::registry::BlockRegistry) {
    blocks.register(WallMountedTableBlock);
    blocks.register(CushionBlock);
    blocks.register(DirectionalSeatBlock);
    blocks.register(ChairBlock);
}

// ---------------------------------------------------------------------------
// BigSeatEntity (`interiors:big_seat`).
// ---------------------------------------------------------------------------

/// `BigSeatEntity`: elevated seat entity spawned for `BigChairBlock`s.
pub struct BigSeatEntity {
    entity: Entity,
}

impl BigSeatEntity {
    /// Spawns a `BigSeatEntity` at `pos` with the `0.34` Y offset from `SeatBlockMixin`.
    pub fn spawn(world: &Arc<World>, pos: BlockPos) -> Option<Arc<Self>> {
        let entity_type = EntityType::from_name(BIG_SEAT)?;
        let position = Vector3::new(
            f64::from(pos.0.x) + 0.5,
            f64::from(pos.0.y) + BIG_SEAT_Y_OFFSET,
            f64::from(pos.0.z) + 0.5,
        );
        let entity = Entity::new(Arc::clone(world), position, entity_type);
        entity.no_physics.store(true, Ordering::Relaxed);
        let seat = Arc::new(Self { entity });
        world.spawn_entity(seat.clone());
        Some(seat)
    }

    /// Wraps a deserialized `interiors:big_seat` entity.
    pub(crate) fn from_entity(entity: Entity) -> Arc<Self> {
        entity.no_physics.store(true, Ordering::Relaxed);
        Arc::new(Self { entity })
    }

    fn riders(&self) -> Vec<Arc<dyn EntityBase>> {
        self.entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl EntityBase for BigSeatEntity {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let world = self.entity.world.load();
        let block_present = is_any_seat_block(world.get_block(&self.entity.block_pos.load()));
        if !block_present && let Some(seat) = world.get_entity_by_id(self.entity.entity_id) {
            self.entity.eject_passengers(&seat);
        }
        for passenger in self.riders() {
            if passenger.get_entity().is_removed() {
                self.entity
                    .remove_passenger_sync(passenger.get_entity().entity_id);
            }
        }
        let riders = self.riders();
        if riders.is_empty() || !block_present {
            self.entity.remove();
            return;
        }
        let position = self.entity.pos.load();
        for passenger in riders {
            if passenger.get_player().is_some() {
                continue;
            }
            passenger.get_entity().set_pos(Vector3::new(
                position.x,
                position.y + 0.0625 + BIG_SEAT_Y_OFFSET,
                position.z,
            ));
        }
    }

    fn is_pushable(&self) -> bool {
        false
    }

    fn is_pushed_by_fluids(&self) -> bool {
        false
    }

    fn is_immune_to_explosion(&self) -> bool {
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        _damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) -> bool {
        false
    }

    fn interact(&self, _player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        false
    }

    fn write_custom_nbt(&self, _nbt: &mut NbtCompound) {}
}

// ---------------------------------------------------------------------------
// WallMountedTable (`interiors:wall_mounted_table`).
// ---------------------------------------------------------------------------

/// `WallMountedTable`: horizontal waterlogged tabletop rotated clockwise from
/// the player's facing direction on placement.
pub struct WallMountedTableBlock;

impl BlockMetadata for WallMountedTableBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("interiors", &[WALL_MOUNTED_TABLE])
    }
}

impl BlockBehaviour for WallMountedTableBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).rotate_clockwise();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn get_entity_collision_shapes(
        &self,
        args: GetEntityCollisionShapeArgs<'_>,
    ) -> Option<Vec<BoundingBox>> {
        let facing = mods::state_prop(args.state.id, "facing").unwrap_or("north");
        let (x0, z0, x1, z1) = match facing {
            "north" | "south" => (2.0 / 16.0, 0.0, 14.0 / 16.0, 1.0),
            _ => (0.0, 2.0 / 16.0, 1.0, 14.0 / 16.0),
        };
        let bx = f64::from(args.position.0.x);
        let by = f64::from(args.position.0.y);
        let bz = f64::from(args.position.0.z);
        Some(vec![BoundingBox::new(
            Vector3::new(bx + x0, by + 12.0 / 16.0, bz + z0),
            Vector3::new(bx + x1, by + 1.0, bz + z1),
        )])
    }
}

// ---------------------------------------------------------------------------
// CushionBlock (`interiors:<colour>_cushion`).
// ---------------------------------------------------------------------------

/// `CushionBlock`: halves fall damage and bounces non-sneaking entities.
pub struct CushionBlock;

impl BlockMetadata for CushionBlock {
    fn ids() -> Box<[BlockId]> {
        let names: Vec<String> = SEAT_COLOURS
            .iter()
            .map(|colour| format!("interiors:{colour}_cushion"))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        crate::mods::ported_blocks("interiors", &names)
    }
}

impl BlockBehaviour for CushionBlock {
    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if let Some(living) = args.entity.get_living_entity() {
            living.handle_fall_damage(args.entity, args.fall_distance * 0.5, 1.0);
        }
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        let entity = args.entity;
        let base = entity.get_entity();
        if base.is_sneaking() {
            stop_vertical_movement_after_fall(entity);
        } else {
            let velocity = base.velocity.load();
            if velocity.y < 0.0 {
                let factor = if entity.get_living_entity().is_some() {
                    1.0
                } else {
                    0.8
                };
                base.velocity.store(Vector3::new(
                    velocity.x,
                    -velocity.y * SEAT_BOUNCE * factor,
                    velocity.z,
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// DirectionalSeatBlock (`interiors:kelp_seat`).
// ---------------------------------------------------------------------------

/// `DirectionalSeatBlock`: horizontal directional seat (`interiors:kelp_seat`).
pub struct DirectionalSeatBlock;

impl BlockMetadata for DirectionalSeatBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks("interiors", &[KELP_SEAT])
    }
}

impl BlockBehaviour for DirectionalSeatBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            if args.player.get_entity().is_sneaking() {
                return BlockActionResult::PassToDefaultBlockAction;
            }
            return wrench::use_on(&args);
        }
        if args.player.get_entity().is_sneaking() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        interact_seat(args.world, args.position, args.player)
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if let Some(living) = args.entity.get_living_entity() {
            living.handle_fall_damage(args.entity, args.fall_distance * 0.5, 1.0);
        }
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        seat::handle_seat_fall_on(args.entity);
    }

    fn get_entity_collision_shapes(
        &self,
        args: GetEntityCollisionShapeArgs<'_>,
    ) -> Option<Vec<BoundingBox>> {
        args.entity.get_player().is_some().then(|| {
            let mut shape = BoundingBox::from_block(args.position);
            shape.max.y = shape.min.y + 3.0 / 16.0;
            vec![shape]
        })
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// ChairBlock (`FloorChairBlock` and `BigChairBlock`).
// ---------------------------------------------------------------------------

fn toggle_left_armrest(current: &str) -> &'static str {
    match current {
        "both" => "right",
        "none" => "left",
        "left" => "none",
        _ => "both",
    }
}

fn toggle_right_armrest(current: &str) -> &'static str {
    match current {
        "both" => "left",
        "none" => "right",
        "right" => "none",
        _ => "both",
    }
}

fn chair_colour(block: &Block) -> Option<(&'static str, bool)> {
    let path = block.name.strip_prefix("interiors:")?;
    if let Some(colour) = path.strip_suffix("_floor_chair") {
        let known = SEAT_COLOURS.iter().copied().find(|&c| c == colour)?;
        return Some((known, false));
    }
    if let Some(colour) = path.strip_suffix("_chair") {
        let known = SEAT_COLOURS.iter().copied().find(|&c| c == colour)?;
        return Some((known, true));
    }
    None
}

/// `ChairBlock`, `FloorChairBlock`, and `BigChairBlock`.
pub struct ChairBlock;

impl BlockMetadata for ChairBlock {
    fn ids() -> Box<[BlockId]> {
        let mut names: Vec<String> = Vec::with_capacity(SEAT_COLOURS.len() * 2 + 2);
        for colour in SEAT_COLOURS {
            names.push(format!("interiors:{colour}_chair"));
            names.push(format!("interiors:{colour}_floor_chair"));
        }
        names.push(KELP_CHAIR.to_owned());
        names.push(KELP_FLOOR_CHAIR.to_owned());
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        crate::mods::ported_blocks("interiors", &refs)
    }
}

impl BlockBehaviour for ChairBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("facing", direction_name(facing)),
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("armrests", "both"),
                ("cropped_back", "false"),
            ],
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            let state_id = args.world.get_block_state_id(args.position);
            if args.player.get_entity().is_sneaking() {
                let cropped = mods::state_prop(state_id, "cropped_back") == Some("true");
                let next = set_props(
                    args.block,
                    state_id,
                    &[("cropped_back", bool_str(!cropped))],
                );
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
                return BlockActionResult::Success;
            }
            let facing = mods::state_prop(state_id, "facing").unwrap_or("north");
            let current_armrests = mods::state_prop(state_id, "armrests").unwrap_or("both");
            // `ChairBlock.onWrenched`: `clickPos = pos.getCenter().subtract(context.getClickLocation())`.
            let click_x = 0.5 - f64::from(args.hit.cursor_pos.x);
            let click_z = 0.5 - f64::from(args.hit.cursor_pos.z);
            let next_armrests = match facing {
                "north" => {
                    if click_x > 0.0 {
                        toggle_left_armrest(current_armrests)
                    } else {
                        toggle_right_armrest(current_armrests)
                    }
                }
                "south" => {
                    if click_x < 0.0 {
                        toggle_left_armrest(current_armrests)
                    } else {
                        toggle_right_armrest(current_armrests)
                    }
                }
                "west" => {
                    if click_z < 0.0 {
                        toggle_left_armrest(current_armrests)
                    } else {
                        toggle_right_armrest(current_armrests)
                    }
                }
                "east" => {
                    if click_z > 0.0 {
                        toggle_left_armrest(current_armrests)
                    } else {
                        toggle_right_armrest(current_armrests)
                    }
                }
                _ => current_armrests,
            };
            let next = set_props(args.block, state_id, &[("armrests", next_armrests)]);
            args.world
                .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            return BlockActionResult::Success;
        }

        if args.player.get_entity().is_sneaking() {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        if let Some(colour) = dye_colour(args.item_stack)
            && let Some((current_colour, is_big)) = chair_colour(args.block)
            && current_colour != colour
        {
            let target_key = if is_big {
                format!("interiors:{colour}_chair")
            } else {
                format!("interiors:{colour}_floor_chair")
            };
            if let Some(target_block) = Block::from_registry_key(&target_key) {
                let state_id = args.world.get_block_state_id(args.position);
                let facing = mods::state_prop(state_id, "facing").unwrap_or("north");
                let waterlogged = mods::state_prop(state_id, "waterlogged").unwrap_or("false");
                let armrests = mods::state_prop(state_id, "armrests").unwrap_or("both");
                let cropped_back = mods::state_prop(state_id, "cropped_back").unwrap_or("false");
                let next = set_props(
                    target_block,
                    target_block.default_state.id,
                    &[
                        ("facing", facing),
                        ("waterlogged", waterlogged),
                        ("armrests", armrests),
                        ("cropped_back", cropped_back),
                    ],
                );
                args.world
                    .set_block_state(args.position, next, BlockFlags::NOTIFY_ALL);
            }
            return BlockActionResult::Success;
        }

        interact_seat(args.world, args.position, args.player)
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if let Some(living) = args.entity.get_living_entity() {
            living.handle_fall_damage(args.entity, args.fall_distance * 0.5, 1.0);
        }
    }

    fn update_entity_movement_after_fall_on(&self, args: UpdateEntityMovementAfterFallOnArgs<'_>) {
        let entity = args.entity;
        let base = entity.get_entity();
        let pos = base.block_pos.load();
        let world = base.world.load_full();
        if entity.get_player().is_none()
            && can_be_picked_up(entity)
            && is_seat_block(world.get_block(&pos))
            && seats_at(&world, &pos).is_empty()
            && let Some(passenger) = world.get_entity_by_id(base.entity_id)
        {
            sit_down(&world, pos, passenger);
        } else if base.is_sneaking() {
            stop_vertical_movement_after_fall(entity);
        } else {
            let velocity = base.velocity.load();
            if velocity.y < 0.0 {
                let factor = if entity.get_living_entity().is_some() {
                    1.0
                } else {
                    0.8
                };
                base.velocity.store(Vector3::new(
                    velocity.x,
                    -velocity.y * SEAT_BOUNCE * factor,
                    velocity.z,
                ));
            }
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chair_armrest_toggles_are_involutions() {
        for start in ["both", "left", "right", "none"] {
            assert_eq!(toggle_left_armrest(toggle_left_armrest(start)), start);
            assert_eq!(toggle_right_armrest(toggle_right_armrest(start)), start);
        }
        assert_eq!(toggle_left_armrest("both"), "right");
        assert_eq!(toggle_right_armrest("right"), "none");
        assert_eq!(toggle_left_armrest("none"), "left");
        assert_eq!(toggle_right_armrest("left"), "both");
    }
}
