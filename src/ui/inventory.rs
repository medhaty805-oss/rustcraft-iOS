//! Items, stacks and the player inventory.

use crate::world::block::{self, BlockId};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};

pub const INVENTORY_SLOTS: usize = 36;
pub const HOTBAR_SLOTS: usize = 9;
pub const MAX_STACK: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Item {
    Block(BlockId),
    Stick,
    WoodenPickaxe,
    StonePickaxe,
}

impl Item {
    pub fn max_stack(self) -> u32 {
        match self {
            Item::WoodenPickaxe | Item::StonePickaxe => 1,
            _ => MAX_STACK,
        }
    }

    /// The block placed when this item is used, if any.
    pub fn placeable(self) -> Option<BlockId> {
        match self {
            Item::Block(b) if b.is_visible() => Some(b),
            _ => None,
        }
    }

    pub fn is_pickaxe(self) -> bool {
        matches!(self, Item::WoodenPickaxe | Item::StonePickaxe)
    }

    pub fn name(self) -> String {
        match self {
            Item::Block(b) => b.name(),
            Item::Stick => "Stick".into(),
            Item::WoodenPickaxe => "Wooden Pickaxe".into(),
            Item::StonePickaxe => "Stone Pickaxe".into(),
        }
    }

    /// Stable identifier used by commands, JSON packs and Lua (`"planks"`,
    /// `"stick"`, `"lucky_block"`).
    pub fn key(self) -> String {
        match self {
            Item::Block(b) => b.key(),
            Item::Stick => "stick".into(),
            Item::WoodenPickaxe => "wooden_pickaxe".into(),
            Item::StonePickaxe => "stone_pickaxe".into(),
        }
    }

    /// Parses an item key; accepts an optional `minecraft:`-style namespace.
    pub fn from_key(key: &str) -> Option<Item> {
        let key = key.trim().to_ascii_lowercase();
        match key.as_str() {
            "stick" => Some(Item::Stick),
            "wooden_pickaxe" => Some(Item::WoodenPickaxe),
            "stone_pickaxe" => Some(Item::StonePickaxe),
            _ => block::by_key(&key)
                .or_else(|| key.rsplit(':').next().and_then(block::by_key))
                .filter(|b| *b != BlockId::Air)
                .map(Item::Block),
        }
    }

    /// Short label for tiny hotbar slots.
    pub fn short_name(self) -> String {
        match self {
            Item::WoodenPickaxe => "WPk".into(),
            Item::StonePickaxe => "SPk".into(),
            other => other.name().chars().take(3).collect(),
        }
    }

    /// Icon colour in sRGB.
    pub fn color(self) -> [f32; 4] {
        match self {
            Item::Block(b) => {
                let [r, g, b, _] = b.color();
                [r, g, b, 1.0]
            }
            Item::Stick => [0.55, 0.40, 0.22, 1.0],
            Item::WoodenPickaxe => [0.70, 0.52, 0.30, 1.0],
            Item::StonePickaxe => [0.55, 0.55, 0.58, 1.0],
        }
    }
}

impl From<BlockId> for Item {
    fn from(block: BlockId) -> Self {
        Item::Block(block)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    pub item: Item,
    pub count: u32,
}

impl ItemStack {
    pub fn new(item: impl Into<Item>, count: u32) -> Self {
        ItemStack {
            item: item.into(),
            count,
        }
    }
}

/// 36 slots; slots `0..9` form the hotbar.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct Inventory {
    slots: [Option<ItemStack>; INVENTORY_SLOTS],
    selected: usize,
}

impl Default for Inventory {
    fn default() -> Self {
        Inventory {
            slots: [None; INVENTORY_SLOTS],
            selected: 0,
        }
    }
}

impl Inventory {
    pub fn slot(&self, index: usize) -> Option<ItemStack> {
        self.slots.get(index).copied().flatten()
    }

