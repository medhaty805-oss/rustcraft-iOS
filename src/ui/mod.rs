//! HUD: hotbar, crosshair, status line, touch buttons, HUD messages and the
//! crafting/smelting panel, plus the menus ([`menu`]), chat overlay
//! ([`chat`]) and text input ([`keyboard`]).

pub mod chat;
pub mod crafting;
pub mod inventory;
pub mod keyboard;
pub mod menu;

use crate::net::NetStatus;
use crate::player::{Player, PlayerInput, PlayerStats, TouchState, UiTouchBlockers};
use crate::skins::PlayerSkin;
use crate::world::{BlockId, VoxelWorld, WorldClock};
use bevy::prelude::*;
use crafting::{can_craft, can_smelt, craft, smelt, RecipeBook};
use inventory::{Inventory, HOTBAR_SLOTS};
use keyboard::{FieldId, TextFields};
use menu::{MenuState, Screen};

const SLOT_SIZE: f32 = 52.0;
pub(crate) const BUTTON_BG: Color = Color::srgba(0.1, 0.1, 0.12, 0.65);
pub(crate) const BUTTON_PRESSED: Color = Color::srgba(0.35, 0.35, 0.4, 0.85);
pub(crate) const TEXT_COLOR: Color = Color::srgb(0.95, 0.95, 0.95);
const HUD_MESSAGE_SECS: f32 = 4.0;
const MAX_HUD_MESSAGES: usize = 4;

/// Short messages shown at the top of the screen (from mods, the game and
/// the network), each for a few seconds.
#[derive(Resource, Default, Debug, Clone)]
pub struct HudMessages {
    pub messages: Vec<(String, f32)>,
}

impl HudMessages {
    pub fn push(&mut self, text: impl Into<String>) {
        let text = text.into();
        info!("hud: {text}");
        self.messages.push((text, HUD_MESSAGE_SECS));
        let excess = self.messages.len().saturating_sub(MAX_HUD_MESSAGES);
        self.messages.drain(..excess);
    }

    /// Ages messages; returns true if any expired.
    pub fn tick(&mut self, dt: f32) -> bool {
        let before = self.messages.len();
        for (_, left) in &mut self.messages {
            *left -= dt;
        }
        self.messages.retain(|(_, left)| *left > 0.0);
        before != self.messages.len()
    }

    pub fn text(&self) -> String {
        self.messages
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Marks UI nodes whose screen area should not start gameplay touches.
#[derive(Component)]
pub struct BlocksTouch;

#[derive(Component)]
struct HotbarSlot(usize);
#[derive(Component)]
struct HotbarIcon(usize);
#[derive(Component)]
struct HotbarLabel(usize);
#[derive(Component)]
struct StatusText;
#[derive(Component)]
struct CraftPanel;
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
enum CraftButton {
    Craft(usize),
    Smelt(usize),
}
#[derive(Component)]
struct HudText;
#[derive(Component)]
struct JoystickBase;
#[derive(Component)]
struct JoystickKnob;

#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
enum HudButton {
    View,
    Craft,
    Chat,
    Menu,
}

impl HudButton {
    fn label(self) -> &'static str {
        match self {
            HudButton::View => "View",
            HudButton::Craft => "Craft",
            HudButton::Chat => "Chat",
            HudButton::Menu => "Menu",
        }
    }
}

#[derive(Resource, Default)]
pub struct UiState {
    pub craft_open: bool,
}

/// The active recipe book (built-in recipes plus those added by mods).
#[derive(Resource, Default, Deref, DerefMut)]
pub struct Recipes(pub RecipeBook);

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Inventory>()
            .init_resource::<UiState>()
            .init_resource::<Recipes>()
            .init_resource::<HudMessages>()
            .add_plugins((keyboard::KeyboardPlugin, menu::MenuPlugin, chat::ChatPlugin))
            .add_systems(Startup, build_hud)
            .add_systems(
                Update,
                (
                    update_touch_blockers,
                    hotbar_buttons,
                    hud_buttons,
                    craft_buttons,
                )
                    .before(crate::player::PlayerSet::Input),
            )
            .add_systems(
                Update,
                (
                    refresh_hotbar,
                    rebuild_craft_panel,
                    refresh_craft_panel,
                    refresh_status,
                    refresh_hud_messages,
                    refresh_joystick,
                )
                    .chain()
                    .after(crate::player::PlayerSet::Simulate),
            );
    }
}

