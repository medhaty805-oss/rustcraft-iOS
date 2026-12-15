//! Text input: an on-screen keyboard for touch devices plus the physical
//! keyboard on desktop (or an iPad keyboard), both feeding the focused
//! text field (server address, player name or chat).

use super::{text, BlocksTouch, BUTTON_BG, BUTTON_PRESSED};
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::ButtonState;
use bevy::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldId {
    Address,
    Name,
    Chat,
}

impl FieldId {
    pub fn max_len(self) -> usize {
        match self {
            FieldId::Address => 64,
            FieldId::Name => crate::net::protocol::MAX_NAME_LEN,
            FieldId::Chat => crate::net::protocol::MAX_CHAT_LEN,
        }
    }
}

/// Contents of every text field and which one has focus.
#[derive(Resource, Debug, Default, Clone)]
pub struct TextFields {
    pub address: String,
    pub name: String,
    pub chat: String,
    pub focus: Option<FieldId>,
    pub shift: bool,
}

impl TextFields {
    pub fn get(&self, id: FieldId) -> &str {
        match id {
            FieldId::Address => &self.address,
            FieldId::Name => &self.name,
            FieldId::Chat => &self.chat,
        }
    }

    pub fn get_mut(&mut self, id: FieldId) -> &mut String {
        match id {
            FieldId::Address => &mut self.address,
            FieldId::Name => &mut self.name,
            FieldId::Chat => &mut self.chat,
        }
    }

    /// Applies a key to the focused field. Returns the field if the key
    /// submitted it.
    pub fn apply(&mut self, key: KeyAction) -> Option<FieldId> {
        let id = self.focus?;
        let max = id.max_len();
        match key {
            KeyAction::Char(c) => {
                let c = if self.shift {
                    c.to_ascii_uppercase()
                } else {
                    c
                };
                let field = self.get_mut(id);
                if field.len() + c.len_utf8() <= max && !c.is_control() {
                    field.push(c);
                }
                self.shift = false;
            }
            KeyAction::Text(s) => {
                let field = self.get_mut(id);
                for c in s.chars().filter(|c| !c.is_control()) {
                    if field.len() + c.len_utf8() > max {
                        break;
                    }
                    field.push(c);
                }
            }
            KeyAction::Backspace => {
                self.get_mut(id).pop();
            }
            KeyAction::Shift => self.shift = !self.shift,
            KeyAction::Enter => return Some(id),
            KeyAction::Close => {
                self.focus = None;
                self.shift = false;
            }
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Char(char),
    Text(String),
    Backspace,
    Shift,
    Enter,
    Close,
}

/// A text field was submitted with Enter.
#[derive(Event, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldSubmitted(pub FieldId);

#[derive(Component)]
struct KeyboardRoot;

#[derive(Component, Clone)]
struct KeyButton(KeyAction);

#[derive(Component)]
struct KeyLabel(char);

/// Shows the field's text (with a caret while focused).
#[derive(Component, Clone, Copy)]
pub struct FieldText {
    pub id: FieldId,
    pub placeholder: &'static str,
}

const ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl:", "zxcvbnm./~"];

/// Keyboard systems, which run before the menus and chat read the fields.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyboardSet;

pub struct KeyboardPlugin;

impl Plugin for KeyboardPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TextFields>()
            .add_event::<FieldSubmitted>()
            .add_systems(Startup, build_keyboard)
            .add_systems(
                Update,
                (
                    physical_keyboard,
                    key_buttons,
                    refresh_keyboard,
                    refresh_fields,
                )
                    .chain()
                    .in_set(KeyboardSet)
                    .before(crate::player::PlayerSet::Input),
            );
    }
}

