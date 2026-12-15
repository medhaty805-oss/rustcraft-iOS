//! Modding engine: Lua scripts plus JSON/texture packs.
//!
//! * [`api`]  — the sandboxed Lua runtime and modding API.
//! * [`pack`] — discovering, importing and installing packages.
//!
//! Lua only runs where the world is authoritative (single player or the
//! host). Clients receive the host's enabled packages when joining, install
//! them (same block ids, recipes and textures) and run only
//! `on_player_tick` locally, for responsive movement mods like double jump.

pub mod api;
pub mod pack;

use crate::entities::SpawnMob;
use crate::player::{LocalPlayerId, Player, PlayerInput, PlayerStats};
use crate::ui::inventory::{Inventory, Item};
use crate::ui::{HudMessages, Recipes};
use crate::world::block::{self, BlockId};
use crate::world::{BlockEdited, BlockMaterials, EditCause, VoxelWorld};
use api::{ModAction, ModEngine, TickState};
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssetUsages;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use pack::{ModConfig, ModPackage, PackageStatus, Texture};
use std::path::PathBuf;

/// Where installed content came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ContentSource {
    #[default]
    Local,
    /// Received from the host we are connected to (read-only in the menu).
    Server,
}

/// The Lua engine. Lua states are not thread-safe, so this is a non-send
/// resource and systems using it run on the main thread.
#[derive(Default)]
pub struct ModRuntime {
    pub engine: Option<ModEngine>,
}

/// Mod state shown in the menu and synced to clients.
#[derive(Resource, Default)]
pub struct ModState {
    /// Every discovered package (local) or the server's set (when joined).
    pub packages: Vec<ModPackage>,
    pub statuses: Vec<PackageStatus>,
    pub config: ModConfig,
    pub source: ContentSource,
    /// Recent errors and script output, newest last.
    pub log: Vec<String>,
    /// Bumped whenever the menu should redraw.
    pub version: u64,
}

impl ModState {
    /// Packages that are enabled, in install order (what clients receive).
    pub fn enabled_packages(&self) -> Vec<ModPackage> {
        self.packages
            .iter()
            .filter(|p| self.config.is_enabled(&p.name))
            .cloned()
            .collect()
    }

    fn push_log(&mut self, lines: impl IntoIterator<Item = String>) {
        for line in lines {
            warn!("mod: {line}");
            self.log.push(line);
        }
        let excess = self.log.len().saturating_sub(40);
        self.log.drain(..excess);
    }
}

/// Requests from the Mods menu and the network layer.
#[derive(Event, Clone, Debug)]
pub enum ModCommand {
    Reload,
    Toggle(String),
    /// Opens the iOS Files picker (or explains where to copy files).
    Import,
    /// Install the host's content after joining.
    InstallServer(Vec<ModPackage>),
    /// Back to local mods after leaving a server.
    RestoreLocal,
}

/// A mod action to apply on this device (or forward to a remote player).
#[derive(Event, Clone, Debug)]
pub struct ModActionEvent(pub ModAction);

/// Whether this device runs world-affecting hooks (false on clients).
#[derive(Resource, Clone, Copy, Debug)]
pub struct ModAuthority(pub bool);

impl Default for ModAuthority {
    fn default() -> Self {
        ModAuthority(true)
    }
}

pub struct ModsPlugin;

impl Plugin for ModsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_non_send_resource(ModRuntime::default())
            .init_resource::<ModState>()
            .init_resource::<ModAuthority>()
            .add_event::<ModCommand>()
            .add_event::<ModActionEvent>()
            .add_systems(Startup, load_local_mods)
            .add_systems(
                Update,
                (
                    handle_mod_commands,
                    process_import_inbox,
                    fire_block_hooks,
                    fire_tick_hooks,
                    apply_mod_actions,
                )
                    .chain()
                    .after(crate::player::PlayerSet::Simulate),
            );
    }
}

/// `~/Documents/mods`, overridable with `RUSTCRAFT_MODS_DIR` for development.
pub fn mods_dir() -> Option<PathBuf> {
    std::env::var_os("RUSTCRAFT_MODS_DIR")
        .map(PathBuf::from)
        .or_else(pack::mods_dir)
}

