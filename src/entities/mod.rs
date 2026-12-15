//! Mobs: simple AI creatures simulated by the host (or single player) and
//! mirrored on clients from network snapshots. Mods spawn them by kind name.

use crate::player::physics::{move_and_collide, Body, GRAVITY, TERMINAL_VELOCITY};
use crate::player::DamagePlayer;
use crate::world::{BlockId, ChunkAnchor, VoxelWorld, WorldClock};
use bevy::prelude::*;
use bevy::utils::HashMap;
use serde::{Deserialize, Serialize};

pub const MAX_NATURAL_MOBS: usize = 10;
pub const DESPAWN_DISTANCE: f32 = 72.0;

/// Network/state snapshot of one mob.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MobSnapshot {
    pub id: u32,
    pub kind: String,
    pub position: [f32; 3],
    pub yaw: f32,
}

/// Appearance and behaviour parameters of a mob kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MobStyle {
    /// Body size (x, y, z) in blocks.
    pub size: Vec3,
    pub color: [f32; 3],
    pub head_color: [f32; 3],
    pub speed: f32,
    pub hostile: bool,
    pub upright: bool,
}

pub fn style(kind: &str) -> MobStyle {
    match kind {
        "pig" => MobStyle {
            size: Vec3::new(0.7, 0.6, 1.0),
            color: [0.95, 0.65, 0.65],
            head_color: [0.98, 0.72, 0.72],
            speed: 1.6,
            hostile: false,
            upright: false,
        },
        "sheep" => MobStyle {
            size: Vec3::new(0.8, 0.8, 1.1),
            color: [0.92, 0.92, 0.9],
            head_color: [0.55, 0.5, 0.45],
            speed: 1.4,
            hostile: false,
            upright: false,
        },
        "zombie" => MobStyle {
            size: Vec3::new(0.6, 1.4, 0.4),
            color: [0.2, 0.45, 0.6],
            head_color: [0.35, 0.6, 0.3],
            speed: 2.6,
            hostile: true,
            upright: true,
        },
        _ => MobStyle {
            size: Vec3::new(0.7, 0.8, 0.7),
            color: [0.6, 0.6, 0.65],
            head_color: [0.8, 0.8, 0.85],
            speed: 1.5,
            hostile: false,
            upright: false,
        },
    }
}

/// Tiny deterministic PRNG (xorshift32), enough for wandering.
#[derive(Clone, Debug)]
pub struct Rng(u32);

impl Default for Rng {
    fn default() -> Self {
        Rng(0x1234_5678)
    }
}

impl Rng {
    pub fn new(seed: u32) -> Self {
        Rng(seed.max(1))
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in [0, 1).
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// AI state of a mob.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brain {
    pub wander: Vec2,
    pub timer: f32,
    pub attack_cooldown: f32,
}

/// Picks the horizontal direction a mob wants to move (length ≤ 1).
/// Hostile mobs chase the nearest target within 16 blocks; others wander.
pub fn decide(
    style: &MobStyle,
    brain: &mut Brain,
    pos: Vec3,
    targets: &[Vec3],
    rng: &mut Rng,
    dt: f32,
) -> Vec2 {
    if style.hostile {
        if let Some(target) = targets
            .iter()
            .filter(|t| t.distance(pos) < 16.0)
            .min_by(|a, b| a.distance(pos).total_cmp(&b.distance(pos)))
        {
            let d = Vec2::new(target.x - pos.x, target.z - pos.z);
            return if d.length() > 0.6 {
                d.normalize()
            } else {
                Vec2::ZERO
            };
        }
    }
    brain.timer -= dt;
    if brain.timer <= 0.0 {
        brain.timer = 2.0 + rng.next_f32() * 4.0;
        brain.wander = if rng.next_f32() < 0.4 {
            Vec2::ZERO
        } else {
            let angle = rng.next_f32() * std::f32::consts::TAU;
            Vec2::new(angle.cos(), angle.sin())
        };
    }
    brain.wander
}

/// A live mob entity.
#[derive(Component, Debug)]
pub struct Mob {
    pub id: u32,
    pub kind: String,
    pub body: Body,
    pub brain: Brain,
    pub yaw: f32,
    /// Interpolation target on clients.
    pub target: Vec3,
}

/// Something mobs can attack: the local player (id 0 on the host / single
/// player) or a remote player.
#[derive(Component, Debug, Clone, Copy)]
pub struct Targetable {
    pub player_id: u32,
}

/// Whether this device simulates mobs (false on multiplayer clients).
#[derive(Resource, Debug, Clone, Copy)]
pub struct MobAuthority(pub bool);

impl Default for MobAuthority {
    fn default() -> Self {
        MobAuthority(true)
    }
}

/// Request to spawn a mob (from mods, commands or natural spawning).
#[derive(Event, Clone, Debug)]
pub struct SpawnMob {
    pub kind: String,
    pub position: Vec3,
}

/// A hostile mob hit a player that is not on this device.
#[derive(Event, Clone, Copy, Debug)]
pub struct MobAttack {
    pub player_id: u32,
    pub amount: f32,
}

/// Snapshots received from the host (clients only).
#[derive(Event, Clone, Debug)]
pub struct MobSnapshots(pub Vec<MobSnapshot>);

#[derive(Resource, Default)]
pub struct Mobs {
    next_id: u32,
    pub entities: HashMap<u32, Entity>,
    materials: HashMap<String, (Handle<StandardMaterial>, Handle<StandardMaterial>)>,
    rng: Rng,
    spawn_timer: f32,
}

impl Mobs {
    pub fn count(&self) -> usize {
        self.entities.len()
    }
}

pub struct EntitiesPlugin;

impl Plugin for EntitiesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Mobs>()
            .init_resource::<MobAuthority>()
            .add_event::<SpawnMob>()
            .add_event::<MobAttack>()
            .add_event::<MobSnapshots>()
            .add_systems(
                Update,
                (
                    spawn_requested,
                    natural_spawning,
                    simulate_mobs,
                    apply_snapshots,
                )
                    .chain()
                    .after(crate::player::PlayerSet::Simulate),
            );
    }
}

