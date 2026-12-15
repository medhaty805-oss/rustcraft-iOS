//! Shaped crafting recipes.

use super::inventory::{Inventory, Item, ItemStack};
use crate::world::BlockId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn one() -> u32 {
    1
}

/// Data form of a crafting recipe, shared by `recipes.json` and Lua's
/// `register_recipe`. Either `pattern` + `key` (shaped) or `ingredients`
/// (shapeless).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipeDef {
    #[serde(default)]
    pub pattern: Vec<String>,
    #[serde(default)]
    pub key: BTreeMap<String, String>,
    #[serde(default)]
    pub ingredients: Vec<String>,
    pub output: String,
    #[serde(default = "one")]
    pub count: u32,
}

/// Data form of a furnace recipe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmeltingDef {
    pub input: String,
    pub output: String,
    #[serde(default = "one")]
    pub count: u32,
}

/// Contents of a pack's `recipes.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipePack {
    #[serde(default)]
    pub crafting: Vec<RecipeDef>,
    #[serde(default)]
    pub smelting: Vec<SmeltingDef>,
}

fn parse_item(key: &str) -> Result<Item, String> {
    Item::from_key(key).ok_or_else(|| format!("unknown item '{key}'"))
}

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
    /// Shapeless recipes match any arrangement of their ingredients.
    pub shapeless: bool,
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
            shapeless: false,
        }
    }

    /// A recipe whose ingredients may be placed anywhere.
    pub fn shapeless(ingredients: &[Item], output: ItemStack) -> Recipe {
        let mut grid = CraftingGrid::new(ingredients.len(), 1);
        for (x, item) in ingredients.iter().enumerate() {
            grid.set(x, 0, Some(*item));
        }
        Recipe {
            pattern: grid,
            output,
            shapeless: true,
        }
    }

    /// Builds a recipe from its data form, resolving item keys.
    pub fn from_def(def: &RecipeDef) -> Result<Recipe, String> {
        let output = ItemStack::new(parse_item(&def.output)?, def.count.clamp(1, 64));
        if !def.ingredients.is_empty() {
            if def.ingredients.len() > 9 {
                return Err("a shapeless recipe takes at most 9 ingredients".into());
            }
            let items = def
                .ingredients
                .iter()
                .map(|k| parse_item(k))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Recipe::shapeless(&items, output));
        }
        if def.pattern.is_empty()
            || def.pattern.len() > 3
            || def.pattern.iter().any(|r| r.chars().count() > 3)
        {
            return Err("pattern must be 1-3 rows of 1-3 characters".into());
        }
        let mut key = Vec::new();
        for (k, item) in &def.key {
            let mut chars = k.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return Err(format!("recipe key '{k}' must be a single character"));
            };
            key.push((c, parse_item(item)?));
        }
        let pattern: Vec<&str> = def.pattern.iter().map(String::as_str).collect();
        let recipe = Recipe::shaped(&pattern, &key, output);
        if recipe.pattern.cells.iter().all(Option::is_none) {
            return Err("recipe pattern has no ingredients".into());
        }
        Ok(recipe)
    }

    /// Recipes larger than 2×2 need a crafting table.
    pub fn needs_table(&self) -> bool {
        self.pattern.width > 2 || self.pattern.height > 2
    }

    /// Whether the grid contents match this recipe.
    pub fn matches(&self, grid: &CraftingGrid) -> bool {
        if self.shapeless {
            let mut have: Vec<Item> = grid.cells.iter().flatten().copied().collect();
            let mut want: Vec<Item> = self.pattern.cells.iter().flatten().copied().collect();
            have.sort();
            want.sort();
            have == want
        } else {
            grid.trimmed() == self.pattern
        }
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

/// A furnace recipe (instant here; fuel is not simulated).
#[derive(Clone, Debug, PartialEq)]
pub struct SmeltingRecipe {
    pub input: Item,
    pub output: ItemStack,
}

impl SmeltingRecipe {
    pub fn from_def(def: &SmeltingDef) -> Result<SmeltingRecipe, String> {
        Ok(SmeltingRecipe {
            input: parse_item(&def.input)?,
            output: ItemStack::new(parse_item(&def.output)?, def.count.clamp(1, 64)),
        })
    }

    pub fn describe(&self) -> String {
        format!(
            "{}x {} <- smelt {}",
            self.output.count,
            self.output.item.name(),
            self.input.name()
        )
    }
}

/// All known recipes, built-in plus mod-registered.
#[derive(Clone, Debug)]
pub struct RecipeBook {
    pub recipes: Vec<Recipe>,
    pub smelting: Vec<SmeltingRecipe>,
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
                Recipe::shaped(
                    &["CCC", "C C", "CCC"],
                    &[('C', cobble)],
                    ItemStack::new(BlockId::Furnace, 1),
                ),
            ],
            smelting: vec![
                SmeltingRecipe {
                    input: sand,
                    output: ItemStack::new(BlockId::Glass, 1),
                },
                SmeltingRecipe {
                    input: cobble,
                    output: ItemStack::new(BlockId::Stone, 1),
                },
            ],
        }
    }
}

