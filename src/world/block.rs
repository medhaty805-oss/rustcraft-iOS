//! Block ids and the global block registry.
//!
//! A [`BlockId`] is one byte. Ids below [`FIRST_CUSTOM_ID`] are built in;
//! the rest are allocated at runtime by mods (and synced from the host in
//! multiplayer). Hot per-voxel properties (solid, transparent, colour, …)
//! live in lock-free atomic tables so meshing and physics stay fast; the
//! rarely used metadata (names, keys, drops) sits behind an `RwLock`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{LazyLock, RwLock};

/// A block type, stored as one byte per voxel.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlockId(pub u8);

/// First id handed out to mod-defined blocks.
pub const FIRST_CUSTOM_ID: u8 = 64;
const BUILTIN_COUNT: u8 = 14;

#[allow(non_upper_case_globals)]
impl BlockId {
    pub const Air: BlockId = BlockId(0);
    pub const Grass: BlockId = BlockId(1);
    pub const Dirt: BlockId = BlockId(2);
    pub const Stone: BlockId = BlockId(3);
    pub const Sand: BlockId = BlockId(4);
    pub const Water: BlockId = BlockId(5);
    pub const Wood: BlockId = BlockId(6);
    pub const Leaves: BlockId = BlockId(7);
    pub const Planks: BlockId = BlockId(8);
    pub const Cobblestone: BlockId = BlockId(9);
    pub const Bedrock: BlockId = BlockId(10);
    pub const CraftingTable: BlockId = BlockId(11);
    pub const Glass: BlockId = BlockId(12);
    pub const Furnace: BlockId = BlockId(13);
}

const SOLID: u8 = 1;
const TRANSPARENT: u8 = 1 << 1;
const TRANSLUCENT: u8 = 1 << 2;
const VISIBLE: u8 = 1 << 3;
const BREAKABLE: u8 = 1 << 4;
const REPLACEABLE: u8 = 1 << 5;
/// Rendered in its own mesh/material (texture or emissive light).
const OWN_MATERIAL: u8 = 1 << 6;
const REGISTERED: u8 = 1 << 7;

static FLAGS: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];
static COLORS: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];

/// Full description of a block type.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDef {
    /// Stable snake_case identifier used by mods, commands and JSON.
    pub key: String,
    pub name: String,
    pub solid: bool,
    pub transparent: bool,
    pub translucent: bool,
    /// Seconds-ish toughness; negative means unbreakable.
    pub hardness: f32,
    /// sRGB colour, used for vertex colours, icons and texture fallback.
    pub color: [f32; 4],
    /// What breaking the block yields. `None` = nothing.
    pub drop: Option<BlockId>,
    pub requires_pickaxe: bool,
    /// 0–15; non-zero blocks are rendered emissive.
    pub light_level: u8,
    /// Whether a texture is registered for this block.
    pub textured: bool,
}

impl BlockDef {
    /// A plain opaque block with the given key/name/colour.
    pub fn opaque(key: &str, name: &str, color: [f32; 4]) -> Self {
        BlockDef {
            key: key.into(),
            name: name.into(),
            solid: true,
            transparent: false,
            translucent: false,
            hardness: 1.0,
            color,
            drop: None,
            requires_pickaxe: false,
            light_level: 0,
            textured: false,
        }
    }

    fn flags(&self, id: BlockId) -> u8 {
        let mut f = REGISTERED;
        if self.solid {
            f |= SOLID;
        }
        if self.transparent {
            f |= TRANSPARENT;
        }
        if self.translucent {
            f |= TRANSLUCENT;
        }
        if id != BlockId::Air {
            f |= VISIBLE;
        }
        if self.hardness >= 0.0 {
            f |= BREAKABLE;
        }
        if id == BlockId::Air || id == BlockId::Water {
            f |= REPLACEABLE;
        }
        if self.textured || self.light_level > 0 {
            f |= OWN_MATERIAL;
        }
        f
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    Full,
    DuplicateKey,
    InvalidKey,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Full => write!(f, "no free block ids left"),
            RegistryError::DuplicateKey => write!(f, "block id already used by a built-in block"),
            RegistryError::InvalidKey => write!(f, "block ids must be non-empty [a-z0-9_:]"),
        }
    }
}

impl std::error::Error for RegistryError {}

struct Registry {
    defs: Vec<Option<BlockDef>>,
}

