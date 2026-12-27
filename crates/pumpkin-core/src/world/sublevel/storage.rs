//! Disk persistence for Sable sub-levels (`sublevels/r.<rx>.<rz>.<idx>.slvls`,
//! `sublevels/r.<rx>.<rz>.slvlr`, and `data/sable_sub_level_occupancy.dat`).
//!
//! File layout matches Sable 2.0.6 on-disk storage so worlds saved by Java
//! NeoForge + Sable / Create Aeronautics load directly in Pumpkin and round-trip
//! back to disk cleanly.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read as _, Write as _};
use std::path::Path;

use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::GzEncoder;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_nbt::Nbt;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::deserializer::NbtReadHelperJava;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::warn;
use uuid::Uuid;

use super::{PLOT_LOG_SIZE, PLOTYARD_ORIGIN, content_chunks, sable};
use crate::mods::create::contraption::entity::{block_state_to_nbt, nbt_to_block_state};

const SLVLS_SECTOR_BYTES: usize = 4096;
const SLVLR_SECTOR_BYTES: usize = 128;
const HEADER_SLOTS: usize = 1024;
const HEADER_BYTES: usize = HEADER_SLOTS * 4;
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const DATA_VERSION_1_21_1: i32 = 3955;

/// One sub-level deserialized from disk or snapshotted for saving.
#[derive(Clone)]
pub(super) struct DiskSubLevel {
    pub uuid: Uuid,
    pub plot: Vector2<i32>,
    pub pose: sable::Pose,
    pub linear_velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub bounds: [i32; 6],
    pub chunks: Vec<Vector2<i32>>,
    pub blocks: Vec<(BlockPos, BlockStateId)>,
    pub block_entities: Vec<NbtCompound>,
}

/// Reads every active Sable sub-level stored under `<dim_root>/sublevels/`.
pub(super) fn read_all(dim_root: &Path, min_y: i32) -> Vec<DiskSubLevel> {
    let dir = dim_root.join("sublevels");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut slvlr_files = Vec::new();
    let mut slvls_files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some((rx, rz)) = parse_slvlr_name(name) {
            slvlr_files.push((rx, rz, path));
        } else if let Some((rx, rz, file_idx)) = parse_slvls_name(name) {
            slvls_files.push((rx, rz, file_idx, path));
        }
    }

    // Collect active pointer sets per region from `.slvlr` index files so
    // slots left behind by deleted/moved sub-levels are not resurrected.
    let mut active_pointers: FxHashMap<(i32, i32), FxHashSet<usize>> = FxHashMap::default();
    for (rx, rz, path) in slvlr_files {
        if let Ok(bytes) = std::fs::read(&path) {
            let mut region_ptrs = FxHashSet::default();
            for slot in 0..HEADER_SLOTS {
                let Some(nbt) = read_sector_nbt(&bytes, slot, SLVLR_SECTOR_BYTES) else {
                    continue;
                };
                if let Some(ptrs) = nbt.get_int_array("pointers") {
                    for &p in ptrs {
                        if let Ok(idx) = usize::try_from(p) {
                            region_ptrs.insert(idx);
                        }
                    }
                }
            }
            active_pointers.insert((rx, rz), region_ptrs);
        }
    }

    slvls_files.sort_by_key(|(rx, rz, idx, _)| (*rx, *rz, *idx));
    let mut seen_uuids = FxHashSet::default();
    let mut loaded = Vec::new();

    for (rx, rz, file_idx, path) in slvls_files {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let filter = active_pointers.get(&(rx, rz));
        for slot in 0..HEADER_SLOTS {
            let pointer = file_idx.saturating_mul(HEADER_SLOTS).saturating_add(slot);
            if let Some(allowed) = filter
                && !allowed.contains(&pointer)
            {
                continue;
            }
            let Some(nbt) = read_sector_nbt(&bytes, slot, SLVLS_SECTOR_BYTES) else {
                continue;
            };
            let Some(record) = decode_sublevel_nbt(&nbt, min_y) else {
                continue;
            };
            if seen_uuids.insert(record.uuid) {
                loaded.push(record);
            }
        }
    }

    loaded
}

