//! Transport-free session logic for the host and for clients.
//!
//! The functions here never touch sockets: they take decoded packets and
//! return the packets to send plus the game events to apply. That keeps the
//! multiplayer rules fully unit-testable.

use super::protocol::Packet;
use crate::world::BlockId;
use std::collections::HashMap;
use std::net::SocketAddr;

/// The host always uses player id 0.
pub const HOST_PLAYER_ID: u32 = 0;
pub const PEER_TIMEOUT_SECS: f64 = 10.0;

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
    },
    PlayerJoined {
        player_id: u32,
    },
    PlayerMoved {
        player_id: u32,
        position: [f32; 3],
        yaw: f32,
        pitch: f32,
    },
    BlockChanged {
        pos: [i32; 3],
        block: BlockId,
    },
    SkinReceived {
        player_id: u32,
        rgba: Vec<u8>,
    },
    PlayerLeft {
        player_id: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub outgoing: Vec<Outgoing>,
    pub events: Vec<NetEvent>,
}

#[derive(Clone, Debug)]
struct Peer {
    id: u32,
    last_seen: f64,
}

/// Authoritative host session.
#[derive(Clone, Debug)]
pub struct HostSession {
    seed: u32,
    next_id: u32,
    peers: HashMap<SocketAddr, Peer>,
    /// Every block edit so far, replayed to players who join later.
    block_log: HashMap<[i32; 3], BlockId>,
    skins: HashMap<u32, Vec<u8>>,
}

impl HostSession {
    pub fn new(seed: u32) -> Self {
        HostSession {
            seed,
            next_id: HOST_PLAYER_ID + 1,
            peers: HashMap::new(),
            block_log: HashMap::new(),
            skins: HashMap::new(),
        }
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn peer_id(&self, addr: &SocketAddr) -> Option<u32> {
        self.peers.get(addr).map(|p| p.id)
    }

    fn broadcast_except(&self, except: Option<SocketAddr>, packet: &Packet, out: &mut Output) {
        for addr in self.peers.keys() {
            if Some(*addr) != except {
                out.outgoing.push(Outgoing {
                    to: *addr,
                    packet: packet.clone(),
                });
            }
        }
    }

    pub fn set_host_skin(&mut self, rgba: Vec<u8>) -> Output {
        let mut out = Output::default();
        let packet = Packet::Skin {
            player_id: HOST_PLAYER_ID,
            rgba: rgba.clone(),
        };
        self.broadcast_except(None, &packet, &mut out);
        self.skins.insert(HOST_PLAYER_ID, rgba);
        out
    }

    /// The host's own movement, sent to every peer.
    pub fn local_state(&self, position: [f32; 3], yaw: f32, pitch: f32) -> Output {
        let mut out = Output::default();
        self.broadcast_except(
            None,
            &Packet::PlayerState {
                player_id: HOST_PLAYER_ID,
                position,
                yaw,
                pitch,
            },
            &mut out,
        );
        out
    }

    /// A block edited by the host player.
    pub fn local_block_change(&mut self, pos: [i32; 3], block: BlockId) -> Output {
        let mut out = Output::default();
        self.block_log.insert(pos, block);
        self.broadcast_except(None, &Packet::BlockChange { pos, block }, &mut out);
        out
    }

    pub fn handle(&mut self, from: SocketAddr, packet: Packet, now: f64) -> Output {
        let mut out = Output::default();
        if let Packet::Hello { .. } = packet {
            let id = match self.peers.get_mut(&from) {
                Some(peer) => {
                    peer.last_seen = now;
                    peer.id
                }
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    self.peers.insert(from, Peer { id, last_seen: now });
                    out.events.push(NetEvent::PlayerJoined { player_id: id });
                    id
                }
            };
            let reply = |packet| Outgoing { to: from, packet };
            out.outgoing.push(reply(Packet::Welcome {
                player_id: id,
                seed: self.seed,
            }));
            for (pos, block) in &self.block_log {
                out.outgoing.push(reply(Packet::BlockChange {
                    pos: *pos,
                    block: *block,
                }));
            }
            for (player_id, rgba) in &self.skins {
                if *player_id != id {
                    out.outgoing.push(reply(Packet::Skin {
                        player_id: *player_id,
                        rgba: rgba.clone(),
                    }));
                }
            }
            return out;
        }

        // Everything else requires a known peer; ids come from the address,
        // never from the packet, so clients cannot impersonate each other.
        let Some(peer) = self.peers.get_mut(&from) else {
            return out;
        };
        peer.last_seen = now;
        let id = peer.id;
        match packet {
            Packet::PlayerState {
                position,
                yaw,
                pitch,
                ..
            } => {
                let relay = Packet::PlayerState {
                    player_id: id,
                    position,
                    yaw,
                    pitch,
                };
                self.broadcast_except(Some(from), &relay, &mut out);
                out.events.push(NetEvent::PlayerMoved {
                    player_id: id,
                    position,
                    yaw,
                    pitch,
                });
            }
            Packet::BlockChange { pos, block } => {
                self.block_log.insert(pos, block);
                self.broadcast_except(Some(from), &Packet::BlockChange { pos, block }, &mut out);
                out.events.push(NetEvent::BlockChanged { pos, block });
            }
            Packet::Skin { rgba, .. } => {
                self.skins.insert(id, rgba.clone());
                let relay = Packet::Skin {
                    player_id: id,
                    rgba: rgba.clone(),
                };
                self.broadcast_except(Some(from), &relay, &mut out);
                out.events.push(NetEvent::SkinReceived {
                    player_id: id,
                    rgba,
                });
            }
            Packet::Leave { .. } => {
                self.peers.remove(&from);
                self.skins.remove(&id);
                self.broadcast_except(None, &Packet::Leave { player_id: id }, &mut out);
                out.events.push(NetEvent::PlayerLeft { player_id: id });
            }
            Packet::KeepAlive | Packet::Hello { .. } | Packet::Welcome { .. } => {}
        }
        out
    }

