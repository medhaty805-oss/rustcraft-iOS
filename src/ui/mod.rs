//! HUD: hotbar, crosshair, status line, touch buttons and the crafting panel.

pub mod crafting;
pub mod inventory;

use crate::net::{NetCommand, NetStatus};
use crate::player::{Player, PlayerInput, TouchState, UiTouchBlockers};
use crate::skins::PlayerSkin;
use crate::world::{BlockId, VoxelWorld, WorldClock};
use bevy::prelude::*;
use crafting::{can_craft, craft, RecipeBook};
use inventory::{Inventory, HOTBAR_SLOTS};

const SLOT_SIZE: f32 = 52.0;
const BUTTON_BG: Color = Color::srgba(0.1, 0.1, 0.12, 0.65);
const BUTTON_PRESSED: Color = Color::srgba(0.35, 0.35, 0.4, 0.85);
const TEXT_COLOR: Color = Color::srgb(0.95, 0.95, 0.95);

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
#[derive(Component)]
struct CraftButton(usize);
#[derive(Component)]
struct JoystickBase;
#[derive(Component)]
struct JoystickKnob;

#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
enum HudButton {
    View,
    Craft,
    Host,
    Join,
}

impl HudButton {
    fn label(self) -> &'static str {
        match self {
            HudButton::View => "View",
            HudButton::Craft => "Craft",
            HudButton::Host => "Host",
            HudButton::Join => "Join",
        }
    }
}

#[derive(Resource, Default)]
pub struct UiState {
    pub craft_open: bool,
}

#[derive(Resource, Default, Deref)]
pub struct Recipes(pub RecipeBook);

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Inventory>()
            .init_resource::<UiState>()
            .init_resource::<Recipes>()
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
                    refresh_craft_panel,
                    refresh_status,
                    refresh_joystick,
                )
                    .after(crate::player::PlayerSet::Simulate),
            );
    }
}

fn srgba(c: [f32; 4]) -> Color {
    Color::srgba(c[0], c[1], c[2], c[3])
}

fn text(value: impl Into<String>, size: f32) -> (Text, TextFont, TextColor) {
    (
        Text::new(value),
        TextFont {
            font_size: size,
            ..default()
        },
        TextColor(TEXT_COLOR),
    )
}

fn build_hud(mut commands: Commands, recipes: Res<Recipes>) {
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
                HudButton::Host,
                HudButton::Join,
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
    commands
        .spawn((
            CraftPanel,
            BlocksTouch,
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(12.0),
                top: Val::Px(60.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(8.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.55)),
            BorderRadius::all(Val::Px(8.0)),
        ))
        .with_children(|panel| {
            for (i, recipe) in recipes.recipes.iter().enumerate() {
                let label = if recipe.needs_table() {
                    format!("{} (table)", recipe.describe())
                } else {
                    recipe.describe()
                };
                panel
                    .spawn((
                        CraftButton(i),
                        Button,
                        Node {
                            padding: UiRect::axes(Val::Px(10.0), Val::Px(8.0)),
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
    mut net: EventWriter<NetCommand>,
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
            HudButton::Host => {
                net.send(NetCommand::Host);
            }
            HudButton::Join => {
                net.send(NetCommand::Join(None));
            }
        }
    }
}

/// Whether a crafting table is within reach of the player.
fn near_table(world: &VoxelWorld, feet: Vec3) -> bool {
    let center = feet.floor().as_ivec3();
    (-3..=3).any(|dy| {
        (-3..=3).any(|dz| {
            (-3..=3).any(|dx| {
                world.get_block(center + IVec3::new(dx, dy, dz)) == BlockId::CraftingTable
            })
        })
    })
}

fn craft_buttons(
    mut inventory: ResMut<Inventory>,
    recipes: Res<Recipes>,
    world: Res<VoxelWorld>,
    players: Query<&Transform, With<Player>>,
    buttons: Query<(&Interaction, &CraftButton), Changed<Interaction>>,
) {
    let table = players
        .get_single()
        .is_ok_and(|t| near_table(&world, t.translation));
    for (interaction, button) in &buttons {
        if *interaction == Interaction::Pressed {
            if let Some(recipe) = recipes.recipes.get(button.0) {
                craft(&mut inventory, recipe, table);
            }
        }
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
    let table = players
        .get_single()
        .is_ok_and(|t| near_table(&world, t.translation));
    for (button, interaction, mut bg) in &mut buttons {
        let ok = recipes
            .recipes
            .get(button.0)
            .is_some_and(|r| can_craft(&inventory, r, table));
        bg.0 = match (ok, interaction) {
            (true, Interaction::Pressed) => BUTTON_PRESSED,
            (true, _) => Color::srgba(0.15, 0.45, 0.2, 0.85),
            (false, _) => Color::srgba(0.25, 0.1, 0.1, 0.6),
        };
    }
}

fn refresh_status(
    clock: Res<WorldClock>,
    net: Res<NetStatus>,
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
        text.0 = format!(
            "{}  |  {} {} {}  |  {}\n{}  |  chunks {}  |  {}",
            clock.clock(),
            pos.x,
            pos.y,
            pos.z,
            held,
            net.0,
            world.loaded_chunks(),
            skin.status
        );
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
    fn detects_nearby_crafting_table() {
        let mut world = VoxelWorld::new(1);
        world.load_chunk(ChunkPos::new(0, 0));
        let feet = Vec3::new(5.5, 200.0, 5.5);
        assert!(!near_table(&world, feet));
        world.set_block(IVec3::new(7, 199, 5), BlockId::CraftingTable);
        assert!(near_table(&world, feet));
    }
}
