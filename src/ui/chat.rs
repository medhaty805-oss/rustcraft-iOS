//! Touch-friendly chat & command overlay: recent lines fade out, the Chat
//! button (or T / `/` on a keyboard) opens an input with quick-command
//! buttons for `/tp`, `/gamemode`, `/give` and `/time set`.

use super::keyboard::{FieldId, FieldSubmitted, FieldText, TextFields};
use super::menu::MenuState;
use super::{text, BlocksTouch, BUTTON_BG, BUTTON_PRESSED};
use crate::net::chat::{ChatLog, ChatSubmit};
use bevy::prelude::*;

const VISIBLE_SECS: f32 = 10.0;
const LINES_CLOSED: usize = 6;
const LINES_OPEN: usize = 12;

const QUICK_COMMANDS: [(&str, &str); 7] = [
    ("/help", "/help"),
    ("Creative", "/gamemode creative"),
    ("Survival", "/gamemode survival"),
    ("Day", "/time set day"),
    ("Night", "/time set night"),
    ("Up 20", "/tp ~ ~20 ~"),
    ("/give", "/give "),
];

#[derive(Component)]
struct ChatLines;

#[derive(Component)]
struct ChatInput;

#[derive(Component, Clone, Copy)]
enum ChatButton {
    Quick(&'static str),
    Send,
    Close,
}

pub struct ChatPlugin;

impl Plugin for ChatPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, build_chat).add_systems(
            Update,
            (chat_shortcuts, chat_buttons, submit_chat, refresh_chat)
                .chain()
                .after(super::keyboard::KeyboardSet)
                .before(crate::player::PlayerSet::Input),
        );
    }
}

fn build_chat(mut commands: Commands) {
    commands.spawn((
        ChatLines,
        text("", 15.0),
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(12.0),
            bottom: Val::Px(76.0),
            max_width: Val::Percent(60.0),
            padding: UiRect::all(Val::Px(4.0)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    ));
    commands
        .spawn((
            ChatInput,
            BlocksTouch,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(12.0),
                right: Val::Px(12.0),
                top: Val::Px(54.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(6.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.7)),
            BorderRadius::all(Val::Px(8.0)),
            GlobalZIndex(15),
        ))
        .with_children(|panel| {
            panel
                .spawn(Node {
                    column_gap: Val::Px(6.0),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|r| {
                    r.spawn((
                        Node {
                            flex_grow: 1.0,
                            min_height: Val::Px(40.0),
                            padding: UiRect::axes(Val::Px(8.0), Val::Px(6.0)),
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.08)),
                    ))
                    .with_children(|f| {
                        f.spawn((
                            FieldText {
                                id: FieldId::Chat,
                                placeholder: "Say something or type /help",
                            },
                            text("", 17.0),
                        ));
                    });
                    chat_button(r, ChatButton::Send, "Send");
                    chat_button(r, ChatButton::Close, "X");
                });
            panel
                .spawn(Node {
                    column_gap: Val::Px(6.0),
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: Val::Px(6.0),
                    ..default()
                })
                .with_children(|r| {
                    for (label, command) in QUICK_COMMANDS {
                        chat_button(r, ChatButton::Quick(command), label);
                    }
                });
        });
}

fn chat_button(parent: &mut ChildBuilder, action: ChatButton, label: &str) {
    parent
        .spawn((
            action,
            Button,
            Node {
                min_height: Val::Px(40.0),
                padding: UiRect::axes(Val::Px(12.0), Val::Px(6.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BUTTON_BG),
            BorderRadius::all(Val::Px(6.0)),
        ))
        .with_children(|b| {
            b.spawn(text(label, 15.0));
        });
}

/// Opens chat from the HUD button's flag or T / `/` on a keyboard.
fn chat_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    menu: Res<MenuState>,
    mut fields: ResMut<TextFields>,
) {
    if fields.focus.is_some() || menu.screen.is_some() {
        return;
    }
    if keys.just_pressed(KeyCode::KeyT) || keys.just_pressed(KeyCode::Enter) {
        fields.focus = Some(FieldId::Chat);
    } else if keys.just_pressed(KeyCode::Slash) {
        fields.chat = "/".into();
        fields.focus = Some(FieldId::Chat);
    }
}

fn chat_buttons(
    mut buttons: Query<(&Interaction, &ChatButton, &mut BackgroundColor), Changed<Interaction>>,
    mut fields: ResMut<TextFields>,
    mut submitted: EventWriter<FieldSubmitted>,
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
            ChatButton::Quick(command) => {
                fields.chat = command.to_string();
                fields.focus = Some(FieldId::Chat);
                if !command.ends_with(' ') {
                    submitted.send(FieldSubmitted(FieldId::Chat));
                }
            }
            ChatButton::Send => {
                submitted.send(FieldSubmitted(FieldId::Chat));
            }
            ChatButton::Close => fields.focus = None,
        }
    }
}

fn submit_chat(
    mut submitted: EventReader<FieldSubmitted>,
    mut fields: ResMut<TextFields>,
    mut chat: EventWriter<ChatSubmit>,
) {
    for FieldSubmitted(id) in submitted.read() {
        if *id != FieldId::Chat {
            continue;
        }
        let line = std::mem::take(&mut fields.chat);
        if !line.trim().is_empty() {
            chat.send(ChatSubmit(line));
        }
        fields.focus = None;
    }
}

/// Lines visible in the overlay: everything recent while chat is open,
/// otherwise only lines younger than [`VISIBLE_SECS`].
pub fn visible_lines(log: &ChatLog, open: bool) -> Vec<String> {
    let n = if open { LINES_OPEN } else { LINES_CLOSED };
    log.recent(n)
        .filter(|e| open || e.age < VISIBLE_SECS)
        .map(|e| e.line())
        .collect()
}

fn refresh_chat(
    log: Res<ChatLog>,
    fields: Res<TextFields>,
    time: Res<Time>,
    mut timer: Local<f32>,
    mut lines: Query<(&mut Text, &mut BackgroundColor), With<ChatLines>>,
    mut input: Query<&mut Node, With<ChatInput>>,
) {
    let open = fields.focus == Some(FieldId::Chat);
    // Ages change continuously; refresh a few times a second.
    *timer -= time.delta_secs();
    if !(log.is_changed() || fields.is_changed() || *timer <= 0.0) {
        return;
    }
    *timer = 0.25;
    let shown = visible_lines(&log, open).join("\n");
    for (mut text, mut bg) in &mut lines {
        if text.0 != shown {
            text.0 = shown.clone();
        }
        bg.0 = if shown.is_empty() {
            Color::NONE
        } else {
            Color::srgba(0.0, 0.0, 0.0, if open { 0.55 } else { 0.3 })
        };
    }
    for mut node in &mut input {
        let display = if open { Display::Flex } else { Display::None };
        if node.display != display {
            node.display = display;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_lines_fade_unless_open() {
        let mut log = ChatLog::default();
        log.push_system("old");
        log.tick(VISIBLE_SECS + 1.0);
        log.push(Some("Alex".into()), "new");
        assert_eq!(visible_lines(&log, false), vec!["<Alex> new"]);
        assert_eq!(visible_lines(&log, true), vec!["* old", "<Alex> new"]);
    }
}
