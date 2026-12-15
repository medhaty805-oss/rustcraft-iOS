//! The local player: input (touch + keyboard/mouse), physics, camera and
//! block interaction.

pub mod physics;
pub mod stats;
pub mod touch;

use crate::skins::{spawn_player_model, ModelAnimation, PlayerModel, SkinAssets};
use crate::ui::inventory::Inventory;
use crate::ui::HudMessages;
use crate::world::raycast::raycast;
use crate::world::{BlockEdited, BlockId, ChunkAnchor, EditCause, VoxelWorld};
use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::input::touch::{TouchInput, TouchPhase};
use bevy::pbr::DistanceFog;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, PrimaryWindow};
use physics::{Aabb, Body, Tuning, EYE_HEIGHT};
pub use stats::{GameMode, PlayerStats};
use touch::{Phase, TouchControls, TouchSample};

/// Seconds an arm swing lasts.
pub const SWING_SECS: f32 = 0.3;

pub const REACH: f32 = 6.0;
const MOUSE_SENSITIVITY: f32 = 0.0025;
const MAX_PITCH: f32 = 1.54;
const THIRD_PERSON_DISTANCE: f32 = 4.0;

#[derive(Component, Debug, Default)]
pub struct Player {
    pub yaw: f32,
    pub pitch: f32,
    pub body: Body,
    pub third_person: bool,
    /// Remaining arm-swing time (seconds), set when breaking/placing.
    pub swing: f32,
    /// Horizontal speed this frame, drives the walking animation.
    pub walk_speed: f32,
}

#[derive(Component)]
pub struct PlayerCamera;

/// The local player's own model, visible only in third person.
#[derive(Component)]
pub struct LocalModel;

#[derive(Component)]
pub struct SelectionBox;

/// Merged input for this frame from every input source.
#[derive(Resource, Debug, Default, Clone)]
pub struct PlayerInput {
    pub move_axis: Vec2,
    pub look_delta: Vec2,
    pub jump: bool,
    /// True only on the frame jump was first pressed.
    pub jump_pressed: bool,
    pub break_block: bool,
    pub place_block: bool,
    pub toggle_view: bool,
}

/// Gesture state for multi-touch controls.
#[derive(Resource, Default, Deref, DerefMut)]
pub struct TouchState(pub TouchControls);

/// Logical-pixel rectangles covered by touchable UI; touches that begin
/// inside them are left to the UI.
#[derive(Resource, Default, Debug, Clone)]
pub struct UiTouchBlockers(pub Vec<Rect>);

/// Set by the UI while a menu, chat or keyboard has focus: gameplay input is
/// ignored so typing doesn't walk the player around.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct GameplayInputBlocked(pub bool);

/// Damages the local player (from mobs, mods, the network…).
#[derive(Event, Clone, Debug)]
pub struct DamagePlayer {
    pub amount: f32,
    pub reason: String,
}

/// This device's player id: 0 offline and when hosting, the id assigned by
/// the host when joined.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalPlayerId(pub u32);

/// Moves the local player (commands, network, mods).
#[derive(Event, Clone, Copy, Debug)]
pub struct TeleportPlayer(pub Vec3);

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlayerSet {
    Input,
    Simulate,
}

pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerInput>()
            .init_resource::<TouchState>()
            .init_resource::<UiTouchBlockers>()
            .init_resource::<GameplayInputBlocked>()
            .init_resource::<PlayerStats>()
            .init_resource::<LocalPlayerId>()
            .add_event::<DamagePlayer>()
            .add_event::<TeleportPlayer>()
            .configure_sets(Update, (PlayerSet::Input, PlayerSet::Simulate).chain())
            .add_systems(Startup, spawn_player)
            .add_systems(
                Update,
                (collect_touch_input, collect_desktop_input)
                    .chain()
                    .in_set(PlayerSet::Input),
            )
            .add_systems(
                Update,
                (
                    apply_look,
                    move_player,
                    apply_damage_and_teleports,
                    interact_with_blocks,
                    update_selection_box,
                    update_camera_view,
                )
                    .chain()
                    .in_set(PlayerSet::Simulate),
            );
    }
}

/// Feet position for spawning above the terrain at a column.
pub fn spawn_point(world: &VoxelWorld, x: i32, z: i32) -> Vec3 {
    Vec3::new(
        x as f32 + 0.5,
        world.surface_height(x, z) as f32 + 1.5,
        z as f32 + 0.5,
    )
}

