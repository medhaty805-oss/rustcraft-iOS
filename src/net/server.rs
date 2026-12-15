//! Transport-free session logic for the host and for clients.
//!
//! Works on decoded [`Packet`]s and returns packets to send plus game events
//! to apply, so the multiplayer rules are unit-testable without sockets.

use super::protocol::{
    truncate_utf8, Packet, PlayerSnapshot, ServerInfo, WorldContent, MAX_CHAT_LEN, MAX_NAME_LEN,
    PROTOCOL_VERSION, SKIN_BYTES,
};
use crate::entities::MobSnapshot;
use crate::player::GameMode;
use crate::ui::inventory::Item;
use crate::world::{BlockId, CHUNK_HEIGHT};
use std::collections::HashMap;
use std::net::SocketAddr;

/// The host's own player id.
pub const HOST_PLAYER_ID: u32 = 0;
pub const PEER_TIMEOUT_SECS: f64 = 15.0;
const BATCH_SIZE: usize = 1500;

#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub to: SocketAddr,
    pub packet: Packet,
}

/// Game-level effects of network traffic.
#[derive(Clone, Debug, PartialEq)]
pub enum NetEvent {
    Welcomed {
        player_id: u32,
        seed: u32,
        time_of_day: f32,
        game_mode: GameMode,
        spawn: [f32; 3],
        content: WorldContent,
    },
    Rejected {
        reason: String,
    },
    PlayerJoined {
        player_id: u32,
        name: String,
        skin: Vec<u8>,
    },
    PlayerLeft {
        player_id: u32,
    },
    PlayerMoved(PlayerSnapshot),
    BlockChanged {
        pos: [i32; 3],
        block: BlockId,
        player: u32,
    },
    BlockBatch(Vec<([i32; 3], BlockId)>),
    Mobs(Vec<MobSnapshot>),
    /// Host only: a chat line or command from a remote player.
    ChatFrom {
        player_id: u32,
        name: String,
        text: String,
    },
    /// Client only: a line to show.
    ChatMessage {
        from: Option<String>,
        text: String,
    },
    Teleport([f32; 3]),
    Give {
        item: Item,
        count: u32,
    },
    SetGameMode(GameMode),
    TimeSync(f32),
    Hud(String),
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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub outgoing: Vec<Outgoing>,
    pub events: Vec<NetEvent>,
}

impl Output {
    fn send(&mut self, to: SocketAddr, packet: Packet) {
        self.outgoing.push(Outgoing { to, packet });
    }

    pub fn extend(&mut self, other: Output) {
        self.outgoing.extend(other.outgoing);
        self.events.extend(other.events);
    }
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub name: String,
    pub motd: String,
    pub max_players: u16,
    pub port: u16,
}

#[derive(Clone, Debug)]
struct Peer {
    id: u32,
    name: String,
    skin: Vec<u8>,
    last_seen: f64,
    ready: bool,
}

/// Authoritative host session.
#[derive(Clone, Debug)]
pub struct HostSession {
    pub config: HostConfig,
    seed: u32,
    next_id: u32,
    peers: HashMap<SocketAddr, Peer>,
    block_log: HashMap<[i32; 3], BlockId>,
    host_name: String,
    host_skin: Vec<u8>,
    content: WorldContent,
    pub time_of_day: f32,
    pub spawn: [f32; 3],
}

impl HostSession {
    pub fn new(
        config: HostConfig,
        seed: u32,
        host_name: &str,
        host_skin: Vec<u8>,
        content: WorldContent,
    ) -> Self {
        HostSession {
            config,
            seed,
            next_id: HOST_PLAYER_ID + 1,
            peers: HashMap::new(),
            block_log: HashMap::new(),
            host_name: truncate_utf8(host_name, MAX_NAME_LEN),
            host_skin,
            content,
            time_of_day: 0.0,
            spawn: [0.5, 80.0, 0.5],
        }
    }

    /// Seeds the edit log with changes made before hosting started.
    pub fn record_existing(&mut self, edits: impl IntoIterator<Item = ([i32; 3], BlockId)>) {
        self.block_log.extend(edits);
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn peer_id(&self, addr: &SocketAddr) -> Option<u32> {
        self.peers.get(addr).map(|p| p.id)
    }

    pub fn addr_of(&self, player_id: u32) -> Option<SocketAddr> {
        self.peers
            .iter()
            .find(|(_, p)| p.id == player_id)
            .map(|(a, _)| *a)
    }

    pub fn player_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.peers.values().map(|p| p.name.clone()).collect();
        names.sort();
        names
    }