    pub fn slots(&self) -> &[Option<ItemStack>] {
        &self.slots
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn select(&mut self, index: usize) {
        if index < HOTBAR_SLOTS {
            self.selected = index;
        }
    }

    /// Cycles the hotbar selection by `delta` slots.
    pub fn scroll(&mut self, delta: i32) {
        self.selected = (self.selected as i32 + delta).rem_euclid(HOTBAR_SLOTS as i32) as usize;
    }

    pub fn selected_stack(&self) -> Option<ItemStack> {
        self.slot(self.selected)
    }

    /// Adds items, filling existing stacks first then empty slots (hotbar
    /// first). Returns the number of items that did not fit.
    pub fn add(&mut self, item: impl Into<Item>, mut count: u32) -> u32 {
        let item = item.into();
        let max = item.max_stack();
        for stack in self.slots.iter_mut().flatten() {
            if count == 0 {
                break;
            }
            if stack.item == item && stack.count < max {
                let moved = (max - stack.count).min(count);
                stack.count += moved;
                count -= moved;
            }
        }
        for slot in self.slots.iter_mut() {
            if count == 0 {
                break;
            }
            if slot.is_none() {
                let moved = max.min(count);
                *slot = Some(ItemStack { item, count: moved });
                count -= moved;
            }
        }
        count
    }

    /// Total number of an item across all slots.
    pub fn count(&self, item: impl Into<Item>) -> u32 {
        let item = item.into();
        self.slots
            .iter()
            .flatten()
            .filter(|s| s.item == item)
            .map(|s| s.count)
            .sum()
    }

    pub fn has_pickaxe(&self) -> bool {
        self.slots.iter().flatten().any(|s| s.item.is_pickaxe())
    }

    /// Removes exactly `count` items if available (from the last slots first).
    pub fn remove(&mut self, item: impl Into<Item>, count: u32) -> bool {
        let item = item.into();
        if self.count(item) < count {
            return false;
        }
        let mut left = count;
        for slot in self.slots.iter_mut().rev() {
            if left == 0 {
                break;
            }
            if let Some(stack) = slot.filter(|s| s.item == item) {
                let taken = stack.count.min(left);
                left -= taken;
                *slot = (stack.count > taken).then_some(ItemStack {
                    item,
                    count: stack.count - taken,
                });
            }
        }
        true
    }

    /// Removes one item from the selected slot and returns it.
    pub fn take_selected(&mut self) -> Option<Item> {
        let slot = &mut self.slots[self.selected];
        let stack = slot.as_mut()?;
        let item = stack.item;
        stack.count -= 1;
        if stack.count == 0 {
            *slot = None;
        }
        Some(item)
    }

    /// Whether `count` more of `item` would fit.
    pub fn can_fit(&self, item: Item, count: u32) -> bool {
        let max = item.max_stack();
        let space: u32 = self
            .slots
            .iter()
            .map(|s| match s {
                None => max,
                Some(st) if st.item == item => max - st.count,
                _ => 0,
            })
            .sum();
        space >= count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_and_overflows() {
        let mut inv = Inventory::default();
        assert_eq!(inv.add(BlockId::Dirt, 100), 0);
        assert_eq!(inv.slot(0), Some(ItemStack::new(BlockId::Dirt, 64)));
        assert_eq!(inv.slot(1), Some(ItemStack::new(BlockId::Dirt, 36)));
        assert_eq!(inv.add(BlockId::Dirt, 10), 0);
        assert_eq!(inv.slot(1).unwrap().count, 46);
        assert_eq!(inv.count(BlockId::Dirt), 110);
        // Fill everything.
        let left = inv.add(BlockId::Stone, 64 * 40);
        // Only the 34 empty slots can take stone; the dirt stacks cannot.
        assert_eq!(left, 64 * 40 - 64 * 34);
        assert!(!inv.can_fit(Item::Block(BlockId::Sand), 1));
    }

    #[test]
    fn tools_do_not_stack() {
        let mut inv = Inventory::default();
        inv.add(Item::WoodenPickaxe, 2);
        assert_eq!(inv.slot(0).unwrap().count, 1);
        assert_eq!(inv.slot(1).unwrap().count, 1);
        assert!(inv.has_pickaxe());
    }

    #[test]
    fn remove_and_take() {
        let mut inv = Inventory::default();
        inv.add(BlockId::Planks, 70);
        assert!(!inv.remove(BlockId::Planks, 71));
        assert!(inv.remove(BlockId::Planks, 10));
        assert_eq!(inv.count(BlockId::Planks), 60);
        assert_eq!(inv.slot(1), None, "second stack emptied first");
        inv.select(0);
        assert_eq!(inv.take_selected(), Some(Item::Block(BlockId::Planks)));
        assert_eq!(inv.count(BlockId::Planks), 59);
        inv.select(4);
        assert_eq!(inv.take_selected(), None);
    }

    #[test]
    fn selection() {
        let mut inv = Inventory::default();
        inv.select(20);
        assert_eq!(inv.selected(), 0);
        inv.scroll(-1);
        assert_eq!(inv.selected(), 8);
        inv.scroll(2);
        assert_eq!(inv.selected(), 1);
    }

    #[test]
    fn item_properties() {
        assert_eq!(
            Item::Block(BlockId::Stone).placeable(),
            Some(BlockId::Stone)
        );
        assert_eq!(Item::Stick.placeable(), None);
        assert_eq!(Item::Block(BlockId::Planks).short_name(), "Pla");
        assert_eq!(Item::from(BlockId::Dirt), Item::Block(BlockId::Dirt));
        for item in [
            Item::Stick,
            Item::StonePickaxe,
            Item::Block(BlockId::CraftingTable),
        ] {
            assert_eq!(Item::from_key(&item.key()), Some(item));
        }
        assert_eq!(
            Item::from_key("minecraft:planks"),
            Some(Item::Block(BlockId::Planks))
        );
        assert_eq!(Item::from_key("air"), None);
        assert_eq!(Item::from_key("nope"), None);
    }
}
