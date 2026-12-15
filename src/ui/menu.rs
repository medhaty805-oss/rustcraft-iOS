//! Title / pause menu with the Multiplayer and "Mods & Resource Packs"
//! screens. Built from plain buttons so it works with touch and mouse.

use super::keyboard::{FieldId, FieldSubmitted, FieldText, TextFields};
use super::{text, BlocksTouch, BUTTON_BG, BUTTON_PRESSED};
use crate::mods::{ContentSource, ModCommand, ModState};
use crate::net::discovery::{parse_address, LanServers, SavedServers};
use crate::net::{saved_servers_path, NetCommand, NetMode, NetStatus, PlayerProfile};
use crate::player::GameplayInputBlocked;
use bevy::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Title,
    Pause,
    Multiplayer,
    Mods,
}

#[derive(Resource, Debug, Clone)]
pub struct MenuState {
    pub screen: Option<Screen>,
    /// Whether the game has been started from the title screen.
    pub started: bool,
}

impl Default for MenuState {
    fn default() -> Self {
        MenuState {
            screen: Some(Screen::Title),
            started: false,
        }
    }
}

impl MenuState {
    /// The screen "Back" returns to.
    pub fn home(&self) -> Screen {
        if self.started {
            Screen::Pause
        } else {
            Screen::Title
        }
    }
}

#[derive(Component, Clone, Debug, PartialEq)]
enum MenuAction {
    Play,
    Open(Screen),
    Back,
    Host,
    Disconnect,
    JoinAddress(String),
    RemoveSaved(usize),
    JoinTyped,
    SaveTyped,
    Focus(FieldId),
    ToggleMod(String),
    ReloadMods,
    ImportMods,
}

#[derive(Component)]
struct MenuRoot;

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MenuState>()
            .add_systems(Startup, init_fields)
            .add_systems(
                Update,
                (
                    menu_shortcuts,
                    menu_buttons,
                    field_submissions,
                    rebuild_menu,
                    block_gameplay,
                )
                    .chain()
                    .after(super::keyboard::KeyboardSet)
                    .before(crate::player::PlayerSet::Input),
            );
    }
}

fn init_fields(mut fields: ResMut<TextFields>, profile: Res<PlayerProfile>) {
    fields.name = profile.name.clone();
}

/// Escape toggles the pause menu (when no text field has focus).
fn menu_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    fields: Res<TextFields>,
    mut menu: ResMut<MenuState>,
) {
    if fields.focus.is_some() || !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    menu.screen = match menu.screen {
        None => Some(Screen::Pause),
        Some(Screen::Pause) => None,
        Some(Screen::Title) => Some(Screen::Title),
        Some(_) => Some(menu.home()),
    };
}

