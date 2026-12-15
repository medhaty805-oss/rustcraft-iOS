//! The local player: input (touch + keyboard/mouse), physics, camera and
//! block interaction.

pub mod physics;
pub mod touch;

use crate::skins::{spawn_player_model, PlayerModel, SkinAssets};
use crate::ui::inventory::Inventory;
use crate::world::raycast::raycast;
use crate::world::{BlockEdited, BlockId, ChunkAnchor, VoxelWorld};
use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::input::touch::{TouchInput, TouchPhase};
use bevy::pbr::DistanceFog;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, PrimaryWindow};
use physics::{Aabb, Body, EYE_HEIGHT};
use touch::{Phase, TouchControls, TouchSample};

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
        .insert((LocalModel, Visibility::Hidden));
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
) {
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
    mut players: Query<(&mut Player, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    if dt <= 0.0 {
        return;
    }
    for (mut player, mut transform) in &mut players {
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
        let feet = physics::step_player(
            &mut body,
            transform.translation,
            wish,
            input.jump,
            dt,
            |p| world.is_solid(p),
        );
        player.body = body;
        transform.translation = feet;
        if feet.y < -32.0 {
            transform.translation =
                spawn_point(&world, feet.x.floor() as i32, feet.z.floor() as i32);
            player.body = Body::default();
        }
    }
}

fn eye_ray(player: &Player, transform: &Transform) -> (Vec3, Vec3) {
    let origin = transform.translation + Vec3::Y * EYE_HEIGHT;
    let rot = Quat::from_rotation_y(player.yaw) * Quat::from_rotation_x(player.pitch);
    (origin, rot * Vec3::NEG_Z)
}

fn interact_with_blocks(
    input: Res<PlayerInput>,
    mut world: ResMut<VoxelWorld>,
    mut inventory: ResMut<Inventory>,
    mut edits: EventWriter<BlockEdited>,
    players: Query<(&Player, &Transform)>,
) {
    if !input.break_block && !input.place_block {
        return;
    }
    let Ok((player, transform)) = players.get_single() else {
        return;
    };
    let (origin, dir) = eye_ray(player, transform);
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
                local: true,
            });
            let needs_pickaxe = matches!(hit.block, BlockId::Stone | BlockId::Cobblestone);
            if let Some(drop) = hit.block.drop() {
                if !needs_pickaxe || inventory.has_pickaxe() {
                    inventory.add(drop, 1);
                }
            }
        }
    } else if input.place_block {
        let Some(block) = inventory.selected_stack().and_then(|s| s.item.placeable()) else {
            return;
        };
        let target = hit.place_pos();
        let player_box = Aabb::player(transform.translation);
        if !world.get_block(target).is_replaceable()
            || (block.is_solid() && player_box.intersects(&Aabb::of_block(target)))
        {
            return;
        }
        if world.set_block(target, block) {
            inventory.take_selected();
            edits.send(BlockEdited {
                pos: target,
                block,
                local: true,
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
    mut cameras: Query<&mut Transform, (With<PlayerCamera>, Without<PlayerModel>)>,
    mut models: Query<&mut Visibility, With<LocalModel>>,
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
    for mut vis in &mut models {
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