    pub fn name_of(&self, player_id: u32) -> Option<String> {
        if player_id == HOST_PLAYER_ID {
            return Some(self.host_name.clone());
        }
        self.peers
            .values()
            .find(|p| p.id == player_id)
            .map(|p| p.name.clone())
    }

    pub fn server_info(&self) -> ServerInfo {
        ServerInfo {
            name: self.config.name.clone(),
            motd: self.config.motd.clone(),
            players: self.peers.len() as u16 + 1,
            max_players: self.config.max_players,
            port: self.config.port,
            mods: self
                .content
                .packages
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            protocol: PROTOCOL_VERSION,
        }
    }

    fn ready_peers(&self) -> impl Iterator<Item = (&SocketAddr, &Peer)> {
        self.peers.iter().filter(|(_, p)| p.ready)
    }

    /// Sends to every ready peer except `except`.
    pub fn broadcast(&self, packet: Packet, except: Option<SocketAddr>) -> Output {
        let mut out = Output::default();
        for (addr, _) in self.ready_peers() {
            if Some(*addr) != except {
                out.send(*addr, packet.clone());
            }
        }
        out
    }

    /// Sends to one player by id.
    pub fn send_to(&self, player_id: u32, packet: Packet) -> Output {
        let mut out = Output::default();
        if let Some(addr) = self.addr_of(player_id) {
            out.send(addr, packet);
        }
        out
    }

    pub fn local_state(&self, mut snapshot: PlayerSnapshot) -> Output {
        snapshot.player_id = HOST_PLAYER_ID;
        self.broadcast(Packet::PlayerState(snapshot), None)
    }

    pub fn local_block_change(&mut self, pos: [i32; 3], block: BlockId) -> Output {
        self.block_log.insert(pos, block);
        self.broadcast(Packet::BlockChange { pos, block }, None)
    }

    pub fn mobs(&self, mobs: Vec<MobSnapshot>) -> Output {
        self.broadcast(Packet::Mobs { mobs }, None)
    }

    pub fn set_time(&mut self, time_of_day: f32) -> Output {
        self.time_of_day = time_of_day;
        self.broadcast(Packet::TimeSync { time_of_day }, None)
    }