fn save_servers(saved: &SavedServers) {
    if let Some(path) = saved_servers_path() {
        if let Err(e) = saved.save(&path) {
            warn!("could not save servers.json: {e}");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn menu_buttons(
    mut buttons: Query<(&Interaction, &MenuAction, &mut BackgroundColor), Changed<Interaction>>,
    mut menu: ResMut<MenuState>,
    mut fields: ResMut<TextFields>,
    mut saved: ResMut<SavedServers>,
    mut net: EventWriter<NetCommand>,
    mut mods: EventWriter<ModCommand>,
    mut hud: ResMut<super::HudMessages>,
) {
    for (interaction, action, mut bg) in &mut buttons {
        bg.0 = match interaction {
            Interaction::Pressed => BUTTON_PRESSED,
            Interaction::Hovered => Color::srgba(0.22, 0.22, 0.27, 0.9),
            Interaction::None => BUTTON_BG,
        };
        if *interaction != Interaction::Pressed {
            continue;
        }
        if !matches!(action, MenuAction::Focus(_)) {
            fields.focus = None;
        }
        match action {
            MenuAction::Play => {
                menu.started = true;
                menu.screen = None;
            }
            MenuAction::Open(screen) => menu.screen = Some(*screen),
            MenuAction::Back => menu.screen = Some(menu.home()),
            MenuAction::Host => {
                net.send(NetCommand::Host);
                menu.started = true;
                menu.screen = None;
            }
            MenuAction::Disconnect => {
                net.send(NetCommand::Disconnect);
            }
            MenuAction::JoinAddress(addr) => {
                net.send(NetCommand::Join(addr.clone()));
                menu.started = true;
                menu.screen = None;
            }
            MenuAction::RemoveSaved(i) => {
                saved.remove(*i);
                save_servers(&saved);
            }
            MenuAction::JoinTyped => {
                let addr = fields.address.trim().to_string();
                if addr.is_empty() {
                    hud.push("Type an address like 192.168.1.50:19132");
                } else {
                    net.send(NetCommand::Join(addr));
                    menu.started = true;
                    menu.screen = None;
                }
            }
            MenuAction::SaveTyped => {
                if saved.add(&fields.address) {
                    save_servers(&saved);
                    hud.push("Server saved");
                } else {
                    hud.push("Not a valid address (ip or ip:port)");
                }
            }
            MenuAction::Focus(id) => fields.focus = Some(*id),
            MenuAction::ToggleMod(name) => {
                mods.send(ModCommand::Toggle(name.clone()));
            }
            MenuAction::ReloadMods => {
                mods.send(ModCommand::Reload);
            }
            MenuAction::ImportMods => {
                mods.send(ModCommand::Import);
            }
        }
    }
}

fn field_submissions(
    mut submitted: EventReader<FieldSubmitted>,
    mut fields: ResMut<TextFields>,
    mut profile: ResMut<PlayerProfile>,
    mut menu: ResMut<MenuState>,
    mut net: EventWriter<NetCommand>,
) {
    for FieldSubmitted(id) in submitted.read() {
        match id {
            FieldId::Name => {
                let name = fields.name.clone();
                profile.set_name(&name);
                fields.name = profile.name.clone();
                fields.focus = None;
            }
            FieldId::Address => {
                fields.focus = None;
                if parse_address(&fields.address).is_some() || !fields.address.trim().is_empty() {
                    net.send(NetCommand::Join(fields.address.trim().to_string()));
                    menu.started = true;
                    menu.screen = None;
                }
            }
            FieldId::Chat => {} // handled by the chat overlay
        }
    }
}

fn button(parent: &mut ChildBuilder, action: MenuAction, label: impl Into<String>, width: Val) {
    parent
        .spawn((
            action,
            Button,
            Node {
                width,
                min_height: Val::Px(44.0),
                padding: UiRect::axes(Val::Px(14.0), Val::Px(8.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BUTTON_BG),
            BorderRadius::all(Val::Px(8.0)),
        ))
        .with_children(|b| {
            b.spawn(text(label, 18.0));
        });
}

fn heading(parent: &mut ChildBuilder, label: impl Into<String>, size: f32) {
    parent.spawn(text(label, size));
}

fn row(parent: &mut ChildBuilder, build: impl FnOnce(&mut ChildBuilder)) {
    parent
        .spawn(Node {
            column_gap: Val::Px(8.0),
            align_items: AlignItems::Center,
            width: Val::Percent(100.0),
            ..default()
        })
        .with_children(build);
}

fn field(parent: &mut ChildBuilder, id: FieldId, placeholder: &'static str, width: Val) {
    parent
        .spawn((
            MenuAction::Focus(id),
            Button,
            Node {
                width,
                min_height: Val::Px(44.0),
                padding: UiRect::axes(Val::Px(10.0), Val::Px(8.0)),
                align_items: AlignItems::Center,
                border: UiRect::all(Val::Px(2.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
            BorderColor(Color::srgba(1.0, 1.0, 1.0, 0.4)),
            BorderRadius::all(Val::Px(6.0)),
        ))
        .with_children(|b| {
            b.spawn((FieldText { id, placeholder }, text(placeholder, 18.0)));
        });
}

/// Everything the menu shows, to rebuild it only when something changes.
#[allow(clippy::too_many_arguments)]
fn signature(
    menu: &MenuState,
    status: &NetStatus,
    lan: &LanServers,
    saved: &SavedServers,
    mods: &ModState,
    focus: Option<FieldId>,
) -> String {
    let lan: Vec<String> = lan
        .servers
        .iter()
        .map(|s| format!("{}{}{}", s.addr, s.info.name, s.info.players))
        .collect();
    format!(
        "{:?}|{}|{:?}|{lan:?}|{:?}|{}|{:?}",
        menu.screen,
        menu.started,
        status.mode,
        saved.servers,
        mods.version,
        focus.is_some()
    )
}

#[allow(clippy::too_many_arguments)]
fn rebuild_menu(
    mut commands: Commands,
    menu: Res<MenuState>,
    status: Res<NetStatus>,
    lan: Res<LanServers>,
    saved: Res<SavedServers>,
    mods: Res<ModState>,
    fields: Res<TextFields>,
    roots: Query<Entity, With<MenuRoot>>,
    mut last: Local<Option<String>>,
    mut browsing: Local<bool>,
    mut net: EventWriter<NetCommand>,
) {
    let sig = signature(&menu, &status, &lan, &saved, &mods, fields.focus);
    if last.as_deref() == Some(sig.as_str()) {
        return;
    }
    *last = Some(sig);

    // Look for LAN worlds only while the Multiplayer screen is open.
    let want_browse = menu.screen == Some(Screen::Multiplayer);
    if want_browse != *browsing {
        *browsing = want_browse;
        net.send(NetCommand::Browse(want_browse));
    }

    for e in &roots {
        commands.entity(e).despawn_recursive();
    }
    let Some(screen) = menu.screen else {
        return;
    };
    let dim = if screen == Screen::Title { 0.82 } else { 0.6 };
    // Leave room for the on-screen keyboard while typing.
    let bottom = if fields.focus.is_some() && cfg!(any(target_os = "ios", target_os = "android")) {
        Val::Px(240.0)
    } else {
        Val::Px(0.0)
    };
    commands
        .spawn((
            MenuRoot,
            BlocksTouch,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                bottom,
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.02, 0.03, 0.06, dim)),
            GlobalZIndex(10),
        ))
        .with_children(|root| {
            root.spawn(Node {
                width: Val::Px(560.0),
                max_width: Val::Percent(94.0),
                max_height: Val::Percent(96.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: Val::Px(8.0),
                overflow: Overflow::clip(),
                ..default()
            })
            .with_children(|panel| match screen {
                Screen::Title | Screen::Pause => main_screen(panel, screen, &menu, &status),
                Screen::Multiplayer => multiplayer_screen(panel, &status, &lan, &saved),
                Screen::Mods => mods_screen(panel, &mods),
            });
        });
}

fn main_screen(panel: &mut ChildBuilder, screen: Screen, menu: &MenuState, status: &NetStatus) {
    let full = Val::Percent(100.0);
    if screen == Screen::Title {
        heading(panel, "RustCraft", 48.0);
        heading(panel, "a voxel sandbox", 16.0);
        button(panel, MenuAction::Play, "Singleplayer", full);
    } else {
        heading(panel, "Game Menu", 32.0);
        button(panel, MenuAction::Play, "Back to Game", full);
    }
    button(
        panel,
        MenuAction::Open(Screen::Multiplayer),
        "Multiplayer",
        full,
    );
    button(
        panel,
        MenuAction::Open(Screen::Mods),
        "Mods & Resource Packs",
        full,
    );
    match status.mode {
        NetMode::Offline => button(panel, MenuAction::Host, "Open to LAN (Host World)", full),
        NetMode::Hosting => button(panel, MenuAction::Disconnect, "Stop Hosting", full),
        NetMode::Connecting | NetMode::Connected => {
            button(panel, MenuAction::Disconnect, "Disconnect", full)
        }
    }
    if menu.started || status.mode != NetMode::Offline {
        heading(panel, status.text.clone(), 14.0);
        if !status.players.is_empty() {
            heading(
                panel,
                format!("Players: {}", status.players.join(", ")),
                14.0,
            );
        }
    }
}

fn multiplayer_screen(
    panel: &mut ChildBuilder,
    status: &NetStatus,
    lan: &LanServers,
    saved: &SavedServers,
) {
    heading(panel, "Multiplayer", 30.0);
    row(panel, |r| {
        heading(r, "Your name", 16.0);
        field(r, FieldId::Name, "Name", Val::Px(220.0));
    });
    heading(panel, "Worlds on your network", 18.0);
    if lan.servers.is_empty() {
        heading(
            panel,
            "Searching... (hosts must be on the same Wi-Fi)",
            14.0,
        );
    }
    for server in lan.servers.iter().take(5) {
        let label = format!(
            "{}  [{}/{}]  {}{}",
            server.info.name,
            server.info.players,
            server.info.max_players,
            server.addr,
            if server.info.mods.is_empty() {
                String::new()
            } else {
                format!("  mods: {}", server.info.mods.join(", "))
            }
        );
        button(
            panel,
            MenuAction::JoinAddress(server.addr.to_string()),
            label,
            Val::Percent(100.0),
        );
    }
    heading(panel, "Saved servers", 18.0);
    if saved.servers.is_empty() {
        heading(
            panel,
            "None yet: type an address below and press Save",
            14.0,
        );
    }
    for (i, server) in saved.servers.iter().enumerate().take(5) {
        row(panel, |r| {
            button(
                r,
                MenuAction::JoinAddress(server.address.clone()),
                format!("Join {}", server.name),
                Val::Percent(82.0),
            );
            button(r, MenuAction::RemoveSaved(i), "X", Val::Percent(16.0));
        });
    }
    heading(panel, "Direct connect (IP:Port)", 18.0);
    row(panel, |r| {
        field(
            r,
            FieldId::Address,
            "192.168.1.50:19132",
            Val::Percent(56.0),
        );
        button(r, MenuAction::JoinTyped, "Join", Val::Percent(20.0));
        button(r, MenuAction::SaveTyped, "Save", Val::Percent(20.0));
    });
    if status.mode != NetMode::Offline {
        heading(panel, status.text.clone(), 14.0);
    }
    button(panel, MenuAction::Back, "Back", Val::Percent(100.0));
}

fn mods_screen(panel: &mut ChildBuilder, mods: &ModState) {
    heading(panel, "Mods & Resource Packs", 30.0);
    let server = mods.source == ContentSource::Server;
    if server {
        heading(panel, "Content is provided by the server you joined", 14.0);
    } else {
        heading(
            panel,
            "Lua mods and packs from Documents/mods (Files app)",
            14.0,
        );
    }
    if mods.statuses.is_empty() {
        heading(panel, "No mods installed", 16.0);
    }
    for status in mods.statuses.iter().take(10) {
        let mut label = format!(
            "[{}] {}  ({}{}",
            if status.enabled { "ON" } else { "OFF" },
            status.name,
            status.kind,
            if status.builtin { ", built-in" } else { "" }
        );
        if status.blocks > 0 {
            label.push_str(&format!(", {} blocks", status.blocks));
        }
        label.push(')');
        if let Some(err) = &status.error {
            label.push_str(&format!(
                "  error: {}",
                crate::net::protocol::truncate_utf8(err, 60)
            ));
        }
        button(
            panel,
            MenuAction::ToggleMod(status.name.clone()),
            label,
            Val::Percent(100.0),
        );
    }
    if !server {
        row(panel, |r| {
            button(r, MenuAction::ReloadMods, "Reload Mods", Val::Percent(49.0));
            button(
                r,
                MenuAction::ImportMods,
                "Import (.lua .png .zip)",
                Val::Percent(49.0),
            );
        });
    }
    for line in mods.log.iter().rev().take(4) {
        heading(panel, crate::net::protocol::truncate_utf8(line, 90), 12.0);
    }
    button(panel, MenuAction::Back, "Back", Val::Percent(100.0));
}

fn block_gameplay(
    menu: Res<MenuState>,
    fields: Res<TextFields>,
    mut blocked: ResMut<GameplayInputBlocked>,
) {
    let value = menu.screen.is_some() || fields.focus.is_some();
    if blocked.0 != value {
        blocked.0 = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_returns_to_title_or_pause() {
        let mut menu = MenuState::default();
        assert_eq!(menu.screen, Some(Screen::Title));
        assert_eq!(menu.home(), Screen::Title);
        menu.started = true;
        assert_eq!(menu.home(), Screen::Pause);
    }
}