/// Writes `records` into `<dim_root>/sublevels/` (`.slvls` + `.slvlr`) and
/// updates `<dim_root>/data/sable_sub_level_occupancy.dat`.
pub(super) fn write_all(dim_root: &Path, min_y: i32, records: &[DiskSubLevel]) {
    let dir = dim_root.join("sublevels");
    if records.is_empty() && !dir.exists() {
        return;
    }
    if let Err(err) = std::fs::create_dir_all(&dir) {
        warn!(
            "sublevel storage: failed to create {}: {err}",
            dir.display()
        );
        return;
    }

    // Group records by world region `(rx, rz)` of their pose position.
    let mut by_region: BTreeMap<(i32, i32), Vec<&DiskSubLevel>> = BTreeMap::new();
    for rec in records {
        let cx = (rec.pose.position[0].floor() as i32) >> 4;
        let cz = (rec.pose.position[2].floor() as i32) >> 4;
        by_region.entry((cx >> 5, cz >> 5)).or_default().push(rec);
    }

    let mut written_files: HashSet<String> = HashSet::new();

    for ((rx, rz), region_recs) in &by_region {
        let mut chunk_pointers: BTreeMap<usize, Vec<i32>> = BTreeMap::new();
        for (file_idx, chunk_slice) in region_recs.chunks(HEADER_SLOTS).enumerate() {
            let mut slvls_slots: Vec<(usize, NbtCompound)> = Vec::with_capacity(chunk_slice.len());
            for (slot, rec) in chunk_slice.iter().enumerate() {
                let nbt = encode_sublevel_nbt(rec, min_y);
                slvls_slots.push((slot, nbt));
                let cx = (rec.pose.position[0].floor() as i32) >> 4;
                let cz = (rec.pose.position[2].floor() as i32) >> 4;
                let chunk_idx = ((cx & 31) as usize) | (((cz & 31) as usize) << 5);
                let pointer = (file_idx * HEADER_SLOTS + slot) as i32;
                chunk_pointers.entry(chunk_idx).or_default().push(pointer);
            }
            let file_name = format!("r.{rx}.{rz}.{file_idx}.slvls");
            let file_bytes = build_sector_file(&slvls_slots, SLVLS_SECTOR_BYTES);
            if let Err(err) = std::fs::write(dir.join(&file_name), file_bytes) {
                warn!("sublevel storage: failed to write {file_name}: {err}");
            }
            written_files.insert(file_name);
        }

        let mut slvlr_slots: Vec<(usize, NbtCompound)> = Vec::with_capacity(chunk_pointers.len());
        for (chunk_idx, ptrs) in chunk_pointers {
            let mut tag = NbtCompound::new();
            tag.put("pointers", NbtTag::IntArray(ptrs));
            slvlr_slots.push((chunk_idx, tag));
        }
        let region_name = format!("r.{rx}.{rz}.slvlr");
        let region_bytes = build_sector_file(&slvlr_slots, SLVLR_SECTOR_BYTES);
        if let Err(err) = std::fs::write(dir.join(&region_name), region_bytes) {
            warn!("sublevel storage: failed to write {region_name}: {err}");
        }
        written_files.insert(region_name);
    }

    // Remove stale `.slvls` / `.slvlr` files for regions that no longer hold any sub-levels.
    if let Ok(existing) = std::fs::read_dir(&dir) {
        for entry in existing.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if (parse_slvls_name(name).is_some() || parse_slvlr_name(name).is_some())
                && !written_files.contains(name)
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    write_occupancy_dat(dim_root, records);
}

fn write_occupancy_dat(dim_root: &Path, records: &[DiskSubLevel]) {
    let side = 1usize << PLOT_LOG_SIZE;
    let total_plots = side * side;
    let words = total_plots.div_ceil(64);
    let mut bitmap = vec![0i64; words];
    for rec in records {
        if let (Ok(px), Ok(pz)) = (usize::try_from(rec.plot.x), usize::try_from(rec.plot.y))
            && px < side
            && pz < side
        {
            let bit = pz * side + px;
            bitmap[bit / 64] |= 1i64 << (bit % 64);
        }
    }
    let mut data = NbtCompound::new();
    data.put("sub_level_occupancy", NbtTag::LongArray(bitmap));
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", DATA_VERSION_1_21_1);
    root.put_compound("data", data);

    let path = dim_root.join("data").join("sable_sub_level_occupancy.dat");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let raw = Nbt::new(String::new(), root).write();
    let mut gz = Vec::new();
    let mut enc = GzEncoder::new(&mut gz, Compression::default());
    if enc.write_all(&raw).is_ok() && enc.finish().is_ok() {
        let _ = std::fs::write(path, gz);
    }
}

fn parse_slvlr_name(name: &str) -> Option<(i32, i32)> {
    let stem = name.strip_prefix("r.")?.strip_suffix(".slvlr")?;
    let mut parts = stem.split('.');
    let rx = parts.next()?.parse().ok()?;
    let rz = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((rx, rz))
}

fn parse_slvls_name(name: &str) -> Option<(i32, i32, usize)> {
    let stem = name.strip_prefix("r.")?.strip_suffix(".slvls")?;
    let mut parts = stem.split('.');
    let rx = parts.next()?.parse().ok()?;
    let rz = parts.next()?.parse().ok()?;
    let idx = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((rx, rz, idx))
}

fn read_sector_nbt(bytes: &[u8], slot: usize, sector_bytes: usize) -> Option<NbtCompound> {
    if bytes.len() < HEADER_BYTES || slot >= HEADER_SLOTS {
        return None;
    }
    let hdr_off = slot * 4;
    let loc = u32::from_be_bytes([
        bytes[hdr_off],
        bytes[hdr_off + 1],
        bytes[hdr_off + 2],
        bytes[hdr_off + 3],
    ]);
    if loc == 0 {
        return None;
    }
    let sector = (loc >> 8) as usize;
    let count = (loc & 0xFF) as usize;
    if count == 0 {
        return None;
    }
    let byte_off = sector.checked_mul(sector_bytes)?;
    if byte_off + 5 > bytes.len() {
        return None;
    }
    let length = u32::from_be_bytes([
        bytes[byte_off],
        bytes[byte_off + 1],
        bytes[byte_off + 2],
        bytes[byte_off + 3],
    ]) as usize;
    if length <= 1 || length > MAX_RECORD_BYTES || byte_off + 4 + length > bytes.len() {
        return None;
    }
    let compression = bytes[byte_off + 4];
    let payload = &bytes[byte_off + 5..byte_off + 4 + length];
    let mut uncompressed = Vec::new();
    match compression {
        0 | 1 => {
            let mut dec = GzDecoder::new(payload);
            dec.by_ref()
                .take(MAX_RECORD_BYTES as u64)
                .read_to_end(&mut uncompressed)
                .ok()?;
        }
        2 => {
            let mut dec = ZlibDecoder::new(payload);
            dec.by_ref()
                .take(MAX_RECORD_BYTES as u64)
                .read_to_end(&mut uncompressed)
                .ok()?;
        }
        3 => uncompressed.extend_from_slice(payload),
        _ => return None,
    }
    let mut cursor = Cursor::new(uncompressed);
    let mut reader = NbtReadHelperJava::new(&mut cursor);
    Nbt::read(&mut reader).ok().map(|n| n.root_tag)
}

fn build_sector_file(entries: &[(usize, NbtCompound)], sector_bytes: usize) -> Vec<u8> {
    let header_sectors = HEADER_BYTES.div_ceil(sector_bytes);
    let mut out = vec![0u8; header_sectors * sector_bytes];
    let mut next_sector = header_sectors;

    for (slot, compound) in entries {
        if *slot >= HEADER_SLOTS {
            continue;
        }
        let raw = Nbt::new(String::new(), compound.clone()).write();
        let mut gz = Vec::new();
        let mut enc = GzEncoder::new(&mut gz, Compression::default());
        if enc.write_all(&raw).is_err() || enc.finish().is_err() {
            continue;
        }
        let payload_len = 1 + gz.len();
        let total_bytes = 4 + payload_len;
        let sectors = total_bytes.div_ceil(sector_bytes);
        if sectors > 255 || next_sector > 0x00FF_FFFF {
            continue;
        }
        let loc = ((next_sector as u32) << 8) | (sectors as u32);
        let hdr_off = slot * 4;
        out[hdr_off..hdr_off + 4].copy_from_slice(&loc.to_be_bytes());

        out.extend_from_slice(&(payload_len as u32).to_be_bytes());
        out.push(0u8); // Sable compression 0 = gzip
        out.extend_from_slice(&gz);
        let padded = sectors * sector_bytes;
        out.resize(out.len() + (padded - total_bytes), 0);
        next_sector += sectors;
    }

    out
}

fn read_vec3_f64(c: &NbtCompound) -> [f64; 3] {
    [
        c.get_double("x").unwrap_or(0.0),
        c.get_double("y").unwrap_or(0.0),
        c.get_double("z").unwrap_or(0.0),
    ]
}

fn write_vec3_f64(v: [f64; 3]) -> NbtCompound {
    let mut c = NbtCompound::new();
    c.put_double("x", v[0]);
    c.put_double("y", v[1]);
    c.put_double("z", v[2]);
    c
}

#[expect(clippy::too_many_lines)]
fn decode_sublevel_nbt(root: &NbtCompound, min_y: i32) -> Option<DiskSubLevel> {
    let uuid = root.get_uuid("uuid")?;
    let pose_tag = root.get_compound("pose")?;
    let position = pose_tag
        .get_compound("position")
        .map_or([0.0; 3], read_vec3_f64);
    let rotation_point = pose_tag
        .get_compound("rotation_point")
        .map_or([0.0; 3], read_vec3_f64);
    let orientation = pose_tag
        .get_compound("orientation")
        .map_or([0.0, 0.0, 0.0, 1.0], |o| {
            let mut q = [
                o.get_double("x").unwrap_or(0.0) as f32,
                o.get_double("y").unwrap_or(0.0) as f32,
                o.get_double("z").unwrap_or(0.0) as f32,
                o.get_double("w").unwrap_or(1.0) as f32,
            ];
            let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
            if len > 1e-6 {
                for v in &mut q {
                    *v /= len;
                }
            } else {
                q = [0.0, 0.0, 0.0, 1.0];
            }
            q
        });
    let linear_velocity = root
        .get_compound("linear_velocity")
        .map_or([0.0; 3], |v| read_vec3_f64(v).map(|x| x as f32));
    let angular_velocity = root
        .get_compound("angular_velocity")
        .map_or([0.0; 3], |v| read_vec3_f64(v).map(|x| x as f32));

    let plot_tag = root.get_compound("plot")?;
    let plot_x = plot_tag.get_int("plot_x").unwrap_or(0);
    let plot_z = plot_tag.get_int("plot_z").unwrap_or(0);
    let log_size = plot_tag.get_int("log_size").unwrap_or(PLOT_LOG_SIZE);
    let corner_cx = (PLOTYARD_ORIGIN + plot_x) << log_size;
    let corner_cz = (PLOTYARD_ORIGIN + plot_z) << log_size;

    let mut blocks = Vec::new();
    let mut block_entities = Vec::new();
    let mut bounds: Option<[i32; 6]> = None;

    if let Some(chunks_tag) = plot_tag.get_compound("chunks") {
        for (chunk_key, chunk_val) in &chunks_tag.child_tags {
            let Some(chunk_nbt) = chunk_val.extract_compound() else {
                continue;
            };
            let Some(packed) = chunk_key
                .parse::<i64>()
                .map(|v| v as u64)
                .or_else(|_| chunk_key.parse::<u64>())
                .ok()
            else {
                continue;
            };
            let local_cx = (packed & 0xFFFF_FFFF) as u32 as i32;
            let local_cz = (packed >> 32) as u32 as i32;
            let global_cx = corner_cx + local_cx;
            let global_cz = corner_cz + local_cz;
            let base_x = global_cx * 16;
            let base_z = global_cz * 16;

            if let Some(sections) = chunk_nbt.get_compound("sections") {
                for (sec_key, sec_val) in &sections.child_tags {
                    let Ok(sec_idx) = sec_key.parse::<i32>() else {
                        continue;
                    };
                    let Some(sec_nbt) = sec_val.extract_compound() else {
                        continue;
                    };
                    let Some(bs_nbt) = sec_nbt.get_compound("block_states") else {
                        continue;
                    };
                    let base_y = min_y + sec_idx * 16;
                    unpack_section_blocks(bs_nbt, base_x, base_y, base_z, &mut blocks, &mut bounds);
                }
            }

            if let Some(be_list) = chunk_nbt.get_list("block_entities") {
                for tag in be_list {
                    if let Some(be_nbt) = tag.extract_compound() {
                        block_entities.push(be_nbt.clone());
                    }
                }
            }
        }
    }

    let bounds = bounds?;
    let chunks = content_chunks(&bounds);

    Some(DiskSubLevel {
        uuid,
        plot: Vector2::new(plot_x, plot_z),
        pose: sable::Pose {
            position,
            orientation,
            rotation_point,
        },
        linear_velocity,
        angular_velocity,
        bounds,
        chunks,
        blocks,
        block_entities,
    })
}

fn unpack_section_blocks(
    bs_nbt: &NbtCompound,
    base_x: i32,
    base_y: i32,
    base_z: i32,
    blocks: &mut Vec<(BlockPos, BlockStateId)>,
    bounds: &mut Option<[i32; 6]>,
) {
    let air_id = Block::AIR.default_state.id;
    let palette: Vec<BlockStateId> = bs_nbt
        .get_list("palette")
        .unwrap_or(&[])
        .iter()
        .map(|entry| {
            entry
                .extract_compound()
                .and_then(nbt_to_block_state)
                .unwrap_or(air_id)
        })
        .collect();
    if palette.is_empty() {
        return;
    }
    if palette.len() == 1 {
        let state = palette[0];
        if state == air_id {
            return;
        }
        for ly in 0..16 {
            for lz in 0..16 {
                for lx in 0..16 {
                    push_block(
                        BlockPos::new(base_x + lx, base_y + ly, base_z + lz),
                        state,
                        blocks,
                        bounds,
                    );
                }
            }
        }
        return;
    }
    let Some(data) = bs_nbt.get_long_array("data") else {
        return;
    };
    let bits = (64 - (palette.len() as u64 - 1).leading_zeros()).max(4) as usize;
    let values_per_long = 64 / bits;
    let mask = (1u64 << bits) - 1;
    for idx in 0..4096usize {
        let long_idx = idx / values_per_long;
        let Some(&word) = data.get(long_idx) else {
            break;
        };
        let bit_off = (idx % values_per_long) * bits;
        let p_idx = ((word as u64 >> bit_off) & mask) as usize;
        let Some(&state) = palette.get(p_idx) else {
            continue;
        };
        if state == air_id {
            continue;
        }
        let lx = (idx & 15) as i32;
        let lz = ((idx >> 4) & 15) as i32;
        let ly = ((idx >> 8) & 15) as i32;
        push_block(
            BlockPos::new(base_x + lx, base_y + ly, base_z + lz),
            state,
            blocks,
            bounds,
        );
    }
}

fn push_block(
    pos: BlockPos,
    state: BlockStateId,
    blocks: &mut Vec<(BlockPos, BlockStateId)>,
    bounds: &mut Option<[i32; 6]>,
) {
    let [x, y, z] = [pos.0.x, pos.0.y, pos.0.z];
    *bounds = Some(bounds.map_or([x, y, z, x, y, z], |b| {
        [
            b[0].min(x),
            b[1].min(y),
            b[2].min(z),
            b[3].max(x),
            b[4].max(y),
            b[5].max(z),
        ]
    }));
    blocks.push((pos, state));
}

#[expect(clippy::too_many_lines)]
fn encode_sublevel_nbt(rec: &DiskSubLevel, min_y: i32) -> NbtCompound {
    let mut root = NbtCompound::new();
    root.put_uuid("uuid", rec.uuid);

    let mut pose = NbtCompound::new();
    pose.put_compound("position", write_vec3_f64(rec.pose.position));
    pose.put_compound("rotation_point", write_vec3_f64(rec.pose.rotation_point));
    let mut ori = NbtCompound::new();
    ori.put_double("x", f64::from(rec.pose.orientation[0]));
    ori.put_double("y", f64::from(rec.pose.orientation[1]));
    ori.put_double("z", f64::from(rec.pose.orientation[2]));
    ori.put_double("w", f64::from(rec.pose.orientation[3]));
    pose.put_compound("orientation", ori);
    root.put_compound("pose", pose);

    if rec.linear_velocity.iter().any(|v| v.abs() > 1e-6) {
        root.put_compound(
            "linear_velocity",
            write_vec3_f64(rec.linear_velocity.map(f64::from)),
        );
    }
    if rec.angular_velocity.iter().any(|v| v.abs() > 1e-6) {
        root.put_compound(
            "angular_velocity",
            write_vec3_f64(rec.angular_velocity.map(f64::from)),
        );
    }

    // Approximate world AABB of the 8 corners of `bounds` transformed by `pose`.
    let mut wmin = [f64::INFINITY; 3];
    let mut wmax = [f64::NEG_INFINITY; 3];
    let pivot = Vector3::new(
        rec.pose.rotation_point[0],
        rec.pose.rotation_point[1],
        rec.pose.rotation_point[2],
    );
    for &bx in &[f64::from(rec.bounds[0]), f64::from(rec.bounds[3] + 1)] {
        for &by in &[f64::from(rec.bounds[1]), f64::from(rec.bounds[4] + 1)] {
            for &bz in &[f64::from(rec.bounds[2]), f64::from(rec.bounds[5] + 1)] {
                let off = super::rotate(rec.pose.orientation, Vector3::new(bx, by, bz) - pivot);
                let w = [
                    rec.pose.position[0] + off.x,
                    rec.pose.position[1] + off.y,
                    rec.pose.position[2] + off.z,
                ];
                for axis in 0..3 {
                    wmin[axis] = wmin[axis].min(w[axis]);
                    wmax[axis] = wmax[axis].max(w[axis]);
                }
            }
        }
    }
    let mut wb = NbtCompound::new();
    wb.put_double("minX", wmin[0]);
    wb.put_double("minY", wmin[1]);
    wb.put_double("minZ", wmin[2]);
    wb.put_double("maxX", wmax[0]);
    wb.put_double("maxY", wmax[1]);
    wb.put_double("maxZ", wmax[2]);
    root.put_compound("world_bounds", wb);

    let corner_cx = (PLOTYARD_ORIGIN + rec.plot.x) << PLOT_LOG_SIZE;
    let corner_cz = (PLOTYARD_ORIGIN + rec.plot.y) << PLOT_LOG_SIZE;

    // Group blocks by `(global_cx, global_cz)` -> `sec_idx` -> `[(local_idx, state)]`.
    let mut per_chunk_sections: BTreeMap<(i32, i32), BTreeMap<i32, Vec<(usize, BlockStateId)>>> =
        BTreeMap::new();
    for &(pos, state) in &rec.blocks {
        let gcx = pos.0.x.div_euclid(16);
        let gcz = pos.0.z.div_euclid(16);
        let lx = pos.0.x.rem_euclid(16) as usize;
        let lz = pos.0.z.rem_euclid(16) as usize;
        let sec_idx = (pos.0.y - min_y).div_euclid(16);
        let ly = (pos.0.y - min_y).rem_euclid(16) as usize;
        let idx = (ly << 8) | (lz << 4) | lx;
        per_chunk_sections
            .entry((gcx, gcz))
            .or_default()
            .entry(sec_idx)
            .or_default()
            .push((idx, state));
    }

    let mut per_chunk_bes: BTreeMap<(i32, i32), Vec<NbtTag>> = BTreeMap::new();
    for be in &rec.block_entities {
        let bx = be.get_int("x").unwrap_or(0);
        let bz = be.get_int("z").unwrap_or(0);
        let key = (bx.div_euclid(16), bz.div_euclid(16));
        per_chunk_bes
            .entry(key)
            .or_default()
            .push(NbtTag::Compound(be.clone()));
    }

    let mut chunks_nbt = NbtCompound::new();
    for ((gcx, gcz), sections_map) in per_chunk_sections {
        let local_cx = gcx - corner_cx;
        let local_cz = gcz - corner_cz;
        let packed = sable::chunk_pos_to_long(local_cx, local_cz);

        let mut sections_nbt = NbtCompound::new();
        for (sec_idx, entries) in sections_map {
            let mut sec_nbt = NbtCompound::new();
            sec_nbt.put_compound("block_states", pack_section_blocks(&entries));
            sections_nbt.put_compound(&sec_idx.to_string(), sec_nbt);
        }

        let mut chunk_nbt = NbtCompound::new();
        chunk_nbt.put_compound("sections", sections_nbt);
        chunk_nbt.put(
            "block_entities",
            NbtTag::List(per_chunk_bes.remove(&(gcx, gcz)).unwrap_or_default()),
        );
        chunk_nbt.put("block_ticks", NbtTag::List(Vec::new()));
        chunk_nbt.put("fluid_ticks", NbtTag::List(Vec::new()));
        chunks_nbt.put_compound(&packed.to_string(), chunk_nbt);
    }

    let mut plot = NbtCompound::new();
    plot.put_bool("isLightOn", true);
    plot.put_int("data_version", 1);
    plot.put_string("biome", "minecraft:plains".to_owned());
    plot.put_int("plot_x", rec.plot.x);
    plot.put_int("plot_z", rec.plot.y);
    plot.put_int("log_size", PLOT_LOG_SIZE);
    plot.put_compound("chunks", chunks_nbt);
    root.put_compound("plot", plot);
    root
}

fn pack_section_blocks(entries: &[(usize, BlockStateId)]) -> NbtCompound {
    let air_id = Block::AIR.default_state.id;
    let mut grid = [air_id; 4096];
    for &(idx, state) in entries {
        if idx < 4096 {
            grid[idx] = state;
        }
    }
    let mut palette_map: HashMap<BlockStateId, usize> = HashMap::new();
    let mut palette_tags: Vec<NbtTag> = Vec::new();
    let mut indices = [0u64; 4096];
    for (i, &state) in grid.iter().enumerate() {
        let p_idx = *palette_map.entry(state).or_insert_with(|| {
            let next = palette_tags.len();
            palette_tags.push(block_state_to_nbt(state));
            next
        });
        indices[i] = p_idx as u64;
    }

    let mut bs = NbtCompound::new();
    bs.put("palette", NbtTag::List(palette_tags));
    if palette_map.len() > 1 {
        let bits = (64 - (palette_map.len() as u64 - 1).leading_zeros()).max(4) as usize;
        let values_per_long = 64 / bits;
        let num_longs = 4096usize.div_ceil(values_per_long);
        let mut data = vec![0i64; num_longs];
        for (i, &val) in indices.iter().enumerate() {
            let long_idx = i / values_per_long;
            let bit_off = (i % values_per_long) * bits;
            data[long_idx] |= (val << bit_off) as i64;
        }
        bs.put("data", NbtTag::LongArray(data));
    }
    bs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sable_slvls_and_slvlr_round_trip_blocks_pose_and_block_entities() {
        let dir = std::env::temp_dir().join(format!("pumpkin-sable-test-{}", Uuid::new_v4()));
        let corner_cx = PLOTYARD_ORIGIN << PLOT_LOG_SIZE;
        let center_cx = corner_cx + (1 << (PLOT_LOG_SIZE - 1));
        let bx = center_cx * 16 + 8;
        let bz = center_cx * 16 + 8;
        let p0 = BlockPos::new(bx, 128, bz);
        let p1 = BlockPos::new(bx + 1, 129, bz);

        let mut be = NbtCompound::new();
        be.put_string("id", "minecraft:chest".to_owned());
        be.put_int("x", bx);
        be.put_int("y", 128);
        be.put_int("z", bz);

        let rec = DiskSubLevel {
            uuid: Uuid::new_v4(),
            plot: Vector2::new(0, 0),
            pose: sable::Pose {
                position: [130.5, -57.25, -41.5],
                orientation: [0.0, 0.0, 0.0, 1.0],
                rotation_point: [f64::from(bx) + 0.5, 128.5, f64::from(bz) + 0.5],
            },
            linear_velocity: [0.25, -0.1, 0.5],
            angular_velocity: [0.0, 0.05, 0.0],
            bounds: [bx, 128, bz, bx + 1, 129, bz],
            chunks: vec![Vector2::new(center_cx, center_cx)],
            blocks: vec![
                (p0, Block::STONE.default_state.id),
                (p1, Block::OAK_PLANKS.default_state.id),
            ],
            block_entities: vec![be],
        };

        write_all(&dir, -64, &[rec.clone()]);
        let loaded = read_all(&dir, -64);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(loaded.len(), 1);
        let got = &loaded[0];
        assert_eq!(got.uuid, rec.uuid);
        assert_eq!(got.plot, rec.plot);
        assert_eq!(got.bounds, rec.bounds);
        assert_eq!(got.blocks.len(), 2);
        assert_eq!(got.block_entities.len(), 1);
        assert!((got.pose.position[0] - 130.5).abs() < 1e-6);
        assert!((got.linear_velocity[0] - 0.25).abs() < 1e-5);
    }
}
