//! Custom 64×64 player skins (standard Minecraft layout) and player models.

use crate::world::meshing::MeshData;
use crate::world::to_bevy_mesh;
use bevy::image::{ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssetUsages;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use std::fmt;
use std::path::PathBuf;

pub const SKIN_SIZE: u32 = 64;
pub const SKIN_BYTES: usize = (SKIN_SIZE * SKIN_SIZE * 4) as usize;
/// World units per skin pixel: a 32 px tall model becomes 1.8 blocks tall.
pub const PIXEL_SCALE: f32 = 1.8 / 32.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkinError {
    Io(String),
    Decode(String),
    WrongSize { width: u32, height: u32 },
}

impl fmt::Display for SkinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkinError::Io(e) => write!(f, "could not read skin: {e}"),
            SkinError::Decode(e) => write!(f, "skin is not a valid PNG: {e}"),
            SkinError::WrongSize { width, height } => {
                write!(f, "skin must be 64x64 pixels, got {width}x{height}")
            }
        }
    }
}

impl std::error::Error for SkinError {}

/// A validated 64×64 RGBA8 skin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skin {
    rgba: Vec<u8>,
}

impl Skin {
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Skin, SkinError> {
        if width != SKIN_SIZE || height != SKIN_SIZE {
            return Err(SkinError::WrongSize { width, height });
        }
        if rgba.len() != SKIN_BYTES {
            return Err(SkinError::Decode(format!(
                "expected {SKIN_BYTES} bytes, got {}",
                rgba.len()
            )));
        }
        Ok(Skin { rgba })
    }

