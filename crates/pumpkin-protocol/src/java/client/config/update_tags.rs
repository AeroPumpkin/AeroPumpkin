use std::collections::HashMap;
use std::io::Write;

use crate::{ClientPacket, WritingError, ser::NetworkWriteExt};

use crate::codec::var_int::VarInt;
use pumpkin_data::{
    packet::clientbound::config::UPDATE_TAGS,
    tag::{RegistryKey, get_registry_key_tags},
};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

#[java_packet(UPDATE_TAGS)]
pub struct CUpdateTags<'a> {
    pub tags: &'a [pumpkin_data::tag::RegistryKey],
}

impl<'a> CUpdateTags<'a> {
    #[must_use]
    pub const fn new(tags: &'a [RegistryKey]) -> Self {
        Self { tags }
    }
}

/// Merges vanilla and modded tag tables for a single registry so clients
/// receive both vanilla and mod-defined tags (such as `sable:retain_in_sub_level`
/// and `create:windmill_sails`) without duplicate tag keys.
fn merge_tag_entries<'a>(
    vanilla: impl IntoIterator<Item = (&'a str, &'a [u16])>,
    modded: impl IntoIterator<Item = (&'a str, &'a [u16])>,
) -> Vec<(&'a str, Vec<u16>)> {
    let mut entries: Vec<(&'a str, Vec<u16>)> = Vec::new();
    let mut index: HashMap<&'a str, usize> = HashMap::new();
    for (name, ids) in vanilla {
        let canonical = name.strip_prefix("minecraft:").unwrap_or(name);
        if let Some(&at) = index.get(canonical) {
            for &id in ids {
                if !entries[at].1.contains(&id) {
                    entries[at].1.push(id);
                }
            }
        } else {
            let at = entries.len();
            index.insert(canonical, at);
            entries.push((name, ids.to_vec()));
        }
    }
    for (name, ids) in modded {
        let canonical = name.strip_prefix("minecraft:").unwrap_or(name);
        if let Some(&at) = index.get(canonical) {
            for &id in ids {
                if !entries[at].1.contains(&id) {
                    entries[at].1.push(id);
                }
            }
        } else {
            let at = entries.len();
            index.insert(canonical, at);
            entries.push((name, ids.to_vec()));
        }
    }
    entries
}

/// Writes the tag map for `registry_key`, merging vanilla tags with any
/// installed mod profile's tags for that registry.
pub fn write_registry_tags(
    p: &mut impl Write,
    version: JavaMinecraftVersion,
    registry_key: RegistryKey,
) -> Result<(), WritingError> {
    let vanilla = get_registry_key_tags(version, registry_key);
    let modded = pumpkin_data::mods::registry_tags(registry_key);
    if modded.is_empty() {
        let Some(values) = vanilla else {
            p.write_var_int(&VarInt::from(0))?;
            return Ok(());
        };
        p.write_var_int(&values.len().try_into().map_err(|_| {
            WritingError::Message(format!("{} isn't representable as a VarInt", values.len()))
        })?)?;
        for (key, values) in values.entries() {
            p.write_string_bounded(key, u16::MAX as usize)?;
            p.write_list(values.1, |p, &id| p.write_var_int(&VarInt::from(id)))?;
        }
        return Ok(());
    }
    let vanilla_iter = vanilla
        .into_iter()
        .flat_map(|map| map.entries().map(|(&k, v)| (k, v.1)));
    let modded_iter = modded.iter().map(|(name, ids)| (*name, ids.as_slice()));
    let merged = merge_tag_entries(vanilla_iter, modded_iter);
    p.write_var_int(&merged.len().try_into().map_err(|_| {
        WritingError::Message(format!("{} isn't representable as a VarInt", merged.len()))
    })?)?;
    for (key, ids) in merged {
        p.write_string_bounded(key, u16::MAX as usize)?;
        p.write_list(&ids, |p, &id| p.write_var_int(&VarInt::from(id)))?;
    }
    Ok(())
}

impl ClientPacket for CUpdateTags<'_> {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let valid_keys: Vec<_> = self
            .tags
            .iter()
            .copied()
            .filter(|key| key.is_valid_for_version(*version))
            .collect();

        write.write_list(&valid_keys, |p, &registry_key| {
            p.write_string(&format!("minecraft:{}", registry_key.identifier_string()))?;
            write_registry_tags(p, *version, registry_key)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::merge_tag_entries;

    #[test]
    fn merge_tag_entries_unions_overlapping_and_keeps_modded_tags() {
        let vanilla = [
            ("minecraft:boats", &[10u16, 17][..]),
            ("c:boats", &[10, 17]),
        ];
        let modded = [
            ("c:boats", &[17u16, 140][..]),
            ("sable:retain_in_sub_level", &[133, 136, 139]),
        ];
        let merged = merge_tag_entries(vanilla, modded);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[1], ("c:boats", vec![10, 17, 140]));
        assert_eq!(
            merged[2],
            ("sable:retain_in_sub_level", vec![133, 136, 139])
        );
    }
}
