//! Chat log and slash commands (`/tp`, `/gamemode`, `/give`, `/time set`).

use crate::player::GameMode;
use crate::ui::inventory::Item;
use bevy::math::Vec3;
use bevy::prelude::{Event, Resource};

pub const MAX_LOG: usize = 50;

#[derive(Clone, Debug, PartialEq)]
pub struct ChatEntry {
    pub from: Option<String>,
    pub text: String,
    /// Seconds since it arrived (for fading the overlay).
    pub age: f32,
}

impl ChatEntry {
    pub fn line(&self) -> String {
        match &self.from {
            Some(name) => format!("<{name}> {}", self.text),
            None => format!("* {}", self.text),
        }
    }
}

/// Everything said in chat this session.
#[derive(Resource, Clone, Debug, Default)]
pub struct ChatLog {
    pub entries: Vec<ChatEntry>,
    pub version: u64,
}

impl ChatLog {
    pub fn push(&mut self, from: Option<String>, text: impl Into<String>) {
        self.entries.push(ChatEntry {
            from,
            text: text.into(),
            age: 0.0,
        });
        let excess = self.entries.len().saturating_sub(MAX_LOG);
        self.entries.drain(..excess);
        self.version += 1;
    }

    pub fn push_system(&mut self, text: impl Into<String>) {
        self.push(None, text);
    }

    pub fn tick(&mut self, dt: f32) {
        for e in &mut self.entries {
            e.age += dt;
        }
    }

    /// The newest `n` lines, oldest first.
    pub fn recent(&self, n: usize) -> impl Iterator<Item = &ChatEntry> {
        self.entries
            .iter()
            .skip(self.entries.len().saturating_sub(n))
    }
}

/// The local player submitted a chat line (or command).
#[derive(Event, Clone, Debug, PartialEq)]
pub struct ChatSubmit(pub String);

/// A coordinate in `/tp`: absolute or `~`-relative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coord {
    Absolute(f32),
    Relative(f32),
}

impl Coord {
    fn parse(text: &str) -> Result<Coord, String> {
        let bad = || format!("'{text}' is not a coordinate");
        match text.strip_prefix('~') {
            Some("") => Ok(Coord::Relative(0.0)),
            Some(rest) => rest.parse().map(Coord::Relative).map_err(|_| bad()),
            None => text.parse().map(Coord::Absolute).map_err(|_| bad()),
        }
    }

