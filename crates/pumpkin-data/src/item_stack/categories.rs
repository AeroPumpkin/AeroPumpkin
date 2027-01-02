use crate::tag;
use crate::tag::Taggable;

use crate::item_stack::ItemStack;

impl ItemStack {
    #[inline]
    #[must_use]
    pub fn is_sword(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_SWORDS)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:swords")
    }

    #[inline]
    #[must_use]
    pub fn is_helmet(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_HEAD_ARMOR)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:head_armor")
    }

    #[inline]
    #[must_use]
    pub fn is_skull(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_SKULLS)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:skulls")
    }

    #[inline]
    #[must_use]
    pub fn is_chestplate(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_CHEST_ARMOR)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:chest_armor")
    }

    #[inline]
    #[must_use]
    pub fn is_leggings(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_LEG_ARMOR)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:leg_armor")
    }

    #[inline]
    #[must_use]
    pub fn is_boots(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_FOOT_ARMOR)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:foot_armor")
    }

    /// `true` if item is in `#minecraft:enchantable/armor` (selects armor Unbreaking formula).
    #[inline]
    #[must_use]
    pub fn is_armor(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_ENCHANTABLE_ARMOR)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:enchantable/armor")
    }

    /// Test-only predicates: identify 2-durability tools (axes/pickaxes/shovels/hoes).
    /// In production, durability cost is data-driven via the `Weapon` component.
    /// These helpers exist only to validate item categorization in tests.
    #[inline]
    #[must_use]
    pub fn is_axe(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_AXES)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:axes")
    }

    #[inline]
    #[must_use]
    pub fn is_pickaxe(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_PICKAXES)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:pickaxes")
    }

    #[inline]
    #[must_use]
    pub fn is_shovel(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_SHOVELS)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:shovels")
    }

    #[inline]
    #[must_use]
    pub fn is_hoe(&self) -> bool {
        self.item.has_tag(&tag::Item::MINECRAFT_HOES)
            || crate::mods::item_in_modded_tag(self.item, "minecraft:hoes")
    }
}
