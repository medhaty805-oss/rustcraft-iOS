//! Shaped crafting recipes.

use super::inventory::{Inventory, Item, ItemStack};
use crate::world::BlockId;
use std::collections::BTreeMap;

/// A rectangular crafting grid (2×2 in the inventory, 3×3 at a table).
#[derive(Clone, Debug, PartialEq)]
pub struct CraftingGrid {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<Option<Item>>,
}

impl CraftingGrid {
    pub fn new(width: usize, height: usize) -> Self {
        CraftingGrid {
            width,
            height,
            cells: vec![None; width * height],
        }
    }

    pub fn set(&mut self, x: usize, y: usize, item: Option<Item>) {
        if x < self.width && y < self.height {
            self.cells[y * self.width + x] = item;
        }
    }

    pub fn get(&self, x: usize, y: usize) -> Option<Item> {
        if x < self.width && y < self.height {
            self.cells[y * self.width + x]
        } else {
            None
        }
    }

    /// Crops empty rows/columns so recipes match anywhere in the grid.
    pub fn trimmed(&self) -> CraftingGrid {
        let used: Vec<(usize, usize)> = (0..self.height)
            .flat_map(|y| (0..self.width).map(move |x| (x, y)))
            .filter(|&(x, y)| self.get(x, y).is_some())
            .collect();
        if used.is_empty() {
            return CraftingGrid::new(0, 0);
        }
        let min_x = used.iter().map(|p| p.0).min().unwrap();
        let max_x = used.iter().map(|p| p.0).max().unwrap();
        let min_y = used.iter().map(|p| p.1).min().unwrap();
        let max_y = used.iter().map(|p| p.1).max().unwrap();
        let mut out = CraftingGrid::new(max_x - min_x + 1, max_y - min_y + 1);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                out.set(x - min_x, y - min_y, self.get(x, y));
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub pattern: CraftingGrid,
    pub output: ItemStack,
}

impl Recipe {
    /// Builds a recipe from rows of characters; ' ' is an empty cell.
    pub fn shaped(rows: &[&str], key: &[(char, Item)], output: ItemStack) -> Recipe {
        let width = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
        let mut grid = CraftingGrid::new(width, rows.len());
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                let item = key.iter().find(|(k, _)| *k == c).map(|(_, i)| *i);
                grid.set(x, y, item);
            }
        }
        Recipe {
            pattern: grid.trimmed(),
            output,
        }
    }

    /// Recipes larger than 2×2 need a crafting table.
    pub fn needs_table(&self) -> bool {
        self.pattern.width > 2 || self.pattern.height > 2
    }

    /// Whether the grid contents match this recipe exactly.
    pub fn matches(&self, grid: &CraftingGrid) -> bool {
        grid.trimmed() == self.pattern
    }

    /// Total ingredient counts, for crafting straight from the inventory.
    pub fn ingredients(&self) -> BTreeMap<Item, u32> {
        let mut map = BTreeMap::new();
        for item in self.pattern.cells.iter().flatten() {
            *map.entry(*item).or_insert(0) += 1;
        }
        map
    }

    pub fn describe(&self) -> String {
        let inputs: Vec<String> = self
            .ingredients()
            .iter()
            .map(|(item, n)| format!("{n} {}", item.name()))
            .collect();
        format!(
            "{}x {} <- {}",
            self.output.count,
            self.output.item.name(),
            inputs.join(" + ")
        )
    }
}

/// All known recipes.
#[derive(Clone, Debug)]
pub struct RecipeBook {
    pub recipes: Vec<Recipe>,
}

impl Default for RecipeBook {
    fn default() -> Self {
        let wood = Item::Block(BlockId::Wood);
        let planks = Item::Block(BlockId::Planks);
        let cobble = Item::Block(BlockId::Cobblestone);
        let sand = Item::Block(BlockId::Sand);
        let stick = Item::Stick;
        RecipeBook {
            recipes: vec![
                Recipe::shaped(&["W"], &[('W', wood)], ItemStack::new(planks, 4)),
                Recipe::shaped(&["P", "P"], &[('P', planks)], ItemStack::new(stick, 4)),
                Recipe::shaped(
                    &["PP", "PP"],
                    &[('P', planks)],
                    ItemStack::new(BlockId::CraftingTable, 1),
                ),
                Recipe::shaped(
                    &["SS", "SS"],
                    &[('S', sand)],
                    ItemStack::new(BlockId::Glass, 4),
                ),
                Recipe::shaped(
                    &["PPP", " S ", " S "],
                    &[('P', planks), ('S', stick)],
                    ItemStack::new(Item::WoodenPickaxe, 1),
                ),
                Recipe::shaped(
                    &["CCC", " S ", " S "],
                    &[('C', cobble), ('S', stick)],
                    ItemStack::new(Item::StonePickaxe, 1),
                ),
            ],
        }
    }
}