    pub fn resolve(self, current: f32) -> f32 {
        match self {
            Coord::Absolute(v) => v,
            Coord::Relative(d) => current + d,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Teleport([Coord; 3]),
    GameMode(GameMode),
    Give {
        item: Item,
        count: u32,
    },
    /// Normalised time of day (0 = sunrise).
    TimeSet(f32),
    Help,
    /// Anything else: maybe a mod command.
    Custom {
        name: String,
        args: Vec<String>,
    },
}

/// What executing a command does to the issuing player / world.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandEffect {
    Teleport(Vec3),
    SetGameMode(GameMode),
    Give(Item, u32),
    SetTime(f32),
    Message(String),
}

pub const HELP: &str =
    "Commands: /tp <x> <y> <z> (~ = relative), /gamemode <survival|creative>, /give <item> [count], /time set <day|noon|night|midnight|0-24000>";

/// Converts Minecraft-style ticks (0 = 06:00, 24000 per day) or names.
pub fn parse_time(text: &str) -> Result<f32, String> {
    let ticks: f32 = match text.to_ascii_lowercase().as_str() {
        "day" => 1000.0,
        "noon" => 6000.0,
        "sunset" => 12000.0,
        "night" => 13000.0,
        "midnight" => 18000.0,
        "sunrise" => 0.0,
        other => other
            .parse()
            .map_err(|_| format!("'{text}' is not a time"))?,
    };
    if !(0.0..=24000.0).contains(&ticks) {
        return Err("time must be between 0 and 24000".into());
    }
    Ok((ticks / 24000.0).rem_euclid(1.0))
}

/// Parses a line starting with `/`.
pub fn parse_command(line: &str) -> Result<Command, String> {
    let line = line.trim().trim_start_matches('/');
    let mut parts = line.split_whitespace();
    let name = parts.next().unwrap_or("").to_ascii_lowercase();
    let args: Vec<String> = parts.map(str::to_string).collect();
    match name.as_str() {
        "tp" | "teleport" => {
            if args.len() != 3 {
                return Err("usage: /tp <x> <y> <z>".into());
            }
            Ok(Command::Teleport([
                Coord::parse(&args[0])?,
                Coord::parse(&args[1])?,
                Coord::parse(&args[2])?,
            ]))
        }
        "gamemode" | "gm" => {
            let mode = args
                .first()
                .and_then(|m| GameMode::parse(m))
                .ok_or("usage: /gamemode <survival|creative>")?;
            Ok(Command::GameMode(mode))
        }
        "give" => {
            let key = args.first().ok_or("usage: /give <item> [count]")?;
            let item = Item::from_key(key).ok_or_else(|| format!("unknown item '{key}'"))?;
            let count = match args.get(1) {
                Some(c) => c
                    .parse::<u32>()
                    .map_err(|_| format!("'{c}' is not a count"))?,
                None => 1,
            };
            if count == 0 || count > 64 * 36 {
                return Err("count must be between 1 and 2304".into());
            }
            Ok(Command::Give { item, count })
        }
        "time" => match (args.first().map(String::as_str), args.get(1)) {
            (Some("set"), Some(value)) => Ok(Command::TimeSet(parse_time(value)?)),
            _ => Err("usage: /time set <day|noon|night|midnight|0-24000>".into()),
        },
        "help" | "?" => Ok(Command::Help),
        "" => Err("empty command".into()),
        _ => Ok(Command::Custom { name, args }),
    }
}

/// Effects of a built-in command issued by a player at `position`.
pub fn execute(command: &Command, position: Vec3) -> Vec<CommandEffect> {
    match command {
        Command::Teleport([x, y, z]) => {
            let target = Vec3::new(
                x.resolve(position.x),
                y.resolve(position.y),
                z.resolve(position.z),
            );
            vec![
                CommandEffect::Teleport(target),
                CommandEffect::Message(format!(
                    "Teleported to {:.1} {:.1} {:.1}",
                    target.x, target.y, target.z
                )),
            ]
        }
        Command::GameMode(mode) => vec![
            CommandEffect::SetGameMode(*mode),
            CommandEffect::Message(format!("Game mode set to {}", mode.name())),
        ],
        Command::Give { item, count } => vec![
            CommandEffect::Give(*item, *count),
            CommandEffect::Message(format!("Gave {count} {}", item.name())),
        ],
        Command::TimeSet(t) => vec![
            CommandEffect::SetTime(*t),
            CommandEffect::Message(format!("Time set to {}", (t * 24000.0).round())),
        ],
        Command::Help => vec![CommandEffect::Message(HELP.into())],
        Command::Custom { name, .. } => vec![CommandEffect::Message(format!(
            "Unknown command /{name}. Try /help"
        ))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::BlockId;

    #[test]
    fn teleport_absolute_and_relative() {
        let cmd = parse_command("/tp 10 ~5 ~").unwrap();
        let effects = execute(&cmd, Vec3::new(1.0, 64.0, -3.0));
        assert_eq!(
            effects[0],
            CommandEffect::Teleport(Vec3::new(10.0, 69.0, -3.0))
        );
        assert!(parse_command("/tp 1 2").is_err());
        assert!(parse_command("/tp a b c").is_err());
    }

    #[test]
    fn gamemode_give_time() {
        assert_eq!(
            parse_command("/gamemode creative"),
            Ok(Command::GameMode(GameMode::Creative))
        );
        assert_eq!(
            parse_command("/gm s"),
            Ok(Command::GameMode(GameMode::Survival))
        );
        assert!(parse_command("/gamemode hardcore").is_err());
        assert_eq!(
            parse_command("/give planks 32"),
            Ok(Command::Give {
                item: Item::Block(BlockId::Planks),
                count: 32
            })
        );
        assert_eq!(
            parse_command("/give stick"),
            Ok(Command::Give {
                item: Item::Stick,
                count: 1
            })
        );
        assert!(parse_command("/give unobtainium").is_err());
        assert!(parse_command("/give dirt 0").is_err());
        assert_eq!(parse_command("/time set noon"), Ok(Command::TimeSet(0.25)));
        assert_eq!(parse_command("/time set 18000"), Ok(Command::TimeSet(0.75)));
        assert!(parse_command("/time set 99999").is_err());
        assert!(parse_command("/time add 5").is_err());
    }

    #[test]
    fn custom_commands_pass_through() {
        assert_eq!(
            parse_command("/LUCKY reset now"),
            Ok(Command::Custom {
                name: "lucky".into(),
                args: vec!["reset".into(), "now".into()]
            })
        );
        assert!(matches!(
            execute(&Command::Help, Vec3::ZERO)[0],
            CommandEffect::Message(_)
        ));
    }

    #[test]
    fn chat_log_limits_and_formats() {
        let mut log = ChatLog::default();
        for i in 0..60 {
            log.push(Some("Alex".into()), format!("msg {i}"));
        }
        assert_eq!(log.entries.len(), MAX_LOG);
        assert_eq!(log.recent(2).count(), 2);
        assert_eq!(log.recent(1).next().unwrap().line(), "<Alex> msg 59");
        log.push_system("hello");
        assert_eq!(log.recent(1).next().unwrap().line(), "* hello");
        log.tick(2.0);
        assert!(log.entries.iter().all(|e| e.age >= 2.0));
    }
}