fn spawn_mob_entity(
    commands: &mut Commands,
    mobs: &mut Mobs,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    id: u32,
    kind: &str,
    position: Vec3,
) {
    let s = style(kind);
    let (body_mat, head_mat) = mobs
        .materials
        .entry(kind.to_string())
        .or_insert_with(|| {
            let mut mat = |c: [f32; 3]| {
                materials.add(StandardMaterial {
                    base_color: Color::srgb(c[0], c[1], c[2]),
                    perceptual_roughness: 0.9,
                    ..default()
                })
            };
            (mat(s.color), mat(s.head_color))
        })
        .clone();
    let head = if s.upright { 0.5 } else { 0.45 };
    let head_offset = if s.upright {
        Vec3::new(0.0, s.size.y + head * 0.5, 0.0)
    } else {
        Vec3::new(0.0, s.size.y * 0.75, -s.size.z * 0.5 - head * 0.3)
    };
    let entity = commands
        .spawn((
            Mob {
                id,
                kind: kind.to_string(),
                body: Body::default(),
                brain: Brain::default(),
                yaw: 0.0,
                target: position,
            },
            Transform::from_translation(position),
            Visibility::default(),
        ))
        .with_children(|p| {
            p.spawn((
                Mesh3d(meshes.add(Cuboid::new(s.size.x, s.size.y, s.size.z))),
                MeshMaterial3d(body_mat),
                Transform::from_xyz(0.0, s.size.y * 0.5, 0.0),
            ));
            p.spawn((
                Mesh3d(meshes.add(Cuboid::new(head, head, head))),
                MeshMaterial3d(head_mat),
                Transform::from_translation(head_offset),
            ));
        })
        .id();
    mobs.entities.insert(id, entity);
}

fn spawn_requested(
    mut commands: Commands,
    mut requests: EventReader<SpawnMob>,
    mut mobs: ResMut<Mobs>,
    authority: Res<MobAuthority>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for req in requests.read() {
        if !authority.0 {
            continue;
        }
        mobs.next_id += 1;
        let id = mobs.next_id;
        spawn_mob_entity(
            &mut commands,
            &mut mobs,
            &mut meshes,
            &mut materials,
            id,
            &req.kind,
            req.position,
        );
    }
}