    pub fn handle(&mut self, from: SocketAddr, packet: Packet, now: f64) -> Output {
        let mut out = Output::default();
        match packet {
            Packet::Discover { .. } => {
                out.send(from, Packet::ServerInfo(self.server_info()));
                return out;
            }
            Packet::Hello {
                name,
                protocol,
                skin,
            } => {
                if protocol != PROTOCOL_VERSION {
                    out.send(
                        from,
                        Packet::Reject {
                            reason: format!(
                                "version mismatch (server {PROTOCOL_VERSION}, you {protocol})"
                            ),
                        },
                    );
                    return out;
                }
                if let Some(peer) = self.peers.get_mut(&from) {
                    // A duplicate Hello: the transport already resends Welcome.
                    peer.last_seen = now;
                    return out;
                }
                if self.peers.len() + 1 >= self.config.max_players as usize {
                    out.send(
                        from,
                        Packet::Reject {
                            reason: "server is full".into(),
                        },
                    );
                    return out;
                }
                let id = self.next_id;
                self.next_id += 1;
                let mut name = truncate_utf8(name.trim(), MAX_NAME_LEN);
                if name.is_empty() {
                    name = format!("Player{id}");
                }
                if self.peers.values().any(|p| p.name == name) || name == self.host_name {
                    name = format!("{name}{id}");
                }
                let skin = if skin.len() == SKIN_BYTES {
                    skin
                } else {
                    Vec::new()
                };
                self.peers.insert(
                    from,
                    Peer {
                        id,
                        name: name.clone(),
                        skin: skin.clone(),
                        last_seen: now,
                        ready: false,
                    },
                );
                out.send(
                    from,
                    Packet::Welcome {
                        player_id: id,
                        seed: self.seed,
                        time_of_day: self.time_of_day,
                        game_mode: GameMode::Survival,
                        spawn: self.spawn,
                        content: self.content.clone(),
                    },
                );
                out.events.push(NetEvent::PlayerJoined {
                    player_id: id,
                    name,
                    skin,
                });
                return out;
            }
            _ => {}
        }

        // Everything else requires a known peer. Ids come from the address,
        // never from the packet, so clients cannot impersonate each other.
        let Some(peer) = self.peers.get_mut(&from) else {
            return out;
        };
        peer.last_seen = now;
        let (id, name) = (peer.id, peer.name.clone());
        match packet {
            Packet::Ready => {
                if peer.ready {
                    return out;
                }
                peer.ready = true;
                let skin = peer.skin.clone();
                let changes: Vec<([i32; 3], BlockId)> =
                    self.block_log.iter().map(|(p, b)| (*p, *b)).collect();
                for batch in changes.chunks(BATCH_SIZE) {
                    out.send(
                        from,
                        Packet::BlockBatch {
                            changes: batch.to_vec(),
                        },
                    );
                }
                out.send(
                    from,
                    Packet::PlayerJoined {
                        player_id: HOST_PLAYER_ID,
                        name: self.host_name.clone(),
                        skin: self.host_skin.clone(),
                    },
                );
                for (addr, other) in self.ready_peers() {
                    if *addr != from {
                        out.send(
                            from,
                            Packet::PlayerJoined {
                                player_id: other.id,
                                name: other.name.clone(),
                                skin: other.skin.clone(),
                            },
                        );
                    }
                }
                out.extend(self.broadcast(
                    Packet::PlayerJoined {
                        player_id: id,
                        name: name.clone(),
                        skin,
                    },
                    Some(from),
                ));
                out.extend(self.broadcast(
                    Packet::ChatMessage {
                        from: None,
                        text: format!("{name} joined the game"),
                    },
                    None,
                ));
                out.events.push(NetEvent::ChatMessage {
                    from: None,
                    text: format!("{name} joined the game"),
                });
            }
            Packet::PlayerState(mut snap) => {
                snap.player_id = id;
                out.extend(self.broadcast(Packet::PlayerState(snap.clone()), Some(from)));
                out.events.push(NetEvent::PlayerMoved(snap));
            }
            Packet::BlockChange { pos, block } => {
                if !(0..CHUNK_HEIGHT).contains(&pos[1]) || !block.is_registered() {
                    return out;
                }
                self.block_log.insert(pos, block);
                out.extend(self.broadcast(Packet::BlockChange { pos, block }, Some(from)));
                out.events.push(NetEvent::BlockChanged {
                    pos,
                    block,
                    player: id,
                });
            }
            Packet::Chat { text } => {
                let text = truncate_utf8(text.trim(), MAX_CHAT_LEN);
                if !text.is_empty() {
                    out.events.push(NetEvent::ChatFrom {
                        player_id: id,
                        name,
                        text,
                    });
                }
            }
            Packet::Leave => {
                self.peers.remove(&from);
                out.extend(self.broadcast(Packet::PlayerLeft { player_id: id }, None));
                out.extend(self.broadcast(
                    Packet::ChatMessage {
                        from: None,
                        text: format!("{name} left the game"),
                    },
                    None,
                ));
                out.events.push(NetEvent::PlayerLeft { player_id: id });
                out.events.push(NetEvent::ChatMessage {
                    from: None,
                    text: format!("{name} left the game"),
                });
            }
            _ => {}
        }
        out
    }

    /// Drops peers that have been silent too long.
    pub fn prune(&mut self, now: f64) -> Output {
        let mut out = Output::default();
        let stale: Vec<(SocketAddr, u32, String)> = self
            .peers
            .iter()
            .filter(|(_, p)| now - p.last_seen > PEER_TIMEOUT_SECS)
            .map(|(a, p)| (*a, p.id, p.name.clone()))
            .collect();
        for (addr, id, name) in stale {
            self.peers.remove(&addr);
            out.extend(self.broadcast(Packet::PlayerLeft { player_id: id }, None));
            out.events.push(NetEvent::PlayerLeft { player_id: id });
            out.events.push(NetEvent::ChatMessage {
                from: None,
                text: format!("{name} timed out"),
            });
        }
        out
    }
}

/// Client-side session.
#[derive(Clone, Debug, Default)]
pub struct ClientSession {
    pub player_id: Option<u32>,
}

impl ClientSession {
    pub fn is_joined(&self) -> bool {
        self.player_id.is_some()
    }

