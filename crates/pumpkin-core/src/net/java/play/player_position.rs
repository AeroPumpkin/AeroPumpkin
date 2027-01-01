#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    const fn clamp_horizontal(pos: f64) -> f64 {
        pos.clamp(-3.0E7, 3.0E7)
    }

    const fn clamp_vertical(pos: f64) -> f64 {
        pos.clamp(-2.0E7, 2.0E7)
    }

    /// Broadcasts a player's position (and optional rotation) to tracking
    /// viewers. Mirrors Sable's `ServerEntityMixin`: while standing on a
    /// sub-level, Sable viewers receive plot-local coordinates (with
    /// `actuallyInSubLevel = false`) so `RemotePlayer` locks to the moving
    /// sub-level without falling behind.
    fn broadcast_player_position(
        player: &Arc<Player>,
        world: &World,
        entity: &Entity,
        world_pos: Vector3<f64>,
        rot: Option<(u8, u8)>,
        on_ground: bool,
    ) {
        use crate::world::entity_tracker::{encode_pos, viewer_has_sable};

        let entity_id = player.entity_id();
        let plot_pos = world.player_wire_position(player.gameprofile.id, world_pos);
        let wire_pos = plot_pos.unwrap_or(world_pos);
        let prev_wire = entity.last_sent_pos.load();

        let dx = encode_pos(wire_pos.x) - encode_pos(prev_wire.x);
        let dy = encode_pos(wire_pos.y) - encode_pos(prev_wire.y);
        let dz = encode_pos(wire_pos.z) - encode_pos(prev_wire.z);
        let rel_delta = match (i16::try_from(dx), i16::try_from(dy), i16::try_from(dz)) {
            (Ok(x), Ok(y), Ok(z)) => Some(Vector3::new(x, y, z)),
            _ => None,
        };
        entity.last_sent_pos.store(wire_pos);

        if plot_pos.is_some() {
            match (rel_delta, rot) {
                (Some(delta), Some((yaw, pitch))) => {
                    world.send_to_tracking_players_filtered(
                        entity,
                        &CUpdateEntityPosRot::new(entity_id.into(), delta, yaw, pitch, on_ground),
                        viewer_has_sable,
                    );
                }
                (Some(delta), None) => {
                    world.send_to_tracking_players_filtered(
                        entity,
                        &CUpdateEntityPos::new(entity_id.into(), delta, on_ground),
                        viewer_has_sable,
                    );
                }
                (None, _) => {
                    world.send_to_tracking_players_filtered(
                        entity,
                        &CTeleportEntity::new(
                            entity_id.into(),
                            wire_pos,
                            Vector3::new(0.0, 0.0, 0.0),
                            entity.yaw.load(),
                            entity.pitch.load(),
                            &[],
                            on_ground,
                        ),
                        viewer_has_sable,
                    );
                }
            }
            // Non-Sable viewers cannot decode plot coordinates; keep them in world space.
            world.send_to_tracking_players_filtered(
                entity,
                &CTeleportEntity::new(
                    entity_id.into(),
                    world_pos,
                    Vector3::new(0.0, 0.0, 0.0),
                    entity.yaw.load(),
                    entity.pitch.load(),
                    &[],
                    on_ground,
                ),
                |viewer| !viewer_has_sable(viewer),
            );
            return;
        }

        match (rel_delta, rot) {
            (Some(delta), Some((yaw, pitch))) => {
                world.send_to_tracking_players(
                    entity,
                    &CUpdateEntityPosRot::new(entity_id.into(), delta, yaw, pitch, on_ground),
                );
            }
            (Some(delta), None) => {
                world.send_to_tracking_players(
                    entity,
                    &CUpdateEntityPos::new(entity_id.into(), delta, on_ground),
                );
            }
            (None, _) => {
                world.send_to_tracking_players(
                    entity,
                    &CTeleportEntity::new(
                        entity_id.into(),
                        wire_pos,
                        Vector3::new(0.0, 0.0, 0.0),
                        entity.yaw.load(),
                        entity.pitch.load(),
                        &[],
                        on_ground,
                    ),
                );
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    pub fn handle_position(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &SPlayerPosition,
    ) {
        if !player.has_client_loaded() {
            return;
        }
        // A movement packet was received this tick — tracked for SClientTickEnd zeroing.
        self.received_movement_this_tick
            .store(true, Ordering::Relaxed);
        if player.get_entity().has_vehicle() {
            return;
        }
        // Ignore movement packets while awaiting a teleport confirmation (vanilla behavior)
        if player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        if player.is_movement_locked.load(Ordering::Relaxed) {
            self.force_tp(player, player.get_entity().pos.load());
            return;
        }
        // y = feet Y. Sable clients standing on a sub-level report the
        // position in that sub-level's parked coordinates; bring it back to
        // the world frame.
        let position = player
            .world()
            .to_world_position(player.gameprofile.id, packet.position);
        if position.x.is_nan() || position.y.is_nan() || position.z.is_nan() {
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ));
            return;
        }
        let position = Vector3::new(
            Self::clamp_horizontal(position.x),
            Self::clamp_vertical(position.y),
            Self::clamp_horizontal(position.z),
        );

        send_cancellable_blocking! {{
            server;
            PlayerMoveEvent {
                player: player.clone(),
                from: player.get_entity().pos.load(),
                to: position,
                cancelled: false,
            };

            'after: {
                let pos = event.to;
                let entity = &player.get_entity();
                let last_pos = entity.pos.load();
                player.get_entity().set_pos(pos);

                let distance = last_pos.squared_distance_to_vec(&pos).sqrt();
                let cm = (distance * 100.0) as i32;
                if cm > 0 {
                    let stat = player.get_movement_statistic();
                    player.increment_stat(StatisticCategory::Custom, stat as i32, cm);
                }

                let height_difference = pos.y - last_pos.y;
                if entity.on_ground.load(Ordering::Relaxed) && packet.collision & FLAG_ON_GROUND == 0 && height_difference > 0.0 {
                    player.jump();
                }

                let new_on_ground = packet.collision & FLAG_ON_GROUND != 0;
                entity.on_ground.store(new_on_ground, Ordering::Relaxed);
                if new_on_ground && entity.is_fall_flying() {
                    entity.set_fall_flying(false);
                }
                let world = &player.world();

                // TODO: Warn when player moves to quickly
                Self::broadcast_player_position(
                    player,
                    world,
                    entity,
                    pos,
                    None,
                    new_on_ground,
                );

                // Only process fall damage if player is alive
                if !player.abilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).flying
                    && player.living_entity.health.load() > 0.0
                    && !player.living_entity.dead.load(Ordering::Relaxed)
                {
                    player.living_entity.fall(
                        player.as_ref(),
                        height_difference,
                        packet.collision & FLAG_ON_GROUND != 0,
                        player.gamemode.load() == GameMode::Creative,
                    );
                }
                chunker::update_position(player);
                let delta = Vector3::new(
                    pos.x - last_pos.x,
                    pos.y - last_pos.y,
                    pos.z - last_pos.z,
                );
                // Only update idle timeout if there's actual movement (vanilla threshold)
                if delta.length_squared() > 1.0E-5 {
                    player.update_last_action_time();
                    player.check_location_enchantments(pos, packet.collision & FLAG_ON_GROUND != 0);
                }
                player.progress_motion(delta);
            }

            'cancelled: {
                self.force_tp(player, player.get_entity().pos.load());
            }
        }}
    }

    #[expect(clippy::too_many_lines)]
    pub fn handle_position_rotation(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &SPlayerPositionRotation,
    ) {
        if !player.has_client_loaded() {
            return;
        }
        // A movement packet was received this tick — tracked for SClientTickEnd zeroing.
        self.received_movement_this_tick
            .store(true, Ordering::Relaxed);
        if player.get_entity().has_vehicle() {
            return;
        }
        // Ignore movement packets while awaiting a teleport confirmation (vanilla behavior)
        if player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        if player.is_movement_locked.load(Ordering::Relaxed) {
            let entity = player.get_entity();
            entity.set_rotation(packet.yaw, packet.pitch);
            self.force_tp(player, entity.pos.load());
            return;
        }
        // y = feet Y; parked sub-level coordinates come back to the world
        // frame (see handle_position).
        let position = player
            .world()
            .to_world_position(player.gameprofile.id, packet.position);
        if !position.x.is_finite()
            || !position.y.is_finite()
            || !position.z.is_finite()
            || !packet.yaw.is_finite()
            || !packet.pitch.is_finite()
        {
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ));
            return;
        }

        let position = Vector3::new(
            Self::clamp_horizontal(position.x),
            Self::clamp_vertical(position.y),
            Self::clamp_horizontal(position.z),
        );

        send_cancellable_blocking! {{
            server;
            PlayerMoveEvent::new(
                player.clone(),
                player.get_entity().pos.load(),
                position,
            );

            'after: {
                let pos = event.to;
                let entity = &player.get_entity();
                let last_pos = entity.pos.load();
                player.get_entity().set_pos(pos);

                let distance = last_pos.squared_distance_to_vec(&pos).sqrt();
                let cm = (distance * 100.0) as i32;
                if cm > 0 {
                    let stat = player.get_movement_statistic();
                    player.increment_stat(StatisticCategory::Custom, stat as i32, cm);
                }

                let height_difference = pos.y - last_pos.y;
                if entity.on_ground.load(Ordering::Relaxed)
                    && (packet.collision & FLAG_ON_GROUND) != 0
                    && height_difference > 0.0
                {
                    player.jump();
                }
                entity
                    .on_ground
                    .store((packet.collision & FLAG_ON_GROUND) != 0, Ordering::Relaxed);

                entity.set_rotation(wrap_degrees(packet.yaw) % 360.0, wrap_degrees(packet.pitch));

                let entity_id = entity.entity_id;

                // TODO: use `pumpkin_util::math::pack_degrees`.
                let yaw = (entity.yaw.load() * 256.0 / 360.0).rem_euclid(256.0);
                let pitch = (entity.pitch.load() * 256.0 / 360.0).rem_euclid(256.0);
                let world = entity.world.load_full();

                // TODO: Warn when player moves to quickly
                Self::broadcast_player_position(
                    player,
                    &world,
                    entity,
                    pos,
                    Some((yaw as u8, pitch as u8)),
                    (packet.collision & FLAG_ON_GROUND) != 0,
                );

                world.send_to_tracking_players(entity, &CHeadRot::new(entity_id.into(), yaw as u8));
                // Only process fall damage if player is alive
                if !player.abilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).flying
                    && player.living_entity.health.load() > 0.0
                    && !player.living_entity.dead.load(Ordering::Relaxed)
                {
                    player.living_entity.fall(
                        player.as_ref(),
                        height_difference,
                        (packet.collision & FLAG_ON_GROUND) != 0,
                        player.gamemode.load() == GameMode::Creative,
                    );
                }
                chunker::update_position(player);
                let delta = Vector3::new(
                    pos.x - last_pos.x,
                    pos.y - last_pos.y,
                    pos.z - last_pos.z,
                );
                // Only update idle timeout if there's actual movement (vanilla threshold)
                if delta.length_squared() > 1.0E-5 {
                    player.update_last_action_time();
                    player.check_location_enchantments(pos, (packet.collision & FLAG_ON_GROUND) != 0);
                }
                player.progress_motion(delta);
            }

            'cancelled: {
                self.force_tp(player, position);
            }
        }}
    }

    pub fn force_tp(&self, player: &Arc<Player>, position: Vector3<f64>) {
        let teleport_id = player.teleport_id_count.fetch_add(1, Ordering::Relaxed) + 1;
        *player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((teleport_id.into(), position));
        player.try_send_client_packet(&CPlayerPosition::new(
            teleport_id.into(),
            player.get_entity().pos.load(),
            Vector3::new(0.0, 0.0, 0.0),
            player.get_entity().yaw.load(),
            player.get_entity().pitch.load(),
            Vec::new(),
        ));
    }
}
