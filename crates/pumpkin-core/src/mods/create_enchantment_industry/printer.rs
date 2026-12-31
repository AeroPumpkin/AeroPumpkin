//! Printer (`create_enchantment_industry:printer`).
//!
//! Mirrors `PrinterBlock`, `PrinterBlockEntity`, `PrinterBehaviour`, and
//! `PrintingBehaviour` implementations (enchanted books, written books,
//! custom names, Create copiable items, package addresses & patterns, and
//! `create_enchantment_industry:printing` recipes).

use std::any::Any;
use std::sync::{Arc, Mutex};

use pumpkin_data::data_component_impl::{CustomNameImpl, WrittenBookContentImpl};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, BlockId, BlockState, BlockStateId, mods};
use pumpkin_inventory::screen_handler::offer_or_drop_stack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::color::{Color, RGBColor};
use pumpkin_util::{GameMode, Hand};

use super::{
    ENCHANTING_TEMPLATE, EXPERIENCE_FLUID, MOD_ID, PRINTER, SUPER_ENCHANTING_TEMPLATE,
    cei_enchantment_cost, read_enchantments, write_enchantments,
};
use crate::block::entities::BlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, NormalUseArgs, OnPlaceArgs,
    OnShortInteractArgs, PathComputationType, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::mods::create::decoration::{horizontal_facing, set_props};
use crate::mods::create::fluids::{self, FluidHandler, FluidStack, FluidTank, canonical_fluid};
use crate::mods::create::kinetics::belt::TransportedItemStack;
use crate::mods::create::kinetics::{BeltProcessor, Processing, TransportedResult};
use crate::mods::create::logistics::{filter, inventory, package};
use crate::mods::create::wrench;
use crate::mods::glue::play_named_sound;
use crate::mods::simulated::directional_axis::{direction_name, facing};
use crate::world::World;

const PRINTER_FLUID_CAPACITY: i32 = 4000;
const PROCESSING_TIME: i32 = 50;
const BLACK_DYE_FLUID: &str = "create_dragons_plus:black_dye";
const WRITTEN_BOOK_COST_PER_PAGE: i32 = 10;
const COPY_PRINT_COST: i32 = 10;
const ADDRESS_PRINT_COST: i32 = 10;
const PATTERN_PRINT_COST: i32 = 100;
const NAME_XP_COST: i32 = 10;
const NAME_DYE_COST: i32 = 250;

/// `data_maps/fluid/printing/custom_name/style.json`.
fn dye_fluid_color(fluid_id: &str) -> Option<RGBColor> {
    let rgb = match canonical_fluid(fluid_id) {
        "create_dragons_plus:black_dye" => (0x00, 0x00, 0x00),
        "create_dragons_plus:blue_dye" => (0x00, 0x00, 0xFF),
        "create_dragons_plus:brown_dye" => (0x8B, 0x45, 0x13),
        "create_dragons_plus:cyan_dye" => (0x00, 0xFF, 0xFF),
        "create_dragons_plus:gray_dye" => (0x80, 0x80, 0x80),
        "create_dragons_plus:green_dye" => (0x00, 0xFF, 0x00),
        "create_dragons_plus:light_blue_dye" => (0x9A, 0xC0, 0xCD),
        "create_dragons_plus:light_gray_dye" => (0xD3, 0xD3, 0xD3),
        "create_dragons_plus:lime_dye" => (0x32, 0xCD, 0x32),
        "create_dragons_plus:magenta_dye" => (0xFF, 0x00, 0xFF),
        "create_dragons_plus:orange_dye" => (0xFF, 0xA5, 0x00),
        "create_dragons_plus:pink_dye" => (0xFF, 0xC0, 0xCB),
        "create_dragons_plus:purple_dye" => (0x80, 0x00, 0x80),
        "create_dragons_plus:red_dye" => (0xFF, 0x00, 0x00),
        "create_dragons_plus:white_dye" => (0xFF, 0xFF, 0xFF),
        "create_dragons_plus:yellow_dye" => (0xFF, 0xFF, 0x00),
        _ => return None,
    };
    Some(RGBColor::new(rgb.0, rgb.1, rgb.2))
}

