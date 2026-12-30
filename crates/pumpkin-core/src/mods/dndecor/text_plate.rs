//! Design n' Decor's text plate (`dndecor:text_plate`).

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::data_component_impl::CustomNameImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, BlockId, BlockStateId, mods};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use super::{MOD_ID, TEXT_PLATE};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{BlockBehaviour, BlockMetadata, OnPlaceArgs, PlacedArgs, UseWithItemArgs};
use crate::entity::EntityBase;
use crate::mods::create::contraption::seat::dye_colour;
use crate::mods::create::decoration::{bool_str, horizontal_facing, set_props};
use crate::mods::is_item;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const METAL_ITEMS: &[(&str, &str)] = &[
    ("brass", "create:brass_ingot"),
    ("andesite", "create:andesite_alloy"),
    ("zinc", "create:zinc_ingot"),
    ("copper", "minecraft:copper_ingot"),
    ("industrial", "create:industrial_iron_block"),
    ("gold", "minecraft:gold_ingot"),
    ("iron", "minecraft:iron_ingot"),
    ("netherite", "minecraft:netherite_ingot"),
];

fn metal_from_stack(stack: &ItemStack) -> Option<&'static str> {
    for &(metal, item_key) in METAL_ITEMS {
        if is_item(stack, item_key) {
            return Some(metal);
        }
    }
    None
}

#[derive(Clone)]
struct PlateData {
    dyed_text: String,
    text: String,
    glowing: bool,
    base: String,
    extended: bool,
}

impl Default for PlateData {
    fn default() -> Self {
        Self {
            dyed_text: "white".to_owned(),
            text: "a".to_owned(),
            glowing: false,
            base: "white".to_owned(),
            extended: false,
        }
    }
}

/// `TextPlateBE` (`dndecor:text_plate`).
pub struct TextPlateBlockEntity {
    position: BlockPos,
    data: Mutex<PlateData>,
}

impl TextPlateBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::new(PlateData::default()),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        let mut data = be
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dyed) = nbt.get_string("DyedText") {
            dyed.clone_into(&mut data.dyed_text);
        }
        if let Some(text) = nbt.get_string("Text") {
            text.clone_into(&mut data.text);
        }
        data.glowing = nbt.get_bool("Glowing").unwrap_or(false);
        if let Some(base) = nbt.get_string("Base") {
            base.clone_into(&mut data.base);
        }
        drop(data);
        be
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BlockEntity for TextPlateBlockEntity {
    fn resource_location(&self) -> &'static str {
        TEXT_PLATE
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_string("DyedText", data.dyed_text.clone());
        let max_chars = if data.extended { 2 } else { 1 };
        let clipped: String = data.text.chars().take(max_chars).collect();
        nbt.put_string("Text", clipped);
        nbt.put_bool("Glowing", data.glowing);
        if !data.base.is_empty() {
            nbt.put_string("Base", data.base.clone());
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn plate_at(world: &World, pos: &BlockPos) -> Option<Arc<TextPlateBlockEntity>> {
    let be = world.get_block_entity(pos)?;
    if be.as_any().is::<TextPlateBlockEntity>() {
        // Safety via downcast check — clone Arc and downcast via helper.
        crate::mods::create::logistics::inventory::downcast_block_entity(&be)
    } else {
        None
    }
}

/// `TextPlateBlock` (`dndecor:text_plate`).
pub struct TextPlateBlock;

impl BlockMetadata for TextPlateBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[TEXT_PLATE])
    }
}