fn spawn_player(
    mut commands: Commands,
    world: Res<VoxelWorld>,
    skins: Res<SkinAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let feet = spawn_point(&world, 0, 0);
    let player = commands
        .spawn((
            Player::default(),
            ChunkAnchor,
            crate::entities::Targetable { player_id: 0 },
            Transform::from_translation(feet),
            Visibility::default(),
        ))
        .with_children(|p| {
            p.spawn((
                PlayerCamera,
                Camera3d::default(),
                Projection::Perspective(PerspectiveProjection {
                    fov: 70f32.to_radians(),
                    ..default()
                }),
                Transform::from_xyz(0.0, EYE_HEIGHT, 0.0),
                DistanceFog {
                    color: Color::srgb(0.5, 0.74, 0.98),
                    falloff: FogFalloff::Linear {
                        start: 40.0,
                        end: 90.0,
                    },
                    ..default()
                },
            ));
        })
        .id();
    let model = spawn_player_model(
        &mut commands,
        &skins,
        skins.local_material.clone(),
        Transform::IDENTITY,
    );
    commands
        .entity(model)
        .insert((LocalModel, Visibility::Hidden, ModelAnimation::default()));
    commands.entity(player).add_child(model);

    commands.spawn((
        SelectionBox,
        Mesh3d(meshes.add(Cuboid::new(1.02, 1.02, 1.02))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 1.0, 1.0, 0.18),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        })),
        Transform::default(),
        Visibility::Hidden,
    ));
}

fn collect_touch_input(
    mut events: EventReader<TouchInput>,
    mut touch: ResMut<TouchState>,
    mut input: ResMut<PlayerInput>,
    blockers: Res<UiTouchBlockers>,
    blocked: Res<GameplayInputBlocked>,
    windows: Query<&Window, With<PrimaryWindow>>,
    time: Res<Time>,
) {
    // UI buttons may already have requested a view toggle this frame.
    let toggle_view = input.toggle_view;
    *input = PlayerInput {
        toggle_view,
        ..default()
    };
    let Ok(window) = windows.get_single() else {
        return;
    };
    let screen = Vec2::new(window.width(), window.height());
    let now = time.elapsed_secs();
    for ev in events.read() {
        let phase = match ev.phase {
            TouchPhase::Started => Phase::Started,
            TouchPhase::Moved => Phase::Moved,
            TouchPhase::Ended => Phase::Ended,
            TouchPhase::Canceled => Phase::Canceled,
        };
        let sample = TouchSample {
            id: ev.id,
            position: ev.position,
            phase,
        };
        touch.handle(sample, now, screen, |p| {
            blockers.0.iter().any(|r| r.contains(p))
        });
    }
    let out = touch.take_output(now);
    if blocked.0 {
        return;
    }
    input.move_axis = out.move_axis;
    input.look_delta = out.look_delta;
    input.jump = out.jump;
    input.break_block = out.break_block;
    input.place_block = out.place_block;
}

#[allow(clippy::too_many_arguments)]
fn collect_desktop_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut motion: EventReader<MouseMotion>,
    mut wheel: EventReader<MouseWheel>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut input: ResMut<PlayerInput>,
    mut inventory: ResMut<Inventory>,
    blockers: Res<UiTouchBlockers>,
    blocked: Res<GameplayInputBlocked>,
    mut jump_was_held: Local<bool>,
) {
    if blocked.0 {
        motion.clear();
        wheel.clear();
        *jump_was_held = input.jump;
        // Menus and chat need the mouse pointer.
        if let Ok(mut window) = windows.get_single_mut() {
            if window.cursor_options.grab_mode != CursorGrabMode::None {
                window.cursor_options.grab_mode = CursorGrabMode::None;
                window.cursor_options.visible = true;
            }
        }
        return;
    }
    let mut axis = Vec2::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        axis.y += 1.0;
    }
    if keys.pressed(KeyCode::KeyS) {
        axis.y -= 1.0;
    }
    if keys.pressed(KeyCode::KeyD) {
        axis.x += 1.0;
    }
    if keys.pressed(KeyCode::KeyA) {
        axis.x -= 1.0;
    }
    if axis != Vec2::ZERO {
        input.move_axis = axis.normalize();
    }
    input.jump |= keys.pressed(KeyCode::Space);
    input.jump_pressed = input.jump && !*jump_was_held;
    *jump_was_held = input.jump;
    input.toggle_view |= keys.just_pressed(KeyCode::F5);

    const DIGITS: [KeyCode; 9] = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    for (i, key) in DIGITS.iter().enumerate() {
        if keys.just_pressed(*key) {
            inventory.select(i);
        }
    }
    for ev in wheel.read() {
        if ev.y != 0.0 {
            inventory.scroll(if ev.y > 0.0 { -1 } else { 1 });
        }
    }

    let Ok(mut window) = windows.get_single_mut() else {
        return;
    };
    let locked = window.cursor_options.grab_mode != CursorGrabMode::None;
    if locked {
        for ev in motion.read() {
            input.look_delta -= ev.delta * MOUSE_SENSITIVITY;
        }
        input.break_block |= mouse.just_pressed(MouseButton::Left);
        input.place_block |= mouse.just_pressed(MouseButton::Right);
        if keys.just_pressed(KeyCode::Escape) {
            window.cursor_options.grab_mode = CursorGrabMode::None;
            window.cursor_options.visible = true;
        }
    } else {
        motion.clear();
        let over_ui = window
            .cursor_position()
            .is_some_and(|p| blockers.0.iter().any(|r| r.contains(p)));
        if mouse.just_pressed(MouseButton::Left) && !over_ui && !cfg!(target_os = "ios") {
            window.cursor_options.grab_mode = CursorGrabMode::Locked;
            window.cursor_options.visible = false;
        }
    }
}

