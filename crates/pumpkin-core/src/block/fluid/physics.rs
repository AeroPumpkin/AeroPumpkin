use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState, fluid::Fluid, tag};

/// `FlowingFluid.canPassThroughWall`: whether fluid can cross the boundary
/// from `from_state` into `to_state` along `direction` without hitting a solid
/// face (e.g. exiting the solid back of waterlogged stairs or entering a closed
/// trapdoor face).
#[must_use]
pub const fn can_pass_through_wall(
    from_state: &BlockState,
    to_state: &BlockState,
    direction: BlockDirection,
) -> bool {
    if !from_state.is_liquid() && from_state.is_side_solid(direction) {
        return false;
    }
    if !to_state.is_air() && !to_state.is_liquid() && to_state.is_side_solid(direction.opposite()) {
        return false;
    }
    true
}

/// Check if a specific block can be replaced by fluid (based on block properties)
#[must_use]
pub fn can_be_replaced(block_state: &BlockState, block: &Block, fluid: &'static Fluid) -> bool {
    // Waterlogged blocks should not be replaced by water
    if block.is_waterlogged(block_state.id) {
        return false;
    }

    // Fluid Logic: in vanilla `WaterFluid.canBeReplacedWith`, water cannot
    // replace lava horizontally; only lava flowing into water replaces it.
    // Guard with `is_liquid()` because `Fluid::EMPTY` maps to `Block::AIR` (state 0).
    if block_state.is_liquid()
        && let Some(other_fluid) = Fluid::from_state_id(block_state.id)
        && !fluid.matches_type(other_fluid)
    {
        return fluid.id == Fluid::FLOWING_LAVA.id || fluid.id == Fluid::LAVA.id;
    }

    let id = block.id;

    // Blocks that fluid should never replace
    if block.has_tag(&tag::Block::MINECRAFT_DOORS)
        || block.has_tag(&tag::Block::MINECRAFT_BEDS)
        || block.has_tag(&tag::Block::MINECRAFT_LEAVES)
        || block.has_tag(&tag::Block::MINECRAFT_PRESSURE_PLATES)
        || block.has_tag(&tag::Block::C_CLUSTERS)
        || block.has_tag(&tag::Block::MINECRAFT_WALL_CORALS)
        || block.has_tag(&tag::Block::MINECRAFT_SHULKER_BOXES)
        || block.has_tag(&tag::Block::MINECRAFT_PORTALS)
        || id == Block::BELL.id
        || id == Block::BIG_DRIPLEAF.id
        || id == Block::BIG_DRIPLEAF_STEM.id
        || id == Block::SMALL_DRIPLEAF.id
        || id == Block::CAKE.id
        || id == Block::CONDUIT.id
        || id == Block::CAMPFIRE.id
        || id == Block::DRAGON_EGG.id
        || id == Block::KELP.id
        || id == Block::KELP_PLANT.id
        || id == Block::SEAGRASS.id
        || id == Block::TALL_SEAGRASS.id
        || id == Block::LADDER.id
        || id == Block::POINTED_DRIPSTONE.id
        || id == Block::SCAFFOLDING.id
    {
        return false;
    }

    // Only replace air, explicitly replaceable blocks, or carpets
    block_state.replaceable()
        || id == Block::AIR.id
        || block.has_tag(&tag::Block::MINECRAFT_WOOL_CARPETS)
        // Only use PistonBehavior::Destroy if it didn't pass the checks above
        || block_state.piston_behavior == pumpkin_data::block_state::PistonBehavior::Destroy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_replaces_air_but_not_lava() {
        assert!(can_be_replaced(
            Block::AIR.default_state,
            &Block::AIR,
            &Fluid::FLOWING_WATER
        ));
        assert!(can_be_replaced(
            Block::AIR.default_state,
            &Block::AIR,
            &Fluid::FLOWING_LAVA
        ));
        assert!(!can_be_replaced(
            Block::LAVA.default_state,
            &Block::LAVA,
            &Fluid::FLOWING_WATER
        ));
        assert!(can_be_replaced(
            Block::WATER.default_state,
            &Block::WATER,
            &Fluid::FLOWING_LAVA
        ));
    }
}