fn srgba(c: [f32; 4]) -> Color {
    Color::srgba(c[0], c[1], c[2], c[3])
}

pub(crate) fn text(value: impl Into<String>, size: f32) -> (Text, TextFont, TextColor) {
    (
        Text::new(value),
        TextFont {
            font_size: size,
            ..default()
        },
        TextColor(TEXT_COLOR),
    )
}

fn build_hud(mut commands: Commands) {
    // Crosshair.
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|p| {
            p.spawn(text("+", 28.0));
        });

    // Status line.
    commands.spawn((
        StatusText,
        text("", 14.0),
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(12.0),
            top: Val::Px(10.0),
            max_width: Val::Percent(55.0),
            ..default()
        },
    ));

    // HUD messages (top centre).
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            top: Val::Px(64.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|p| {
            p.spawn((
                HudText,
                text("", 18.0),
                TextLayout::new_with_justify(JustifyText::Center),
                Node {
                    padding: UiRect::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(Color::NONE),
            ));
        });

    // Top-right buttons.
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            right: Val::Px(12.0),
            top: Val::Px(10.0),
            column_gap: Val::Px(8.0),
            ..default()
        })
        .with_children(|row| {
            for button in [
                HudButton::View,
                HudButton::Craft,
                HudButton::Chat,
                HudButton::Menu,
            ] {
                row.spawn((
                    button,
                    Button,
                    BlocksTouch,
                    Node {
                        padding: UiRect::axes(Val::Px(14.0), Val::Px(10.0)),
                        ..default()
                    },
                    BackgroundColor(BUTTON_BG),
                    BorderRadius::all(Val::Px(8.0)),
                ))
                .with_children(|b| {
                    b.spawn(text(button.label(), 16.0));
                });
            }
        });

    // Crafting panel.
    commands.spawn((
        CraftPanel,
        BlocksTouch,
        Node {
            position_type: PositionType::Absolute,
            right: Val::Px(12.0),
            top: Val::Px(60.0),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(6.0),
            padding: UiRect::all(Val::Px(8.0)),
            max_height: Val::Percent(75.0),
            overflow: Overflow::clip(),
            display: Display::None,
            ..default()
        },
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.55)),
        BorderRadius::all(Val::Px(8.0)),
    ));

    // Hotbar.
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(10.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            column_gap: Val::Px(4.0),
            ..default()
        })
        .with_children(|bar| {
            for i in 0..HOTBAR_SLOTS {
                bar.spawn((
                    HotbarSlot(i),
                    Button,
                    BlocksTouch,
                    Node {
                        width: Val::Px(SLOT_SIZE),
                        height: Val::Px(SLOT_SIZE),
                        border: UiRect::all(Val::Px(3.0)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    BackgroundColor(BUTTON_BG),
                    BorderColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                ))
                .with_children(|slot| {
                    slot.spawn((
                        HotbarIcon(i),
                        Node {
                            width: Val::Px(30.0),
                            height: Val::Px(30.0),
                            position_type: PositionType::Absolute,
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                    ));
                    slot.spawn((
                        HotbarLabel(i),
                        text("", 12.0),
                        Node {
                            position_type: PositionType::Absolute,
                            bottom: Val::Px(1.0),
                            right: Val::Px(3.0),
                            ..default()
                        },
                    ));
                });
            }
        });

    // On-screen jump button and joystick (touch devices).
    let touch_ui = cfg!(any(target_os = "ios", target_os = "android"));
    let config = crate::player::touch::TouchConfig::default();
    let r = config.jump_button_radius;
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(config.jump_button_inset.x - r),
                bottom: Val::Px(config.jump_button_inset.y - r),
                width: Val::Px(r * 2.0),
                height: Val::Px(r * 2.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                display: if touch_ui {
                    Display::Flex
                } else {
                    Display::None
                },
                ..default()
            },
            BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.18)),
            BorderRadius::MAX,
        ))
        .with_children(|b| {
            b.spawn(text("JUMP", 16.0));
        });
    let base = config.joystick_radius * 2.0;
    commands.spawn((
        JoystickBase,
        Node {
            position_type: PositionType::Absolute,
            width: Val::Px(base),
            height: Val::Px(base),
            display: Display::None,
            ..default()
        },
        BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.12)),
        BorderRadius::MAX,
    ));
    commands.spawn((
        JoystickKnob,
        Node {
            position_type: PositionType::Absolute,
            width: Val::Px(56.0),
            height: Val::Px(56.0),
            display: Display::None,
            ..default()
        },
        BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.35)),
        BorderRadius::MAX,
    ));
}