    /// Drops peers that have been silent for longer than the timeout.
    pub fn prune(&mut self, now: f64) -> Output {
        let mut out = Output::default();
        let stale: Vec<(SocketAddr, u32)> = self
            .peers
            .iter()
            .filter(|(_, p)| now - p.last_seen > PEER_TIMEOUT_SECS)
            .map(|(a, p)| (*a, p.id))
            .collect();
        for (addr, id) in stale {
            self.peers.remove(&addr);
            self.skins.remove(&id);
            out.events.push(NetEvent::PlayerLeft { player_id: id });
            self.broadcast_except(None, &Packet::Leave { player_id: id }, &mut out);
        }
        out
    }
}

/// Client-side session: locks onto the first host that welcomes it.
#[derive(Clone, Debug, Default)]
pub struct ClientSession {
    pub server: Option<SocketAddr>,
    pub player_id: Option<u32>,
}

impl ClientSession {
    pub fn is_connected(&self) -> bool {
        self.player_id.is_some()
    }

    pub fn handle(&mut self, from: SocketAddr, packet: Packet) -> Vec<NetEvent> {
        match (self.server, &packet) {
            (None, Packet::Welcome { .. }) => self.server = Some(from),
            (Some(server), _) if server == from => {}
            _ => return Vec::new(),
        }
        match packet {
            Packet::Welcome { player_id, seed } => {
                let first = self.player_id.is_none();
                self.player_id = Some(player_id);
                if first {
                    vec![NetEvent::Welcomed { player_id, seed }]
                } else {
                    Vec::new()
                }
            }
            Packet::PlayerState {
                player_id,
                position,
                yaw,
                pitch,
            } if Some(player_id) != self.player_id => vec![NetEvent::PlayerMoved {
                player_id,
                position,
                yaw,
                pitch,
            }],
            Packet::BlockChange { pos, block } => vec![NetEvent::BlockChanged { pos, block }],
            Packet::Skin { player_id, rgba } if Some(player_id) != self.player_id => {
                vec![NetEvent::SkinReceived { player_id, rgba }]
            }
            Packet::Leave { player_id } => vec![NetEvent::PlayerLeft { player_id }],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::protocol::SKIN_BYTES;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, 10], port))
    }

    fn hello() -> Packet {
        Packet::Hello { name: "p".into() }
    }

    #[test]
    fn hello_assigns_ids_and_welcomes() {
        let mut host = HostSession::new(42);
        let out = host.handle(addr(1), hello(), 0.0);
        assert_eq!(out.events, vec![NetEvent::PlayerJoined { player_id: 1 }]);
        assert_eq!(
            out.outgoing[0].packet,
            Packet::Welcome {
                player_id: 1,
                seed: 42
            }
        );
        // A repeated hello (lost Welcome) keeps the same id.
        let out = host.handle(addr(1), hello(), 0.5);
        assert!(out.events.is_empty());
        assert_eq!(
            out.outgoing[0].packet,
            Packet::Welcome {
                player_id: 1,
                seed: 42
            }
        );
        host.handle(addr(2), hello(), 1.0);
        assert_eq!(host.peer_id(&addr(2)), Some(2));
        assert_eq!(host.peer_count(), 2);
    }

    #[test]
    fn states_are_relayed_with_trusted_ids() {
        let mut host = HostSession::new(1);
        host.handle(addr(1), hello(), 0.0);
        host.handle(addr(2), hello(), 0.0);
        let spoofed = Packet::PlayerState {
            player_id: 99,
            position: [1.0, 2.0, 3.0],
            yaw: 0.0,
            pitch: 0.0,
        };
        let out = host.handle(addr(1), spoofed, 0.1);
        assert_eq!(out.outgoing.len(), 1);
        assert_eq!(out.outgoing[0].to, addr(2));
        match &out.outgoing[0].packet {
            Packet::PlayerState { player_id, .. } => assert_eq!(*player_id, 1),
            p => panic!("unexpected {p:?}"),
        }
        assert!(matches!(
            out.events[0],
            NetEvent::PlayerMoved { player_id: 1, .. }
        ));
    }

    #[test]
    fn unknown_peers_are_ignored() {
        let mut host = HostSession::new(1);
        let out = host.handle(
            addr(5),
            Packet::BlockChange {
                pos: [0; 3],
                block: BlockId::Dirt,
            },
            0.0,
        );
        assert_eq!(out, Output::default());
    }

    #[test]
    fn late_joiners_receive_block_log_and_skins() {
        let mut host = HostSession::new(1);
        host.local_block_change([1, 2, 3], BlockId::Glass);
        host.set_host_skin(vec![7; SKIN_BYTES]);
        host.handle(addr(1), hello(), 0.0);
        let out = host.handle(
            addr(1),
            Packet::BlockChange {
                pos: [4, 5, 6],
                block: BlockId::Air,
            },
            0.1,
        );
        assert_eq!(
            out.events,
            vec![NetEvent::BlockChanged {
                pos: [4, 5, 6],
                block: BlockId::Air
            }]
        );
        let out = host.handle(addr(2), hello(), 0.2);
        let changes = out
            .outgoing
            .iter()
            .filter(|o| matches!(o.packet, Packet::BlockChange { .. }))
            .count();
        let skins = out
            .outgoing
            .iter()
            .filter(|o| matches!(o.packet, Packet::Skin { .. }))
            .count();
        assert_eq!(changes, 2);
        assert_eq!(skins, 1);
    }

    #[test]
    fn leave_and_timeout() {
        let mut host = HostSession::new(1);
        host.handle(addr(1), hello(), 0.0);
        host.handle(addr(2), hello(), 0.0);
        let out = host.handle(addr(1), Packet::Leave { player_id: 1 }, 1.0);
        assert_eq!(out.events, vec![NetEvent::PlayerLeft { player_id: 1 }]);
        assert_eq!(host.peer_count(), 1);
        assert!(host.prune(5.0).events.is_empty());
        let out = host.prune(20.0);
        assert_eq!(out.events, vec![NetEvent::PlayerLeft { player_id: 2 }]);
        assert_eq!(host.peer_count(), 0);
    }

    #[test]
    fn client_locks_onto_first_host() {
        let mut client = ClientSession::default();
        assert!(client.handle(addr(9), Packet::KeepAlive).is_empty());
        let ev = client.handle(
            addr(1),
            Packet::Welcome {
                player_id: 4,
                seed: 77,
            },
        );
        assert_eq!(
            ev,
            vec![NetEvent::Welcomed {
                player_id: 4,
                seed: 77
            }]
        );
        assert!(client.is_connected());
        // A second host answering the broadcast is ignored.
        assert!(client
            .handle(
                addr(2),
                Packet::Welcome {
                    player_id: 1,
                    seed: 1
                }
            )
            .is_empty());
        // Our own echoed state is ignored; others are reported.
        let own = Packet::PlayerState {
            player_id: 4,
            position: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
        };
        assert!(client.handle(addr(1), own).is_empty());
        let other = Packet::PlayerState {
            player_id: 0,
            position: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
        };
        assert_eq!(client.handle(addr(1), other).len(), 1);
        let ev = client.handle(
            addr(1),
            Packet::BlockChange {
                pos: [1, 1, 1],
                block: BlockId::Sand,
            },
        );
        assert_eq!(
            ev,
            vec![NetEvent::BlockChanged {
                pos: [1, 1, 1],
                block: BlockId::Sand
            }]
        );
    }
}
