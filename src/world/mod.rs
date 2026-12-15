//! Voxel world: blocks, chunks, terrain generation, meshing and lighting.

pub mod block;
pub mod chunk;
pub mod daynight;
pub mod generation;
pub mod meshing;
pub mod raycast;

use bevy::prelude::*;
use bevy::render::mesh::{Indices, PrimitiveTopology};
use bevy::render::render_asset::RenderAssetUsages;
use bevy::utils::{HashMap, HashSet};

pub use block::BlockId;
pub use chunk::{Chunk, ChunkPos, CHUNK_HEIGHT, CHUNK_SIZE};
pub use daynight::DayNightCycle;
pub use generation::{TerrainGenerator, SEA_LEVEL};
pub use meshing::{greedy_mesh, MeshData};

/// Default world seed used for single player and when hosting.
pub const DEFAULT_SEED: u32 = 0x5EED_C0DE;

/// The loaded voxel world. Chunk storage is pure data; render entities are
/// tracked alongside so chunks can be re-meshed or unloaded.
#[derive(Resource)]
pub struct VoxelWorld {
    generator: TerrainGenerator,
    chunks: HashMap<ChunkPos, Chunk>,
    /// Player/network edits, re-applied whenever a chunk is (re)generated.
    edits: HashMap<IVec3, BlockId>,
    dirty: HashSet<ChunkPos>,
    render: HashMap<ChunkPos, Vec<Entity>>,
    pending_despawn: Vec<Entity>,
}

impl VoxelWorld {
    pub fn new(seed: u32) -> Self {
        VoxelWorld {
            generator: TerrainGenerator::new(seed),
            chunks: HashMap::default(),
            edits: HashMap::default(),
            dirty: HashSet::default(),
            render: HashMap::default(),
            pending_despawn: Vec::new(),
        }
    }

    pub fn seed(&self) -> u32 {
        self.generator.seed()
    }

    /// Replaces the world with a freshly seeded one (e.g. after joining a host).
    pub fn reset(&mut self, seed: u32) {
        for (_, entities) in self.render.drain() {
            self.pending_despawn.extend(entities);
        }
        self.generator = TerrainGenerator::new(seed);
        self.chunks.clear();
        self.edits.clear();
        self.dirty.clear();
    }

    pub fn is_loaded(&self, pos: ChunkPos) -> bool {
        self.chunks.contains_key(&pos)
    }

    pub fn loaded_chunks(&self) -> usize {
        self.chunks.len()
    }