fn update_touch_blockers(
    mut blockers: ResMut<UiTouchBlockers>,
    nodes: Query<(&ComputedNode, &GlobalTransform, &InheritedVisibility), With<BlocksTouch>>,
) {
    blockers.0.clear();
    for (node, transform, visible) in &nodes {
        if !visible.get() || node.size() == Vec2::ZERO {
            continue;
        }
        let scale = node.inverse_scale_factor();
        blockers.0.push(Rect::from_center_size(
            transform.translation().truncate() * scale,
            node.size() * scale,
        ));
    }
}

fn hotbar_buttons(
    mut inventory: ResMut<Inventory>,
    slots: Query<(&Interaction, &HotbarSlot), Changed<Interaction>>,
) {
    for (interaction, slot) in &slots {
        if *interaction == Interaction::Pressed {
            inventory.select(slot.0);
        }
    }
}

fn hud_buttons(
    mut state: ResMut<UiState>,
    mut input: ResMut<PlayerInput>,
    mut menu: ResMut<MenuState>,
    mut fields: ResMut<TextFields>,
    mut buttons: Query<(&Interaction, &HudButton, &mut BackgroundColor), Changed<Interaction>>,
) {
    for (interaction, button, mut bg) in &mut buttons {
        bg.0 = if *interaction == Interaction::Pressed {
            BUTTON_PRESSED
        } else {
            BUTTON_BG
        };
        if *interaction != Interaction::Pressed {
            continue;
        }
        match button {
            HudButton::View => input.toggle_view = true,
            HudButton::Craft => state.craft_open = !state.craft_open,
            HudButton::Chat => fields.focus = Some(FieldId::Chat),
            HudButton::Menu => menu.screen = Some(Screen::Pause),
        }
    }
}

/// Whether a block of the given kind is within 3 blocks of the player.
fn near_block(world: &VoxelWorld, feet: Vec3, block: BlockId) -> bool {
    let center = feet.floor().as_ivec3();
    (-3..=3).any(|dy| {
        (-3..=3)
            .any(|dz| (-3..=3).any(|dx| world.get_block(center + IVec3::new(dx, dy, dz)) == block))
    })
}

fn near_table(world: &VoxelWorld, feet: Vec3) -> bool {
    near_block(world, feet, BlockId::CraftingTable)
}

fn near_furnace(world: &VoxelWorld, feet: Vec3) -> bool {
    near_block(world, feet, BlockId::Furnace)
}

fn craft_buttons(
    mut inventory: ResMut<Inventory>,
    recipes: Res<Recipes>,
    world: Res<VoxelWorld>,
    players: Query<&Transform, With<Player>>,
    buttons: Query<(&Interaction, &CraftButton), Changed<Interaction>>,
) {
    let feet = players.get_single().map(|t| t.translation).ok();
    let table = feet.is_some_and(|f| near_table(&world, f));
    let furnace = feet.is_some_and(|f| near_furnace(&world, f));
    for (interaction, button) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match *button {
            CraftButton::Craft(i) => {
                if let Some(recipe) = recipes.recipes.get(i) {
                    craft(&mut inventory, recipe, table);
                }
            }
            CraftButton::Smelt(i) => {
                if let Some(recipe) = recipes.smelting.get(i) {
                    smelt(&mut inventory, recipe, furnace);
                }
            }
        }
    }
}

