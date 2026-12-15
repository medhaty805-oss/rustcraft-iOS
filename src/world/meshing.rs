//! Greedy meshing: merges coplanar faces of the same block into large quads.

use super::block::BlockId;
use super::chunk::{Chunk, CHUNK_HEIGHT, CHUNK_SIZE};
use bevy::math::IVec3;
use std::collections::BTreeMap;

const DIMS: [i32; 3] = [CHUNK_SIZE, CHUNK_HEIGHT, CHUNK_SIZE];

/// Engine-agnostic mesh buffers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Linear-space RGBA vertex colours.
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

impl MeshData {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }

    /// Appends a quad. UVs are derived from the corner positions (one texture
    /// tile per block, upright on side faces) so a repeating texture tiles
    /// correctly across merged greedy quads.
    fn push_quad(
        &mut self,
        corners: [[f32; 3]; 4],
        normal: [f32; 3],
        axis: usize,
        color: [f32; 4],
    ) {
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(&corners);
        self.normals.extend_from_slice(&[normal; 4]);
        for c in corners {
            self.uvs.push(match axis {
                0 => [c[2], -c[1]],
                1 => [c[0], c[2]],
                _ => [c[0], -c[1]],
            });
        }
        self.colors.extend_from_slice(&[color; 4]);
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Geometry of a chunk: one vertex-coloured opaque mesh, one alpha-blended
/// mesh, and one mesh per block that has its own material (texture/light).
#[derive(Clone, Debug, Default)]
pub struct ChunkMeshes {
    pub opaque: MeshData,
    pub translucent: MeshData,
    pub per_block: BTreeMap<BlockId, MeshData>,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn face_shade(axis: usize, positive: bool) -> f32 {
    match (axis, positive) {
        (1, true) => 1.0,
        (1, false) => 0.55,
        (0, _) => 0.82,
        _ => 0.72,
    }
}

/// Vertex colour of a block face, with a little directional shading baked in so
/// shapes stay readable at night when the sun contributes nothing. Blocks with
/// their own material only get the shading (the material supplies colour).
fn face_color(block: BlockId, axis: usize, positive: bool) -> [f32; 4] {
    let shade = face_shade(axis, positive);
    if block.has_own_material() {
        return [shade, shade, shade, 1.0];
    }
    let [r, g, b, a] = block.color();
    [
        srgb_to_linear(r) * shade,
        srgb_to_linear(g) * shade,
        srgb_to_linear(b) * shade,
        a,
    ]
}

/// Whether the face of `block` adjacent to `neighbor` should be drawn.
#[inline]
fn face_visible(block: BlockId, neighbor: BlockId) -> bool {
    block.is_visible() && neighbor.is_transparent() && neighbor != block
}

/// Builds greedy meshes for a chunk.
///
/// `outside` is queried with chunk-local coordinates that fall outside the
/// chunk (x or z of -1 / 16, y of -1 / 256) so faces on chunk borders can be
/// culled against neighbouring chunks. Return `BlockId::Air` to always draw.
pub fn greedy_mesh(chunk: &Chunk, outside: impl Fn(IVec3) -> BlockId) -> ChunkMeshes {
    let sample = |p: IVec3| {
        if Chunk::in_bounds(p) {
            chunk.get(p)
        } else if p.y < 0 || p.y >= CHUNK_HEIGHT {
            BlockId::Air
        } else {
            outside(p)
        }
    };

    let mut meshes = ChunkMeshes::default();
    let mut mask: Vec<Option<BlockId>> = Vec::new();

    for axis in 0..3 {
        let u = (axis + 1) % 3;
        let v = (axis + 2) % 3;
        let (du_len, dv_len) = (DIMS[u] as usize, DIMS[v] as usize);
        mask.clear();
        mask.resize(du_len * dv_len, None);

        for positive in [true, false] {
            let mut step = IVec3::ZERO;
            step[axis] = if positive { 1 } else { -1 };

            for slice in 0..DIMS[axis] {
                // 1. Build the visibility mask for this slice.
                let mut any = false;
                for j in 0..dv_len {
                    for i in 0..du_len {
                        let mut p = IVec3::ZERO;
                        p[axis] = slice;
                        p[u] = i as i32;
                        p[v] = j as i32;
                        let block = chunk.get(p);
                        let cell = if face_visible(block, sample(p + step)) {
                            any = true;
                            Some(block)
                        } else {
                            None
                        };
                        mask[j * du_len + i] = cell;
                    }
                }
                if !any {
                    continue;
                }

                // 2. Greedily merge the mask into rectangles.
                for j in 0..dv_len {
                    let mut i = 0;
                    while i < du_len {
                        let Some(block) = mask[j * du_len + i] else {
                            i += 1;
                            continue;
                        };
                        let mut width = 1;
                        while i + width < du_len && mask[j * du_len + i + width] == Some(block) {
                            width += 1;
                        }
                        let mut height = 1;
                        'grow: while j + height < dv_len {
                            for k in 0..width {
                                if mask[(j + height) * du_len + i + k] != Some(block) {
                                    break 'grow;
                                }
                            }
                            height += 1;
                        }
                        for h in 0..height {
                            for k in 0..width {
                                mask[(j + h) * du_len + i + k] = None;
                            }
                        }

                        let plane = if positive { slice + 1 } else { slice } as f32;
                        let mut base = [0.0f32; 3];
                        base[axis] = plane;
                        base[u] = i as f32;
                        base[v] = j as f32;
                        let mut du = [0.0f32; 3];
                        du[u] = width as f32;
                        let mut dv = [0.0f32; 3];
                        dv[v] = height as f32;
                        let add =
                            |a: [f32; 3], b: [f32; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
                        let c0 = base;
                        let c1 = add(base, du);
                        let c2 = add(add(base, du), dv);
                        let c3 = add(base, dv);
                        // u × v points along +axis, so this order is CCW seen from +axis.
                        let corners = if positive {
                            [c0, c1, c2, c3]
                        } else {
                            [c0, c3, c2, c1]
                        };
                        let mut normal = [0.0f32; 3];
                        normal[axis] = if positive { 1.0 } else { -1.0 };
                        let target = if block.has_own_material() {
                            meshes.per_block.entry(block).or_default()
                        } else if block.is_translucent() {
                            &mut meshes.translucent
                        } else {
                            &mut meshes.opaque
                        };
                        target.push_quad(corners, normal, axis, face_color(block, axis, positive));
                        i += width;
                    }
                }
            }
        }
    }
    meshes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::chunk::ChunkPos;

    fn air(_: IVec3) -> BlockId {
        BlockId::Air
    }

    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    #[test]
    fn empty_chunk_has_no_geometry() {
        let chunk = Chunk::new(ChunkPos::default());
        let m = greedy_mesh(&chunk, air);
        assert!(m.opaque.is_empty() && m.translucent.is_empty());
    }

    #[test]
    fn single_block_is_six_quads() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(3, 10, 4), BlockId::Stone);
        let m = greedy_mesh(&chunk, air);
        assert_eq!(m.opaque.quad_count(), 6);
        assert_eq!(m.opaque.positions.len(), 24);
        assert_eq!(m.opaque.indices.len(), 36);
        assert_eq!(m.opaque.colors.len(), 24);
        assert!(m.translucent.is_empty());
    }

    #[test]
    fn full_layer_merges_to_six_quads() {
        let mut chunk = Chunk::new(ChunkPos::default());
        for x in 0..CHUNK_SIZE {
            for z in 0..CHUNK_SIZE {
                chunk.set(IVec3::new(x, 0, z), BlockId::Dirt);
            }
        }
        let m = greedy_mesh(&chunk, air);
        assert_eq!(m.opaque.quad_count(), 6);
    }

    #[test]
    fn different_blocks_do_not_merge() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(0, 0, 0), BlockId::Stone);
        chunk.set(IVec3::new(1, 0, 0), BlockId::Dirt);
        let m = greedy_mesh(&chunk, air);
        // 4 long sides each split in two + 2 end caps; the shared face is hidden.
        assert_eq!(m.opaque.quad_count(), 10);
    }

    #[test]
    fn neighbours_cull_border_faces() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(0, 5, 0), BlockId::Stone);
        let m = greedy_mesh(&chunk, |_| BlockId::Stone);
        // -X and -Z faces touch solid neighbouring chunks.
        assert_eq!(m.opaque.quad_count(), 4);
    }

    #[test]
    fn water_goes_to_translucent_pass() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(5, 5, 5), BlockId::Water);
        chunk.set(IVec3::new(5, 4, 5), BlockId::Stone);
        let m = greedy_mesh(&chunk, air);
        // Water: 5 faces (bottom sits on stone). Stone: 6 faces (top borders water).
        assert_eq!(m.translucent.quad_count(), 5);
        assert_eq!(m.opaque.quad_count(), 6);
    }

    #[test]
    fn winding_matches_normals() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(1, 1, 1), BlockId::Sand);
        let m = greedy_mesh(&chunk, air);
        for q in 0..m.opaque.quad_count() {
            let i = &m.opaque.indices[q * 6..q * 6 + 3];
            let p = |k: usize| m.opaque.positions[i[k] as usize];
            let (a, b, c) = (p(0), p(1), p(2));
            let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = cross(e1, e2);
            let expected = m.opaque.normals[i[0] as usize];
            let dot = n[0] * expected[0] + n[1] * expected[1] + n[2] * expected[2];
            assert!(dot > 0.0, "quad {q} is wound against its normal");
        }
    }

    #[test]
    fn own_material_blocks_get_their_own_mesh() {
        let _guard = crate::world::block::TEST_REGISTRY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::world::block::reset_custom();
        let glow = crate::world::block::register(crate::world::block::BlockDef {
            light_level: 12,
            ..crate::world::block::BlockDef::opaque("mesh_test_glow", "Glow", [1.0; 4])
        })
        .unwrap();
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(2, 2, 2), glow);
        chunk.set(IVec3::new(3, 2, 2), BlockId::Stone);
        let m = greedy_mesh(&chunk, air);
        assert_eq!(m.per_block.get(&glow).map(|d| d.quad_count()), Some(5));
        assert_eq!(m.opaque.quad_count(), 5);
        // Side-face UVs are world aligned: one unit per block.
        let d = &m.per_block[&glow];
        let us: Vec<f32> = d.uvs.iter().map(|uv| uv[0]).collect();
        assert!(us.iter().all(|u| u.fract() == 0.0));
        crate::world::block::reset_custom();
    }

    #[test]
    fn generated_chunk_meshes() {
        let gen = crate::world::generation::TerrainGenerator::new(3);
        let chunk = gen.generate_chunk(ChunkPos::new(0, 0));
        let m = greedy_mesh(&chunk, air);
        assert!(m.opaque.quad_count() > 6);
        assert_eq!(m.opaque.positions.len(), m.opaque.quad_count() * 4);
        assert!(m
            .opaque
            .indices
            .iter()
            .all(|&i| (i as usize) < m.opaque.positions.len()));
    }
}
