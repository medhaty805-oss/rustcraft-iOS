//! Axis-aligned bounding box physics against the voxel grid.

use bevy::math::{IVec3, Vec2, Vec3};

pub const GRAVITY: f32 = 28.0;
pub const JUMP_SPEED: f32 = 8.5;
pub const TERMINAL_VELOCITY: f32 = 60.0;
pub const WALK_SPEED: f32 = 4.6;
pub const PLAYER_WIDTH: f32 = 0.6;
pub const PLAYER_HEIGHT: f32 = 1.8;
pub const EYE_HEIGHT: f32 = 1.62;
const EPSILON: f32 = 1e-3;
/// Largest distance moved per collision sub-step, preventing tunnelling.
const MAX_STEP: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Aabb { min, max }
    }

    /// Box standing on `feet` with the given width (x/z) and height.
    pub fn from_feet(feet: Vec3, width: f32, height: f32) -> Self {
        let h = width * 0.5;
        Aabb {
            min: Vec3::new(feet.x - h, feet.y, feet.z - h),
            max: Vec3::new(feet.x + h, feet.y + height, feet.z + h),
        }
    }

    /// The player's collision box.
    pub fn player(feet: Vec3) -> Self {
        Self::from_feet(feet, PLAYER_WIDTH, PLAYER_HEIGHT)
    }

    pub fn of_block(block: IVec3) -> Self {
        let min = block.as_vec3();
        Aabb::new(min, min + Vec3::ONE)
    }

    pub fn intersects(&self, other: &Aabb) -> bool {
        self.min.x < other.max.x
            && self.max.x > other.min.x
            && self.min.y < other.max.y
            && self.max.y > other.min.y
            && self.min.z < other.max.z
            && self.max.z > other.min.z
    }

    pub fn translated(&self, offset: Vec3) -> Aabb {
        Aabb::new(self.min + offset, self.max + offset)
    }

    /// Integer coordinates of every block cell the box overlaps.
    pub fn overlapping_blocks(&self) -> impl Iterator<Item = IVec3> {
        let min = self.min.floor().as_ivec3();
        let max = (self.max - Vec3::splat(EPSILON * 0.1)).floor().as_ivec3();
        (min.y..=max.y).flat_map(move |y| {
            (min.z..=max.z).flat_map(move |z| (min.x..=max.x).map(move |x| IVec3::new(x, y, z)))
        })
    }

    pub fn collides(&self, is_solid: &impl Fn(IVec3) -> bool) -> bool {
        self.overlapping_blocks().any(is_solid)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveResult {
    pub position: Vec3,
    pub hit_x: bool,
    pub hit_y: bool,
    pub hit_z: bool,
}

/// Moves a box of `size` (width, height) with feet at `feet` by `delta`,
/// resolving collisions one axis at a time (Y first, then X, then Z).
pub fn move_and_collide(
    feet: Vec3,
    width: f32,
    height: f32,
    delta: Vec3,
    is_solid: impl Fn(IVec3) -> bool,
) -> MoveResult {
    let steps = (delta.abs().max_element() / MAX_STEP).ceil().max(1.0) as usize;
    let step = delta / steps as f32;
    let mut result = MoveResult {
        position: feet,
        ..Default::default()
    };
    for _ in 0..steps {
        for axis in [1usize, 0, 2] {
            let amount = if match axis {
                0 => result.hit_x,
                1 => result.hit_y,
                _ => result.hit_z,
            } {
                0.0
            } else {
                step[axis]
            };
            if amount == 0.0 {
                continue;
            }
            let mut offset = Vec3::ZERO;
            offset[axis] = amount;
            let moved = Aabb::from_feet(result.position + offset, width, height);
            if !moved.collides(&is_solid) {
                result.position += offset;
                continue;
            }
            // Snap flush against the obstacle.
            let current = Aabb::from_feet(result.position, width, height);
            let snapped = if amount > 0.0 {
                let limit = moved
                    .overlapping_blocks()
                    .filter(|b| is_solid(*b))
                    .map(|b| b[axis] as f32)
                    .fold(f32::INFINITY, f32::min);
                (limit - current.max[axis] - EPSILON).max(0.0)
            } else {
                let limit = moved
                    .overlapping_blocks()
                    .filter(|b| is_solid(*b))
                    .map(|b| b[axis] as f32 + 1.0)
                    .fold(f32::NEG_INFINITY, f32::max);
                (limit - current.min[axis] + EPSILON).min(0.0)
            };
            result.position[axis] += snapped;
            match axis {
                0 => result.hit_x = true,
                1 => result.hit_y = true,
                _ => result.hit_z = true,
            }
        }
    }
    result
}

/// Dynamic state of a physics-driven body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Body {
    pub velocity: Vec3,
    pub on_ground: bool,
}

/// Advances a player body one tick.
///
/// `wish` is the desired horizontal direction in world space (x, z), with a
/// length in [0, 1].
pub fn step_player(
    body: &mut Body,
    feet: Vec3,
    wish: Vec2,
    jump: bool,
    dt: f32,
    is_solid: impl Fn(IVec3) -> bool,
) -> Vec3 {
    step_player_tuned(body, feet, wish, jump, dt, Tuning::default(), is_solid)
}

/// Movement multipliers (mods and potions-style effects).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub speed: f32,
    pub jump: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            speed: 1.0,
            jump: 1.0,
        }
    }
}