/// Rebuilds the craft panel's buttons whenever the recipe book changes
/// (start-up, mod reloads, joining a server with modded recipes).
fn rebuild_craft_panel(
    mut commands: Commands,
    recipes: Res<Recipes>,
    panels: Query<Entity, With<CraftPanel>>,
) {
    if !recipes.is_changed() {
        return;
    }
    for panel in &panels {
        commands.entity(panel).despawn_descendants();
        commands.entity(panel).with_children(|panel| {
            let crafting = recipes.recipes.iter().enumerate().map(|(i, r)| {
                let label = if r.needs_table() {
                    format!("{} (table)", r.describe())
                } else {
                    r.describe()
                };
                (CraftButton::Craft(i), label)
            });
            let smelting = recipes
                .smelting
                .iter()
                .enumerate()
                .map(|(i, r)| (CraftButton::Smelt(i), format!("{} (furnace)", r.describe())));
            for (button, label) in crafting.chain(smelting) {
                panel
                    .spawn((
                        button,
                        Button,
                        Node {
                            padding: UiRect::axes(Val::Px(10.0), Val::Px(7.0)),
                            ..default()
                        },
                        BackgroundColor(BUTTON_BG),
                        BorderRadius::all(Val::Px(6.0)),
                    ))
                    .with_children(|b| {
                        b.spawn(text(label, 14.0));
                    });
            }
        });
    }
}

fn refresh_hotbar(
    inventory: Res<Inventory>,
    mut slots: Query<(&HotbarSlot, &mut BorderColor)>,
    mut icons: Query<(&HotbarIcon, &mut BackgroundColor)>,
    mut labels: Query<(&HotbarLabel, &mut Text)>,
) {
    if !inventory.is_changed() {
        return;
    }
    for (slot, mut border) in &mut slots {
        border.0 = if slot.0 == inventory.selected() {
            Color::srgb(1.0, 1.0, 1.0)
        } else {
            Color::srgba(0.0, 0.0, 0.0, 0.6)
        };
    }
    for (icon, mut bg) in &mut icons {
        bg.0 = inventory
            .slot(icon.0)
            .map(|s| srgba(s.item.color()))
            .unwrap_or(Color::NONE);
    }
    for (label, mut text) in &mut labels {
        text.0 = match inventory.slot(label.0) {
            Some(s) if s.count > 1 => s.count.to_string(),
            Some(s) => s.item.short_name(),
            None => String::new(),
        };
    }
}