fn natural_spawning(
    time: Res<Time>,
    authority: Res<MobAuthority>,
    clock: Res<WorldClock>,
    world: Res<VoxelWorld>,
    mut mobs: ResMut<Mobs>,
    anchors: Query<&Transform, With<ChunkAnchor>>,
    mut spawn: EventWriter<SpawnMob>,
) {
    if !authority.0 {
        return;
    }
    mobs.spawn_timer -= time.delta_secs();
    if mobs.spawn_timer > 0.0 || mobs.count() >= MAX_NATURAL_MOBS {
        return;
    }
    mobs.spawn_timer = 6.0;
    let Some(anchor) = anchors.iter().next() else {
        return;
    };
    let angle = mobs.rng.next_f32() * std::f32::consts::TAU;
    let dist = 14.0 + mobs.rng.next_f32() * 12.0;
    let x = (anchor.translation.x + angle.cos() * dist).floor() as i32;
    let z = (anchor.translation.z + angle.sin() * dist).floor() as i32;
    let y = world.surface_height(x, z);
    let ground = world.get_block(IVec3::new(x, y, z));
    if !ground.is_solid() || ground == BlockId::Leaves {
        return;
    }
    let kind = if clock.is_day() {
        if mobs.rng.next_f32() < 0.5 {
            "pig"
        } else {
            "sheep"
        }
    } else {
        "zombie"
    };
    spawn.send(SpawnMob {
        kind: kind.into(),
        position: Vec3::new(x as f32 + 0.5, y as f32 + 1.0, z as f32 + 0.5),
    });
}

#[allow(clippy::too_many_arguments)]
fn simulate_mobs(
    mut commands: Commands,
    time: Res<Time>,
    authority: Res<MobAuthority>,
    world: Res<VoxelWorld>,
    mut mobs_res: ResMut<Mobs>,
    mut mobs: Query<(&mut Mob, &mut Transform), Without<Targetable>>,
    targets: Query<(&Transform, &Targetable)>,
    mut damage: EventWriter<DamagePlayer>,
    mut attacks: EventWriter<MobAttack>,
) {
    let dt = time.delta_secs().min(0.05);
    if !authority.0 || dt <= 0.0 {
        return;
    }
    let target_list: Vec<(Vec3, u32)> = targets
        .iter()
        .map(|(t, p)| (t.translation, p.player_id))
        .collect();
    let positions: Vec<Vec3> = target_list.iter().map(|t| t.0).collect();
    let mut despawn = Vec::new();
    for (mut mob, mut transform) in &mut mobs {
        let s = style(&mob.kind);
        let pos = transform.translation;
        if positions.iter().all(|p| p.distance(pos) > DESPAWN_DISTANCE) || pos.y < -32.0 {
            despawn.push(mob.id);
            continue;
        }
        let chunk = crate::world::ChunkPos::from_block(pos.floor().as_ivec3());
        if !world.is_loaded(chunk) {
            continue;
        }
        let mut brain = mob.brain.clone();
        let wish = decide(&s, &mut brain, pos, &positions, &mut mobs_res.rng, dt) * s.speed;
        brain.attack_cooldown = (brain.attack_cooldown - dt).max(0.0);
        mob.brain = brain;
        let mut body = mob.body;
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity.y = (body.velocity.y - GRAVITY * dt).max(-TERMINAL_VELOCITY);
        let width = s.size.x.max(s.size.z).min(0.9);
        let result = move_and_collide(pos, width, s.size.y, body.velocity * dt, |p| {
            world.is_solid(p)
        });
        body.on_ground = result.hit_y && body.velocity.y < 0.0;
        if result.hit_y {
            body.velocity.y = 0.0;
        }
        // Hop up single-block steps.
        if (result.hit_x || result.hit_z) && body.on_ground && wish != Vec2::ZERO {
            body.velocity.y = 7.5;
        }
        mob.body = body;
        if wish.length_squared() > 0.01 {
            mob.yaw = (-wish.x).atan2(-wish.y);
        }
        transform.translation = result.position;
        transform.rotation = Quat::from_rotation_y(mob.yaw);
        mob.target = result.position;

        if s.hostile && mob.brain.attack_cooldown <= 0.0 {
            if let Some((_, player_id)) = target_list
                .iter()
                .find(|(p, _)| p.distance(result.position + Vec3::Y * 0.8) < 1.4)
            {
                mob.brain.attack_cooldown = 1.0;
                if *player_id == 0 {
                    damage.send(DamagePlayer {
                        amount: 2.0,
                        reason: format!("attacked by a {}", mob.kind),
                    });
                } else {
                    attacks.send(MobAttack {
                        player_id: *player_id,
                        amount: 2.0,
                    });
                }
            }
        }
    }
    for id in despawn {
        if let Some(e) = mobs_res.entities.remove(&id) {
            commands.entity(e).despawn_recursive();
        }
    }
}

