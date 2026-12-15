//! Seeded Perlin-noise terrain generation.

use super::block::BlockId;
use super::chunk::{Chunk, ChunkPos, CHUNK_HEIGHT, CHUNK_SIZE};
use bevy::math::IVec3;
use noise::{NoiseFn, Perlin};

pub const SEA_LEVEL: i32 = 62;
pub const BASE_HEIGHT: f64 = 64.0;

/// Deterministic terrain generator. The same seed always yields the same world,
/// which is what lets multiplayer clients generate terrain locally.
#[derive(Clone)]
pub struct TerrainGenerator {
    seed: u32,
    height_noise: Perlin,
    detail_noise: Perlin,
}

impl TerrainGenerator {
    pub fn new(seed: u32) -> Self {
        TerrainGenerator {
            seed,
            height_noise: Perlin::new(seed),
            detail_noise: Perlin::new(seed.wrapping_add(0x9E37_79B9)),
        }
    }

    pub fn seed(&self) -> u32 {
        self.seed
    }

    /// Fractal Brownian motion: four octaves of Perlin noise in roughly [-1, 1].
    fn fbm(&self, x: f64, z: f64) -> f64 {
        let mut amplitude = 1.0;
        let mut frequency = 1.0 / 96.0;
        let mut total = 0.0;
        let mut norm = 0.0;
        for _ in 0..4 {
            total += self.height_noise.get([x * frequency, z * frequency]) * amplitude;
            norm += amplitude;
            amplitude *= 0.5;
            frequency *= 2.0;
        }
        total / norm
    }

    /// Surface height (y of the top solid block) at a world column.
    pub fn height_at(&self, x: i32, z: i32) -> i32 {
        let (xf, zf) = (x as f64, z as f64);
        // A low-frequency "mountainness" factor stretches some regions vertically.
        let roughness = (self.detail_noise.get([xf / 300.0, zf / 300.0]) + 1.0) * 0.5;
        let amplitude = 10.0 + roughness * 30.0;
        let h = BASE_HEIGHT + self.fbm(xf, zf) * amplitude;
        (h.round() as i32).clamp(1, CHUNK_HEIGHT - 20)
    }

    /// Cheap deterministic hash for feature placement.
    fn hash(&self, x: i32, z: i32) -> u32 {
        let mut h = self.seed ^ 0x2545_F491;
        h ^= (x as u32).wrapping_mul(0x27D4_EB2D);
        h = h.rotate_left(13).wrapping_mul(0x1656_67B1);
        h ^= (z as u32).wrapping_mul(0x85EB_CA6B);
        h ^= h >> 15;
        h = h.wrapping_mul(0xC2B2_AE35);
        h ^ (h >> 16)
    }

    /// Whether a tree trunk starts on top of the given column.
    pub fn has_tree(&self, x: i32, z: i32) -> bool {
        let height = self.height_at(x, z);
        height > SEA_LEVEL + 1 && self.hash(x, z).is_multiple_of(97)
    }

    /// Generates a full chunk.
    pub fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos);
        let origin = pos.origin();
        let mut heights = [[0i32; CHUNK_SIZE as usize]; CHUNK_SIZE as usize];

        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let height = self.height_at(origin.x + lx, origin.z + lz);
                heights[lz as usize][lx as usize] = height;
                let beach = height <= SEA_LEVEL + 1;
                for y in 0..=height.max(SEA_LEVEL) {
                    let block = if y == 0 {
                        BlockId::Bedrock
                    } else if y > height {
                        BlockId::Water
                    } else if y < height - 3 {
                        BlockId::Stone
                    } else if beach {
                        BlockId::Sand
                    } else if y == height {
                        BlockId::Grass
                    } else {
                        BlockId::Dirt
                    };
                    chunk.set(IVec3::new(lx, y, lz), block);
                }
            }
        }

        // Trees are kept 2 blocks away from chunk edges so they never straddle
        // a chunk border; this keeps generation chunk-local and deterministic.
        for lz in 2..CHUNK_SIZE - 2 {
            for lx in 2..CHUNK_SIZE - 2 {
                if self.has_tree(origin.x + lx, origin.z + lz) {
                    let base = heights[lz as usize][lx as usize] + 1;
                    place_tree(&mut chunk, IVec3::new(lx, base, lz));
                }
            }
        }
        chunk
    }
}