    /// Generates (or regenerates) a chunk and marks it and its neighbours dirty.
    pub fn load_chunk(&mut self, pos: ChunkPos) {
        let mut chunk = self.generator.generate_chunk(pos);
        let origin = pos.origin();
        for (world_pos, block) in &self.edits {
            if ChunkPos::from_block(*world_pos) == pos {
                chunk.set(*world_pos - origin, *block);
            }
        }
        self.chunks.insert(pos, chunk);
        self.dirty.insert(pos);
        for offset in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
            let n = ChunkPos(pos.0 + offset);
            if self.chunks.contains_key(&n) {
                self.dirty.insert(n);
            }
        }
    }

    pub fn unload_chunk(&mut self, pos: ChunkPos) {
        self.chunks.remove(&pos);
        self.dirty.remove(&pos);
        if let Some(entities) = self.render.remove(&pos) {
            self.pending_despawn.extend(entities);
        }
    }

    pub fn get_block(&self, pos: IVec3) -> BlockId {
        if !(0..CHUNK_HEIGHT).contains(&pos.y) {
            return BlockId::Air;
        }
        self.chunks
            .get(&ChunkPos::from_block(pos))
            .map(|c| c.get(ChunkPos::local(pos)))
            .unwrap_or(BlockId::Air)
    }

    pub fn is_solid(&self, pos: IVec3) -> bool {
        self.get_block(pos).is_solid()
    }

    /// Sets a block, recording the edit. Returns false if out of the world's
    /// vertical range or if nothing changed.
    pub fn set_block(&mut self, pos: IVec3, block: BlockId) -> bool {
        if !(0..CHUNK_HEIGHT).contains(&pos.y) {
            return false;
        }
        let chunk_pos = ChunkPos::from_block(pos);
        let local = ChunkPos::local(pos);
        if let Some(chunk) = self.chunks.get_mut(&chunk_pos) {
            if chunk.get(local) == block {
                return false;
            }
            chunk.set(local, block);
            self.dirty.insert(chunk_pos);
            // Faces on the shared border of the neighbouring chunk may change.
            let mut mark = |offset: IVec2| {
                let n = ChunkPos(chunk_pos.0 + offset);
                if self.chunks.contains_key(&n) {
                    self.dirty.insert(n);
                }
            };
            if local.x == 0 {
                mark(IVec2::NEG_X);
            }
            if local.x == CHUNK_SIZE - 1 {
                mark(IVec2::X);
            }
            if local.z == 0 {
                mark(IVec2::NEG_Y);
            }
            if local.z == CHUNK_SIZE - 1 {
                mark(IVec2::Y);
            }
        }
        self.edits.insert(pos, block);
        true
    }

    /// Height of the highest solid block in a column (generating if unloaded).
    pub fn surface_height(&self, x: i32, z: i32) -> i32 {
        let pos = ChunkPos::from_block(IVec3::new(x, 0, z));
        match self.chunks.get(&pos) {
            Some(chunk) => {
                let local = ChunkPos::local(IVec3::new(x, 0, z));
                (0..CHUNK_HEIGHT)
                    .rev()
                    .find(|&y| chunk.get(IVec3::new(local.x, y, local.z)).is_solid())
                    .unwrap_or(0)
            }
            None => self.generator.height_at(x, z),
        }
    }

    /// Builds mesh data for a loaded chunk, culling against loaded neighbours.
    pub fn mesh_chunk(&self, pos: ChunkPos) -> Option<meshing::ChunkMeshes> {
        let chunk = self.chunks.get(&pos)?;
        let origin = pos.origin();
        Some(greedy_mesh(chunk, |local| self.get_block(origin + local)))
    }

    /// Queues every loaded chunk for re-meshing (after block definitions change).
    pub fn mark_all_dirty(&mut self) {
        let all: Vec<ChunkPos> = self.chunks.keys().copied().collect();
        self.dirty.extend(all);
    }

    /// Every recorded edit, for sending to players who join later.
    pub fn edits(&self) -> impl Iterator<Item = (IVec3, BlockId)> + '_ {
        self.edits.iter().map(|(p, b)| (*p, *b))
    }

    fn take_dirty(&mut self, max: usize) -> Vec<ChunkPos> {
        let picked: Vec<ChunkPos> = self.dirty.iter().take(max).copied().collect();
        for p in &picked {
            self.dirty.remove(p);
        }
        picked
    }
}

/// Settings controlling world size and streaming.
#[derive(Resource, Clone, Debug)]
pub struct WorldSettings {
    pub seed: u32,
    /// Radius in chunks around the anchor that stays loaded.
    pub render_distance: i32,
    pub chunks_generated_per_frame: usize,
    pub chunks_meshed_per_frame: usize,
}

impl Default for WorldSettings {
    fn default() -> Self {
        WorldSettings {
            seed: DEFAULT_SEED,
            render_distance: if cfg!(target_os = "ios") { 4 } else { 6 },
            chunks_generated_per_frame: 2,
            chunks_meshed_per_frame: 4,
        }
    }
}

/// Entities with this component keep chunks around them loaded.
#[derive(Component, Default)]
pub struct ChunkAnchor;

/// Marker for the sun light.
#[derive(Component)]
pub struct Sun;

/// Who changed a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCause {
    /// A player on this device (or, on the host, a remote player whose edit
    /// was just received: see `player`).
    Player,
    /// A Lua mod action.
    Mod,
    /// A change received from the host that is already authoritative.
    Network,
}

/// Emitted whenever a block changes.
#[derive(Event, Clone, Copy, Debug, PartialEq)]
pub struct BlockEdited {
    pub pos: IVec3,
    pub block: BlockId,
    pub previous: BlockId,
    pub cause: EditCause,
    /// Player responsible (0 = this device's player / the host).
    pub player: u32,
}

impl BlockEdited {
    /// Whether this device should broadcast the edit to other players.
    pub fn should_broadcast(&self) -> bool {
        self.cause != EditCause::Network
    }
}

#[derive(Resource)]
pub struct ChunkMaterials {
    pub opaque: Handle<StandardMaterial>,
    pub translucent: Handle<StandardMaterial>,
}

/// Materials of blocks rendered with their own texture or light, filled in by
/// the mod loader. Chunks are re-meshed whenever this changes.
#[derive(Resource, Default)]
pub struct BlockMaterials(pub HashMap<BlockId, Handle<StandardMaterial>>);