fn is_copiable_item(stack: &ItemStack) -> bool {
    let key = stack.item.registry_key;
    match key {
        "create:schematic"
        | "create:filter"
        | "create:attribute_filter"
        | "create:package_filter"
        | "create:schedule"
        | "create:clipboard" => true,
        ENCHANTING_TEMPLATE | SUPER_ENCHANTING_TEMPLATE => !read_enchantments(stack).is_empty(),
        _ => false,
    }
}

fn is_printing_recipe_template(stack: &ItemStack) -> bool {
    mods::all_processing_recipes().iter().any(|r| {
        r.kind == "create_enchantment_industry:printing"
            && r.ingredients.len() >= 2
            && r.ingredients[1].contains(&stack.item)
    })
}

/// Validates a template placed into the Printer's filter slot (`PrintingBehaviour.create`).
#[must_use]
pub(crate) fn is_valid_template(stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return true;
    }
    if package::is_package(stack) {
        return true;
    }
    if is_copiable_item(stack) {
        return true;
    }
    if stack.item.id == Item::NAME_TAG.id {
        return stack.get_data_component::<CustomNameImpl>().is_some();
    }
    if stack.item.id == Item::ENCHANTED_BOOK.id {
        return !read_enchantments(stack).is_empty();
    }
    if stack.item.id == Item::WRITTEN_BOOK.id {
        return stack
            .get_data_component::<WrittenBookContentImpl>()
            .is_some_and(|c| !c.pages.is_empty());
    }
    is_printing_recipe_template(stack)
}

#[derive(Clone, Copy)]
enum PrintFinishSound {
    Enchant,
    Anvil,
    PageTurn,
}

enum PrintMatch {
    /// Template does not accept `input` at all (`getRequiredItemCount == 0`).
    NotApplicable,
    /// Template accepts `input`, but either tank is empty or wrong fluid.
    WrongFluid,
    /// Template accepts `input` with the tank's fluid (`required_amount`, `result`, `sound`).
    Ready {
        required_fluid: i32,
        result: ItemStack,
        sound: PrintFinishSound,
    },
}