fn place_tree(chunk: &mut Chunk, base: IVec3) {
    const TRUNK: i32 = 5;
    for dy in -2..=1 {
        let radius: i32 = if dy >= 0 { 1 } else { 2 };
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                if radius == 2 && dx.abs() == 2 && dz.abs() == 2 {
                    continue;
                }
                let p = base + IVec3::new(dx, TRUNK + dy, dz);
                if chunk.get(p) == BlockId::Air {
                    chunk.set(p, BlockId::Leaves);
                }
            }
        }
    }
    chunk.set(base + IVec3::new(0, TRUNK + 2, 0), BlockId::Leaves);
    for dy in 0..TRUNK {
        chunk.set(base + IVec3::new(0, dy, 0), BlockId::Wood);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_for_same_seed() {
        let a = TerrainGenerator::new(42);
        let b = TerrainGenerator::new(42);
        for (x, z) in [(0, 0), (100, -37), (-512, 999)] {
            assert_eq!(a.height_at(x, z), b.height_at(x, z));
        }
        let ca = a.generate_chunk(ChunkPos::new(3, -2));
        let cb = b.generate_chunk(ChunkPos::new(3, -2));
        for y in 0..CHUNK_HEIGHT {
            for i in 0..CHUNK_SIZE {
                let p = IVec3::new(i, y, (i * 7) % CHUNK_SIZE);
                assert_eq!(ca.get(p), cb.get(p));
            }
        }
    }

    #[test]
    fn different_seeds_differ() {
        let a = TerrainGenerator::new(1);
        let b = TerrainGenerator::new(2);
        let differs = (0..64).any(|i| a.height_at(i * 13, i * 5) != b.height_at(i * 13, i * 5));
        assert!(differs);
    }

    #[test]
    fn heights_in_range_and_layers_correct() {
        let gen = TerrainGenerator::new(7);
        let chunk = gen.generate_chunk(ChunkPos::new(0, 0));
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                assert_eq!(chunk.get(IVec3::new(x, 0, z)), BlockId::Bedrock);
                let h = gen.height_at(x, z);
                assert!((1..CHUNK_HEIGHT).contains(&h));
                assert_ne!(chunk.get(IVec3::new(x, h, z)), BlockId::Air);
                assert!(chunk.get(IVec3::new(x, h, z)).is_solid());
                if h > 5 {
                    assert_eq!(chunk.get(IVec3::new(x, 1, z)), BlockId::Stone);
                }
                if h < SEA_LEVEL {
                    assert_eq!(chunk.get(IVec3::new(x, SEA_LEVEL, z)), BlockId::Water);
                }
            }
        }
    }

    #[test]
    fn terrain_is_varied() {
        let gen = TerrainGenerator::new(12345);
        let heights: Vec<i32> = (0..200).map(|i| gen.height_at(i * 4, -i * 3)).collect();
        let min = *heights.iter().min().unwrap();
        let max = *heights.iter().max().unwrap();
        assert!(max - min >= 4, "terrain should not be flat: {min}..{max}");
    }

    #[test]
    fn trees_eventually_spawn() {
        let gen = TerrainGenerator::new(99);
        let wood = (0..16)
            .flat_map(|cx| (0..4).map(move |cz| ChunkPos::new(cx, cz)))
            .map(|p| gen.generate_chunk(p))
            .any(|c| {
                (0..CHUNK_HEIGHT).any(|y| {
                    (0..CHUNK_SIZE).any(|x| {
                        (0..CHUNK_SIZE).any(|z| c.get(IVec3::new(x, y, z)) == BlockId::Wood)
                    })
                })
            });
        assert!(wood, "expected at least one tree in 64 chunks");
    }
}