    /// Maps packets from the server to events. The caller only passes
    /// packets that came from the server's address.
    pub fn handle(&mut self, packet: Packet) -> Vec<NetEvent> {
        let event = match packet {
            Packet::Welcome {
                player_id,
                seed,
                time_of_day,
                game_mode,
                spawn,
                content,
            } => {
                if self.player_id.is_some() {
                    return Vec::new();
                }
                self.player_id = Some(player_id);
                NetEvent::Welcomed {
                    player_id,
                    seed,
                    time_of_day,
                    game_mode,
                    spawn,
                    content,
                }
            }
            Packet::Reject { reason } => NetEvent::Rejected { reason },
            Packet::PlayerJoined {
                player_id,
                name,
                skin,
            } if Some(player_id) != self.player_id => NetEvent::PlayerJoined {
                player_id,
                name,
                skin,
            },
            Packet::PlayerLeft { player_id } => NetEvent::PlayerLeft { player_id },
            Packet::PlayerState(s) if Some(s.player_id) != self.player_id => {
                NetEvent::PlayerMoved(s)
            }
            Packet::BlockChange { pos, block } => NetEvent::BlockChanged {
                pos,
                block,
                player: HOST_PLAYER_ID,
            },
            Packet::BlockBatch { changes } => NetEvent::BlockBatch(changes),
            Packet::Mobs { mobs } => NetEvent::Mobs(mobs),
            Packet::ChatMessage { from, text } => NetEvent::ChatMessage { from, text },
            Packet::Teleport { position } => NetEvent::Teleport(position),
            Packet::GiveItem { item, count } => NetEvent::Give { item, count },
            Packet::SetGameMode { mode } => NetEvent::SetGameMode(mode),
            Packet::TimeSync { time_of_day } => NetEvent::TimeSync(time_of_day),
            Packet::Hud { text } => NetEvent::Hud(text),
            Packet::ModifyPlayer {
                speed,
                jump,
                health,
                velocity,
            } => NetEvent::ModifyPlayer {
                speed,
                jump,
                health,
                velocity,
            },
            Packet::Damage { amount, reason } => NetEvent::Damage { amount, reason },
            _ => return Vec::new(),
        };
        vec![event]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, 10], port))
    }

    fn host() -> HostSession {
        HostSession::new(
            HostConfig {
                name: "Test world".into(),
                motd: "hello".into(),
                max_players: 4,
                port: 19132,
            },
            42,
            "Host",
            vec![1; SKIN_BYTES],
            WorldContent::default(),
        )
    }

    fn hello(name: &str) -> Packet {
        Packet::Hello {
            name: name.into(),
            protocol: PROTOCOL_VERSION,
            skin: vec![9; SKIN_BYTES],
        }
    }

    fn join(h: &mut HostSession, port: u16, name: &str) -> Output {
        h.handle(addr(port), hello(name), 0.0);
        h.handle(addr(port), Packet::Ready, 0.0)
    }

    #[test]
    fn discovery_reply() {
        let mut h = host();
        let out = h.handle(
            addr(9),
            Packet::Discover {
                protocol: PROTOCOL_VERSION,
            },
            0.0,
        );
        match &out.outgoing[0].packet {
            Packet::ServerInfo(info) => {
                assert_eq!(info.name, "Test world");
                assert_eq!(info.players, 1);
                assert_eq!(info.port, 19132);
            }
            p => panic!("unexpected {p:?}"),
        }
        assert_eq!(h.peer_count(), 0, "browsing does not join");
    }

    #[test]
    fn hello_welcome_ready_flow() {
        let mut h = host();
        h.local_block_change([1, 70, 1], BlockId::Glass);
        let out = h.handle(addr(1), hello("Alex"), 0.0);
        assert!(matches!(
            out.outgoing[0].packet,
            Packet::Welcome {
                player_id: 1,
                seed: 42,
                ..
            }
        ));
        assert!(
            matches!(&out.events[0], NetEvent::PlayerJoined { player_id: 1, name, skin } if name == "Alex" && skin.len() == SKIN_BYTES)
        );
        assert!(
            h.handle(addr(1), hello("Alex"), 0.5).outgoing.is_empty(),
            "duplicate hello"
        );
        let out = h.handle(addr(1), Packet::Ready, 1.0);
        assert!(out
            .outgoing
            .iter()
            .any(|o| matches!(&o.packet, Packet::BlockBatch { changes } if changes.len() == 1)));
        assert!(out
            .outgoing
            .iter()
            .any(|o| matches!(&o.packet, Packet::PlayerJoined { player_id: 0, .. })));
        // Second player learns about the first and vice versa.
        let out = join(&mut h, 2, "Alex");
        let to_new: Vec<_> = out.outgoing.iter().filter(|o| o.to == addr(2)).collect();
        assert!(to_new
            .iter()
            .any(|o| matches!(o.packet, Packet::PlayerJoined { player_id: 1, .. })));
        assert!(out
            .outgoing
            .iter()
            .any(|o| o.to == addr(1) && matches!(&o.packet, Packet::PlayerJoined { player_id: 2, name, .. } if name == "Alex2")));
    }

    #[test]
    fn rejects_wrong_version_and_full_server() {
        let mut h = host();
        let out = h.handle(
            addr(1),
            Packet::Hello {
                name: "x".into(),
                protocol: 1,
                skin: vec![],
            },
            0.0,
        );
        assert!(matches!(out.outgoing[0].packet, Packet::Reject { .. }));
        for i in 0..3 {
            join(&mut h, 10 + i, "p");
        }
        let out = h.handle(addr(99), hello("late"), 0.0);
        assert!(
            matches!(&out.outgoing[0].packet, Packet::Reject { reason } if reason.contains("full"))
        );
    }

    #[test]
    fn relays_use_trusted_ids_and_skip_unready() {
        let mut h = host();
        join(&mut h, 1, "a");
        join(&mut h, 2, "b");
        h.handle(addr(3), hello("c"), 0.0); // not ready yet
        let snap = PlayerSnapshot {
            player_id: 99,
            position: [1.0, 2.0, 3.0],
            ..Default::default()
        };
        let out = h.handle(addr(1), Packet::PlayerState(snap), 0.1);
        assert_eq!(out.outgoing.len(), 1);
        assert_eq!(out.outgoing[0].to, addr(2));
        assert!(matches!(&out.outgoing[0].packet, Packet::PlayerState(s) if s.player_id == 1));
        assert!(matches!(&out.events[0], NetEvent::PlayerMoved(s) if s.player_id == 1));
    }

    #[test]
    fn block_changes_are_validated_logged_and_relayed() {
        let mut h = host();
        join(&mut h, 1, "a");
        join(&mut h, 2, "b");
        let out = h.handle(
            addr(1),
            Packet::BlockChange {
                pos: [0, 300, 0],
                block: BlockId::Dirt,
            },
            0.0,
        );
        assert_eq!(out, Output::default(), "out of range");
        let out = h.handle(
            addr(1),
            Packet::BlockChange {
                pos: [0, 70, 0],
                block: BlockId(250),
            },
            0.0,
        );
        assert_eq!(out, Output::default(), "unknown block");
        let out = h.handle(
            addr(1),
            Packet::BlockChange {
                pos: [0, 70, 0],
                block: BlockId::Dirt,
            },
            0.0,
        );
        assert_eq!(
            out.events,
            vec![NetEvent::BlockChanged {
                pos: [0, 70, 0],
                block: BlockId::Dirt,
                player: 1
            }]
        );
        assert_eq!(out.outgoing.len(), 1);
        let out = join(&mut h, 3, "c");
        assert!(out
            .outgoing
            .iter()
            .any(|o| matches!(&o.packet, Packet::BlockBatch { changes } if changes.len() == 1)));
    }

    #[test]
    fn chat_leave_and_timeouts() {
        let mut h = host();
        join(&mut h, 1, "a");
        join(&mut h, 2, "b");
        let out = h.handle(
            addr(1),
            Packet::Chat {
                text: "  /time set day ".into(),
            },
            1.0,
        );
        assert_eq!(
            out.events,
            vec![NetEvent::ChatFrom {
                player_id: 1,
                name: "a".into(),
                text: "/time set day".into()
            }]
        );
        let out = h.handle(addr(1), Packet::Leave, 2.0);
        assert!(out.events.contains(&NetEvent::PlayerLeft { player_id: 1 }));
        assert_eq!(h.peer_count(), 1);
        assert!(h.prune(10.0).events.is_empty());
        assert!(h
            .prune(30.0)
            .events
            .contains(&NetEvent::PlayerLeft { player_id: 2 }));
        // Unknown peers are ignored.
        assert_eq!(
            h.handle(addr(7), Packet::Chat { text: "hi".into() }, 0.0),
            Output::default()
        );
    }

    #[test]
    fn client_session_maps_packets() {
        let mut c = ClientSession::default();
        let welcome = Packet::Welcome {
            player_id: 4,
            seed: 7,
            time_of_day: 0.5,
            game_mode: GameMode::Survival,
            spawn: [0.0; 3],
            content: WorldContent::default(),
        };
        assert!(matches!(
            c.handle(welcome.clone())[0],
            NetEvent::Welcomed {
                player_id: 4,
                seed: 7,
                ..
            }
        ));
        assert!(c.handle(welcome).is_empty(), "only once");
        let own = PlayerSnapshot {
            player_id: 4,
            ..Default::default()
        };
        assert!(
            c.handle(Packet::PlayerState(own)).is_empty(),
            "own echo ignored"
        );
        assert_eq!(
            c.handle(Packet::TimeSync { time_of_day: 0.25 }),
            vec![NetEvent::TimeSync(0.25)]
        );
        assert_eq!(
            c.handle(Packet::GiveItem {
                item: Item::Stick,
                count: 3
            }),
            vec![NetEvent::Give {
                item: Item::Stick,
                count: 3
            }]
        );
    }
}