impl BlockBehaviour for TextPlateBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let clicked = args.direction.opposite();
        let (face, dir) = match clicked {
            BlockDirection::Up => ("floor", horizontal_facing(args.player)),
            BlockDirection::Down => ("ceiling", horizontal_facing(args.player)),
            other => ("wall", other),
        };
        let extended = args.player.get_entity().is_sneaking();
        set_props(
            args.block,
            args.block.default_state.id,
            &[
                ("waterlogged", bool_str(args.replacing.water_source())),
                ("extended", bool_str(extended)),
                ("facing", direction_name(dir)),
                ("face", face),
            ],
        )
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        let extended = mods::state_prop(args.state_id, "extended") == Some("true");
        if let Some(plate) = plate_at(args.world, args.position) {
            let mut data = plate
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            data.extended = extended;
            if extended && data.text == "a" {
                "ab".clone_into(&mut data.text);
            }
            drop(data);
            plate.sync(args.world);
        }
    }

    #[expect(clippy::too_many_lines)]
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if args.item_stack.is_empty() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let Some(plate) = plate_at(args.world, args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        if let Some(colour) = dye_colour(args.item_stack) {
            let changed = {
                let mut data = plate
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if data.dyed_text == colour {
                    if data.base == colour {
                        false
                    } else {
                        colour.clone_into(&mut data.base);
                        true
                    }
                } else {
                    colour.clone_into(&mut data.dyed_text);
                    true
                }
            };
            if changed {
                plate.sync(args.world);
                args.world.play_block_sound_expect(
                    args.player,
                    Sound::ItemDyeUse,
                    SoundCategory::Blocks,
                    *args.position,
                );
                return BlockActionResult::Success;
            }
        } else if is_item(args.item_stack, "minecraft:glow_ink_sac") {
            let changed = {
                let mut data = plate
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if data.glowing {
                    false
                } else {
                    data.glowing = true;
                    true
                }
            };
            if changed {
                plate.sync(args.world);
                args.world.play_block_sound_expect(
                    args.player,
                    Sound::ItemGlowInkSacUse,
                    SoundCategory::Blocks,
                    *args.position,
                );
                return BlockActionResult::Success;
            }
        } else if let Some(metal) = metal_from_stack(args.item_stack) {
            let changed = {
                let mut data = plate
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if data.base == metal {
                    false
                } else {
                    metal.clone_into(&mut data.base);
                    true
                }
            };
            if changed {
                plate.sync(args.world);
                return BlockActionResult::Success;
            }
        }

        // Write item's custom name (or translated item name) across contiguous plates.
        let text = args
            .item_stack
            .get_data_component::<CustomNameImpl>()
            .map_or_else(
                || args.item_stack.item.registry_key.to_owned(),
                |c| c.name.clone().get_text(),
            );
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return BlockActionResult::Fail;
        }

        let state_id = args.world.get_block_state_id(args.position);
        let face = mods::state_prop(state_id, "face").unwrap_or("floor");
        let dir = facing(state_id).unwrap_or(BlockDirection::North);
        let left_dir = if face == "wall" {
            dir.rotate_clockwise()
        } else {
            dir.rotate_counter_clockwise()
        };
        let right_dir = left_dir.opposite();

        let mut left_most = *args.position;
        for _ in 0..64 {
            let probe = left_most.offset(left_dir.to_offset());
            let probe_state = args.world.get_block_state_id(&probe);
            if args.world.get_block(&probe).name == TEXT_PLATE
                && mods::state_prop(probe_state, "face") == Some(face)
                && facing(probe_state) == Some(dir)
            {
                left_most = probe;
            } else {
                break;
            }
        }

        let mut cur = left_most;
        let mut idx = 0usize;
        let mut updated = 0usize;
        for _ in 0..64 {
            if idx >= chars.len() {
                break;
            }
            let cur_state = args.world.get_block_state_id(&cur);
            if args.world.get_block(&cur).name != TEXT_PLATE
                || mods::state_prop(cur_state, "face") != Some(face)
                || facing(cur_state) != Some(dir)
            {
                break;
            }
            let Some(cur_be) = plate_at(args.world, &cur) else {
                break;
            };
            let extended = mods::state_prop(cur_state, "extended") == Some("true");
            let mut data = cur_be
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            data.extended = extended;
            let out = if extended {
                if idx + 1 >= chars.len() {
                    let second = data.text.chars().nth(1);
                    let mut s = String::new();
                    s.push(chars[idx]);
                    if let Some(ch2) = second {
                        s.push(ch2);
                    }
                    idx = chars.len();
                    s
                } else {
                    let mut s = String::new();
                    s.push(chars[idx]);
                    s.push(chars[idx + 1]);
                    idx += 2;
                    s
                }
            } else {
                let s = chars[idx].to_string();
                idx += 1;
                s
            };
            if data.text != out {
                data.text = out;
                updated += 1;
                drop(data);
                cur_be.sync(args.world);
            }
            cur = cur.offset(right_dir.to_offset());
        }

        if updated > 0 {
            BlockActionResult::Success
        } else {
            BlockActionResult::Fail
        }
    }
}