impl RecipeBook {
    /// Finds the recipe that matches the grid.
    pub fn find(&self, grid: &CraftingGrid) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.matches(grid))
    }

    /// Adds every recipe of a pack, returning messages for invalid entries.
    pub fn add_pack(&mut self, pack: &RecipePack) -> Vec<String> {
        let mut errors = Vec::new();
        for def in &pack.crafting {
            match Recipe::from_def(def) {
                Ok(r) => self.recipes.push(r),
                Err(e) => errors.push(format!("recipe for '{}': {e}", def.output)),
            }
        }
        for def in &pack.smelting {
            match SmeltingRecipe::from_def(def) {
                Ok(r) => self.smelting.push(r),
                Err(e) => errors.push(format!("smelting '{}': {e}", def.input)),
            }
        }
        errors
    }
}

/// Smelts one item if a furnace is nearby. Returns false if impossible.
pub fn smelt(inventory: &mut Inventory, recipe: &SmeltingRecipe, near_furnace: bool) -> bool {
    if !can_smelt(inventory, recipe, near_furnace) {
        return false;
    }
    inventory.remove(recipe.input, 1);
    inventory.add(recipe.output.item, recipe.output.count);
    true
}

pub fn can_smelt(inventory: &Inventory, recipe: &SmeltingRecipe, near_furnace: bool) -> bool {
    near_furnace
        && inventory.count(recipe.input) >= 1
        && inventory.can_fit(recipe.output.item, recipe.output.count)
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
    fn recipes_from_json_data() {
        let json = r#"{
            "crafting": [
                { "pattern": ["SS", "SS"], "key": { "S": "stick" }, "output": "planks", "count": 2 },
                { "ingredients": ["dirt", "sand"], "output": "grass" },
                { "pattern": ["X"], "key": { "X": "unobtainium" }, "output": "dirt" }
            ],
            "smelting": [ { "input": "wood", "output": "planks", "count": 2 } ]
        }"#;
        let pack: RecipePack = serde_json::from_str(json).unwrap();
        let mut book = RecipeBook::default();
        let before = book.recipes.len();
        let errors = book.add_pack(&pack);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("unobtainium"));
        assert_eq!(book.recipes.len(), before + 2);
        let shapeless = book.recipes.last().unwrap();
        assert!(shapeless.shapeless);
        let mut grid = CraftingGrid::new(3, 3);
        grid.set(2, 2, Some(Item::Block(BlockId::Dirt)));
        grid.set(0, 1, Some(Item::Block(BlockId::Sand)));
        assert_eq!(
            book.find(&grid).unwrap().output.item,
            Item::Block(BlockId::Grass)
        );
        assert_eq!(book.smelting.len(), 3);
    }

    #[test]
    fn smelting_needs_a_furnace() {
        let book = RecipeBook::default();
        let mut inv = Inventory::default();
        inv.add(BlockId::Sand, 2);
        let glass = &book.smelting[0];
        assert!(!smelt(&mut inv, glass, false));
        assert!(smelt(&mut inv, glass, true));
        assert_eq!(inv.count(BlockId::Glass), 1);
        assert_eq!(inv.count(BlockId::Sand), 1);
        assert!(glass.describe().contains("smelt Sand"));
    }

    #[test]
    fn describe_lists_ingredients() {
        let book = RecipeBook::default();
        assert_eq!(book.recipes[0].describe(), "4x Planks <- 1 Wood");
        assert_eq!(book.recipes[2].ingredients().values().sum::<u32>(), 4);
    }
}