fn refresh_craft_panel(
    state: Res<UiState>,
    inventory: Res<Inventory>,
    recipes: Res<Recipes>,
    world: Res<VoxelWorld>,
    players: Query<&Transform, With<Player>>,
    mut panel: Query<&mut Node, With<CraftPanel>>,
    mut buttons: Query<(&CraftButton, &Interaction, &mut BackgroundColor)>,
) {
    for mut node in &mut panel {
        node.display = if state.craft_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if !state.craft_open {
        return;
    }
    let feet = players.get_single().map(|t| t.translation).ok();
    let table = feet.is_some_and(|f| near_table(&world, f));
    let furnace = feet.is_some_and(|f| near_furnace(&world, f));
    for (button, interaction, mut bg) in &mut buttons {
        let ok = match *button {
            CraftButton::Craft(i) => recipes
                .recipes
                .get(i)
                .is_some_and(|r| can_craft(&inventory, r, table)),
            CraftButton::Smelt(i) => recipes
                .smelting
                .get(i)
                .is_some_and(|r| can_smelt(&inventory, r, furnace)),
        };
        bg.0 = match (ok, interaction) {
            (true, Interaction::Pressed) => BUTTON_PRESSED,
            (true, _) => Color::srgba(0.15, 0.45, 0.2, 0.85),
            (false, _) => Color::srgba(0.25, 0.1, 0.1, 0.6),
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn refresh_status(
    clock: Res<WorldClock>,
    net: Res<NetStatus>,
    stats: Res<PlayerStats>,
    skin: Res<PlayerSkin>,
    inventory: Res<Inventory>,
    world: Res<VoxelWorld>,
    players: Query<&Transform, With<Player>>,
    mut texts: Query<&mut Text, With<StatusText>>,
) {
    let pos = players
        .get_single()
        .map(|t| t.translation.floor().as_ivec3())
        .unwrap_or_default();
    let held = inventory
        .selected_stack()
        .map(|s| format!("{} x{}", s.item.name(), s.count))
        .unwrap_or_else(|| "empty hand".into());
    for mut text in &mut texts {
        let net_text = if net.text.is_empty() {
            "Offline"
        } else {
            net.text.as_str()
        };
        text.0 = format!(
            "HP {:.0}/{:.0}  {}  |  {}  |  {} {} {}  |  {}\n{}  |  chunks {}  |  {}",
            stats.health,
            stats.max_health,
            stats.mode.name(),
            clock.clock(),
            pos.x,
            pos.y,
            pos.z,
            held,
            net_text,
            world.loaded_chunks(),
            skin.status
        );
    }
}

fn refresh_hud_messages(
    time: Res<Time>,
    mut hud: ResMut<HudMessages>,
    mut texts: Query<(&mut Text, &mut BackgroundColor), With<HudText>>,
) {
    let expired = hud.bypass_change_detection().tick(time.delta_secs());
    if !(expired || hud.is_changed()) {
        return;
    }
    let shown = hud.text();
    for (mut text, mut bg) in &mut texts {
        text.0 = shown.clone();
        bg.0 = if shown.is_empty() {
            Color::NONE
        } else {
            Color::srgba(0.0, 0.0, 0.0, 0.45)
        };
    }
}

fn refresh_joystick(
    touch: Res<TouchState>,
    mut base: Query<&mut Node, (With<JoystickBase>, Without<JoystickKnob>)>,
    mut knob: Query<&mut Node, (With<JoystickKnob>, Without<JoystickBase>)>,
) {
    let stick = touch.joystick();
    let radius = touch.config.joystick_radius;
    for mut node in &mut base {
        match stick {
            Some((origin, _)) => {
                node.display = Display::Flex;
                node.left = Val::Px(origin.x - radius);
                node.top = Val::Px(origin.y - radius);
            }
            None => node.display = Display::None,
        }
    }
    for mut node in &mut knob {
        match stick {
            Some((_, pos)) => {
                node.display = Display::Flex;
                node.left = Val::Px(pos.x - 28.0);
                node.top = Val::Px(pos.y - 28.0);
            }
            None => node.display = Display::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::ChunkPos;

    #[test]
    fn hud_messages_expire() {
        let mut hud = HudMessages::default();
        for i in 0..6 {
            hud.push(format!("m{i}"));
        }
        assert_eq!(hud.messages.len(), MAX_HUD_MESSAGES);
        assert_eq!(hud.text(), "m2\nm3\nm4\nm5");
        assert!(!hud.tick(1.0));
        assert!(hud.tick(HUD_MESSAGE_SECS));
        assert!(hud.text().is_empty());
    }

    #[test]
    fn detects_nearby_crafting_table() {
        let mut world = VoxelWorld::new(1);
        world.load_chunk(ChunkPos::new(0, 0));
        let feet = Vec3::new(5.5, 200.0, 5.5);
        assert!(!near_table(&world, feet));
        world.set_block(IVec3::new(7, 199, 5), BlockId::CraftingTable);
        assert!(near_table(&world, feet));
        assert!(!near_furnace(&world, feet));
        world.set_block(IVec3::new(4, 201, 5), BlockId::Furnace);
        assert!(near_furnace(&world, feet));
    }
}