static REGISTRY: LazyLock<RwLock<Registry>> = LazyLock::new(|| {
    let mut registry = Registry {
        defs: vec![None; 256],
    };
    for (i, def) in builtin_defs().into_iter().enumerate() {
        let id = BlockId(i as u8);
        publish(id, &def);
        registry.defs[i] = Some(def);
    }
    RwLock::new(registry)
});

fn publish(id: BlockId, def: &BlockDef) {
    FLAGS[id.0 as usize].store(def.flags(id), Ordering::Relaxed);
    let [r, g, b, a] = def
        .color
        .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u32);
    COLORS[id.0 as usize].store(r | (g << 8) | (b << 16) | (a << 24), Ordering::Relaxed);
}

fn builtin_defs() -> Vec<BlockDef> {
    let b = BlockDef::opaque;
    let mut defs = vec![
        BlockDef {
            solid: false,
            transparent: true,
            hardness: -1.0,
            ..b("air", "Air", [0.0; 4])
        },
        BlockDef {
            drop: Some(BlockId::Dirt),
            ..b("grass", "Grass", [0.36, 0.66, 0.24, 1.0])
        },
        b("dirt", "Dirt", [0.53, 0.38, 0.25, 1.0]),
        BlockDef {
            drop: Some(BlockId::Cobblestone),
            requires_pickaxe: true,
            hardness: 1.5,
            ..b("stone", "Stone", [0.50, 0.50, 0.52, 1.0])
        },
        b("sand", "Sand", [0.86, 0.81, 0.58, 1.0]),
        BlockDef {
            solid: false,
            transparent: true,
            translucent: true,
            hardness: -1.0,
            ..b("water", "Water", [0.20, 0.42, 0.85, 0.65])
        },
        b("wood", "Wood", [0.42, 0.30, 0.17, 1.0]),
        b("leaves", "Leaves", [0.22, 0.50, 0.16, 1.0]),
        b("planks", "Planks", [0.74, 0.58, 0.36, 1.0]),
        BlockDef {
            requires_pickaxe: true,
            hardness: 2.0,
            ..b("cobblestone", "Cobblestone", [0.40, 0.40, 0.40, 1.0])
        },
        BlockDef {
            hardness: -1.0,
            ..b("bedrock", "Bedrock", [0.15, 0.15, 0.15, 1.0])
        },
        b("crafting_table", "Crafting Table", [0.60, 0.42, 0.24, 1.0]),
        BlockDef {
            transparent: true,
            translucent: true,
            hardness: 0.3,
            ..b("glass", "Glass", [0.80, 0.92, 0.96, 0.35])
        },
        BlockDef {
            requires_pickaxe: true,
            ..b("furnace", "Furnace", [0.35, 0.35, 0.37, 1.0])
        },
    ];
    // Blocks drop themselves unless stated otherwise.
    for (i, def) in defs.iter_mut().enumerate() {
        let id = BlockId(i as u8);
        if def.drop.is_none()
            && !matches!(
                id,
                BlockId::Air | BlockId::Water | BlockId::Bedrock | BlockId::Glass
            )
        {
            def.drop = Some(id);
        }
    }
    debug_assert_eq!(defs.len(), BUILTIN_COUNT as usize);
    defs
}

fn ensure_init() {
    LazyLock::force(&REGISTRY);
}

#[inline]
fn flags(id: BlockId) -> u8 {
    let f = FLAGS[id.0 as usize].load(Ordering::Relaxed);
    if f == 0 && id.0 < BUILTIN_COUNT {
        ensure_init();
        FLAGS[id.0 as usize].load(Ordering::Relaxed)
    } else {
        f
    }
}

/// Whether a key is valid for a mod block.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 48
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == ':')
}

/// Registers (or re-registers) a mod block. A key that is already registered
/// as a custom block keeps its id, so reloading mods is stable.
pub fn register(mut def: BlockDef) -> Result<BlockId, RegistryError> {
    if !valid_key(&def.key) {
        return Err(RegistryError::InvalidKey);
    }
    let mut reg = REGISTRY.write().unwrap();
    let existing = reg
        .defs
        .iter()
        .position(|d| d.as_ref().is_some_and(|d| d.key == def.key));
    let index = match existing {
        Some(i) if (i as u8) < FIRST_CUSTOM_ID => return Err(RegistryError::DuplicateKey),
        Some(i) => i,
        None => (FIRST_CUSTOM_ID as usize..256)
            .find(|i| reg.defs[*i].is_none())
            .ok_or(RegistryError::Full)?,
    };
    let id = BlockId(index as u8);
    if def.drop == Some(BlockId(255)) {
        def.drop = Some(id);
    }
    publish(id, &def);
    reg.defs[index] = Some(def);
    Ok(id)
}

