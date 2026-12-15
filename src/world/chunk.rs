//! Fixed-size 16×256×16 voxel chunks.

use super::block::BlockId;
use bevy::math::{IVec2, IVec3};

pub const CHUNK_SIZE: i32 = 16;
pub const CHUNK_HEIGHT: i32 = 256;
pub const CHUNK_VOLUME: usize = (CHUNK_SIZE * CHUNK_HEIGHT * CHUNK_SIZE) as usize;

/// Horizontal chunk coordinate (x, z) in chunk units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ChunkPos(pub IVec2);

impl ChunkPos {
    pub const fn new(x: i32, z: i32) -> Self {
        ChunkPos(IVec2::new(x, z))
    }

    /// The chunk containing the given world block coordinate.
    pub fn from_block(block: IVec3) -> Self {
        ChunkPos::new(
            block.x.div_euclid(CHUNK_SIZE),
            block.z.div_euclid(CHUNK_SIZE),
        )
    }

    /// World coordinate of the chunk's (0, 0, 0) block.
    pub fn origin(self) -> IVec3 {
        IVec3::new(self.0.x * CHUNK_SIZE, 0, self.0.y * CHUNK_SIZE)
    }

    /// Converts a world block coordinate into chunk-local coordinates.
    pub fn local(block: IVec3) -> IVec3 {
        IVec3::new(
            block.x.rem_euclid(CHUNK_SIZE),
            block.y,
            block.z.rem_euclid(CHUNK_SIZE),
        )
    }
}

/// A column of voxels.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub pos: ChunkPos,
    blocks: Box<[BlockId]>,
}

impl Chunk {
    /// Creates an all-air chunk.
    pub fn new(pos: ChunkPos) -> Self {
        Chunk {
            pos,
            blocks: vec![BlockId::Air; CHUNK_VOLUME].into_boxed_slice(),
        }
    }

    #[inline]
    pub fn in_bounds(local: IVec3) -> bool {
        (0..CHUNK_SIZE).contains(&local.x)
            && (0..CHUNK_HEIGHT).contains(&local.y)
            && (0..CHUNK_SIZE).contains(&local.z)
    }

    #[inline]
    fn index(local: IVec3) -> usize {
        (local.y * CHUNK_SIZE * CHUNK_SIZE + local.z * CHUNK_SIZE + local.x) as usize
    }

    /// Returns the block at a local coordinate, or `Air` when out of bounds.
    #[inline]
    pub fn get(&self, local: IVec3) -> BlockId {
        if Self::in_bounds(local) {
            self.blocks[Self::index(local)]
        } else {
            BlockId::Air
        }
    }

    /// Sets the block at a local coordinate. Returns false when out of bounds.
    #[inline]
    pub fn set(&mut self, local: IVec3, block: BlockId) -> bool {
        if Self::in_bounds(local) {
            self.blocks[Self::index(local)] = block;
            true
        } else {
            false
        }
    }

    /// Y of the highest non-air block in a column, if any.
    pub fn top_block_y(&self, x: i32, z: i32) -> Option<i32> {
        (0..CHUNK_HEIGHT)
            .rev()
            .find(|&y| self.get(IVec3::new(x, y, z)) != BlockId::Air)
    }

    /// Number of non-air voxels.
    pub fn solid_count(&self) -> usize {
        self.blocks.iter().filter(|b| **b != BlockId::Air).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_pos_from_negative_blocks() {
        assert_eq!(
            ChunkPos::from_block(IVec3::new(-1, 5, -16)),
            ChunkPos::new(-1, -1)
        );
        assert_eq!(
            ChunkPos::from_block(IVec3::new(15, 5, 16)),
            ChunkPos::new(0, 1)
        );
        assert_eq!(
            ChunkPos::local(IVec3::new(-1, 7, -17)),
            IVec3::new(15, 7, 15)
        );
        assert_eq!(ChunkPos::new(2, -3).origin(), IVec3::new(32, 0, -48));
    }

    #[test]
    fn get_set_bounds() {
        let mut chunk = Chunk::new(ChunkPos::default());
        assert_eq!(CHUNK_VOLUME, 65_536);
        assert!(chunk.set(IVec3::new(15, 255, 15), BlockId::Stone));
        assert_eq!(chunk.get(IVec3::new(15, 255, 15)), BlockId::Stone);
        assert!(!chunk.set(IVec3::new(16, 0, 0), BlockId::Stone));
        assert!(!chunk.set(IVec3::new(0, 256, 0), BlockId::Stone));
        assert_eq!(chunk.get(IVec3::new(0, -1, 0)), BlockId::Air);
        assert_eq!(chunk.top_block_y(15, 15), Some(255));
        assert_eq!(chunk.top_block_y(0, 0), None);
        assert_eq!(chunk.solid_count(), 1);
    }
}