    pub fn from_png_bytes(bytes: &[u8]) -> Result<Skin, SkinError> {
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| SkinError::Decode(e.to_string()))?;
        let (width, height) = (img.width(), img.height());
        if width != SKIN_SIZE || height != SKIN_SIZE {
            return Err(SkinError::WrongSize { width, height });
        }
        Skin::from_rgba(width, height, img.to_rgba8().into_raw())
    }

    pub fn load(path: &std::path::Path) -> Result<Skin, SkinError> {
        let bytes = std::fs::read(path).map_err(|e| SkinError::Io(e.to_string()))?;
        Skin::from_png_bytes(&bytes)
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SKIN_SIZE + x) * 4) as usize;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        for py in y..(y + h).min(SKIN_SIZE) {
            for px in x..(x + w).min(SKIN_SIZE) {
                let i = ((py * SKIN_SIZE + px) * 4) as usize;
                self.rgba[i..i + 4].copy_from_slice(&color);
            }
        }
    }

    /// A procedurally drawn default skin, used when no custom skin exists.
    pub fn default_skin() -> Skin {
        let mut skin = Skin {
            rgba: vec![0; SKIN_BYTES],
        };
        let skin_tone = [214, 165, 125, 255];
        let hair = [70, 45, 25, 255];
        let shirt = [40, 150, 160, 255];
        let pants = [50, 50, 120, 255];
        let shoes = [60, 60, 60, 255];
        let paint = |s: &mut Skin, part: BodyPart, color: [u8; 4]| {
            for face in Face::ALL {
                let r = face_rect(part, face);
                s.fill(r[0], r[1], r[2], r[3], color);
            }
        };
        paint(&mut skin, BodyPart::Head, skin_tone);
        paint(&mut skin, BodyPart::Body, shirt);
        paint(&mut skin, BodyPart::RightArm, skin_tone);
        paint(&mut skin, BodyPart::LeftArm, skin_tone);
        paint(&mut skin, BodyPart::RightLeg, pants);
        paint(&mut skin, BodyPart::LeftLeg, pants);
        // Sleeves, hair, face and shoes.
        for arm in [BodyPart::RightArm, BodyPart::LeftArm] {
            for face in [Face::Front, Face::Back, Face::Left, Face::Right] {
                let r = face_rect(arm, face);
                skin.fill(r[0], r[1], r[2], 4, shirt);
            }
        }
        let top = face_rect(BodyPart::Head, Face::Top);
        skin.fill(top[0], top[1], top[2], top[3], hair);
        for face in [Face::Front, Face::Back, Face::Left, Face::Right] {
            let r = face_rect(BodyPart::Head, face);
            skin.fill(
                r[0],
                r[1],
                r[2],
                if face == Face::Back { 5 } else { 2 },
                hair,
            );
        }
        let front = face_rect(BodyPart::Head, Face::Front);
        skin.fill(front[0] + 1, front[1] + 4, 2, 1, [255, 255, 255, 255]);
        skin.fill(front[0] + 2, front[1] + 4, 1, 1, [60, 60, 160, 255]);
        skin.fill(front[0] + 5, front[1] + 4, 2, 1, [255, 255, 255, 255]);
        skin.fill(front[0] + 5, front[1] + 4, 1, 1, [60, 60, 160, 255]);
        skin.fill(front[0] + 3, front[1] + 6, 2, 1, [150, 90, 70, 255]);
        for leg in [BodyPart::RightLeg, BodyPart::LeftLeg] {
            for face in [Face::Front, Face::Back, Face::Left, Face::Right] {
                let r = face_rect(leg, face);
                skin.fill(r[0], r[1] + r[3] - 2, r[2], 2, shoes);
            }
        }
        skin
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyPart {
    Head,
    Body,
    RightArm,
    LeftArm,
    RightLeg,
    LeftLeg,
}

impl BodyPart {
    pub const ALL: [BodyPart; 6] = [
        BodyPart::Head,
        BodyPart::Body,
        BodyPart::RightArm,
        BodyPart::LeftArm,
        BodyPart::RightLeg,
        BodyPart::LeftLeg,
    ];

    /// Size in skin pixels: (width, height, depth).
    pub fn size(self) -> UVec3 {
        match self {
            BodyPart::Head => UVec3::new(8, 8, 8),
            BodyPart::Body => UVec3::new(8, 12, 4),
            _ => UVec3::new(4, 12, 4),
        }
    }

    /// Top-left of the part's unwrapped box in the texture.
    pub fn texture_origin(self) -> UVec2 {
        match self {
            BodyPart::Head => UVec2::new(0, 0),
            BodyPart::Body => UVec2::new(16, 16),
            BodyPart::RightArm => UVec2::new(40, 16),
            BodyPart::LeftArm => UVec2::new(32, 48),
            BodyPart::RightLeg => UVec2::new(0, 16),
            BodyPart::LeftLeg => UVec2::new(16, 48),
        }
    }

    /// Centre of the part in model pixels; feet at y = 0, facing -Z, the
    /// character's right hand on +X.
    pub fn model_center(self) -> Vec3 {
        match self {
            BodyPart::Head => Vec3::new(0.0, 28.0, 0.0),
            BodyPart::Body => Vec3::new(0.0, 18.0, 0.0),
            BodyPart::RightArm => Vec3::new(6.0, 18.0, 0.0),
            BodyPart::LeftArm => Vec3::new(-6.0, 18.0, 0.0),
            BodyPart::RightLeg => Vec3::new(2.0, 6.0, 0.0),
            BodyPart::LeftLeg => Vec3::new(-2.0, 6.0, 0.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Front,
    Back,
    Right,
    Left,
    Top,
    Bottom,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::Front,
        Face::Back,
        Face::Right,
        Face::Left,
        Face::Top,
        Face::Bottom,
    ];
}

/// Pixel rectangle `[x, y, w, h]` of a part's face in the skin texture.
pub fn face_rect(part: BodyPart, face: Face) -> [u32; 4] {
    let UVec3 { x: w, y: h, z: d } = part.size();
    let UVec2 { x: u, y: v } = part.texture_origin();
    match face {
        Face::Top => [u + d, v, w, d],
        Face::Bottom => [u + d + w, v, w, d],
        Face::Right => [u, v + d, d, h],
        Face::Front => [u + d, v + d, w, h],
        Face::Left => [u + d + w, v + d, d, h],
        Face::Back => [u + 2 * d + w, v + d, w, h],
    }
}

/// Normalised UV rectangle `[u0, v0, u1, v1]` of a face.
pub fn uv_rect(part: BodyPart, face: Face) -> [f32; 4] {
    let [x, y, w, h] = face_rect(part, face);
    let s = SKIN_SIZE as f32;
    [
        x as f32 / s,
        y as f32 / s,
        (x + w) as f32 / s,
        (y + h) as f32 / s,
    ]
}

/// Builds a textured cuboid for one body part, centred on the origin, in
/// world units.
pub fn part_mesh(part: BodyPart) -> MeshData {
    let half = part.size().as_vec3() * 0.5 * PIXEL_SCALE;
    let (x0, y0, z0) = (-half.x, -half.y, -half.z);
    let (x1, y1, z1) = (half.x, half.y, half.z);
    let mut mesh = MeshData::default();
    // Corners listed as (top-left, top-right, bottom-right, bottom-left) as the
    // face appears in the texture.
    let faces: [(Face, [f32; 3], [[f32; 3]; 4]); 6] = [
        (
            Face::Front,
            [0.0, 0.0, -1.0],
            [[x1, y1, z0], [x0, y1, z0], [x0, y0, z0], [x1, y0, z0]],
        ),
        (
            Face::Back,
            [0.0, 0.0, 1.0],
            [[x0, y1, z1], [x1, y1, z1], [x1, y0, z1], [x0, y0, z1]],
        ),
        (
            Face::Right,
            [1.0, 0.0, 0.0],
            [[x1, y1, z1], [x1, y1, z0], [x1, y0, z0], [x1, y0, z1]],
        ),
        (
            Face::Left,
            [-1.0, 0.0, 0.0],
            [[x0, y1, z0], [x0, y1, z1], [x0, y0, z1], [x0, y0, z0]],
        ),
        (
            Face::Top,
            [0.0, 1.0, 0.0],
            [[x1, y1, z1], [x0, y1, z1], [x0, y1, z0], [x1, y1, z0]],
        ),
        (
            Face::Bottom,
            [0.0, -1.0, 0.0],
            [[x1, y0, z0], [x0, y0, z0], [x0, y0, z1], [x1, y0, z1]],
        ),
    ];
    for (face, normal, corners) in faces {
        let [u0, v0, u1, v1] = uv_rect(part, face);
        let base = mesh.positions.len() as u32;
        mesh.positions.extend_from_slice(&corners);
        mesh.normals.extend_from_slice(&[normal; 4]);
        mesh.uvs
            .extend_from_slice(&[[u0, v0], [u1, v0], [u1, v1], [u0, v1]]);
        mesh.colors.extend_from_slice(&[[1.0; 4]; 4]);
        // Pick the winding that faces outward.
        let e1 = Vec3::from(corners[1]) - Vec3::from(corners[0]);
        let e2 = Vec3::from(corners[2]) - Vec3::from(corners[0]);
        if e1.cross(e2).dot(Vec3::from(normal)) > 0.0 {
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        } else {
            mesh.indices
                .extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    mesh
}

/// Location of the user's custom skin: `~/Documents/skin.png`. On iOS `HOME`
/// is the app sandbox, so this is the folder exposed in the Files app.
pub fn skin_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Documents").join("skin.png"))
}

/// Converts a skin into a GPU texture with pixel-art (nearest) sampling.
pub fn skin_to_image(skin: &Skin) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: SKIN_SIZE,
            height: SKIN_SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        skin.rgba().to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor::nearest());
    image
}

/// The local player's skin and where it came from.
#[derive(Resource, Clone, Debug)]
pub struct PlayerSkin {
    pub skin: Skin,
    pub status: String,
}

/// Shared meshes and the default material for player models.
#[derive(Resource)]
pub struct SkinAssets {
    pub parts: Vec<(BodyPart, Handle<Mesh>)>,
    pub local_material: Handle<StandardMaterial>,
    pub default_skin: Handle<Image>,
    pub held_cube: Handle<Mesh>,
    /// Template material for held items (each model clones it).
    pub held_material: Handle<StandardMaterial>,
}

/// Root entity of a player model.
#[derive(Component)]
pub struct PlayerModel;

/// Animation inputs for a player model (set by the local player or from
/// network snapshots).
#[derive(Component, Debug, Default, Clone)]
pub struct ModelAnimation {
    pub walk_speed: f32,
    pub swinging: bool,
    pub held: Option<crate::ui::inventory::Item>,
    /// Accumulated walk cycle (radians).
    pub phase: f32,
    pub swing_time: f32,
}

/// A limb pivot (shoulder or hip) that rotates around X while animating.
#[derive(Component, Debug, Clone, Copy)]
pub struct Limb(pub BodyPart);

/// The cube shown in a model's right hand.
#[derive(Component)]
pub struct HeldItemCube;

/// Joint position (model pixels) a limb rotates around.
pub fn limb_pivot(part: BodyPart) -> Option<Vec3> {
    match part {
        BodyPart::RightArm | BodyPart::LeftArm | BodyPart::RightLeg | BodyPart::LeftLeg => {
            Some(part.model_center() + Vec3::Y * part.size().y as f32 * 0.5)
        }
        _ => None,
    }
}

/// Limb pitch (radians) for a walk phase and arm swing progress (0..1).
pub fn limb_angle(part: BodyPart, phase: f32, amplitude: f32, swing: f32) -> f32 {
    let walk = phase.sin() * amplitude;
    match part {
        BodyPart::RightLeg => walk,
        BodyPart::LeftLeg => -walk,
        BodyPart::LeftArm => walk * 0.8,
        BodyPart::RightArm => {
            if swing > 0.0 {
                // Chop forward and back over the swing.
                -(swing * std::f32::consts::PI).sin() * 1.4
            } else {
                -walk * 0.8
            }
        }
        _ => 0.0,
    }
}

pub fn skin_material(image: Handle<Image>) -> StandardMaterial {
    StandardMaterial {
        base_color_texture: Some(image),
        alpha_mode: AlphaMode::Mask(0.5),
        perceptual_roughness: 0.9,
        ..default()
    }
}

/// Spawns a player model (feet at the entity origin) and returns its root.
pub fn spawn_player_model(
    commands: &mut Commands,
    assets: &SkinAssets,
    material: Handle<StandardMaterial>,
    transform: Transform,
) -> Entity {
    commands
        .spawn((
            PlayerModel,
            ModelAnimation::default(),
            transform,
            Visibility::default(),
        ))
        .with_children(|parent| {
            for (part, mesh) in &assets.parts {
                let mesh_bundle = (Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()));
                match limb_pivot(*part) {
                    Some(pivot) => {
                        parent
                            .spawn((
                                Limb(*part),
                                Transform::from_translation(pivot * PIXEL_SCALE),
                                Visibility::default(),
                            ))
                            .with_children(|limb| {
                                limb.spawn((
                                    mesh_bundle,
                                    Transform::from_translation(
                                        (part.model_center() - pivot) * PIXEL_SCALE,
                                    ),
                                ));
                                if *part == BodyPart::RightArm {
                                    limb.spawn((
                                        HeldItemCube,
                                        Mesh3d(assets.held_cube.clone()),
                                        MeshMaterial3d(assets.held_material.clone()),
                                        Transform::from_translation(
                                            Vec3::new(0.0, -11.0, -2.5) * PIXEL_SCALE,
                                        ),
                                        Visibility::Hidden,
                                    ));
                                }
                            });
                    }
                    None => {
                        parent.spawn((
                            mesh_bundle,
                            Transform::from_translation(part.model_center() * PIXEL_SCALE),
                        ));
                    }
                }
            }
        })
        .id()
}

/// Advances walk cycles and poses limbs.
#[allow(clippy::type_complexity)]
pub fn animate_player_models(
    time: Res<Time>,
    mut models: Query<(&mut ModelAnimation, &Children), With<PlayerModel>>,
    mut limbs: Query<(&Limb, &mut Transform, Option<&Children>)>,
    mut held: Query<
        (&mut Visibility, &mut MeshMaterial3d<StandardMaterial>),
        (With<HeldItemCube>, Without<Limb>),
    >,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut item_materials: Local<
        bevy::utils::HashMap<crate::ui::inventory::Item, Handle<StandardMaterial>>,
    >,
) {
    let dt = time.delta_secs();
    for (mut anim, children) in &mut models {
        let speed = anim.walk_speed;
        anim.phase = (anim.phase + dt * speed * 2.2) % std::f32::consts::TAU;
        anim.swing_time = if anim.swinging {
            (anim.swing_time + dt / crate::player::SWING_SECS).min(1.0)
        } else {
            0.0
        };
        let amplitude = (speed / 4.0).min(1.0) * 0.9;
        for child in children.iter() {
            let Ok((limb, mut transform, limb_children)) = limbs.get_mut(*child) else {
                continue;
            };
            transform.rotation =
                Quat::from_rotation_x(limb_angle(limb.0, anim.phase, amplitude, anim.swing_time));
            for grandchild in limb_children.into_iter().flat_map(|c| c.iter()) {
                if let Ok((mut vis, mut material)) = held.get_mut(*grandchild) {
                    match anim.held {
                        Some(item) => {
                            *vis = Visibility::Inherited;
                            let handle = item_materials.entry(item).or_insert_with(|| {
                                let [r, g, b, _] = item.color();
                                materials.add(StandardMaterial {
                                    base_color: Color::srgb(r, g, b),
                                    perceptual_roughness: 0.9,
                                    ..default()
                                })
                            });
                            if material.0 != *handle {
                                material.0 = handle.clone();
                            }
                        }
                        None => *vis = Visibility::Hidden,
                    }
                }
            }
        }
    }
}

pub struct SkinPlugin;

impl Plugin for SkinPlugin {
    fn build(&self, app: &mut App) {
        let (skin, status) = match skin_path().map(|p| (Skin::load(&p), p)) {
            Some((Ok(skin), path)) => (skin, format!("Skin: {}", path.display())),
            Some((Err(SkinError::Io(_)), _)) | None => (
                Skin::default_skin(),
                "Skin: default (add Documents/skin.png)".to_string(),
            ),
            Some((Err(e), _)) => (Skin::default_skin(), format!("Skin error: {e}")),
        };
        info!("{status}");
        app.insert_resource(PlayerSkin { skin, status })
            .add_systems(PreStartup, setup_skin_assets)
            .add_systems(Update, animate_player_models);
    }
}

fn setup_skin_assets(
    mut commands: Commands,
    skin: Res<PlayerSkin>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let parts = BodyPart::ALL
        .iter()
        .map(|p| (*p, meshes.add(to_bevy_mesh(&part_mesh(*p)))))
        .collect();
    let local = images.add(skin_to_image(&skin.skin));
    let default_skin = images.add(skin_to_image(&Skin::default_skin()));
    commands.insert_resource(SkinAssets {
        parts,
        local_material: materials.add(skin_material(local)),
        default_skin,
        held_cube: meshes.add(Cuboid::new(0.25, 0.25, 0.25)),
        held_material: materials.add(StandardMaterial::default()),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([x as u8, y as u8, 7, 255])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn loads_valid_64x64_png() {
        let skin = Skin::from_png_bytes(&encode_png(64, 64)).unwrap();
        assert_eq!(skin.rgba().len(), SKIN_BYTES);
        assert_eq!(skin.pixel(10, 20), [10, 20, 7, 255]);
    }

    #[test]
    fn rejects_wrong_size_and_garbage() {
        assert_eq!(
            Skin::from_png_bytes(&encode_png(64, 32)),
            Err(SkinError::WrongSize {
                width: 64,
                height: 32
            })
        );
        assert!(matches!(
            Skin::from_png_bytes(b"not a png"),
            Err(SkinError::Decode(_))
        ));
        assert!(matches!(
            Skin::load(std::path::Path::new("/definitely/missing/skin.png")),
            Err(SkinError::Io(_))
        ));
        assert!(Skin::from_rgba(64, 64, vec![0; 10]).is_err());
    }

    #[test]
    fn loads_from_file() {
        let dir = std::env::temp_dir().join(format!("rustcraft-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("skin.png");
        std::fs::write(&path, encode_png(64, 64)).unwrap();
        assert!(Skin::load(&path).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn layout_matches_minecraft_format() {
        assert_eq!(face_rect(BodyPart::Head, Face::Front), [8, 8, 8, 8]);
        assert_eq!(face_rect(BodyPart::Head, Face::Top), [8, 0, 8, 8]);
        assert_eq!(face_rect(BodyPart::Body, Face::Front), [20, 20, 8, 12]);
        assert_eq!(face_rect(BodyPart::RightArm, Face::Front), [44, 20, 4, 12]);
        assert_eq!(face_rect(BodyPart::LeftLeg, Face::Front), [20, 52, 4, 12]);
        for part in BodyPart::ALL {
            for face in Face::ALL {
                let [x, y, w, h] = face_rect(part, face);
                assert!(
                    x + w <= SKIN_SIZE && y + h <= SKIN_SIZE,
                    "{part:?} {face:?}"
                );
                let [u0, v0, u1, v1] = uv_rect(part, face);
                assert!((0.0..=1.0).contains(&u0) && u1 <= 1.0 && v0 < v1 && u0 < u1);
            }
        }
    }

    #[test]
    fn default_skin_is_opaque_where_drawn() {
        let skin = Skin::default_skin();
        let [x, y, _, _] = face_rect(BodyPart::Body, Face::Front);
        assert_eq!(skin.pixel(x, y + 6)[3], 255);
        let [hx, hy, _, _] = face_rect(BodyPart::Head, Face::Front);
        assert_eq!(skin.pixel(hx + 1, hy + 4), [255, 255, 255, 255]);
    }

    #[test]
    fn limbs_swing_opposite_while_walking() {
        assert!(limb_pivot(BodyPart::Head).is_none());
        let hip = limb_pivot(BodyPart::RightLeg).unwrap();
        assert_eq!(hip.y, 12.0, "legs pivot at the hip");
        let phase = std::f32::consts::FRAC_PI_2;
        let r = limb_angle(BodyPart::RightLeg, phase, 0.8, 0.0);
        let l = limb_angle(BodyPart::LeftLeg, phase, 0.8, 0.0);
        assert!(r > 0.0 && (r + l).abs() < 1e-6);
        assert_eq!(limb_angle(BodyPart::RightLeg, phase, 0.0, 0.0), 0.0, "idle");
        assert!(
            limb_angle(BodyPart::RightArm, 0.0, 0.0, 0.5) < -1.0,
            "swing raises the arm"
        );
    }

    #[test]
    fn part_meshes_face_outward() {
        for part in BodyPart::ALL {
            let m = part_mesh(part);
            assert_eq!(m.positions.len(), 24);
            assert_eq!(m.indices.len(), 36);
            for tri in m.indices.chunks(3) {
                let p = |i: u32| Vec3::from(m.positions[i as usize]);
                let n = (p(tri[1]) - p(tri[0])).cross(p(tri[2]) - p(tri[0]));
                assert!(n.dot(Vec3::from(m.normals[tri[0] as usize])) > 0.0);
            }
        }
        let head = part_mesh(BodyPart::Head);
        let height = head.positions.iter().map(|p| p[1]).fold(f32::MIN, f32::max) * 2.0;
        assert!((height - 8.0 * PIXEL_SCALE).abs() < 1e-5);
    }
}