/// Installs a definition at an exact id (used when syncing from a host).
pub fn register_at(id: BlockId, def: BlockDef) {
    ensure_init();
    let mut reg = REGISTRY.write().unwrap();
    publish(id, &def);
    reg.defs[id.0 as usize] = Some(def);
}

/// Removes all mod blocks and texture flags on built-ins.
pub fn reset_custom() {
    ensure_init();
    let mut reg = REGISTRY.write().unwrap();
    for (i, slot) in reg.defs.iter_mut().enumerate() {
        if i >= FIRST_CUSTOM_ID as usize {
            *slot = None;
            FLAGS[i].store(0, Ordering::Relaxed);
            COLORS[i].store(0, Ordering::Relaxed);
        }
    }
    let builtins = builtin_defs();
    for (i, def) in builtins.into_iter().enumerate() {
        publish(BlockId(i as u8), &def);
        reg.defs[i] = Some(def);
    }
}

/// Marks a block as textured (resource packs can texture built-ins too).
pub fn set_textured(id: BlockId, textured: bool) {
    ensure_init();
    let mut reg = REGISTRY.write().unwrap();
    if let Some(def) = reg.defs[id.0 as usize].as_mut() {
        def.textured = textured;
        let def = def.clone();
        publish(id, &def);
    }
}

/// Overrides a block's display colour (e.g. with a texture's average colour).
pub fn set_color(id: BlockId, color: [f32; 4]) {
    ensure_init();
    let mut reg = REGISTRY.write().unwrap();
    if let Some(def) = reg.defs[id.0 as usize].as_mut() {
        def.color = color;
        let def = def.clone();
        publish(id, &def);
    }
}

/// Looks up a block by its key (`"stone"`, `"lucky_block"`, …).
pub fn by_key(key: &str) -> Option<BlockId> {
    let reg = REGISTRY.read().unwrap();
    reg.defs
        .iter()
        .position(|d| d.as_ref().is_some_and(|d| d.key == key))
        .map(|i| BlockId(i as u8))
}

pub fn definition(id: BlockId) -> Option<BlockDef> {
    REGISTRY.read().unwrap().defs[id.0 as usize].clone()
}

/// All registered mod blocks with their ids.
pub fn custom_blocks() -> Vec<(BlockId, BlockDef)> {
    let reg = REGISTRY.read().unwrap();
    reg.defs
        .iter()
        .enumerate()
        .skip(FIRST_CUSTOM_ID as usize)
        .filter_map(|(i, d)| d.clone().map(|d| (BlockId(i as u8), d)))
        .collect()
}

/// Every block rendered with its own material.
pub fn own_material_blocks() -> Vec<BlockId> {
    ensure_init();
    (0..=255u8)
        .map(BlockId)
        .filter(|b| flags(*b) & OWN_MATERIAL != 0)
        .collect()
}

impl BlockId {
    pub const BUILTIN: [BlockId; BUILTIN_COUNT as usize] = [
        BlockId::Air,
        BlockId::Grass,
        BlockId::Dirt,
        BlockId::Stone,
        BlockId::Sand,
        BlockId::Water,
        BlockId::Wood,
        BlockId::Leaves,
        BlockId::Planks,
        BlockId::Cobblestone,
        BlockId::Bedrock,
        BlockId::CraftingTable,
        BlockId::Glass,
        BlockId::Furnace,
    ];

    /// Converts a raw byte into a block id if that id is registered.
    pub fn from_u8(value: u8) -> Option<BlockId> {
        let id = BlockId(value);
        id.is_registered().then_some(id)
    }

    pub fn as_u8(self) -> u8 {
        self.0
    }

    pub fn is_registered(self) -> bool {
        flags(self) & REGISTERED != 0
    }

    pub fn is_custom(self) -> bool {
        self.0 >= FIRST_CUSTOM_ID
    }

    /// Whether the block takes part in collisions.
    #[inline]
    pub fn is_solid(self) -> bool {
        flags(self) & SOLID != 0
    }

    /// Whether neighbouring faces should be drawn through this block.
    /// Unregistered ids count as transparent so they never hide geometry.
    #[inline]
    pub fn is_transparent(self) -> bool {
        let f = flags(self);
        f & TRANSPARENT != 0 || f & REGISTERED == 0
    }