/// Evaluates `PrintingBehaviour` for `(template, input, fluid)`.
fn evaluate_print(template: &ItemStack, input: &ItemStack, fluid: &FluidStack) -> PrintMatch {
    if template.is_empty() || input.is_empty() {
        return PrintMatch::NotApplicable;
    }
    let tpl_key = template.item.registry_key;
    let in_key = input.item.registry_key;

    // 1. AddressPrintingBehaviour / PackagePatternPrintingBehaviour.
    if package::is_package(template) {
        if !package::is_package(input) {
            return PrintMatch::NotApplicable;
        }
        let addr = package::get_address(template);
        if !addr.is_empty() {
            if !fluid.matches_id(BLACK_DYE_FLUID) {
                return PrintMatch::WrongFluid;
            }
            let mut out = input.copy_with_count(1);
            package::set_address(&mut out, &addr);
            return PrintMatch::Ready {
                required_fluid: ADDRESS_PRINT_COST,
                result: out,
                sound: PrintFinishSound::PageTurn,
            };
        }
        if input.item.id == template.item.id {
            return PrintMatch::NotApplicable;
        }
        if !fluid.matches_id(BLACK_DYE_FLUID) {
            return PrintMatch::WrongFluid;
        }
        let mut out = input.copy_with_count(1);
        out.item = template.item;
        return PrintMatch::Ready {
            required_fluid: PATTERN_PRINT_COST,
            result: out,
            sound: PrintFinishSound::PageTurn,
        };
    }

    // 2. CopyPrintingBehaviour (`create:schematic`, filters, schedule, clipboard, templates).
    if is_copiable_item(template) {
        let accepts = if tpl_key == "create:schematic" {
            in_key == "create:empty_schematic"
        } else {
            input.item.id == template.item.id
        };
        if !accepts {
            return PrintMatch::NotApplicable;
        }
        if !fluid.matches_id(BLACK_DYE_FLUID) {
            return PrintMatch::WrongFluid;
        }
        return PrintMatch::Ready {
            required_fluid: COPY_PRINT_COST,
            result: template.copy_with_count(1),
            sound: PrintFinishSound::PageTurn,
        };
    }

    // 3. CustomNamePrintingBehaviour (named `minecraft:name_tag`).
    if template.item.id == Item::NAME_TAG.id
        && let Some(tpl_name) = template.get_data_component::<CustomNameImpl>()
    {
        let (cost, styled_name) = if fluid.matches_id(EXPERIENCE_FLUID) {
            (NAME_XP_COST, tpl_name.name.clone())
        } else if let Some(rgb) = dye_fluid_color(&fluid.id) {
            (NAME_DYE_COST, tpl_name.name.clone().color(Color::Rgb(rgb)))
        } else {
            return PrintMatch::WrongFluid;
        };
        if input
            .get_data_component::<CustomNameImpl>()
            .is_some_and(|existing| existing.name == styled_name)
        {
            return PrintMatch::NotApplicable;
        }
        let mut out = input.copy_with_count(1);
        out.set_data_component(CustomNameImpl { name: styled_name });
        return PrintMatch::Ready {
            required_fluid: cost,
            result: out,
            sound: PrintFinishSound::Anvil,
        };
    }

    // 4. EnchantedBookPrintingBehaviour (`minecraft:enchanted_book` -> `minecraft:book`).
    if template.item.id == Item::ENCHANTED_BOOK.id {
        if input.item.id != Item::BOOK.id {
            return PrintMatch::NotApplicable;
        }
        let enchants = read_enchantments(template);
        if enchants.is_empty() {
            return PrintMatch::NotApplicable;
        }
        let cost: i32 = enchants
            .iter()
            .map(|(e, lvl)| cei_enchantment_cost(e, *lvl))
            .sum();
        if cost <= 0 || cost > PRINTER_FLUID_CAPACITY {
            return PrintMatch::NotApplicable;
        }
        if !fluid.matches_id(EXPERIENCE_FLUID) {
            return PrintMatch::WrongFluid;
        }
        let mut out = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        write_enchantments(&mut out, enchants);
        return PrintMatch::Ready {
            required_fluid: cost,
            result: out,
            sound: PrintFinishSound::Enchant,
        };
    }

    // 5. WrittenBookPrintingBehaviour (`minecraft:written_book` -> `minecraft:book`).
    if template.item.id == Item::WRITTEN_BOOK.id
        && let Some(content) = template.get_data_component::<WrittenBookContentImpl>()
    {
        if content.pages.is_empty() || input.item.id != Item::BOOK.id {
            return PrintMatch::NotApplicable;
        }
        if !fluid.matches_id(BLACK_DYE_FLUID) {
            return PrintMatch::WrongFluid;
        }
        let cost = (content.pages.len() as i32) * WRITTEN_BOOK_COST_PER_PAGE;
        if cost <= 0 || cost > PRINTER_FLUID_CAPACITY {
            return PrintMatch::NotApplicable;
        }
        let mut out = ItemStack::new(1, &Item::WRITTEN_BOOK);
        out.set_data_component(content.clone());
        return PrintMatch::Ready {
            required_fluid: cost,
            result: out,
            sound: PrintFinishSound::PageTurn,
        };
    }

    // 6. RecipePrintingBehaviour (`create_enchantment_industry:printing`).
    for recipe in mods::all_processing_recipes() {
        if recipe.kind != "create_enchantment_industry:printing"
            || recipe.ingredients.len() < 2
            || recipe.fluid_ingredients.is_empty()
        {
            continue;
        }
        if recipe.ingredients[0].contains(&input.item)
            && recipe.ingredients[1].contains(&template.item)
        {
            let fluid_ing = &recipe.fluid_ingredients[0];
            let matches_fluid =
                !fluid.is_empty() && fluid_ing.fluids.iter().any(|&f| fluid.matches_id(f));
            if !matches_fluid {
                return PrintMatch::WrongFluid;
            }
            if let Some((res, _)) = recipe.results.first() {
                return PrintMatch::Ready {
                    required_fluid: fluid_ing.amount,
                    result: res.clone(),
                    sound: PrintFinishSound::PageTurn,
                };
            }
        }
    }

    PrintMatch::NotApplicable
}

