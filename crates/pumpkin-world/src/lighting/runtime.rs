use crate::chunk::io::Dirtiable;
use crate::chunk::palette::{BlockPalette, PalettedContainer};
use crate::level::Level;
use crossbeam::queue::SegQueue;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::{BlockDirection, BlockState};
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

pub struct DynamicLightEngine {
    min_y: i32,
    max_y: i32,
    block_decrease: SegQueue<(BlockPos, u8)>,
    block_increase: SegQueue<(BlockPos, u8)>,
    sky_decrease: SegQueue<(BlockPos, u8)>,
    sky_increase: SegQueue<(BlockPos, u8)>,
}

impl DynamicLightEngine {
    #[must_use]
    pub const fn new(min_y: i32, max_y: i32) -> Self {
        Self {
            min_y,
            max_y,
            block_decrease: SegQueue::new(),
            block_increase: SegQueue::new(),
            sky_decrease: SegQueue::new(),
            sky_increase: SegQueue::new(),
        }
    }
}

impl DynamicLightEngine {
    /// Checks if there is an open sky above the given position (no opaque blocks blocking sky light).
    fn has_open_sky_above(&self, level: &Arc<Level>, pos: &BlockPos) -> bool {
        let (chunk_pos, rel) = pos.chunk_and_chunk_relative_position();
        let rx = rel.x as usize;
        let rz = rel.z as usize;
        let start_y = pos.0.y + 1;
        let end_y = self.max_y - 1;
        if start_y >= end_y {
            return true;
        }
        level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let min_y = chunk.section.min_y;
                let sections = chunk
                    .section
                    .block_sections
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let first_sec = ((start_y - min_y).max(0) as usize) / BlockPalette::SIZE;
                let last_sec = (((end_y - 1 - min_y).max(0) as usize) / BlockPalette::SIZE)
                    .min(sections.len().saturating_sub(1));
                for (sec_idx, section) in sections.iter().enumerate().take(last_sec + 1).skip(first_sec) {
                    match section {
                        PalettedContainer::Homogeneous(state_id) => {
                            if section.is_empty() {
                                continue;
                            }
                            let state = BlockState::from_id(*state_id);
                            if state.can_occlude() || state.opacity > 0 {
                                return false;
                            }
                        }
                        PalettedContainer::Heterogeneous(_) => {
                            let sec_base_y = min_y + (sec_idx * BlockPalette::SIZE) as i32;
                            let y_lo = (start_y - sec_base_y).max(0) as usize;
                            let y_hi = (end_y - sec_base_y).min(BlockPalette::SIZE as i32) as usize;
                            for local_y in y_lo..y_hi {
                                let state = BlockState::from_id(section.get(rx, local_y, rz));
                                if state.can_occlude() || state.opacity > 0 {
                                    return false;
                                }
                            }
                        }
                    }
                }
                true
            })
            .unwrap_or(true)
    }

    /// Handles all lighting updates triggered by a block change (placement/break).
    /// This updates Block Light, Sky Light, and ensures the source block is valid.
    pub fn update_lighting_at(&self, level: &Arc<Level>, pos: BlockPos) {
        // Block Light
        self.check_block_light_updates(level, pos);
        self.perform_block_light_updates(level);

        // Sky Light
        self.check_sky_light_updates(level, pos);
        self.perform_sky_light_updates(level);
    }

    /// Processes a batch of changed positions in a single block-light and sky-light pass.
    pub fn update_lighting_batch(&self, level: &Arc<Level>, positions: &[BlockPos]) {
        if positions.is_empty() {
            return;
        }
        for &pos in positions {
            self.check_block_light_updates(level, pos);
        }
        self.perform_block_light_updates(level);

        for &pos in positions {
            self.check_sky_light_updates(level, pos);
        }
        self.perform_sky_light_updates(level);
    }

    pub fn queue_block_light_decrease(&self, pos: BlockPos, level: u8) {
        self.block_decrease.push((pos, level));
    }

    pub fn queue_block_light_increase(&self, pos: BlockPos, level: u8) {
        self.block_increase.push((pos, level));
    }

    pub fn queue_sky_light_decrease(&self, pos: BlockPos, level: u8) {
        self.sky_decrease.push((pos, level));
    }

    pub fn queue_sky_light_increase(&self, pos: BlockPos, level: u8) {
        self.sky_increase.push((pos, level));
    }

    pub fn perform_block_light_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;

        // Keep processing until both queues are empty
        // Light propagation queues new updates, so we need to process until convergence
        loop {
            let decrease_updates = self.perform_block_light_decrease_updates(level);
            let increase_updates = self.perform_block_light_increase_updates(level);

            updates += decrease_updates + increase_updates;

            // Stop when no more updates were processed
            if decrease_updates == 0 && increase_updates == 0 {
                break;
            }
        }

        updates
    }

    fn perform_block_light_decrease_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;

        while let Some((pos, expected_light)) = self.block_decrease.pop() {
            self.propagate_block_light_decrease(level, &pos, expected_light);
            updates += 1;
        }

        updates
    }

    fn perform_block_light_increase_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;

        while let Some((pos, expected_light)) = self.block_increase.pop() {
            self.propagate_block_light_increase(level, &pos, expected_light);
            updates += 1;
        }

        updates
    }

    fn propagate_block_light_increase(&self, level: &Arc<Level>, pos: &BlockPos, light_level: u8) {
        if light_level <= 1 {
            return;
        }
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());

            if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                continue;
            }

            let (chunk_pos, rel) = neighbor_pos.chunk_and_chunk_relative_position();
            let next = level.read_chunk_sync(&chunk_pos, |chunk| {
                let rel_y = rel.y - chunk.section.min_y;
                if rel_y < 0 {
                    return None;
                }
                let section_idx = rel_y as usize / BlockPalette::SIZE;
                let local_y = rel_y as usize % BlockPalette::SIZE;
                let (rx, rz) = (rel.x as usize, rel.z as usize);
                let mut light_engine = chunk.light_engine.lock().ok()?;
                let neighbor_light = light_engine
                    .block_light
                    .get(section_idx)?
                    .get(rx, local_y, rz);
                if neighbor_light + 1 >= light_level {
                    return None;
                }
                let neighbor_state = chunk
                    .section
                    .get_block_absolute_y(rx, neighbor_pos.0.y, rz)?
                    .to_state();
                let opacity = neighbor_state.opacity.max(1);
                let new_light = light_level.saturating_sub(opacity);
                if new_light > neighbor_light {
                    light_engine
                        .block_light
                        .get_mut(section_idx)?
                        .set(rx, local_y, rz, new_light);
                    drop(light_engine);
                    chunk.mark_dirty(true);
                    return (new_light > 1).then_some(new_light);
                }
                None
            });
            if let Some(Some(new_light)) = next {
                self.queue_block_light_increase(neighbor_pos, new_light);
            }
        }
    }

    fn propagate_block_light_decrease(
        &self,
        level: &Arc<Level>,
        pos: &BlockPos,
        removed_light_level: u8,
    ) {
        // Check what the current light level actually is at this position
        let current_level = self.get_block_light_level(level, pos).unwrap_or(0);

        // Only propagate decrease if this position hasn't already been reset to 0
        // This prevents positions that were intentionally set to 0 from propagating light
        if current_level == 0 && removed_light_level > 0 {
            // This position was already darkened, so we propagate the darkness to neighbors
            for dir in BlockDirection::all() {
                let neighbor_pos = pos.offset(dir.to_offset());

                if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                    continue;
                }

                let (chunk_pos, rel) = neighbor_pos.chunk_and_chunk_relative_position();
                let action = level.read_chunk_sync(&chunk_pos, |chunk| {
                    let rel_y = rel.y - chunk.section.min_y;
                    if rel_y < 0 {
                        return None;
                    }
                    let section_idx = rel_y as usize / BlockPalette::SIZE;
                    let local_y = rel_y as usize % BlockPalette::SIZE;
                    let (rx, rz) = (rel.x as usize, rel.z as usize);
                    let mut light_engine = chunk.light_engine.lock().ok()?;
                    let neighbor_light = light_engine
                        .block_light
                        .get(section_idx)?
                        .get(rx, local_y, rz);
                    if neighbor_light == 0 {
                        return None;
                    }
                    let neighbor_state = chunk
                        .section
                        .get_block_absolute_y(rx, neighbor_pos.0.y, rz)?
                        .to_state();
                    let opacity = neighbor_state.opacity.max(1);
                    let expected_from_removed_source = removed_light_level.saturating_sub(opacity);

                    if neighbor_light <= expected_from_removed_source {
                        let neighbor_luminance = neighbor_state.luminance;
                        light_engine
                            .block_light
                            .get_mut(section_idx)?
                            .set(rx, local_y, rz, neighbor_luminance);
                        drop(light_engine);
                        chunk.mark_dirty(true);
                        if neighbor_luminance == 0 {
                            Some((false, neighbor_light))
                        } else {
                            Some((true, neighbor_luminance))
                        }
                    } else {
                        Some((true, neighbor_light))
                    }
                });
                if let Some(Some((is_increase, lvl))) = action {
                    if is_increase {
                        self.queue_block_light_increase(neighbor_pos, lvl);
                    } else {
                        self.queue_block_light_decrease(neighbor_pos, lvl);
                    }
                }
            }
        }
    }

    pub fn check_block_light_updates(&self, level: &Arc<Level>, pos: BlockPos) {
        match level.lighting_config {
            LightingEngineConfig::Full => {
                self.set_block_light_level(level, &pos, 15).ok();
                return;
            }
            LightingEngineConfig::Dark => {
                self.set_block_light_level(level, &pos, 0).ok();
                return;
            }
            LightingEngineConfig::Default => {}
        }

        let current_light = self.get_block_light_level(level, &pos).unwrap_or(0);
        let block_state = level.get_block_state(&pos).to_state();
        let expected_light = block_state.luminance;

        // Handle light decrease (removing light source or placing opaque block)
        if expected_light < current_light {
            // Set to expected value immediately, then queue decrease to darken neighbors
            self.set_block_light_level(level, &pos, expected_light).ok();
            self.queue_block_light_decrease(pos, current_light);
        } else if expected_light > current_light {
            // Handle light increase (placing light source)
            self.set_block_light_level(level, &pos, expected_light).ok();
            self.queue_block_light_increase(pos, expected_light);
        }

        // Only check neighbors if we didn't trigger a decrease
        // Decrease propagation handles re-validating neighbors
        if expected_light >= current_light {
            self.check_neighbors_light_updates(level, pos, expected_light);
        }
    }

    pub fn check_neighbors_light_updates(
        &self,
        level: &Arc<Level>,
        pos: BlockPos,
        current_light: u8,
    ) {
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());

            if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                continue;
            }
            if let Some(neighbor_light) = self.get_block_light_level(level, &neighbor_pos)
                && neighbor_light > current_light + 1
            {
                self.queue_block_light_increase(neighbor_pos, neighbor_light);
            }
        }
    }

    pub fn perform_sky_light_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;
        loop {
            let decrease_updates = self.perform_sky_light_decrease_updates(level);
            let increase_updates = self.perform_sky_light_increase_updates(level);

            updates += decrease_updates + increase_updates;

            if decrease_updates == 0 && increase_updates == 0 {
                break;
            }
        }
        updates
    }

    fn perform_sky_light_decrease_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;
        while let Some((pos, expected_light)) = self.sky_decrease.pop() {
            self.propagate_sky_light_decrease(level, &pos, expected_light);
            updates += 1;
        }
        updates
    }

    fn perform_sky_light_increase_updates(&self, level: &Arc<Level>) -> i32 {
        let mut updates = 0;
        while let Some((pos, expected_light)) = self.sky_increase.pop() {
            self.propagate_sky_light_increase(level, &pos, expected_light);
            updates += 1;
        }
        updates
    }

    fn propagate_sky_light_increase(&self, level: &Arc<Level>, pos: &BlockPos, light_level: u8) {
        if light_level == 0 {
            return;
        }
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());

            if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                continue;
            }

            // Never propagate into an unloaded chunk: read_chunk_sync returns
            // None for unloaded chunks, avoiding redundant DashMap lookups.
            let (neighbor_chunk, rel) = neighbor_pos.chunk_and_chunk_relative_position();
            let next = level.read_chunk_sync(&neighbor_chunk, |chunk| {
                let rel_y = rel.y - chunk.section.min_y;
                if rel_y < 0 {
                    return None;
                }
                let section_idx = rel_y as usize / BlockPalette::SIZE;
                let local_y = rel_y as usize % BlockPalette::SIZE;
                let (rx, rz) = (rel.x as usize, rel.z as usize);
                let mut light_engine = chunk.light_engine.lock().ok()?;
                let neighbor_light = light_engine
                    .sky_light
                    .get(section_idx)
                    .map_or(15, |s| s.get(rx, local_y, rz));
                let max_possible = if light_level == 15 && dir == BlockDirection::Down {
                    15
                } else {
                    light_level.saturating_sub(1)
                };
                if neighbor_light >= max_possible {
                    return None;
                }
                let neighbor_state = chunk
                    .section
                    .get_block_absolute_y(rx, neighbor_pos.0.y, rz)?
                    .to_state();
                let opacity = if neighbor_state.can_occlude() {
                    neighbor_state.opacity.max(1)
                } else {
                    neighbor_state.opacity
                };
                let new_light = if light_level == 15
                    && dir == BlockDirection::Down
                    && opacity == 0
                    && !neighbor_state.can_occlude()
                {
                    15
                } else {
                    light_level.saturating_sub(1).saturating_sub(opacity)
                };
                if new_light > neighbor_light {
                    if let Some(sec) = light_engine.sky_light.get_mut(section_idx) {
                        sec.set(rx, local_y, rz, new_light);
                    }
                    drop(light_engine);
                    chunk.mark_dirty(true);
                    return (new_light > 0).then_some(new_light);
                }
                None
            });
            if let Some(Some(new_light)) = next {
                self.queue_sky_light_increase(neighbor_pos, new_light);
            }
        }
    }

    fn propagate_sky_light_decrease(&self, level: &Arc<Level>, pos: &BlockPos, removed_light: u8) {
        if removed_light == 0 {
            return;
        }
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());

            if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                continue;
            }

            let (neighbor_chunk, rel) = neighbor_pos.chunk_and_chunk_relative_position();
            let action = level.read_chunk_sync(&neighbor_chunk, |chunk| {
                let rel_y = rel.y - chunk.section.min_y;
                if rel_y < 0 {
                    return None;
                }
                let section_idx = rel_y as usize / BlockPalette::SIZE;
                let local_y = rel_y as usize % BlockPalette::SIZE;
                let (rx, rz) = (rel.x as usize, rel.z as usize);
                let mut light_engine = chunk.light_engine.lock().ok()?;
                let neighbor_light = light_engine
                    .sky_light
                    .get(section_idx)
                    .map_or(15, |s| s.get(rx, local_y, rz));
                if neighbor_light == 0 {
                    return None;
                }
                let neighbor_state = chunk
                    .section
                    .get_block_absolute_y(rx, neighbor_pos.0.y, rz)?
                    .to_state();
                let opacity = if neighbor_state.can_occlude() {
                    neighbor_state.opacity.max(1)
                } else {
                    neighbor_state.opacity
                };
                let expected = if removed_light == 15
                    && dir == BlockDirection::Down
                    && opacity == 0
                    && !neighbor_state.can_occlude()
                {
                    15
                } else {
                    removed_light.saturating_sub(1).saturating_sub(opacity)
                };
                if neighbor_light == expected || neighbor_light < removed_light {
                    if let Some(sec) = light_engine.sky_light.get_mut(section_idx) {
                        sec.set(rx, local_y, rz, 0);
                    }
                    drop(light_engine);
                    chunk.mark_dirty(true);
                    Some((false, neighbor_light))
                } else if neighbor_light > removed_light {
                    Some((true, neighbor_light))
                } else {
                    None
                }
            });
            if let Some(Some((is_increase, lvl))) = action {
                if is_increase {
                    self.queue_sky_light_increase(neighbor_pos, lvl);
                } else {
                    self.queue_sky_light_decrease(neighbor_pos, lvl);
                }
            }
        }
    }

    pub fn check_sky_light_updates(&self, level: &Arc<Level>, pos: BlockPos) {
        match level.lighting_config {
            LightingEngineConfig::Full => {
                self.set_sky_light_level(level, &pos, 15).ok();
                return;
            }
            LightingEngineConfig::Dark => {
                self.set_sky_light_level(level, &pos, 0).ok();
                return;
            }
            LightingEngineConfig::Default => {}
        }

        if !level.world_gen.load().dimension().has_skylight {
            return;
        }

        let current_light = self.get_sky_light_level(level, &pos);
        let block_state = level.get_block_state(&pos).to_state();
        let opacity = if block_state.can_occlude() {
            block_state.opacity.max(1)
        } else {
            block_state.opacity
        };

        // Calculate expected sky light
        let expected_light = if opacity == 15 || block_state.is_solid_render() {
            // Fully opaque block = no light
            0
        } else {
            // Check if there's open sky above
            let has_sky = self.has_open_sky_above(level, &pos);

            if has_sky {
                // Direct sunlight, reduced by opacity
                15u8.saturating_sub(opacity)
            } else {
                // No direct sky, check neighbors for best light
                let mut best_light = 0;

                for dir in BlockDirection::all() {
                    let neighbor_pos = pos.offset(dir.to_offset());

                    if neighbor_pos.0.y < self.min_y || neighbor_pos.0.y >= self.max_y {
                        continue;
                    }

                    let neighbor_light = self.get_sky_light_level(level, &neighbor_pos);
                    // Calculate potential light from this neighbor
                    let potential = if neighbor_light == 15
                        && dir == BlockDirection::Up
                        && opacity == 0
                        && !block_state.can_occlude()
                    {
                        // Sky light at 15 from above stays 15 through transparent non-occluding blocks
                        15
                    } else {
                        // Normal decay
                        neighbor_light.saturating_sub(1)
                    };

                    best_light = best_light.max(potential);
                }

                // Apply opacity to the best incoming light
                best_light.saturating_sub(opacity)
            }
        };

        // Update if needed
        if expected_light < current_light {
            // Light decreased
            self.set_sky_light_level(level, &pos, expected_light).ok();
            self.queue_sky_light_decrease(pos, current_light);
        } else if expected_light > current_light {
            // Light increased
            self.set_sky_light_level(level, &pos, expected_light).ok();
            self.queue_sky_light_increase(pos, expected_light);
        }

        // Notify neighbors if light increased or stayed same
        if expected_light >= current_light {
            self.check_neighbors_sky_light_updates(pos, expected_light);
        }
    }

    pub fn check_neighbors_sky_light_updates(&self, pos: BlockPos, current_light: u8) {
        // When we update a position, propagate to neighbors
        if current_light > 0 {
            self.queue_sky_light_increase(pos, current_light);
        }
    }

    pub fn get_block_light_level_sync(&self, level: &Level, position: &BlockPos) -> Option<u8> {
        let (chunk_pos, relative) = position.chunk_and_chunk_relative_position();

        level.read_chunk_sync(&chunk_pos, |chunk| {
            let section_idx = (relative.y - chunk.section.min_y) as usize / 16;
            let light_engine = chunk.light_engine.lock().ok()?;

            light_engine
                .block_light
                .get(section_idx)?
                .get(
                    relative.x as usize,
                    (relative.y - chunk.section.min_y) as usize % 16,
                    relative.z as usize,
                )
                .into()
        })?
    }

    pub fn get_sky_light_level_sync(&self, level: &Level, position: &BlockPos) -> u8 {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let section_index =
                    (relative.y - chunk.section.min_y) as usize / BlockPalette::SIZE;

                let light_engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Bounds check for section index (lock the light engine)
                if section_index >= light_engine.sky_light.len() {
                    return 15;
                }

                light_engine.sky_light[section_index].get(
                    relative.x as usize,
                    (relative.y - chunk.section.min_y) as usize % BlockPalette::SIZE,
                    relative.z as usize,
                )
            })
            .unwrap_or(0)
    }

    pub fn get_block_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> Option<u8> {
        let (chunk_pos, relative) = position.chunk_and_chunk_relative_position();

        level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let section_idx = (relative.y - chunk.section.min_y) as usize / 16;
                chunk
                    .light_engine
                    .lock()
                    .ok()?
                    .block_light
                    .get(section_idx)
                    .map(|section| {
                        section.get(
                            relative.x as usize,
                            (relative.y - chunk.section.min_y) as usize % 16,
                            relative.z as usize,
                        )
                    })
            })
            .flatten()
    }

    pub fn set_block_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        level.read_chunk_sync(&chunk_coordinate, |chunk| {
            let section_index = (relative.y - chunk.section.min_y) as usize / BlockPalette::SIZE;
            {
                let mut light_engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if section_index >= light_engine.block_light.len() {
                    return Err("Invalid section index".to_string());
                }
                let relative_y = (relative.y - chunk.section.min_y) as usize % BlockPalette::SIZE;
                light_engine.block_light[section_index].set(
                    relative.x as usize,
                    relative_y,
                    relative.z as usize,
                    light_level,
                );
            };
            // Mark chunk as dirty so lighting changes are saved to disk
            if !chunk.is_dirty() {
                chunk.mark_dirty(true);
            }
            Ok(())
        });
        Ok(())
    }

    pub fn get_sky_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> u8 {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let section_index =
                    (relative.y - chunk.section.min_y) as usize / BlockPalette::SIZE;

                let light_engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Bounds check for section index (lock the light engine)
                if section_index >= light_engine.sky_light.len() {
                    return 15;
                }

                light_engine.sky_light[section_index].get(
                    relative.x as usize,
                    (relative.y - chunk.section.min_y) as usize % BlockPalette::SIZE,
                    relative.z as usize,
                )
            })
            .unwrap_or(0)
    }

    pub fn set_sky_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        level.read_chunk_sync(&chunk_coordinate, |chunk| {
            let section_index = (relative.y - chunk.section.min_y) as usize / BlockPalette::SIZE;
            {
                let mut light_engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if section_index >= light_engine.sky_light.len() {
                    return Err("Invalid section index".to_string());
                }
                let relative_y = (relative.y - chunk.section.min_y) as usize % BlockPalette::SIZE;
                light_engine.sky_light[section_index].set(
                    relative.x as usize,
                    relative_y,
                    relative.z as usize,
                    light_level,
                );
            };
            // Mark chunk as dirty so lighting changes are saved to disk
            if !chunk.is_dirty() {
                chunk.mark_dirty(true);
            }
            Ok(())
        });
        Ok(())
    }
}