fn key(action: KeyAction, label: &str, width: f32) -> impl FnOnce(&mut ChildBuilder) {
    let label = label.to_string();
    move |row: &mut ChildBuilder| {
        let ch = match &action {
            KeyAction::Char(c) => Some(*c),
            _ => None,
        };
        row.spawn((
            KeyButton(action),
            Button,
            Node {
                width: Val::Px(width),
                height: Val::Px(40.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BUTTON_BG),
            BorderRadius::all(Val::Px(6.0)),
        ))
        .with_children(|b| {
            let mut e = b.spawn(text(label, 18.0));
            if let Some(c) = ch {
                e.insert(KeyLabel(c));
            }
        });
    }
}

fn build_keyboard(mut commands: Commands) {
    commands
        .spawn((
            KeyboardRoot,
            BlocksTouch,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(0.0),
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: Val::Px(5.0),
                padding: UiRect::all(Val::Px(6.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.05, 0.07, 0.92)),
            GlobalZIndex(20),
        ))
        .with_children(|kb| {
            for row in ROWS {
                kb.spawn(Node {
                    column_gap: Val::Px(5.0),
                    ..default()
                })
                .with_children(|r| {
                    for c in row.chars() {
                        key(KeyAction::Char(c), &c.to_string(), 46.0)(r);
                    }
                });
            }
            kb.spawn(Node {
                column_gap: Val::Px(5.0),
                ..default()
            })
            .with_children(|r| {
                key(KeyAction::Shift, "Shift", 80.0)(r);
                key(KeyAction::Char('-'), "-", 46.0)(r);
                key(KeyAction::Char(' '), "space", 220.0)(r);
                key(KeyAction::Backspace, "Del", 80.0)(r);
                key(KeyAction::Enter, "Enter", 90.0)(r);
                key(KeyAction::Close, "Hide", 70.0)(r);
            });
        });
}

/// Physical keys: typing into the focused field, or shortcuts otherwise
/// (handled by the menu/chat modules through `ButtonInput`).
fn physical_keyboard(
    mut events: EventReader<KeyboardInput>,
    mut fields: ResMut<TextFields>,
    mut submitted: EventWriter<FieldSubmitted>,
) {
    for ev in events.read() {
        if ev.state != ButtonState::Pressed || fields.focus.is_none() {
            continue;
        }
        let action = match &ev.logical_key {
            Key::Character(s) => KeyAction::Text(s.to_string()),
            Key::Space => KeyAction::Char(' '),
            Key::Backspace => KeyAction::Backspace,
            Key::Enter => KeyAction::Enter,
            Key::Escape => KeyAction::Close,
            _ => continue,
        };
        // Physical keys already carry their case.
        fields.shift = false;
        if let Some(id) = fields.apply(action) {
            submitted.send(FieldSubmitted(id));
        }
    }
}

fn key_buttons(
    mut fields: ResMut<TextFields>,
    mut submitted: EventWriter<FieldSubmitted>,
    mut keys: Query<(&Interaction, &KeyButton, &mut BackgroundColor), Changed<Interaction>>,
) {
    for (interaction, key, mut bg) in &mut keys {
        bg.0 = if *interaction == Interaction::Pressed {
            BUTTON_PRESSED
        } else {
            BUTTON_BG
        };
        if *interaction == Interaction::Pressed {
            if let Some(id) = fields.apply(key.0.clone()) {
                submitted.send(FieldSubmitted(id));
            }
        }
    }
}

fn refresh_keyboard(
    fields: Res<TextFields>,
    mut root: Query<&mut Node, With<KeyboardRoot>>,
    mut labels: Query<(&KeyLabel, &mut Text)>,
) {
    if !fields.is_changed() {
        return;
    }
    // Physical keyboards (desktop, iPad keyboard) don't need it, but there
    // is no reliable way to detect one, so touch builds always show it.
    let show = fields.focus.is_some() && cfg!(any(target_os = "ios", target_os = "android"));
    for mut node in &mut root {
        node.display = if show { Display::Flex } else { Display::None };
    }
    for (label, mut text) in &mut labels {
        let c = if fields.shift {
            label.0.to_ascii_uppercase()
        } else {
            label.0
        };
        text.0 = c.to_string();
    }
}

fn refresh_fields(
    fields: Res<TextFields>,
    time: Res<Time>,
    mut texts: Query<(&FieldText, &mut Text, &mut TextColor)>,
) {
    let caret = ((time.elapsed_secs() * 2.0) as u32).is_multiple_of(2);
    for (field, mut text, mut color) in &mut texts {
        let value = fields.get(field.id);
        let focused = fields.focus == Some(field.id);
        let shown = if value.is_empty() && !focused {
            color.0 = Color::srgba(1.0, 1.0, 1.0, 0.45);
            field.placeholder.to_string()
        } else {
            color.0 = super::TEXT_COLOR;
            format!("{value}{}", if focused && caret { "|" } else { "" })
        };
        if text.0 != shown {
            text.0 = shown;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_into_the_focused_field() {
        let mut f = TextFields::default();
        assert_eq!(f.apply(KeyAction::Char('a')), None);
        assert!(f.address.is_empty(), "nothing focused");
        f.focus = Some(FieldId::Address);
        for c in "192.168.1.50:19132".chars() {
            f.apply(KeyAction::Char(c));
        }
        assert_eq!(f.address, "192.168.1.50:19132");
        f.apply(KeyAction::Backspace);
        assert_eq!(f.address, "192.168.1.50:1913");
        assert_eq!(f.apply(KeyAction::Enter), Some(FieldId::Address));
        f.apply(KeyAction::Close);
        assert_eq!(f.focus, None);
    }

    #[test]
    fn shift_applies_once_and_limits_hold() {
        let mut f = TextFields {
            focus: Some(FieldId::Name),
            ..Default::default()
        };
        f.apply(KeyAction::Shift);
        f.apply(KeyAction::Char('a'));
        f.apply(KeyAction::Char('b'));
        assert_eq!(f.name, "Ab");
        f.apply(KeyAction::Text("x".repeat(100)));
        assert_eq!(f.name.len(), FieldId::Name.max_len());
        f.apply(KeyAction::Char('\n'));
        assert_eq!(f.name.len(), FieldId::Name.max_len());
    }
}