fn apply_look(mut input: ResMut<PlayerInput>, mut players: Query<&mut Player>) {
    for mut player in &mut players {
        player.yaw += input.look_delta.x;
        player.pitch = (player.pitch + input.look_delta.y).clamp(-MAX_PITCH, MAX_PITCH);
        if input.toggle_view {
            player.third_person = !player.third_person;
        }
    }
    input.toggle_view = false;
}

fn move_player(
    time: Res<Time>,
    input: Res<PlayerInput>,
    world: Res<VoxelWorld>,
    mut stats: ResMut<PlayerStats>,
    mut damage: EventWriter<DamagePlayer>,
    mut players: Query<(&mut Player, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    if dt <= 0.0 {
        return;
    }
    stats.tick(dt);
    for (mut player, mut transform) in &mut players {
        player.swing = (player.swing - dt).max(0.0);
        let rotation = Quat::from_rotation_y(player.yaw);
        transform.rotation = rotation;
        // Wait for the chunk under the player to exist before simulating.
        let feet_block = transform.translation.floor().as_ivec3();
        if !world.is_loaded(crate::world::ChunkPos::from_block(feet_block)) {
            continue;
        }
        let forward = rotation * Vec3::NEG_Z;
        let right = rotation * Vec3::X;
        let wish3 = right * input.move_axis.x + forward * input.move_axis.y;
        let wish = Vec2::new(wish3.x, wish3.z);
        let mut body = player.body;
        let falling_speed = -body.velocity.y;
        let tuning = Tuning {
            speed: stats.speed_multiplier,
            jump: stats.jump_multiplier,
        };
        let feet = physics::step_player_tuned(
            &mut body,
            transform.translation,
            wish,
            input.jump,
            dt,
            tuning,
            |p| world.is_solid(p),
        );
        if body.on_ground && !player.body.on_ground {
            let amount = PlayerStats::fall_damage(falling_speed);
            if amount > 0.0 {
                damage.send(DamagePlayer {
                    amount,
                    reason: "fell from a high place".into(),
                });
            }
        }
        player.walk_speed = Vec2::new(body.velocity.x, body.velocity.z).length();
        player.body = body;
        transform.translation = feet;
        if feet.y < -32.0 {
            damage.send(DamagePlayer {
                amount: 1000.0,
                reason: "fell out of the world".into(),
            });
        }
    }
}

fn apply_damage_and_teleports(
    mut damage: EventReader<DamagePlayer>,
    mut teleports: EventReader<TeleportPlayer>,
    mut stats: ResMut<PlayerStats>,
    mut hud: ResMut<HudMessages>,
    world: Res<VoxelWorld>,
    mut players: Query<(&mut Player, &mut Transform)>,
) {
    let Ok((mut player, mut transform)) = players.get_single_mut() else {
        damage.clear();
        teleports.clear();
        return;
    };
    for tp in teleports.read() {
        transform.translation = tp.0;
        player.body = Body::default();
    }
    for hit in damage.read() {
        if stats.damage(hit.amount) {
            hud.push(format!("You died: {}", hit.reason));
            stats.respawn();
            transform.translation = spawn_point(&world, 0, 0);
            player.body = Body::default();
        }
    }
    // The void is fatal even in creative mode: just put the player back.
    if transform.translation.y < -64.0 {
        transform.translation = spawn_point(&world, 0, 0);
        player.body = Body::default();
    }
}

fn eye_ray(player: &Player, transform: &Transform) -> (Vec3, Vec3) {
    let origin = transform.translation + Vec3::Y * EYE_HEIGHT;
    let rot = Quat::from_rotation_y(player.yaw) * Quat::from_rotation_x(player.pitch);
    (origin, rot * Vec3::NEG_Z)
}

fn interact_with_blocks(
    input: Res<PlayerInput>,
    stats: Res<PlayerStats>,
    mut world: ResMut<VoxelWorld>,
    mut inventory: ResMut<Inventory>,
    mut edits: EventWriter<BlockEdited>,
    mut players: Query<(&mut Player, &Transform)>,
) {
    if !input.break_block && !input.place_block {
        return;
    }
    let Ok((mut player, transform)) = players.get_single_mut() else {
        return;
    };
    player.swing = SWING_SECS;
    let creative = stats.mode == GameMode::Creative;
    let (origin, dir) = eye_ray(&player, transform);
    let Some(hit) = raycast(
        origin,
        dir,
        REACH,
        |p| world.get_block(p),
        |b| b.is_visible() && b != BlockId::Water,
    ) else {
        return;
    };

    if input.break_block && hit.block.is_breakable() {
        if world.set_block(hit.block_pos, BlockId::Air) {
            edits.send(BlockEdited {
                pos: hit.block_pos,
                block: BlockId::Air,
                previous: hit.block,
                cause: EditCause::Player,
                player: 0,
            });
            if !creative {
                if let Some(drop) = hit.block.drop() {
                    if !hit.block.requires_pickaxe() || inventory.has_pickaxe() {
                        inventory.add(drop, 1);
                    }
                }
            }
        }
    } else if input.place_block {
        let Some(block) = inventory.selected_stack().and_then(|s| s.item.placeable()) else {
            return;
        };
        let target = hit.place_pos();
        let previous = world.get_block(target);
        let player_box = Aabb::player(transform.translation);
        if !previous.is_replaceable()
            || (block.is_solid() && player_box.intersects(&Aabb::of_block(target)))
        {
            return;
        }
        if world.set_block(target, block) {
            if !creative {
                inventory.take_selected();
            }
            edits.send(BlockEdited {
                pos: target,
                block,
                previous,
                cause: EditCause::Player,
                player: 0,
            });
        }
    }
}

fn update_selection_box(
    world: Res<VoxelWorld>,
    players: Query<(&Player, &Transform), Without<SelectionBox>>,
    mut boxes: Query<(&mut Transform, &mut Visibility), With<SelectionBox>>,
) {
    let Ok((player, transform)) = players.get_single() else {
        return;
    };
    let (origin, dir) = eye_ray(player, transform);
    let hit = raycast(
        origin,
        dir,
        REACH,
        |p| world.get_block(p),
        |b| b.is_visible() && b != BlockId::Water,
    );
    for (mut t, mut vis) in &mut boxes {
        match hit {
            Some(h) => {
                t.translation = h.block_pos.as_vec3() + Vec3::splat(0.5);
                *vis = Visibility::Visible;
            }
            None => *vis = Visibility::Hidden,
        }
    }
}

#[allow(clippy::type_complexity)]
fn update_camera_view(
    players: Query<&Player>,
    inventory: Res<Inventory>,
    mut cameras: Query<&mut Transform, (With<PlayerCamera>, Without<PlayerModel>)>,
    mut models: Query<(&mut Visibility, &mut ModelAnimation), With<LocalModel>>,
) {
    let Ok(player) = players.get_single() else {
        return;
    };
    let pitch = Quat::from_rotation_x(player.pitch);
    let eye = Vec3::Y * EYE_HEIGHT;
    for mut cam in &mut cameras {
        cam.rotation = pitch;
        cam.translation = if player.third_person {
            eye + pitch * Vec3::new(0.0, 0.0, THIRD_PERSON_DISTANCE)
        } else {
            eye
        };
    }
    for (mut vis, mut anim) in &mut models {
        anim.walk_speed = player.walk_speed;
        anim.swinging = player.swing > 0.0;
        anim.held = inventory.selected_stack().map(|s| s.item);
        *vis = if player.third_person {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_ray_points_forward_and_down() {
        let player = Player {
            yaw: 0.0,
            pitch: -0.5,
            ..Default::default()
        };
        let (origin, dir) = eye_ray(&player, &Transform::from_xyz(0.0, 10.0, 0.0));
        assert!((origin.y - (10.0 + EYE_HEIGHT)).abs() < 1e-5);
        assert!(dir.z < 0.0 && dir.y < 0.0);
        assert!((dir.length() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn spawn_point_is_above_ground() {
        let world = VoxelWorld::new(9);
        let p = spawn_point(&world, 0, 0);
        assert!(p.y > world.surface_height(0, 0) as f32);
    }
}
