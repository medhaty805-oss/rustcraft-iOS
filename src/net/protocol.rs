//! Game packets, serialised with `serde` + `bincode`.
//!
//! Packets never go on the wire directly: [`super::transport`] wraps them in
//! frames that add reliability (acks/resends), de-duplication and
//! fragmentation into MTU-safe datagrams, behind a `b"RCFT"` magic and
//! protocol version byte.

use crate::entities::MobSnapshot;
use crate::mods::pack::ModPackage;
use crate::player::GameMode;
use crate::ui::inventory::Item;
use crate::world::BlockId;
use bincode::Options;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAGIC: [u8; 4] = *b"RCFT";
pub const PROTOCOL_VERSION: u8 = 2;
/// LAN discovery and game port.
pub const DEFAULT_PORT: u16 = 19132;
pub const MAX_NAME_LEN: usize = 24;
pub const MAX_CHAT_LEN: usize = 200;
/// Raw RGBA bytes of a 64×64 skin.
pub const SKIN_BYTES: usize = 64 * 64 * 4;
/// Largest packet accepted after reassembly (mod content can be large).
pub const MAX_PACKET_BYTES: u64 = 16 * 1024 * 1024;

/// What a host advertises to LAN browsers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub motd: String,
    pub players: u16,
    pub max_players: u16,
    pub port: u16,
    pub mods: Vec<String>,
    pub protocol: u8,
}

/// Per-tick state of a player, including what drives their animation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub player_id: u32,
    pub position: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub walk_speed: f32,
    pub swinging: bool,
    pub held: Option<Item>,
}

/// Everything a joining player needs besides terrain (which is generated
/// from the seed): the host's enabled mods, packs and textures.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldContent {
    pub packages: Vec<ModPackage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Packet {
    /// LAN browser → broadcast: "who is hosting?"
    Discover {
        protocol: u8,
    },
    /// Host → browser.
    ServerInfo(ServerInfo),
    /// Client → host: join request with the player's skin (may be empty).
    Hello {
        name: String,
        protocol: u8,
        skin: Vec<u8>,
    },
    /// Host → client: accepted.
    Welcome {
        player_id: u32,
        seed: u32,
        time_of_day: f32,
        game_mode: GameMode,
        spawn: [f32; 3],
        content: WorldContent,
    },
    Reject {
        reason: String,
    },
    /// Client → host: content installed, send me the world.
    Ready,
    PlayerJoined {
        player_id: u32,
        name: String,
        skin: Vec<u8>,
    },
    PlayerLeft {
        player_id: u32,
    },
    PlayerState(PlayerSnapshot),
    BlockChange {
        pos: [i32; 3],
        block: BlockId,
    },
    /// Chunk deltas: every edit made so far, sent to new players.
    BlockBatch {
        changes: Vec<([i32; 3], BlockId)>,
    },
    Mobs {
        mobs: Vec<MobSnapshot>,
    },
    /// Client → host: a chat line or `/command`.
    Chat {
        text: String,
    },
    /// Host → clients: a chat line to display (`from: None` = system).
    ChatMessage {
        from: Option<String>,
        text: String,
    },
    Teleport {
        position: [f32; 3],
    },
    GiveItem {
        item: Item,
        count: u32,
    },
    SetGameMode {
        mode: GameMode,
    },
    TimeSync {
        time_of_day: f32,
    },
    Hud {
        text: String,
    },
    /// Mod changes to a player's movement/health.
    ModifyPlayer {
        speed: Option<f32>,
        jump: Option<f32>,
        health: Option<f32>,
        velocity: [Option<f32>; 3],
    },
    Damage {
        amount: f32,
        reason: String,
    },
    Leave,
    KeepAlive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    Malformed(String),
    BadFragment,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooShort => write!(f, "datagram truncated"),
            ProtocolError::BadMagic => write!(f, "not a RustCraft datagram"),
            ProtocolError::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            ProtocolError::Malformed(e) => write!(f, "malformed data: {e}"),
            ProtocolError::BadFragment => write!(f, "invalid fragment"),
        }
    }
}

