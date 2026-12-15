//! Voxel traversal (Amanatides & Woo DDA) for block picking.

use super::block::BlockId;
use bevy::math::{IVec3, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// The block that was hit.
    pub block_pos: IVec3,
    /// Unit normal of the face that was entered (where a new block would go).
    pub normal: IVec3,
    pub block: BlockId,
    pub distance: f32,
}

impl RayHit {
    /// Cell adjacent to the hit face, used for block placement.
    pub fn place_pos(&self) -> IVec3 {
        self.block_pos + self.normal
    }
}

/// Casts a ray and returns the first block for which `hit` returns true.
pub fn raycast(
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
    get_block: impl Fn(IVec3) -> BlockId,
    hit: impl Fn(BlockId) -> bool,
) -> Option<RayHit> {
    let dir = direction.normalize_or_zero();
    if dir == Vec3::ZERO {
        return None;
    }
    let mut cell = origin.floor().as_ivec3();
    let step = IVec3::new(
        dir.x.signum() as i32,
        dir.y.signum() as i32,
        dir.z.signum() as i32,
    );
    let t_delta = Vec3::new(
        if dir.x != 0.0 {
            (1.0 / dir.x).abs()
        } else {
            f32::INFINITY
        },
        if dir.y != 0.0 {
            (1.0 / dir.y).abs()
        } else {
            f32::INFINITY
        },
        if dir.z != 0.0 {
            (1.0 / dir.z).abs()
        } else {
            f32::INFINITY
        },
    );
    let boundary = |o: f32, c: i32, d: f32| -> f32 {
        if d > 0.0 {
            ((c as f32 + 1.0) - o) / d
        } else if d < 0.0 {
            (o - c as f32) / -d
        } else {
            f32::INFINITY
        }
    };
    let mut t_max = Vec3::new(
        boundary(origin.x, cell.x, dir.x),
        boundary(origin.y, cell.y, dir.y),
        boundary(origin.z, cell.z, dir.z),
    );
    let mut normal = IVec3::ZERO;
    let mut distance = 0.0;

    loop {
        let block = get_block(cell);
        if hit(block) {
            return Some(RayHit {
                block_pos: cell,
                normal,
                block,
                distance,
            });
        }
        if t_max.x < t_max.y && t_max.x < t_max.z {
            distance = t_max.x;
            t_max.x += t_delta.x;
            cell.x += step.x;
            normal = IVec3::new(-step.x, 0, 0);
        } else if t_max.y < t_max.z {
            distance = t_max.y;
            t_max.y += t_delta.y;
            cell.y += step.y;
            normal = IVec3::new(0, -step.y, 0);
        } else {
            distance = t_max.z;
            t_max.z += t_delta.z;
            cell.z += step.z;
            normal = IVec3::new(0, 0, -step.z);
        }
        if distance > max_distance {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor_world(p: IVec3) -> BlockId {
        if p.y <= 0 {
            BlockId::Stone
        } else {
            BlockId::Air
        }
    }

    #[test]
    fn hits_floor_below() {
        let hit = raycast(
            Vec3::new(0.5, 3.5, 0.5),
            Vec3::NEG_Y,
            10.0,
            floor_world,
            |b| b.is_solid(),
        )
        .unwrap();
        assert_eq!(hit.block_pos, IVec3::new(0, 0, 0));
        assert_eq!(hit.normal, IVec3::Y);
        assert_eq!(hit.place_pos(), IVec3::new(0, 1, 0));
        assert!((hit.distance - 2.5).abs() < 1e-4);
    }

    #[test]
    fn hits_wall_from_negative_side() {
        let world = |p: IVec3| {
            if p.x == 5 {
                BlockId::Dirt
            } else {
                BlockId::Air
            }
        };
        let hit = raycast(Vec3::new(0.5, 0.5, 0.5), Vec3::X, 10.0, world, |b| {
            b.is_solid()
        })
        .unwrap();
        assert_eq!(hit.block_pos.x, 5);
        assert_eq!(hit.normal, IVec3::NEG_X);
        assert_eq!(hit.place_pos().x, 4);
    }

    #[test]
    fn respects_max_distance_and_zero_direction() {
        assert!(raycast(
            Vec3::new(0.5, 50.0, 0.5),
            Vec3::NEG_Y,
            5.0,
            floor_world,
            |b| b.is_solid()
        )
        .is_none());
        assert!(raycast(Vec3::ZERO, Vec3::ZERO, 5.0, floor_world, |b| b.is_solid()).is_none());
    }

    #[test]
    fn diagonal_ray() {
        let hit = raycast(
            Vec3::new(0.5, 4.5, 0.5),
            Vec3::new(1.0, -1.0, 1.0),
            20.0,
            floor_world,
            |b| b.is_solid(),
        )
        .unwrap();
        assert_eq!(hit.block_pos.y, 0);
        assert_eq!(hit.normal, IVec3::Y);
    }
}
