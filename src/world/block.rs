//! Block definitions and their static properties.

/// A block type. Stored as one byte per voxel inside chunks.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub enum BlockId {
    #[default]
    Air = 0,
    Grass = 1,
    Dirt = 2,
    Stone = 3,
    Sand = 4,
    Water = 5,
    Wood = 6,
    Leaves = 7,
    Planks = 8,
    Cobblestone = 9,
    Bedrock = 10,
    CraftingTable = 11,
    Glass = 12,
}

impl BlockId {
    /// Every block, in id order.
    pub const ALL: [BlockId; 13] = [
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
    ];

    /// Converts a raw byte (e.g. from the network) into a block id.
    pub fn from_u8(value: u8) -> Option<BlockId> {
        Self::ALL.get(value as usize).copied()
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    /// Whether the block takes part in collisions.
    pub fn is_solid(self) -> bool {
        !matches!(self, BlockId::Air | BlockId::Water)
    }

    /// Whether neighbouring faces should be drawn through this block.
    pub fn is_transparent(self) -> bool {
        matches!(self, BlockId::Air | BlockId::Water | BlockId::Glass)
    }

    /// Whether the block is rendered in the alpha-blended pass.
    pub fn is_translucent(self) -> bool {
        matches!(self, BlockId::Water | BlockId::Glass)
    }

    /// Whether the block is drawn at all.
    pub fn is_visible(self) -> bool {
        self != BlockId::Air
    }

    /// Whether a player can break this block.
    pub fn is_breakable(self) -> bool {
        !matches!(self, BlockId::Air | BlockId::Water | BlockId::Bedrock)
    }

    /// Whether a player may place a block into a cell containing `self`.
    pub fn is_replaceable(self) -> bool {
        matches!(self, BlockId::Air | BlockId::Water)
    }

    /// The block obtained when this block is broken.
    pub fn drop(self) -> Option<BlockId> {
        match self {
            BlockId::Air | BlockId::Water | BlockId::Bedrock | BlockId::Glass => None,
            BlockId::Grass => Some(BlockId::Dirt),
            BlockId::Stone => Some(BlockId::Cobblestone),
            other => Some(other),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            BlockId::Air => "Air",
            BlockId::Grass => "Grass",
            BlockId::Dirt => "Dirt",
            BlockId::Stone => "Stone",
            BlockId::Sand => "Sand",
            BlockId::Water => "Water",
            BlockId::Wood => "Wood",
            BlockId::Leaves => "Leaves",
            BlockId::Planks => "Planks",
            BlockId::Cobblestone => "Cobblestone",
            BlockId::Bedrock => "Bedrock",
            BlockId::CraftingTable => "Crafting Table",
            BlockId::Glass => "Glass",
        }
    }

    /// Base colour in sRGB `[r, g, b, a]`, used for vertex colours and UI.
    pub fn color(self) -> [f32; 4] {
        match self {
            BlockId::Air => [0.0, 0.0, 0.0, 0.0],
            BlockId::Grass => [0.36, 0.66, 0.24, 1.0],
            BlockId::Dirt => [0.53, 0.38, 0.25, 1.0],
            BlockId::Stone => [0.50, 0.50, 0.52, 1.0],
            BlockId::Sand => [0.86, 0.81, 0.58, 1.0],
            BlockId::Water => [0.20, 0.42, 0.85, 0.65],
            BlockId::Wood => [0.42, 0.30, 0.17, 1.0],
            BlockId::Leaves => [0.22, 0.50, 0.16, 1.0],
            BlockId::Planks => [0.74, 0.58, 0.36, 1.0],
            BlockId::Cobblestone => [0.40, 0.40, 0.40, 1.0],
            BlockId::Bedrock => [0.15, 0.15, 0.15, 1.0],
            BlockId::CraftingTable => [0.60, 0.42, 0.24, 1.0],
            BlockId::Glass => [0.80, 0.92, 0.96, 0.35],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_roundtrip() {
        for block in BlockId::ALL {
            assert_eq!(BlockId::from_u8(block.as_u8()), Some(block));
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
        assert!(BlockId::Water.is_replaceable());
    }
}