impl std::error::Error for ProtocolError {}

pub(crate) fn codec() -> impl Options {
    bincode::DefaultOptions::new().with_limit(MAX_PACKET_BYTES)
}

impl Packet {
    pub fn encode(&self) -> Vec<u8> {
        codec().serialize(self).expect("packets always serialise")
    }

    pub fn decode(bytes: &[u8]) -> Result<Packet, ProtocolError> {
        codec()
            .deserialize(bytes)
            .map_err(|e| ProtocolError::Malformed(e.to_string()))
    }

    /// Whether the packet must arrive (resent until acknowledged).
    /// Positions, mobs and discovery are superseded by the next update.
    pub fn is_reliable(&self) -> bool {
        !matches!(
            self,
            Packet::PlayerState(_)
                | Packet::Mobs { .. }
                | Packet::Discover { .. }
                | Packet::ServerInfo(_)
                | Packet::KeepAlive
        )
    }
}

/// Truncates text to `max` bytes on a character boundary.
pub fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(p: Packet) {
        assert_eq!(Packet::decode(&p.encode()), Ok(p));
    }

    #[test]
    fn packets_roundtrip() {
        roundtrip(Packet::Discover {
            protocol: PROTOCOL_VERSION,
        });
        roundtrip(Packet::ServerInfo(ServerInfo {
            name: "Alex's world".into(),
            motd: "hi".into(),
            players: 2,
            max_players: 8,
            port: DEFAULT_PORT,
            mods: vec!["lucky_block".into()],
            protocol: PROTOCOL_VERSION,
        }));
        roundtrip(Packet::Hello {
            name: "Steve".into(),
            protocol: 2,
            skin: vec![7; SKIN_BYTES],
        });
        roundtrip(Packet::Welcome {
            player_id: 3,
            seed: 99,
            time_of_day: 0.3,
            game_mode: GameMode::Creative,
            spawn: [0.5, 70.0, 0.5],
            content: WorldContent {
                packages: vec![ModPackage {
                    name: "m".into(),
                    scripts: vec![("main.lua".into(), "print(1)".into())],
                    ..Default::default()
                }],
            },
        });
        roundtrip(Packet::PlayerState(PlayerSnapshot {
            player_id: 1,
            position: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.2,
            walk_speed: 4.0,
            swinging: true,
            held: Some(Item::Block(BlockId::Planks)),
        }));
        roundtrip(Packet::BlockBatch {
            changes: vec![([1, 2, 3], BlockId::Glass), ([-4, 5, 6], BlockId(70))],
        });
        roundtrip(Packet::Mobs {
            mobs: vec![MobSnapshot {
                id: 1,
                kind: "pig".into(),
                position: [0.0; 3],
                yaw: 1.0,
            }],
        });
        roundtrip(Packet::ModifyPlayer {
            speed: Some(2.0),
            jump: None,
            health: Some(10.0),
            velocity: [None, Some(9.0), None],
        });
        roundtrip(Packet::GiveItem {
            item: Item::StonePickaxe,
            count: 1,
        });
        roundtrip(Packet::Leave);
    }

    #[test]
    fn reliability_classes() {
        assert!(!Packet::PlayerState(PlayerSnapshot::default()).is_reliable());
        assert!(!Packet::Mobs { mobs: vec![] }.is_reliable());
        assert!(Packet::BlockChange {
            pos: [0; 3],
            block: BlockId::Air
        }
        .is_reliable());
        assert!(Packet::Chat { text: "hi".into() }.is_reliable());
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(Packet::decode(&[0xFF, 0xFF, 0xFF]).is_err());
        assert!(Packet::decode(&[]).is_err());
        let mut bytes = Packet::KeepAlive.encode();
        bytes.push(1);
        assert!(Packet::decode(&bytes).is_err(), "trailing bytes");
    }

    #[test]
    fn utf8_truncation() {
        let s = "é".repeat(30);
        let t = truncate_utf8(&s, MAX_NAME_LEN);
        assert!(t.len() <= MAX_NAME_LEN && t.chars().all(|c| c == 'é'));
    }
}