/// [`step_player`] with speed/jump multipliers.
pub fn step_player_tuned(
    body: &mut Body,
    feet: Vec3,
    wish: Vec2,
    jump: bool,
    dt: f32,
    tuning: Tuning,
    is_solid: impl Fn(IVec3) -> bool,
) -> Vec3 {
    let wish = wish.clamp_length_max(1.0) * WALK_SPEED * tuning.speed.clamp(0.0, 10.0);
    // Snappy on the ground, floaty in the air.
    let control = if body.on_ground { 18.0 } else { 4.0 };
    let blend = (control * dt).min(1.0);
    body.velocity.x += (wish.x - body.velocity.x) * blend;
    body.velocity.z += (wish.y - body.velocity.z) * blend;
    if jump && body.on_ground {
        body.velocity.y = JUMP_SPEED * tuning.jump.clamp(0.0, 5.0).sqrt();
    }
    body.velocity.y = (body.velocity.y - GRAVITY * dt).max(-TERMINAL_VELOCITY);

    let result = move_and_collide(
        feet,
        PLAYER_WIDTH,
        PLAYER_HEIGHT,
        body.velocity * dt,
        is_solid,
    );
    body.on_ground = result.hit_y && body.velocity.y < 0.0;
    if result.hit_y {
        body.velocity.y = 0.0;
    }
    if result.hit_x {
        body.velocity.x = 0.0;
    }
    if result.hit_z {
        body.velocity.z = 0.0;
    }
    result.position
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ground(p: IVec3) -> bool {
        p.y < 10
    }

    #[test]
    fn aabb_intersection() {
        let a = Aabb::new(Vec3::ZERO, Vec3::ONE);
        assert!(a.intersects(&Aabb::new(Vec3::splat(0.5), Vec3::splat(1.5))));
        assert!(!a.intersects(&Aabb::new(
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 1.0)
        )));
        assert!(a.intersects(&Aabb::of_block(IVec3::ZERO)));
        assert_eq!(a.translated(Vec3::X).min, Vec3::X);
    }

    #[test]
    fn overlapping_blocks_of_player() {
        let blocks: Vec<IVec3> = Aabb::player(Vec3::new(0.5, 10.0, 0.5))
            .overlapping_blocks()
            .collect();
        // 0.6 wide box centred in a cell, 1.8 tall from y=10 → 1×2×1 cells.
        assert_eq!(blocks, vec![IVec3::new(0, 10, 0), IVec3::new(0, 11, 0)]);
        let wide: Vec<IVec3> = Aabb::player(Vec3::new(1.0, 10.0, 1.0))
            .overlapping_blocks()
            .collect();
        assert_eq!(wide.len(), 8);
    }

    #[test]
    fn lands_on_ground() {
        let mut body = Body::default();
        let mut feet = Vec3::new(0.5, 15.0, 0.5);
        for _ in 0..240 {
            feet = step_player(&mut body, feet, Vec2::ZERO, false, 1.0 / 60.0, ground);
        }
        assert!(body.on_ground);
        assert!((feet.y - 10.0).abs() < 0.01, "feet at {}", feet.y);
        assert_eq!(body.velocity.y, 0.0);
    }

    #[test]
    fn jump_only_from_ground() {
        let mut body = Body::default();
        let feet = Vec3::new(0.5, 20.0, 0.5);
        step_player(&mut body, feet, Vec2::ZERO, true, 1.0 / 60.0, ground);
        assert!(body.velocity.y < 0.0, "cannot jump mid-air");

        let mut body = Body {
            on_ground: true,
            ..Default::default()
        };
        let feet = Vec3::new(0.5, 10.0, 0.5);
        let after = step_player(&mut body, feet, Vec2::ZERO, true, 1.0 / 60.0, ground);
        assert!(after.y > feet.y);
        assert!(!body.on_ground);
    }

    #[test]
    fn tuning_scales_speed_and_jump() {
        let fast = Tuning {
            speed: 2.0,
            jump: 4.0,
        };
        let mut a = Body {
            on_ground: true,
            ..Default::default()
        };
        let mut b = a;
        let feet = Vec3::new(0.5, 10.0, 0.5);
        step_player(&mut a, feet, Vec2::X, true, 0.1, ground);
        step_player_tuned(&mut b, feet, Vec2::X, true, 0.1, fast, ground);
        assert!(b.velocity.x > a.velocity.x * 1.5);
        assert!(b.velocity.y > a.velocity.y * 1.5);
    }

    #[test]
    fn walls_block_movement() {
        let wall = |p: IVec3| p.y < 10 || p.x == 3;
        let mut body = Body {
            on_ground: true,
            ..Default::default()
        };
        let mut feet = Vec3::new(0.5, 10.0, 0.5);
        for _ in 0..300 {
            feet = step_player(&mut body, feet, Vec2::X, false, 1.0 / 60.0, wall);
        }
        assert!(
            feet.x <= 3.0 - PLAYER_WIDTH * 0.5 + 1e-3,
            "went through wall: {}",
            feet.x
        );
        assert!(feet.x > 2.5);
    }

    #[test]
    fn no_tunnelling_at_high_speed() {
        let thin = |p: IVec3| p.y == 0;
        let r = move_and_collide(
            Vec3::new(0.5, 50.0, 0.5),
            0.6,
            1.8,
            Vec3::new(0.0, -100.0, 0.0),
            thin,
        );
        assert!(r.hit_y);
        assert!((r.position.y - 1.0).abs() < 0.01);
    }

    #[test]
    fn ceiling_stops_jump() {
        let ceiling = |p: IVec3| p.y < 10 || p.y == 12;
        let r = move_and_collide(
            Vec3::new(0.5, 10.0, 0.5),
            0.6,
            1.8,
            Vec3::new(0.0, 1.0, 0.0),
            ceiling,
        );
        assert!(r.hit_y);
        assert!(r.position.y + 1.8 <= 12.0);
    }
}