struct PrinterFluidHandler {
    world: Arc<World>,
    position: BlockPos,
    tank: Arc<FluidTank>,
}

impl FluidHandler for PrinterFluidHandler {
    fn tanks(&self) -> usize {
        1
    }

    fn fluid_in_tank(&self, _tank: usize) -> FluidStack {
        self.tank.fluid()
    }

    fn tank_capacity(&self, _tank: usize) -> i32 {
        self.tank.capacity()
    }

    fn fill(&self, resource: &FluidStack, simulate: bool) -> i32 {
        let filled = self.tank.fill(resource, simulate);
        if filled > 0 && !simulate {
            if let Some(be) = self.world.get_block_entity(&self.position) {
                self.world.update_block_entity(&be);
            }
            self.world.update_neighbors(&self.position, None);
        }
        filled
    }

    fn drain(&self, max_drain: i32, simulate: bool) -> FluidStack {
        let out = self.tank.drain(max_drain, simulate);
        if !out.is_empty() && !simulate {
            if let Some(be) = self.world.get_block_entity(&self.position) {
                self.world.update_block_entity(&be);
            }
            self.world.update_neighbors(&self.position, None);
        }
        out
    }

    fn drain_matching(&self, resource: &FluidStack, simulate: bool) -> FluidStack {
        let out = self.tank.drain_matching(resource, simulate);
        if !out.is_empty() && !simulate {
            if let Some(be) = self.world.get_block_entity(&self.position) {
                self.world.update_block_entity(&be);
            }
            self.world.update_neighbors(&self.position, None);
        }
        out
    }
}

pub struct PrinterBlockEntity {
    position: BlockPos,
    tank: Arc<FluidTank>,
    template: Mutex<ItemStack>,
    processing_ticks: Mutex<i32>,
}

impl PrinterBlockEntity {
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            tank: Arc::new(FluidTank::new(PRINTER_FLUID_CAPACITY)),
            template: Mutex::new(ItemStack::EMPTY.clone()),
            processing_ticks: Mutex::new(-1),
        }
    }

    pub fn read(nbt: &NbtCompound, position: BlockPos) -> Self {
        let be = Self::new(position);
        if nbt.get_list("Tanks").is_some() {
            fluids::read_tank_list(nbt, "Tanks", std::slice::from_ref(be.tank.as_ref()));
        } else if let Some(tank_nbt) = nbt.get_compound("TankContent") {
            be.tank.read_nbt(tank_nbt);
        }
        if let Some(tpl_nbt) = nbt
            .get_compound("PrintingTemplate")
            .or_else(|| nbt.get_compound("Template"))
        {
            *be.template
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                inventory::read_stack(tpl_nbt);
        }
        *be.processing_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("ProcessingTicks").unwrap_or(-1);
        be
    }

    #[must_use]
    pub fn fluid_handler(&self, world: &Arc<World>) -> Arc<dyn FluidHandler> {
        Arc::new(PrinterFluidHandler {
            world: Arc::clone(world),
            position: self.position,
            tank: Arc::clone(&self.tank),
        })
    }

    #[must_use]
    pub fn comparator_level(&self) -> u8 {
        let cap = self.tank.capacity().max(1);
        let amt = self.tank.amount().clamp(0, cap);
        if amt == 0 {
            0
        } else {
            (1 + (amt * 14) / cap).min(15) as u8
        }
    }

    #[must_use]
    pub fn template(&self) -> ItemStack {
        self.template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_template(&self, world: &Arc<World>, stack: ItemStack) {
        *self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        self.sync(world);
    }

    fn sync(&self, world: &Arc<World>) {
        if let Some(be) = world.get_block_entity(&self.position) {
            world.update_block_entity(&be);
        }
    }
}