/// Files picked in the iOS Files app land here before being imported.
pub fn import_inbox() -> Option<PathBuf> {
    mods_dir().map(|d| d.join(".inbox"))
}

#[cfg(target_os = "ios")]
mod ios_picker {
    use std::ffi::{c_char, CString};
    extern "C" {
        /// Implemented in `ios/FilePicker.m`.
        fn rc_present_import_picker(destination: *const c_char);
    }

    pub fn present(destination: &std::path::Path) -> bool {
        match CString::new(destination.to_string_lossy().as_bytes()) {
            Ok(path) => {
                // SAFETY: the callee copies the string before returning.
                unsafe { rc_present_import_picker(path.as_ptr()) };
                true
            }
            Err(_) => false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_into_world(
    packages: Vec<ModPackage>,
    config: ModConfig,
    source: ContentSource,
    runtime: &mut ModRuntime,
    state: &mut ModState,
    recipes: &mut Recipes,
    block_materials: &mut BlockMaterials,
    images: &mut Assets<Image>,
    materials: &mut Assets<StandardMaterial>,
) {
    match pack::install(&packages, &config) {
        Ok(installed) => {
            state.push_log(installed.log);
            state.statuses = installed.statuses;
            recipes.0 = installed.recipes;
            runtime.engine = Some(installed.engine);
            block_materials.0 = build_block_materials(&installed.textures, images, materials);
        }
        Err(e) => {
            state.push_log([format!("could not start Lua: {e}")]);
            runtime.engine = None;
        }
    }
    state.packages = packages;
    state.config = config;
    state.source = source;
    state.version += 1;
}

fn texture_image(texture: &Texture) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: texture.width,
            height: texture.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        texture.rgba.clone(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::nearest()
    });
    image
}

/// One material per textured or glowing block.
fn build_block_materials(
    textures: &[(BlockId, Texture)],
    images: &mut Assets<Image>,
    materials: &mut Assets<StandardMaterial>,
) -> bevy::utils::HashMap<BlockId, Handle<StandardMaterial>> {
    let mut map = bevy::utils::HashMap::default();
    for id in block::own_material_blocks() {
        let [r, g, b, a] = id.color();
        let color = Color::srgba(r, g, b, a);
        let light = id.light_level() as f32 / 15.0;
        let texture = textures.iter().find(|(b, _)| *b == id).map(|(_, t)| t);
        let mut material = StandardMaterial {
            base_color: if texture.is_some() {
                Color::WHITE
            } else {
                color
            },
            perceptual_roughness: 0.9,
            reflectance: 0.05,
            emissive: color.to_linear() * light * 1.5,
            ..default()
        };
        if let Some(t) = texture {
            material.base_color_texture = Some(images.add(texture_image(t)));
            if t.has_transparency() {
                material.alpha_mode = AlphaMode::Mask(0.5);
            }
        } else if id.is_translucent() {
            material.alpha_mode = AlphaMode::Blend;
        }
        map.insert(id, materials.add(material));
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn load_local_mods(
    mut runtime: NonSendMut<ModRuntime>,
    mut state: ResMut<ModState>,
    mut recipes: ResMut<Recipes>,
    mut block_materials: ResMut<BlockMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dir = mods_dir();
    let (packages, errors) = pack::discover(dir.as_deref());
    state.push_log(errors);
    let config = dir.as_deref().map(ModConfig::load).unwrap_or_default();
    install_into_world(
        packages,
        config,
        ContentSource::Local,
        &mut runtime,
        &mut state,
        &mut recipes,
        &mut block_materials,
        &mut images,
        &mut materials,
    );
    let enabled = state.statuses.iter().filter(|s| s.enabled).count();
    info!("loaded {enabled} mods");
}

#[allow(clippy::too_many_arguments)]
fn handle_mod_commands(
    mut commands: EventReader<ModCommand>,
    mut runtime: NonSendMut<ModRuntime>,
    mut state: ResMut<ModState>,
    mut recipes: ResMut<Recipes>,
    mut block_materials: ResMut<BlockMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut hud: ResMut<HudMessages>,
    mut world: ResMut<VoxelWorld>,
) {
    for command in commands.read() {
        let dir = mods_dir();
        let (packages, config, source) = match command {
            ModCommand::Reload | ModCommand::RestoreLocal => {
                if state.source == ContentSource::Server && matches!(command, ModCommand::Reload) {
                    hud.push("Mods are controlled by the server");
                    continue;
                }
                let (packages, errors) = pack::discover(dir.as_deref());
                state.push_log(errors);
                let config = dir.as_deref().map(ModConfig::load).unwrap_or_default();
                (packages, config, ContentSource::Local)
            }
            ModCommand::Toggle(name) => {
                if state.source == ContentSource::Server {
                    hud.push("Mods are controlled by the server");
                    continue;
                }
                let mut config = state.config.clone();
                let on = config.toggle(name);
                if let Some(dir) = &dir {
                    if let Err(e) = config.save(dir) {
                        state.push_log([format!("could not save mods.json: {e}")]);
                    }
                }
                hud.push(format!(
                    "{name} {}",
                    if on { "enabled" } else { "disabled" }
                ));
                (state.packages.clone(), config, ContentSource::Local)
            }
            ModCommand::Import => {
                let Some(inbox) = import_inbox() else {
                    hud.push("No Documents folder available");
                    continue;
                };
                let _ = std::fs::create_dir_all(&inbox);
                #[cfg(target_os = "ios")]
                if ios_picker::present(&inbox) {
                    continue;
                }
                hud.push(format!(
                    "Copy .lua/.png/.zip files into {}",
                    inbox.display()
                ));
                continue;
            }
            ModCommand::InstallServer(packages) => (
                packages.clone(),
                ModConfig::default(),
                ContentSource::Server,
            ),
        };
        install_into_world(
            packages,
            config,
            source,
            &mut runtime,
            &mut state,
            &mut recipes,
            &mut block_materials,
            &mut images,
            &mut materials,
        );
        world.mark_all_dirty();
        if matches!(command, ModCommand::Reload) {
            hud.push("Mods reloaded");
        }
    }
}

/// Imports files dropped into `mods/.inbox` (by the Files picker or by hand).
fn process_import_inbox(
    time: Res<Time>,
    mut timer: Local<f32>,
    mut hud: ResMut<HudMessages>,
    mut state: ResMut<ModState>,
    mut commands: EventWriter<ModCommand>,
) {
    *timer -= time.delta_secs();
    if *timer > 0.0 {
        return;
    }
    *timer = 1.0;
    let (Some(inbox), Some(mods)) = (import_inbox(), mods_dir()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&inbox) else {
        return;
    };
    let mut imported = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        match pack::import_file(&path, &mods) {
            Ok(msg) => {
                hud.push(msg);
                imported = true;
            }
            Err(e) => {
                hud.push(format!("Import failed: {e}"));
                state.push_log([e]);
            }
        }
        let _ = std::fs::remove_file(&path);
    }
    if imported && state.source == ContentSource::Local {
        commands.send(ModCommand::Reload);
    }
}

fn world_lookup(world: &VoxelWorld) -> impl Fn(IVec3) -> String + '_ {
    move |p| world.get_block(p).key()
}

/// Runs `on_block_break` / `on_block_place` for player edits (host or
/// single player only).
fn fire_block_hooks(
    runtime: NonSend<ModRuntime>,
    authority: Res<ModAuthority>,
    world: Res<VoxelWorld>,
    mut edits: EventReader<BlockEdited>,
    mut actions: EventWriter<ModActionEvent>,
    mut state: ResMut<ModState>,
) {
    let (Some(engine), true) = (&runtime.engine, authority.0) else {
        edits.clear();
        return;
    };
    let lookup = world_lookup(&world);
    for edit in edits.read() {
        if edit.cause != EditCause::Player {
            continue;
        }
        let produced = if edit.block == BlockId::Air {
            engine.fire_block_break(edit.player, edit.pos, &edit.previous.key(), &lookup)
        } else {
            engine.fire_block_place(edit.player, edit.pos, &edit.block.key(), &lookup)
        };
        actions.send_batch(produced.into_iter().map(ModActionEvent));
    }
    let log = engine.take_log();
    if !log.is_empty() {
        state.push_log(log);
    }
}

/// Runs `on_player_tick` for the local player (everywhere, including clients).
#[allow(clippy::too_many_arguments)]
fn fire_tick_hooks(
    runtime: NonSend<ModRuntime>,
    time: Res<Time>,
    input: Res<PlayerInput>,
    stats: Res<PlayerStats>,
    local: Res<LocalPlayerId>,
    world: Res<VoxelWorld>,
    players: Query<(&Player, &Transform)>,
    mut actions: EventWriter<ModActionEvent>,
    mut state: ResMut<ModState>,
) {
    let Some(engine) = &runtime.engine else {
        return;
    };
    let Ok((player, transform)) = players.get_single() else {
        return;
    };
    let tick = TickState {
        player: local.0,
        position: transform.translation,
        velocity: player.body.velocity,
        on_ground: player.body.on_ground,
        jump_pressed: input.jump_pressed,
        jump_held: input.jump,
        health: stats.health,
        dt: time.delta_secs(),
    };
    let produced = engine.fire_player_tick(&tick, &world_lookup(&world));
    actions.send_batch(produced.into_iter().map(ModActionEvent));
    let log = engine.take_log();
    if !log.is_empty() {
        state.push_log(log);
    }
}

/// Applies actions aimed at this device. Actions for other players are
/// forwarded by the network layer.
#[allow(clippy::too_many_arguments)]
fn apply_mod_actions(
    mut events: EventReader<ModActionEvent>,
    authority: Res<ModAuthority>,
    local: Res<LocalPlayerId>,
    mut world: ResMut<VoxelWorld>,
    mut inventory: ResMut<Inventory>,
    mut stats: ResMut<PlayerStats>,
    mut hud: ResMut<HudMessages>,
    mut chat: ResMut<crate::net::chat::ChatLog>,
    mut edits: EventWriter<BlockEdited>,
    mut spawn: EventWriter<SpawnMob>,
    mut players: Query<&mut Player>,
) {
    for ModActionEvent(action) in events.read() {
        let mine = |player: &u32| *player == local.0;
        match action {
            ModAction::Hud { player, text } if mine(player) => hud.push(text.clone()),
            ModAction::Give {
                player,
                item,
                count,
            } if mine(player) => match Item::from_key(item) {
                Some(item) => {
                    inventory.add(item, *count);
                }
                None => hud.push(format!("Mod tried to give unknown item '{item}'")),
            },
            ModAction::SetSpeed { player, value } if mine(player) => {
                stats.speed_multiplier = value.clamp(0.0, 10.0)
            }
            ModAction::SetJump { player, value } if mine(player) => {
                stats.jump_multiplier = value.clamp(0.0, 5.0)
            }
            ModAction::SetHealth { player, value } if mine(player) => stats.set_health(*value),
            ModAction::SetVelocity { player, velocity } if mine(player) => {
                for mut p in &mut players {
                    for (axis, v) in velocity.iter().enumerate() {
                        if let Some(v) = v {
                            p.body.velocity[axis] = v.clamp(-60.0, 60.0);
                        }
                    }
                    if velocity[1].is_some_and(|v| v > 0.0) {
                        p.body.on_ground = false;
                    }
                }
            }
            // World-changing actions only where the world is authoritative.
            ModAction::SetBlock { pos, block: key } if authority.0 => match block::by_key(key) {
                Some(block) => {
                    let previous = world.get_block(*pos);
                    if world.set_block(*pos, block) {
                        edits.send(BlockEdited {
                            pos: *pos,
                            block,
                            previous,
                            cause: EditCause::Mod,
                            player: local.0,
                        });
                    }
                }
                None => hud.push(format!("Mod tried to place unknown block '{key}'")),
            },
            ModAction::SpawnEntity { kind, pos } if authority.0 => {
                spawn.send(SpawnMob {
                    kind: kind.clone(),
                    position: *pos,
                });
            }
            ModAction::Broadcast { text } if authority.0 => chat.push_system(text.clone()),
            _ => {}
        }
    }
}