impl RecipeBook {
    /// Finds the recipe whose pattern matches the grid.
    pub fn find(&self, grid: &CraftingGrid) -> Option<&Recipe> {
        let trimmed = grid.trimmed();
        if trimmed.width > grid.width.max(3) {
            return None;
        }
        self.recipes.iter().find(|r| r.pattern == trimmed)
    }
}

/// Whether the inventory holds the ingredients (and room for the result).
pub fn can_craft(inventory: &Inventory, recipe: &Recipe, near_table: bool) -> bool {
    if recipe.needs_table() && !near_table {
        return false;
    }
    recipe
        .ingredients()
        .iter()
        .all(|(item, n)| inventory.count(*item) >= *n)
        && inventory.can_fit(recipe.output.item, recipe.output.count)
}

/// Consumes ingredients and adds the result. Returns false if not craftable.
pub fn craft(inventory: &mut Inventory, recipe: &Recipe, near_table: bool) -> bool {
    if !can_craft(inventory, recipe, near_table) {
        return false;
    }
    for (item, n) in recipe.ingredients() {
        inventory.remove(item, n);
    }
    let left = inventory.add(recipe.output.item, recipe.output.count);
    debug_assert_eq!(left, 0);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_matching_is_position_independent() {
        let book = RecipeBook::default();
        let mut grid = CraftingGrid::new(3, 3);
        grid.set(2, 1, Some(Item::Block(BlockId::Planks)));
        grid.set(2, 2, Some(Item::Block(BlockId::Planks)));
        let recipe = book.find(&grid).expect("sticks");
        assert_eq!(recipe.output, ItemStack::new(Item::Stick, 4));

        let mut grid = CraftingGrid::new(2, 2);
        grid.set(1, 0, Some(Item::Block(BlockId::Wood)));
        assert_eq!(book.find(&grid).unwrap().output.count, 4);

        let mut wrong = CraftingGrid::new(2, 2);
        wrong.set(0, 0, Some(Item::Block(BlockId::Planks)));
        wrong.set(1, 1, Some(Item::Block(BlockId::Planks)));
        assert!(
            book.find(&wrong).is_none(),
            "diagonal planks are not sticks"
        );
        assert!(book.find(&CraftingGrid::new(3, 3)).is_none());
    }

    #[test]
    fn pickaxe_pattern() {
        let book = RecipeBook::default();
        let mut grid = CraftingGrid::new(3, 3);
        for x in 0..3 {
            grid.set(x, 0, Some(Item::Block(BlockId::Planks)));
        }
        grid.set(1, 1, Some(Item::Stick));
        grid.set(1, 2, Some(Item::Stick));
        let r = book.find(&grid).unwrap();
        assert_eq!(r.output.item, Item::WoodenPickaxe);
        assert!(r.needs_table());
        assert!(r.matches(&grid));
    }

    #[test]
    fn crafting_from_inventory() {
        let book = RecipeBook::default();
        let mut inv = Inventory::default();
        inv.add(BlockId::Wood, 2);
        let planks = &book.recipes[0];
        assert!(craft(&mut inv, planks, false));
        assert!(craft(&mut inv, planks, false));
        assert!(!craft(&mut inv, planks, false));
        assert_eq!(inv.count(BlockId::Planks), 8);

        let sticks = &book.recipes[1];
        assert!(craft(&mut inv, sticks, false));
        assert_eq!(inv.count(Item::Stick), 4);
        assert_eq!(inv.count(BlockId::Planks), 6);

        let pickaxe = book
            .recipes
            .iter()
            .find(|r| r.output.item == Item::WoodenPickaxe)
            .unwrap();
        assert!(!craft(&mut inv, pickaxe, false), "needs a table");
        assert!(craft(&mut inv, pickaxe, true));
        assert!(inv.has_pickaxe());
        assert_eq!(inv.count(BlockId::Planks), 3);
        assert_eq!(inv.count(Item::Stick), 2);
    }

    #[test]
    fn describe_lists_ingredients() {
        let book = RecipeBook::default();
        assert_eq!(book.recipes[0].describe(), "4x Planks <- 1 Wood");
        assert_eq!(book.recipes[2].ingredients().values().sum::<u32>(), 4);
    }
}