impl BeltProcessor for PrinterBlockEntity {
    /// `PrinterBlockEntity.onItemEnters`.
    fn received(
        &self,
        _world: &Arc<World>,
        item: &mut TransportedItemStack,
        _space: &BlockPos,
    ) -> (Processing, TransportedResult) {
        let template = self.template();
        let fluid = self.tank.fluid();
        match evaluate_print(&template, &item.stack, &fluid) {
            PrintMatch::NotApplicable => (Processing::Pass, TransportedResult::DoNothing),
            PrintMatch::WrongFluid => {
                if fluid.is_empty() {
                    (Processing::Hold, TransportedResult::DoNothing)
                } else {
                    (Processing::Pass, TransportedResult::DoNothing)
                }
            }
            PrintMatch::Ready { .. } => (Processing::Hold, TransportedResult::DoNothing),
        }
    }

    /// `PrinterBlockEntity.onItemHeld`.
    fn held(
        &self,
        world: &Arc<World>,
        item: &mut TransportedItemStack,
        _space: &BlockPos,
    ) -> (Processing, TransportedResult) {
        let mut ticks = self
            .processing_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *ticks != -1 && *ticks != 5 {
            return (Processing::Hold, TransportedResult::DoNothing);
        }
        let template = self.template();
        let fluid = self.tank.fluid();
        let PrintMatch::Ready {
            required_fluid,
            result,
            sound,
        } = evaluate_print(&template, &item.stack, &fluid)
        else {
            return (Processing::Pass, TransportedResult::DoNothing);
        };
        if fluid.amount < required_fluid {
            return (Processing::Hold, TransportedResult::DoNothing);
        }
        if *ticks == -1 {
            *ticks = PROCESSING_TIME;
            drop(ticks);
            self.sync(world);
            play_named_sound(
                world,
                "create:spouting",
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                0.75,
                0.9 + 0.2 * rand::random::<f32>(),
                None,
            );
            return (Processing::Hold, TransportedResult::DoNothing);
        }
        *ticks -= 1;
        drop(ticks);

        let _ = self.tank.drain(required_fluid, false);
        self.sync(world);
        world.update_neighbors(&self.position, None);

        let sound_pos = self.position.down().to_centered_f64();
        match sound {
            PrintFinishSound::Enchant => {
                world.play_sound_fine(
                    Sound::BlockEnchantmentTableUse,
                    SoundCategory::Blocks,
                    &sound_pos,
                    1.0,
                    0.9 + 0.1 * rand::random::<f32>(),
                );
            }
            PrintFinishSound::Anvil => {
                world.play_sound(Sound::BlockAnvilUse, SoundCategory::Blocks, &sound_pos);
            }
            PrintFinishSound::PageTurn => {
                world.play_sound(Sound::ItemBookPageTurn, SoundCategory::Blocks, &sound_pos);
            }
        }

        let mut output = item.similar(result);
        output.locked = false;
        let mut rem = item.clone();
        rem.stack.decrement(1);
        let held = (!rem.stack.is_empty()).then_some(rem);
        (
            Processing::Hold,
            TransportedResult::Convert {
                outputs: vec![output],
                held,
            },
        )
    }
}