    /// Whether the block is rendered in the alpha-blended pass.
    #[inline]
    pub fn is_translucent(self) -> bool {
        flags(self) & TRANSLUCENT != 0
    }

    /// Whether the block is drawn at all.
    #[inline]
    pub fn is_visible(self) -> bool {
        flags(self) & VISIBLE != 0
    }

    /// Whether the block is rendered with its own material.
    #[inline]
    pub fn has_own_material(self) -> bool {
        flags(self) & OWN_MATERIAL != 0
    }

    pub fn is_breakable(self) -> bool {
        flags(self) & BREAKABLE != 0
    }

    pub fn is_replaceable(self) -> bool {
        flags(self) & REPLACEABLE != 0
    }

    pub fn drop(self) -> Option<BlockId> {
        definition(self).and_then(|d| d.drop)
    }

    pub fn requires_pickaxe(self) -> bool {
        definition(self).is_some_and(|d| d.requires_pickaxe)
    }

    pub fn light_level(self) -> u8 {
        definition(self).map(|d| d.light_level).unwrap_or(0)
    }

    pub fn name(self) -> String {
        definition(self)
            .map(|d| d.name)
            .unwrap_or_else(|| format!("Unknown block {}", self.0))
    }

    pub fn key(self) -> String {
        definition(self)
            .map(|d| d.key)
            .unwrap_or_else(|| format!("unknown_{}", self.0))
    }

    /// Base colour in sRGB `[r, g, b, a]`.
    #[inline]
    pub fn color(self) -> [f32; 4] {
        flags(self);
        let packed = COLORS[self.0 as usize].load(Ordering::Relaxed);
        [0, 8, 16, 24].map(|shift| ((packed >> shift) & 0xFF) as f32 / 255.0)
    }
}

impl fmt::Debug for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlockId({}:{})", self.0, self.key())
    }
}

/// Serialises tests that mutate the global registry.
#[cfg(test)]
pub(crate) static TEST_REGISTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_roundtrip() {
        for block in BlockId::BUILTIN {
            assert_eq!(BlockId::from_u8(block.as_u8()), Some(block));
            assert_eq!(by_key(&block.key()), Some(block));
        }
        assert_eq!(BlockId::from_u8(200), None);
    }

    #[test]
    fn properties() {
        assert!(!BlockId::Air.is_solid());
        assert!(!BlockId::Water.is_solid());
        assert!(BlockId::Stone.is_solid());
        assert!(BlockId::Glass.is_transparent());
        assert!(!BlockId::Stone.is_transparent());
        assert!(!BlockId::Bedrock.is_breakable());
        assert_eq!(BlockId::Stone.drop(), Some(BlockId::Cobblestone));
        assert_eq!(BlockId::Grass.drop(), Some(BlockId::Dirt));
        assert_eq!(BlockId::Planks.drop(), Some(BlockId::Planks));
        assert_eq!(BlockId::Glass.drop(), None);
        assert!(BlockId::Water.is_replaceable());
        assert!(BlockId::Stone.requires_pickaxe());
        assert_eq!(BlockId::CraftingTable.name(), "Crafting Table");
        let c = BlockId::Grass.color();
        assert!((c[0] - 0.36).abs() < 0.01 && c[3] == 1.0);
    }

    #[test]
    fn custom_blocks_register_and_reset() {
        let _guard = TEST_REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_custom();
        let def = BlockDef {
            light_level: 10,
            ..BlockDef::opaque("test_glow", "Glow", [1.0, 1.0, 0.0, 1.0])
        };
        let id = register(def.clone()).unwrap();
        assert!(id.is_custom() && id.is_solid() && id.has_own_material());
        assert_eq!(register(def).unwrap(), id, "re-registering keeps the id");
        assert_eq!(by_key("test_glow"), Some(id));
        assert_eq!(id.name(), "Glow");
        assert_eq!(
            register(BlockDef::opaque("stone", "Fake", [0.0; 4])),
            Err(RegistryError::DuplicateKey)
        );
        assert_eq!(
            register(BlockDef::opaque("Bad Key", "x", [0.0; 4])),
            Err(RegistryError::InvalidKey)
        );
        assert!(custom_blocks().iter().any(|(b, _)| *b == id));
        set_textured(BlockId::Bedrock, true);
        assert!(BlockId::Bedrock.has_own_material());
        reset_custom();
        assert!(!id.is_registered());
        assert!(!BlockId::Bedrock.has_own_material());
        assert!(id.is_transparent(), "unknown ids never hide faces");
    }
}