#[derive(Resource, Deref, DerefMut, Default)]
pub struct WorldClock(pub DayNightCycle);

pub struct WorldPlugin;

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        let settings = app
            .world()
            .get_resource::<WorldSettings>()
            .cloned()
            .unwrap_or_default();
        app.insert_resource(VoxelWorld::new(settings.seed))
            .insert_resource(settings)
            .init_resource::<WorldClock>()
            .init_resource::<BlockMaterials>()
            .insert_resource(ClearColor(Color::srgb(0.5, 0.74, 0.98)))
            .add_event::<BlockEdited>()
            .add_systems(Startup, setup_world)
            .add_systems(
                Update,
                (stream_chunks, remesh_dirty_chunks, update_day_night).chain(),
            );
    }
}

/// Converts engine-agnostic mesh data into a Bevy mesh.
pub fn to_bevy_mesh(data: &MeshData) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, data.positions.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, data.normals.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, data.uvs.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, data.colors.clone())
    .with_inserted_indices(Indices::U32(data.indices.clone()))
}

fn setup_world(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut world: ResMut<VoxelWorld>,
) {
    commands.insert_resource(ChunkMaterials {
        opaque: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.95,
            reflectance: 0.05,
            ..default()
        }),
        translucent: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            alpha_mode: AlphaMode::Blend,
            perceptual_roughness: 0.2,
            double_sided: true,
            cull_mode: None,
            ..default()
        }),
    });

    // Generate the spawn area synchronously so the player has ground to stand on.
    for x in -1..=1 {
        for z in -1..=1 {
            world.load_chunk(ChunkPos::new(x, z));
        }
    }

    commands.spawn((
        Sun,
        DirectionalLight {
            illuminance: 10_000.0,
            shadows_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.3, 1.0, 0.2).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(AmbientLight {
        color: Color::WHITE,
        brightness: 400.0,
    });
}

fn stream_chunks(
    mut commands: Commands,
    mut world: ResMut<VoxelWorld>,
    settings: Res<WorldSettings>,
    anchors: Query<&Transform, With<ChunkAnchor>>,
) {
    for entity in std::mem::take(&mut world.pending_despawn) {
        if let Some(mut e) = commands.get_entity(entity) {
            e.despawn();
        }
    }

    let centers: Vec<ChunkPos> = anchors
        .iter()
        .map(|t| ChunkPos::from_block(t.translation.floor().as_ivec3()))
        .collect();
    if centers.is_empty() {
        return;
    }
    let r = settings.render_distance;

    // Load missing chunks, nearest first.
    let mut missing: Vec<(i32, ChunkPos)> = Vec::new();
    for c in &centers {
        for dz in -r..=r {
            for dx in -r..=r {
                let pos = ChunkPos(c.0 + IVec2::new(dx, dz));
                if dx * dx + dz * dz <= r * r && !world.is_loaded(pos) {
                    missing.push((dx * dx + dz * dz, pos));
                }
            }
        }
    }
    missing.sort_by_key(|(d, _)| *d);
    missing.dedup_by_key(|(_, p)| *p);
    for (_, pos) in missing
        .into_iter()
        .take(settings.chunks_generated_per_frame)
    {
        world.load_chunk(pos);
    }

    // Unload chunks that are out of range of every anchor.
    let keep = r + 2;
    let far: Vec<ChunkPos> = world
        .chunks
        .keys()
        .filter(|p| {
            centers.iter().all(|c| {
                let d = p.0 - c.0;
                d.x.abs() > keep || d.y.abs() > keep
            })
        })
        .copied()
        .collect();
    for pos in far {
        world.unload_chunk(pos);
    }
}

fn remesh_dirty_chunks(
    mut commands: Commands,
    mut world: ResMut<VoxelWorld>,
    mut meshes: ResMut<Assets<Mesh>>,
    materials: Option<Res<ChunkMaterials>>,
    block_materials: Res<BlockMaterials>,
    settings: Res<WorldSettings>,
) {
    let Some(materials) = materials else {
        return;
    };
    if block_materials.is_changed() && !block_materials.is_added() {
        world.mark_all_dirty();
    }
    for pos in world.take_dirty(settings.chunks_meshed_per_frame) {
        let Some(chunk_meshes) = world.mesh_chunk(pos) else {
            continue;
        };
        if let Some(old) = world.render.remove(&pos) {
            for e in old {
                if let Some(mut e) = commands.get_entity(e) {
                    e.despawn();
                }
            }
        }
        let origin = pos.origin().as_vec3();
        let mut entities = Vec::new();
        let mut parts = vec![
            (&chunk_meshes.opaque, &materials.opaque),
            (&chunk_meshes.translucent, &materials.translucent),
        ];
        for (block, data) in &chunk_meshes.per_block {
            let fallback = if block.is_translucent() {
                &materials.translucent
            } else {
                &materials.opaque
            };
            parts.push((data, block_materials.0.get(block).unwrap_or(fallback)));
        }
        for (data, material) in parts {
            if data.is_empty() {
                continue;
            }
            let entity = commands
                .spawn((
                    Mesh3d(meshes.add(to_bevy_mesh(data))),
                    MeshMaterial3d(material.clone()),
                    Transform::from_translation(origin),
                ))
                .id();
            entities.push(entity);
        }
        world.render.insert(pos, entities);
    }
}

fn update_day_night(
    time: Res<Time>,
    mut clock: ResMut<WorldClock>,
    mut sun: Query<(&mut DirectionalLight, &mut Transform), With<Sun>>,
    mut ambient: ResMut<AmbientLight>,
    mut clear: ResMut<ClearColor>,
    mut fog: Query<&mut DistanceFog>,
) {
    clock.advance(time.delta_secs());
    let angle = clock.sun_angle();
    let sky = clock.sky_color();
    let sky_color = Color::srgb(sky[0], sky[1], sky[2]);
    for (mut light, mut transform) in &mut sun {
        light.illuminance = clock.sun_illuminance();
        let dir = Vec3::new(angle.cos(), angle.sin(), 0.35).normalize();
        *transform = Transform::from_translation(dir).looking_at(Vec3::ZERO, Vec3::Y);
    }
    ambient.brightness = clock.ambient_brightness();
    clear.0 = sky_color;
    for mut f in &mut fog {
        f.color = sky_color;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_get_across_chunks() {
        let mut world = VoxelWorld::new(1);
        world.load_chunk(ChunkPos::new(0, 0));
        world.load_chunk(ChunkPos::new(-1, 0));
        let p = IVec3::new(-1, 200, 3);
        assert_eq!(world.get_block(p), BlockId::Air);
        assert!(world.set_block(p, BlockId::Glass));
        assert_eq!(world.get_block(p), BlockId::Glass);
        assert!(
            !world.set_block(p, BlockId::Glass),
            "no-op edits report false"
        );
        assert!(!world.set_block(IVec3::new(0, 300, 0), BlockId::Stone));
        // Editing a border block dirties the neighbour chunk too.
        assert!(world.dirty.contains(&ChunkPos::new(0, 0)));
    }

    #[test]
    fn edits_survive_reload() {
        let mut world = VoxelWorld::new(1);
        let pos = ChunkPos::new(2, 2);
        world.load_chunk(pos);
        let p = pos.origin() + IVec3::new(4, 150, 4);
        world.set_block(p, BlockId::Planks);
        world.unload_chunk(pos);
        assert_eq!(world.get_block(p), BlockId::Air);
        world.load_chunk(pos);
        assert_eq!(world.get_block(p), BlockId::Planks);
    }

    #[test]
    fn surface_height_matches_generator() {
        let mut world = VoxelWorld::new(5);
        let gen = TerrainGenerator::new(5);
        assert_eq!(world.surface_height(3, 3), gen.height_at(3, 3));
        world.load_chunk(ChunkPos::new(0, 0));
        assert!(world.surface_height(3, 3) >= gen.height_at(3, 3));
        assert!(world.mesh_chunk(ChunkPos::new(0, 0)).is_some());
        assert!(world.mesh_chunk(ChunkPos::new(9, 9)).is_none());
    }

    #[test]
    fn reset_clears_state() {
        let mut world = VoxelWorld::new(1);
        world.load_chunk(ChunkPos::new(0, 0));
        world.reset(77);
        assert_eq!(world.seed(), 77);
        assert_eq!(world.loaded_chunks(), 0);
    }

    #[test]
    fn bevy_mesh_conversion() {
        let mut chunk = Chunk::new(ChunkPos::default());
        chunk.set(IVec3::new(1, 1, 1), BlockId::Stone);
        let data = greedy_mesh(&chunk, |_| BlockId::Air).opaque;
        let mesh = to_bevy_mesh(&data);
        assert_eq!(mesh.count_vertices(), 24);
        assert_eq!(mesh.indices().map(|i| i.len()), Some(36));
    }
}