/// Mirrors host snapshots on clients: spawn new mobs, move known ones,
/// remove those no longer reported.
#[allow(clippy::too_many_arguments)]
fn apply_snapshots(
    mut commands: Commands,
    time: Res<Time>,
    mut events: EventReader<MobSnapshots>,
    mut mobs_res: ResMut<Mobs>,
    authority: Res<MobAuthority>,
    mut mobs: Query<(&mut Mob, &mut Transform), Without<Targetable>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if authority.0 {
        events.clear();
        return;
    }
    let latest = events.read().last().cloned();
    if let Some(MobSnapshots(snapshots)) = latest {
        let alive: Vec<u32> = snapshots.iter().map(|s| s.id).collect();
        let gone: Vec<u32> = mobs_res
            .entities
            .keys()
            .filter(|id| !alive.contains(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(e) = mobs_res.entities.remove(&id) {
                commands.entity(e).despawn_recursive();
            }
        }
        for snap in snapshots {
            let target = Vec3::from(snap.position);
            match mobs_res.entities.get(&snap.id).copied() {
                Some(e) => {
                    if let Ok((mut mob, _)) = mobs.get_mut(e) {
                        mob.target = target;
                        mob.yaw = snap.yaw;
                    }
                }
                None => spawn_mob_entity(
                    &mut commands,
                    &mut mobs_res,
                    &mut meshes,
                    &mut materials,
                    snap.id,
                    &snap.kind,
                    target,
                ),
            }
        }
    }
    let blend = (time.delta_secs() * 10.0).min(1.0);
    for (mob, mut transform) in &mut mobs {
        transform.translation = transform.translation.lerp(mob.target, blend);
        transform.rotation = transform
            .rotation
            .slerp(Quat::from_rotation_y(mob.yaw), blend);
    }
}

/// Collects snapshots of every mob (host side, for broadcasting).
pub fn snapshots<'a>(mobs: impl Iterator<Item = (&'a Mob, &'a Transform)>) -> Vec<MobSnapshot> {
    mobs.map(|(m, t)| MobSnapshot {
        id: m.id,
        kind: m.kind.clone(),
        position: t.translation.to_array(),
        yaw: m.yaw,
    })
    .collect()
}

/// Removes every mob (when joining or leaving a server).
pub fn clear_all(commands: &mut Commands, mobs: &mut Mobs) {
    for (_, e) in mobs.entities.drain() {
        commands.entity(e).despawn_recursive();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zombies_chase_and_pigs_wander() {
        let mut rng = Rng::new(7);
        let mut brain = Brain::default();
        let wish = decide(
            &style("zombie"),
            &mut brain,
            Vec3::ZERO,
            &[Vec3::new(5.0, 0.0, 0.0)],
            &mut rng,
            0.1,
        );
        assert!((wish - Vec2::X).length() < 1e-5);
        // Out of range: no chase.
        let mut brain = Brain::default();
        let far = decide(
            &style("zombie"),
            &mut brain,
            Vec3::ZERO,
            &[Vec3::new(50.0, 0.0, 0.0)],
            &mut rng,
            0.1,
        );
        assert!(far.length() <= 1.0 + 1e-5);

        let mut brain = Brain::default();
        let first = decide(
            &style("pig"),
            &mut brain,
            Vec3::ZERO,
            &[Vec3::X],
            &mut rng,
            0.1,
        );
        assert!(brain.timer > 0.0);
        let again = decide(
            &style("pig"),
            &mut brain,
            Vec3::ZERO,
            &[Vec3::X],
            &mut rng,
            0.1,
        );
        assert_eq!(
            first, again,
            "keeps its wander direction until the timer runs out"
        );
    }

    #[test]
    fn rng_is_uniformish() {
        let mut rng = Rng::new(42);
        let values: Vec<f32> = (0..1000).map(|_| rng.next_f32()).collect();
        assert!(values.iter().all(|v| (0.0..1.0).contains(v)));
        let mean = values.iter().sum::<f32>() / values.len() as f32;
        assert!((mean - 0.5).abs() < 0.05);
    }

    #[test]
    fn unknown_kinds_get_a_generic_style() {
        assert!(style("zombie").hostile);
        assert!(!style("pig").hostile);
        assert_eq!(style("dragon"), style("whatever"));
    }
}
