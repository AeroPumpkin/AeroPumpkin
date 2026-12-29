#[allow(clippy::wildcard_imports)]
use super::*;

impl PendingConnection {
    pub async fn handle_known_packs(&mut self, server: &Server) {
        let version = CURRENT_MC_VERSION;
        let registry = pumpkin_data::registry::Registry::get_synced(version);
        for reg in &registry {
            if reg.registry_id == "minecraft:damage_type" {
                let mut merged = server
                    .datapack_manager
                    .merge_damage_type_entries(&reg.registry_entries);
                if crate::mods::active("create") {
                    for entry in crate::mods::create::damage_type_entries() {
                        if !merged.iter().any(|e| e.entry_id == entry.entry_id) {
                            merged.push(entry);
                        }
                    }
                }
                self.send_packet_now(&CRegistryData::new(&reg.registry_id, &merged))
                    .await;
                continue;
            }
            let merged = server
                .datapack_manager
                .merge_registry_entries(&reg.registry_id, &reg.registry_entries);
            self.send_packet_now(&CRegistryData::new(&reg.registry_id, &merged))
                .await;
        }
        if crate::mods::active("create")
            && self.neoforge_channels.as_ref().is_some_and(|channels| {
                channels.has_play_channel(crate::mods::create::potato_cannon::POTATO_CANNON_PACKET)
            })
        {
            let potato_types =
                crate::mods::create::potato_cannon::projectile_type_registry_entries();
            let registry_id =
                crate::mods::create::potato_cannon::POTATO_PROJECTILE_TYPE_REGISTRY.to_owned();
            self.send_packet_now(&CRegistryData::new(&registry_id, &potato_types))
                .await;
        }
        let mut tags = Vec::new();
        for &key in pumpkin_data::tag::RegistryKey::NETWORK_KEYS {
            if pumpkin_data::tag::get_registry_key_tags(version, key)
                .is_some_and(|map| !map.is_empty())
                || pumpkin_data::mods::has_registry_tags(key)
            {
                tags.push(key);
            }
        }
        self.send_packet_now(&CUpdateTags::new(&tags)).await;
        if self.awaiting_registry_sync {
            self.pending_finish_config = true;
        } else {
            self.send_packet_now(&CFinishConfig).await;
        }
    }
}