impl BlockEntity for PrinterBlockEntity {
    fn resource_location(&self) -> &'static str {
        PRINTER
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, _world: &Arc<World>) {
        let mut ticks = self
            .processing_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *ticks >= 0 {
            *ticks -= 1;
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        fluids::write_tank_list(nbt, "Tanks", std::slice::from_ref(self.tank.as_ref()));
        let tpl = self
            .template
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_compound("PrintingTemplate", inventory::write_stack(&tpl));
        nbt.put_int(
            "ProcessingTicks",
            *self
                .processing_ticks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self::read(nbt, position)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn belt_processor(&self) -> Option<&dyn BeltProcessor> {
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct PrinterBlock;

impl BlockMetadata for PrinterBlock {
    fn ids() -> Box<[BlockId]> {
        crate::mods::ported_blocks(MOD_ID, &[PRINTER])
    }
}

/// `PrinterBlockEntity.PrinterFilterSlot`: centered on the front face at `(8, 8, 16)`.
fn printer_slot_hit(side: BlockDirection, cursor_pos: &Vector3<f32>) -> bool {
    filter::offset_for_horizontal(side, 8.0, 8.0, 16.0)
        .is_some_and(|offset| filter::hit_within(cursor_pos, offset))
}

/// `PrinterBehaviour.onShortInteract`: sets or clears `PrintingTemplate` on the
/// front filter slot. Because `PrinterBehaviour.isCountVisible() == false`, the
/// Create client sends a normal right-click (`use_with_item` / `normal_use`)
/// rather than `ValueSettingsPacket`.
fn interact_printer_filter(
    world: &Arc<World>,
    position: &BlockPos,
    player: &Arc<Player>,
    side: BlockDirection,
    held_mut: Option<&mut ItemStack>,
    hand: Option<Hand>,
) -> BlockActionResult {
    let state = world.get_block_state_id(position);
    if facing(state) != Some(side) {
        return BlockActionResult::Pass;
    }
    let Some(be) = world.get_block_entity(position) else {
        return BlockActionResult::Pass;
    };
    let Some(printer) = be.as_any().downcast_ref::<PrinterBlockEntity>() else {
        return BlockActionResult::Pass;
    };
    let held_snapshot = match (&held_mut, hand) {
        (Some(stack), _) => (*stack).clone(),
        (None, Some(h)) => player.inventory().get_stack_in_hand(h),
        (None, None) => ItemStack::EMPTY.clone(),
    };
    if !filter::can_short_interact(&held_snapshot) {
        return BlockActionResult::Pass;
    }
    let existing = printer.template();
    if filter::is_filter_item(&existing) && player.gamemode.load() != GameMode::Creative {
        offer_or_drop_stack(player.as_ref(), existing);
    }
    if held_snapshot.is_empty() {
        printer.set_template(world, ItemStack::EMPTY.clone());
        world.play_sound_fine(
            Sound::EntityItemFrameRemoveItem,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            0.25,
            0.1,
        );
        return BlockActionResult::Success;
    }
    if !is_valid_template(&held_snapshot) {
        play_named_sound(
            world,
            "create:deny",
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            1.0,
            1.0,
            None,
        );
        return BlockActionResult::Success;
    }
    printer.set_template(world, held_snapshot.copy_with_count(1));
    if filter::is_filter_item(&held_snapshot) && player.gamemode.load() != GameMode::Creative {
        if let Some(stack) = held_mut {
            stack.decrement(1);
        } else if let Some(h) = hand {
            let mut next = held_snapshot;
            next.decrement(1);
            player.inventory().set_stack_in_hand(h, next);
        }
    }
    world.play_sound_fine(
        Sound::EntityItemFrameAddItem,
        SoundCategory::Blocks,
        &position.to_centered_f64(),
        0.25,
        0.1,
    );
    BlockActionResult::Success
}

impl BlockBehaviour for PrinterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let facing = horizontal_facing(args.player).opposite();
        set_props(
            args.block,
            args.block.default_state.id,
            &[("facing", direction_name(facing))],
        )
    }

    fn on_short_interact(&self, args: OnShortInteractArgs<'_>) -> BlockActionResult {
        interact_printer_filter(
            args.world,
            args.position,
            args.player,
            args.side,
            None,
            Some(args.hand),
        )
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if args.player.get_entity().is_sneaking()
            || !args.player.may_build()
            || !printer_slot_hit(*args.hit.face, args.hit.cursor_pos)
        {
            return BlockActionResult::Pass;
        }
        interact_printer_filter(
            args.world,
            args.position,
            args.player,
            *args.hit.face,
            None,
            None,
        )
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if wrench::is_wrench(args.item_stack) {
            return wrench::use_on(&args);
        }
        if !args.player.get_entity().is_sneaking()
            && args.player.may_build()
            && printer_slot_hit(*args.hit.face, args.hit.cursor_pos)
        {
            let res = interact_printer_filter(
                args.world,
                args.position,
                args.player,
                *args.hit.face,
                Some(args.item_stack),
                None,
            );
            if res != BlockActionResult::Pass {
                return res;
            }
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        args.world.get_block_entity(args.position).and_then(|be| {
            be.as_any()
                .downcast_ref::<PrinterBlockEntity>()
                .map(PrinterBlockEntity::comparator_level)
        })
    }

    fn is_pathfindable(&self, _state: &BlockState, _kind: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Enchantment;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn printer_writes_printing_template_nbt_and_exposes_belt_processor() {
        let pos = BlockPos::new(1, 2, 3);
        let be = PrinterBlockEntity::new(pos);
        let mut book = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        write_enchantments(&mut book, vec![(&Enchantment::SHARPNESS, 2)]);
        *be.template.lock().unwrap() = book.clone();
        let _ = be
            .tank
            .fill(&FluidStack::new(EXPERIENCE_FLUID, 1000), false);

        assert!(be.belt_processor().is_some());

        let mut nbt = NbtCompound::new();
        be.write_nbt(&mut nbt);
        assert!(nbt.get_compound("PrintingTemplate").is_some());
        assert!(nbt.get_list("Tanks").is_some());

        let reloaded = PrinterBlockEntity::read(&nbt, pos);
        assert_eq!(reloaded.template().item.id, Item::ENCHANTED_BOOK.id);
        assert_eq!(reloaded.tank.amount(), 1000);
    }

    #[test]
    fn printer_evaluates_enchanted_book_and_custom_name_printing() {
        let mut book = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        write_enchantments(&mut book, vec![(&Enchantment::SHARPNESS, 1)]);
        let plain_book = ItemStack::new(1, &Item::BOOK);
        let xp = FluidStack::new(EXPERIENCE_FLUID, 500);
        match evaluate_print(&book, &plain_book, &xp) {
            PrintMatch::Ready {
                required_fluid,
                result,
                ..
            } => {
                assert!(required_fluid > 0);
                assert_eq!(result.item.id, Item::ENCHANTED_BOOK.id);
                assert_eq!(read_enchantments(&result).len(), 1);
            }
            _ => panic!("expected Ready for enchanted book printing"),
        }

        let mut tag = ItemStack::new(1, &Item::NAME_TAG);
        tag.set_data_component(CustomNameImpl {
            name: TextComponent::text("Excalibur"),
        });
        let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        match evaluate_print(&tag, &sword, &xp) {
            PrintMatch::Ready {
                required_fluid,
                result,
                ..
            } => {
                assert_eq!(required_fluid, NAME_XP_COST);
                assert!(result.get_data_component::<CustomNameImpl>().is_some());
            }
            _ => panic!("expected Ready for custom name printing"),
        }
    }

    #[test]
    fn printer_slot_hit_accepts_front_face_center_including_spout_inset() {
        // Full block face and `AllShapes.SPOUT` inset (`2..14`, i.e. 0.125..0.875).
        assert!(printer_slot_hit(
            BlockDirection::South,
            &Vector3::new(0.5, 0.5, 1.0),
        ));
        assert!(printer_slot_hit(
            BlockDirection::South,
            &Vector3::new(0.5, 0.5, 0.875),
        ));
        assert!(printer_slot_hit(
            BlockDirection::North,
            &Vector3::new(0.5, 0.5, 0.125),
        ));
        assert!(printer_slot_hit(
            BlockDirection::East,
            &Vector3::new(0.875, 0.5, 0.5),
        ));
        assert!(printer_slot_hit(
            BlockDirection::West,
            &Vector3::new(0.125, 0.5, 0.5),
        ));
        assert!(!printer_slot_hit(
            BlockDirection::Up,
            &Vector3::new(0.5, 1.0, 0.5),
        ));
        assert!(!printer_slot_hit(
            BlockDirection::South,
            &Vector3::new(0.1, 0.1, 0.875),
        ));
    }
}
