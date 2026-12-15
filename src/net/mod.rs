//! Multiplayer over UDP: hosting ("Open to LAN"), LAN discovery, direct
//! IP joins, state sync and chat/commands.
//!
//! * [`protocol`]  — packets (serde + bincode).
//! * [`transport`] — reliability, fragmentation and de-duplication.
//! * [`server`]    — socket-free host/client session rules.
//! * [`discovery`] — LAN browsing and saved servers.
//! * [`chat`]      — chat log and slash commands.
//!
//! This module owns the non-blocking sockets and moves data between them and
//! the ECS. The host is authoritative: it runs mods and mobs, validates and
//! relays block edits and executes every command.

pub mod chat;
pub mod discovery;
pub mod protocol;
pub mod server;
pub mod transport;

use crate::entities::{self, Mob, MobAttack, MobAuthority, MobSnapshots, Mobs, Targetable};
use crate::mods::api::ModAction;
use crate::mods::{ModActionEvent, ModAuthority, ModCommand, ModRuntime, ModState};
use crate::player::{DamagePlayer, GameMode, LocalPlayerId, Player, PlayerStats, TeleportPlayer};
use crate::skins::{
    skin_material, skin_to_image, spawn_player_model, ModelAnimation, PlayerSkin, Skin, SkinAssets,
};
use crate::ui::inventory::{Inventory, Item};
use crate::ui::HudMessages;
use crate::world::{BlockEdited, BlockId, EditCause, VoxelWorld, WorldClock};
use bevy::prelude::*;
use bevy::utils::HashMap;
use chat::{ChatLog, ChatSubmit, Command, CommandEffect};
use discovery::{resolve_address, LanServers, SavedServers};
use protocol::{
    truncate_utf8, Packet, PlayerSnapshot, WorldContent, DEFAULT_PORT, MAX_CHAT_LEN,
    PROTOCOL_VERSION,
};
use server::{ClientSession, HostConfig, HostSession, NetEvent, Outgoing, HOST_PLAYER_ID};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use transport::{decode_unconnected, encode_unconnected, Connection};

const STATE_INTERVAL: f64 = 1.0 / 20.0;
const MOB_INTERVAL: f64 = 1.0 / 10.0;
const TIME_SYNC_INTERVAL: f64 = 10.0;
const DISCOVER_INTERVAL: f64 = 2.0;
const KEEPALIVE_INTERVAL: f64 = 1.0;
const JOIN_TIMEOUT: f64 = 12.0;
const CONNECTION_TIMEOUT: f64 = 20.0;
const MAX_DATAGRAM: usize = 2048;
/// Connections a host keeps for unknown addresses (handshakes in flight).
const MAX_PENDING_CONNECTIONS: usize = 16;

/// Requests from the menus (or the command line).
#[derive(Event, Clone, Debug, PartialEq, Eq)]
pub enum NetCommand {
    /// Open the current world to the LAN.
    Host,
    /// Join `ip[:port]` (port defaults to 19132) or a host name.
    Join(String),
    /// Stop hosting / leave the server.
    Disconnect,
    /// Start or stop looking for LAN worlds (while the Multiplayer menu is open).
    Browse(bool),
}

/// Port the host listens on (19132; tests use 0 for a free port).
#[derive(Resource, Clone, Copy, Debug)]
pub struct NetSettings {
    pub port: u16,
}

impl Default for NetSettings {
    fn default() -> Self {
        NetSettings { port: DEFAULT_PORT }
    }
}

/// What the network layer is doing, for the HUD and menus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetMode {
    #[default]
    Offline,
    Hosting,
    Connecting,
    Connected,
}

#[derive(Resource, Clone, Debug, Default)]
pub struct NetStatus {
    pub mode: NetMode,
    pub text: String,
    /// Names of everyone in the session (including yourself).
    pub players: Vec<String>,
}

/// The local player's multiplayer name (`~/Documents/name.txt`, or
/// `RUSTCRAFT_NAME`).
#[derive(Resource, Clone, Debug)]
pub struct PlayerProfile {
    pub name: String,
}

impl Default for PlayerProfile {
    fn default() -> Self {
        let stored = std::env::var("RUSTCRAFT_NAME")
            .ok()
            .or_else(|| profile_path().and_then(|p| std::fs::read_to_string(p).ok()));
        let name = stored
            .map(|n| truncate_utf8(n.trim(), protocol::MAX_NAME_LEN))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0);
                format!("Player{}", nanos % 10_000)
            });
        PlayerProfile { name }
    }
}

impl PlayerProfile {
    pub fn set_name(&mut self, name: &str) {
        let name = truncate_utf8(name.trim(), protocol::MAX_NAME_LEN);
        if !name.is_empty() {
            self.name = name;
            if let Some(path) = profile_path() {
                let _ = std::fs::write(path, &self.name);
            }
        }
    }
}

fn documents() -> Option<PathBuf> {
    crate::mods::pack::documents_dir()
}

fn profile_path() -> Option<PathBuf> {
    documents().map(|d| d.join("name.txt"))
}

/// `~/Documents/servers.json`.
pub fn saved_servers_path() -> Option<PathBuf> {
    documents().map(|d| d.join("servers.json"))
}

/// Single-player world state kept while visiting a server.
struct LocalBackup {
    seed: u32,
    edits: Vec<(IVec3, BlockId)>,
    time: f32,
    position: Vec3,
}

enum Mode {
    Offline,
    Hosting {
        socket: UdpSocket,
        session: HostSession,
        conns: HashMap<SocketAddr, Connection>,
    },
    Client {
        socket: UdpSocket,
        session: ClientSession,
        conn: Connection,
        server: SocketAddr,
        started: f64,
        ready_pending: bool,
    },
}

#[derive(Resource)]
pub struct Network {
    mode: Mode,
    browser: Option<UdpSocket>,
    last_discover: f64,
    last_state: f64,
    last_mobs: f64,
    last_time_sync: f64,
    last_keepalive: f64,
    backup: Option<LocalBackup>,
    /// Latest known position of every remote player (for commands).
    positions: HashMap<u32, Vec3>,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            mode: Mode::Offline,
            browser: None,
            last_discover: f64::NEG_INFINITY,
            last_state: 0.0,
            last_mobs: 0.0,
            last_time_sync: 0.0,
            last_keepalive: 0.0,
            backup: None,
            positions: HashMap::default(),
        }
    }
}

impl Network {
    pub fn mode(&self) -> NetMode {
        match &self.mode {
            Mode::Offline => NetMode::Offline,
            Mode::Hosting { .. } => NetMode::Hosting,
            Mode::Client { session, .. } if session.is_joined() => NetMode::Connected,
            Mode::Client { .. } => NetMode::Connecting,
        }
    }

    /// The port this device is hosting on.
    pub fn hosted_port(&self) -> Option<u16> {
        match &self.mode {
            Mode::Hosting { socket, .. } => socket.local_addr().ok().map(|a| a.port()),
            _ => None,
        }
    }

    pub fn is_client(&self) -> bool {
        matches!(self.mode, Mode::Client { .. })
    }

    pub fn is_hosting(&self) -> bool {
        matches!(self.mode, Mode::Hosting { .. })
    }

    /// Queues packets on their connections (unreliable ones go out now).
    fn deliver(&mut self, outgoing: Vec<Outgoing>, now: f64) {
        match &mut self.mode {
            Mode::Offline => {}
            Mode::Hosting { socket, conns, .. } => {
                for o in outgoing {
                    if let Some(conn) = conns.get_mut(&o.to) {
                        for d in conn.send(&o.packet, now) {
                            send_datagram(socket, o.to, &d);
                        }
                    }
                }
            }
            Mode::Client {
                socket,
                conn,
                server,
                ..
            } => {
                for o in outgoing {
                    for d in conn.send(&o.packet, now) {
                        send_datagram(socket, *server, &d);
                    }
                }
            }
        }
    }

    /// Sends a packet to the server (clients only).
    fn send_to_server(&mut self, packet: Packet, now: f64) {
        if let Mode::Client { server, .. } = &self.mode {
            let to = *server;
            self.deliver(vec![Outgoing { to, packet }], now);
        }
    }
}

fn send_datagram(socket: &UdpSocket, to: SocketAddr, datagram: &[u8]) {
    if let Err(e) = socket.send_to(datagram, to) {
        if e.kind() != ErrorKind::WouldBlock {
            debug!("send to {to} failed: {e}");
        }
    }
}

/// Reads every pending datagram without blocking.
fn drain_socket(socket: &UdpSocket) -> Vec<(SocketAddr, Vec<u8>)> {
    let mut out = Vec::new();
    let mut buf = [0u8; MAX_DATAGRAM];
    loop {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => out.push((from, buf[..n].to_vec())),
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            // ICMP "port unreachable" from a vanished peer surfaces here on
            // some platforms; keep reading.
            Err(e) if e.kind() == ErrorKind::ConnectionReset => continue,
            Err(e) => {
                debug!("recv error: {e}");
                break;
            }
        }
        if out.len() > 4096 {
            break;
        }
    }
    out
}

fn open_socket(port: u16) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
    socket.set_nonblocking(true)?;
    socket.set_broadcast(true)?;
    Ok(socket)
}

/// Best-effort LAN address of this device (no packets are sent).
pub fn local_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(10, 255, 255, 255), 1)).ok()?;
    socket
        .local_addr()
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_unspecified())
}

/// Where LAN discovery probes go: the broadcast address, loopback, and every
/// address of the local /24. iOS only lets apps with a special entitlement
/// send broadcasts, so the unicast sweep is what finds hosts on iPhones.
pub fn discovery_targets(local: Option<IpAddr>, port: u16) -> Vec<SocketAddr> {
    let mut targets = vec![
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), port),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
    ];
    if let Some(IpAddr::V4(ip)) = local {
        let [a, b, c, own] = ip.octets();
        if ip.is_private() {
            targets.push(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(a, b, c, 255)),
                port,
            ));
            for d in 1..=254u8 {
                if d != own {
                    targets.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(a, b, c, d)), port));
                }
            }
        }
    }
    targets
}

/// Events received this frame, applied by the systems below.
#[derive(Resource, Default)]
struct NetInbox(Vec<NetEvent>);

/// A player controlled by another device.
#[derive(Component, Debug)]
pub struct RemotePlayer {
    pub id: u32,
    pub name: String,
    pub target: Vec3,
    pub yaw: f32,
}

#[derive(Resource, Default)]
struct RemotePlayers {
    entities: HashMap<u32, Entity>,
    names: HashMap<u32, String>,
    skins: HashMap<u32, Handle<StandardMaterial>>,
}

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        let saved = saved_servers_path()
            .map(|p| SavedServers::load(&p))
            .unwrap_or_default();
        app.init_resource::<Network>()
            .init_resource::<NetSettings>()
            .init_resource::<NetStatus>()
            .init_resource::<NetInbox>()
            .init_resource::<RemotePlayers>()
            .init_resource::<PlayerProfile>()
            .init_resource::<LanServers>()
            .init_resource::<ChatLog>()
            .insert_resource(saved)
            .add_event::<NetCommand>()
            .add_event::<ChatSubmit>()
            .add_systems(Startup, commands_from_env)
            .add_systems(
                Update,
                (
                    handle_commands,
                    browse_lan,
                    receive_packets,
                    apply_world_events,
                    apply_player_events,
                    apply_remote_players,
                    process_chat,
                    forward_mod_actions,
                    send_updates,
                    smooth_remote_players,
                    tick_chat,
                )
                    .chain()
                    .after(crate::player::PlayerSet::Simulate),
            );
    }
}

/// Desktop convenience: `RUSTCRAFT_HOST=1` or `RUSTCRAFT_CONNECT=ip[:port]`.
fn commands_from_env(mut commands: EventWriter<NetCommand>) {
    if std::env::var_os("RUSTCRAFT_HOST").is_some() {
        commands.send(NetCommand::Host);
    } else if let Ok(addr) = std::env::var("RUSTCRAFT_CONNECT") {
        commands.send(NetCommand::Join(addr));
    }
}

/// Leaves the current session and, for clients, restores the local world.
#[allow(clippy::too_many_arguments)]
fn go_offline(
    net: &mut Network,
    now: f64,
    world: &mut VoxelWorld,
    clock: &mut WorldClock,
    mods: &mut EventWriter<ModCommand>,
    teleports: &mut EventWriter<TeleportPlayer>,
    authority: (&mut ModAuthority, &mut MobAuthority, &mut LocalPlayerId),
) {
    match &mut net.mode {
        Mode::Offline => return,
        Mode::Hosting {
            socket,
            session,
            conns,
        } => {
            let out = session.broadcast(Packet::Leave, None);
            for o in out.outgoing {
                if let Some(conn) = conns.get_mut(&o.to) {
                    for d in conn.send(&o.packet, now).into_iter().chain(conn.poll(now)) {
                        send_datagram(socket, o.to, &d);
                    }
                }
            }
        }
        Mode::Client {
            socket,
            conn,
            server,
            ..
        } => {
            // Best effort: Leave is reliable, so push it out right away.
            for d in conn
                .send(&Packet::Leave, now)
                .into_iter()
                .chain(conn.poll(now))
            {
                send_datagram(socket, *server, &d);
            }
            if let Some(backup) = net.backup.take() {
                world.reset(backup.seed);
                for (pos, block) in backup.edits {
                    world.set_block(pos, block);
                }
                clock.time = backup.time;
                teleports.send(TeleportPlayer(backup.position));
            }
            mods.send(ModCommand::RestoreLocal);
            authority.0 .0 = true;
            authority.1 .0 = true;
            *authority.2 = LocalPlayerId(HOST_PLAYER_ID);
        }
    }
    net.mode = Mode::Offline;
    net.positions.clear();
}

#[allow(clippy::too_many_arguments)]
fn handle_commands(
    mut requests: EventReader<NetCommand>,
    mut net: ResMut<Network>,
    mut status: ResMut<NetStatus>,
    mut world: ResMut<VoxelWorld>,
    mut clock: ResMut<WorldClock>,
    mut chat: ResMut<ChatLog>,
    mut mods: EventWriter<ModCommand>,
    mut teleports: EventWriter<TeleportPlayer>,
    mut authorities: (
        ResMut<ModAuthority>,
        ResMut<MobAuthority>,
        ResMut<LocalPlayerId>,
    ),
    (profile, skin, mod_state, settings): (
        Res<PlayerProfile>,
        Res<PlayerSkin>,
        Res<ModState>,
        Res<NetSettings>,
    ),
    players: Query<&Transform, With<Player>>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    for request in requests.read() {
        if let NetCommand::Browse(on) = request {
            if *on && net.browser.is_none() {
                net.browser = open_socket(0).ok();
                net.last_discover = f64::NEG_INFINITY;
            } else if !on {
                net.browser = None;
            }
            continue;
        }
        let was = net.mode();
        let (ma, mb, lp) = &mut authorities;
        go_offline(
            &mut net,
            now,
            &mut world,
            &mut clock,
            &mut mods,
            &mut teleports,
            (ma, mb, lp),
        );
        match was {
            NetMode::Hosting => chat.push_system("Stopped hosting"),
            NetMode::Connected | NetMode::Connecting => chat.push_system("Disconnected"),
            NetMode::Offline => {}
        }
        status.mode = NetMode::Offline;
        status.text = "Offline".into();
        status.players.clear();

        match request {
            NetCommand::Disconnect | NetCommand::Browse(_) => {}
            NetCommand::Host => match open_socket(settings.port) {
                Ok(socket) => {
                    let port = socket
                        .local_addr()
                        .map(|a| a.port())
                        .unwrap_or(settings.port);
                    let config = HostConfig {
                        name: format!("{}'s world", profile.name),
                        motd: "RustCraft".into(),
                        max_players: 8,
                        port,
                    };
                    let content = WorldContent {
                        packages: mod_state.enabled_packages(),
                    };
                    let mut session = HostSession::new(
                        config,
                        world.seed(),
                        &profile.name,
                        skin.skin.rgba().to_vec(),
                        content,
                    );
                    session.record_existing(world.edits().map(|(p, b)| (p.to_array(), b)));
                    session.time_of_day = clock.time;
                    if let Ok(t) = players.get_single() {
                        session.spawn = t.translation.to_array();
                    }
                    let ip = local_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| "?".into());
                    chat.push_system(format!("Open to LAN on {ip}:{port}"));
                    net.mode = Mode::Hosting {
                        socket,
                        session,
                        conns: HashMap::default(),
                    };
                }
                Err(e) => {
                    status.text = format!("Could not host: {e}");
                    chat.push_system(status.text.clone());
                }
            },
            NetCommand::Join(address) => {
                let Some(server) = resolve_address(address) else {
                    status.text = format!("'{address}' is not a valid address");
                    chat.push_system(status.text.clone());
                    continue;
                };
                match open_socket(0) {
                    Ok(socket) => {
                        let mut conn = Connection::new(now);
                        let hello = Packet::Hello {
                            name: profile.name.clone(),
                            protocol: PROTOCOL_VERSION,
                            skin: skin.skin.rgba().to_vec(),
                        };
                        for d in conn.send(&hello, now) {
                            send_datagram(&socket, server, &d);
                        }
                        chat.push_system(format!("Connecting to {server}..."));
                        net.mode = Mode::Client {
                            socket,
                            session: ClientSession::default(),
                            conn,
                            server,
                            started: now,
                            ready_pending: false,
                        };
                    }
                    Err(e) => {
                        status.text = format!("Could not join: {e}");
                        chat.push_system(status.text.clone());
                    }
                }
            }
        }
        net.last_state = now;
    }
}

/// Sends discovery probes and collects `ServerInfo` replies.
fn browse_lan(mut net: ResMut<Network>, mut lan: ResMut<LanServers>, time: Res<Time>) {
    let now = time.elapsed_secs_f64();
    let Some(browser) = &net.browser else {
        return;
    };
    let mut replies = Vec::new();
    for (from, datagram) in drain_socket(browser) {
        if let Some(Packet::ServerInfo(info)) = decode_unconnected(&datagram) {
            if info.protocol == PROTOCOL_VERSION {
                replies.push((from, info));
            }
        }
    }
    let probe = now - net.last_discover >= DISCOVER_INTERVAL;
    if probe {
        let datagram = encode_unconnected(&Packet::Discover {
            protocol: PROTOCOL_VERSION,
        });
        for target in discovery_targets(local_ip(), DEFAULT_PORT) {
            send_datagram(browser, target, &datagram);
        }
        net.last_discover = now;
    }
    let mut changed = false;
    for (from, info) in replies {
        changed |= lan.update(from, info, now);
    }
    changed |= lan.prune(now);
    if changed {
        lan.set_changed();
    }
}

fn receive_packets(
    mut net: ResMut<Network>,
    mut inbox: ResMut<NetInbox>,
    mut status: ResMut<NetStatus>,
    profile: Res<PlayerProfile>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let mut outgoing = Vec::new();
    let mut lost = None;
    match &mut net.mode {
        Mode::Offline => return,
        Mode::Hosting {
            socket,
            session,
            conns,
        } => {
            for (from, datagram) in drain_socket(socket) {
                if !conns.contains_key(&from) {
                    if let Some(packet) = decode_unconnected(&datagram) {
                        // Discovery needs no connection.
                        if matches!(packet, Packet::Discover { .. }) {
                            let reply =
                                encode_unconnected(&Packet::ServerInfo(session.server_info()));
                            send_datagram(socket, from, &reply);
                        }
                        continue;
                    }
                    let pending = conns
                        .keys()
                        .filter(|a| session.peer_id(a).is_none())
                        .count();
                    if pending >= MAX_PENDING_CONNECTIONS {
                        continue;
                    }
                    conns.insert(from, Connection::new(now));
                }
                let conn = conns.get_mut(&from).expect("inserted above");
                match conn.receive(&datagram, now) {
                    Ok(packets) => {
                        for packet in packets {
                            let out = session.handle(from, packet, now);
                            outgoing.extend(out.outgoing);
                            inbox.0.extend(out.events);
                        }
                    }
                    Err(e) => debug!("bad datagram from {from}: {e}"),
                }
            }
            let out = session.prune(now);
            outgoing.extend(out.outgoing);
            inbox.0.extend(out.events);
            // Forget connections of addresses that are not (or no longer)
            // players once they have nothing left to deliver.
            conns.retain(|addr, conn| {
                session.peer_id(addr).is_some()
                    || (conn.unacked() > 0 && now - conn.last_heard < 10.0)
            });
            status.mode = NetMode::Hosting;
            let ip = local_ip()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "?".into());
            status.text = format!(
                "Hosting on {ip}:{} ({} joined)",
                session.config.port,
                session.peer_count()
            );
            let mut names = session.player_names();
            names.insert(0, profile.name.clone());
            status.players = names;
        }
        Mode::Client {
            socket,
            session,
            conn,
            server,
            started,
            ready_pending,
        } => {
            if *ready_pending {
                // Sent one frame after Welcome so the server's mods (and
                // their block ids) are installed before the world arrives.
                *ready_pending = false;
                outgoing.push(Outgoing {
                    to: *server,
                    packet: Packet::Ready,
                });
            }
            for (from, datagram) in drain_socket(socket) {
                if from != *server {
                    continue;
                }
                match conn.receive(&datagram, now) {
                    Ok(packets) => {
                        for packet in packets {
                            if matches!(packet, Packet::Leave) {
                                lost = Some("The host closed the world".to_string());
                                continue;
                            }
                            let events = session.handle(packet);
                            if events
                                .iter()
                                .any(|e| matches!(e, NetEvent::Welcomed { .. }))
                            {
                                *ready_pending = true;
                            }
                            inbox.0.extend(events);
                        }
                    }
                    Err(e) => debug!("bad datagram from server: {e}"),
                }
            }
            if !session.is_joined() && now - *started > JOIN_TIMEOUT {
                lost = Some(format!("No answer from {server}"));
            } else if session.is_joined() && now - conn.last_heard > CONNECTION_TIMEOUT {
                lost = Some("Connection lost".to_string());
            }
            status.mode = if session.is_joined() {
                NetMode::Connected
            } else {
                NetMode::Connecting
            };
            status.text = match session.player_id {
                Some(_) => format!("Connected to {server}"),
                None => format!("Connecting to {server}..."),
            };
        }
    }
    net.deliver(outgoing, now);
    if let Some(reason) = lost {
        inbox.0.push(NetEvent::Rejected { reason });
    }
}

/// Block edits and mobs from the network.
fn apply_world_events(
    inbox: Res<NetInbox>,
    net: Res<Network>,
    mut world: ResMut<VoxelWorld>,
    mut edits: EventWriter<BlockEdited>,
    mut mob_snapshots: EventWriter<MobSnapshots>,
) {
    let hosting = net.is_hosting();
    for event in &inbox.0 {
        match event {
            NetEvent::BlockChanged { pos, block, player } => {
                let pos = IVec3::from(*pos);
                let previous = world.get_block(pos);
                if world.set_block(pos, *block) {
                    edits.send(BlockEdited {
                        pos,
                        block: *block,
                        previous,
                        // On the host a remote player's edit counts as a
                        // player edit (mods see it); it was already relayed.
                        cause: if hosting {
                            EditCause::Player
                        } else {
                            EditCause::Network
                        },
                        player: *player,
                    });
                }
            }
            NetEvent::BlockBatch(changes) => {
                for (pos, block) in changes {
                    world.set_block(IVec3::from(*pos), *block);
                }
            }
            NetEvent::Mobs(mobs) => {
                mob_snapshots.send(MobSnapshots(mobs.clone()));
            }
            _ => {}
        }
    }
}

/// Events that affect the local player, the session or the HUD.
#[allow(clippy::too_many_arguments)]
fn apply_player_events(
    mut commands: Commands,
    mut inbox: ResMut<NetInbox>,
    mut net: ResMut<Network>,
    mut world: ResMut<VoxelWorld>,
    mut clock: ResMut<WorldClock>,
    (mut stats, mut inventory, mut hud, mut chat): (
        ResMut<PlayerStats>,
        ResMut<Inventory>,
        ResMut<HudMessages>,
        ResMut<ChatLog>,
    ),
    mut authorities: (
        ResMut<ModAuthority>,
        ResMut<MobAuthority>,
        ResMut<LocalPlayerId>,
    ),
    mut mobs: ResMut<Mobs>,
    (mut mods, mut teleports, mut damage): (
        EventWriter<ModCommand>,
        EventWriter<TeleportPlayer>,
        EventWriter<DamagePlayer>,
    ),
    mut players: Query<(&mut Player, &Transform)>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let mut disconnect = None;
    for event in inbox.0.iter() {
        match event {
            NetEvent::Welcomed {
                player_id,
                seed,
                time_of_day,
                game_mode,
                spawn,
                content,
            } => {
                let position = players
                    .get_single()
                    .map(|(_, t)| t.translation)
                    .unwrap_or_default();
                if net.backup.is_none() {
                    net.backup = Some(LocalBackup {
                        seed: world.seed(),
                        edits: world.edits().collect(),
                        time: clock.time,
                        position,
                    });
                }
                world.reset(*seed);
                clock.time = *time_of_day;
                stats.mode = *game_mode;
                entities::clear_all(&mut commands, &mut mobs);
                authorities.0 .0 = false;
                authorities.1 .0 = false;
                *authorities.2 = LocalPlayerId(*player_id);
                mods.send(ModCommand::InstallServer(content.packages.clone()));
                teleports.send(TeleportPlayer(Vec3::from(*spawn) + Vec3::Y * 0.5));
                let mod_count = content.packages.len();
                chat.push_system(format!("Joined the world ({mod_count} server mods)"));
            }
            NetEvent::Rejected { reason } => {
                hud.push(reason.clone());
                chat.push_system(reason.clone());
                disconnect = Some(reason.clone());
            }
            NetEvent::ChatMessage { from, text } => chat.push(from.clone(), text.clone()),
            NetEvent::Teleport(p) => {
                teleports.send(TeleportPlayer(Vec3::from(*p)));
            }
            NetEvent::Give { item, count } => {
                inventory.add(*item, *count);
            }
            NetEvent::SetGameMode(mode) => {
                stats.mode = *mode;
                hud.push(format!("Game mode: {}", mode.name()));
            }
            NetEvent::TimeSync(t) => clock.time = *t,
            NetEvent::Hud(text) => hud.push(text.clone()),
            NetEvent::ModifyPlayer {
                speed,
                jump,
                health,
                velocity,
            } => {
                if let Some(s) = speed {
                    stats.speed_multiplier = s.clamp(0.0, 10.0);
                }
                if let Some(j) = jump {
                    stats.jump_multiplier = j.clamp(0.0, 5.0);
                }
                if let Some(h) = health {
                    stats.set_health(*h);
                }
                for (mut p, _) in &mut players {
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
            NetEvent::Damage { amount, reason } => {
                damage.send(DamagePlayer {
                    amount: *amount,
                    reason: reason.clone(),
                });
            }
            NetEvent::PlayerMoved(s) => {
                net.positions.insert(s.player_id, Vec3::from(s.position));
            }
            NetEvent::PlayerLeft { player_id } => {
                net.positions.remove(player_id);
            }
            _ => {}
        }
    }
    if disconnect.is_some() && net.is_client() {
        let (ma, mb, lp) = &mut authorities;
        go_offline(
            &mut net,
            now,
            &mut world,
            &mut clock,
            &mut mods,
            &mut teleports,
            (ma, mb, lp),
        );
        entities::clear_all(&mut commands, &mut mobs);
        inbox.0.retain(|e| matches!(e, NetEvent::ChatFrom { .. }));
    }
}

/// Spawns, moves, re-skins and removes other players' models.
#[allow(clippy::too_many_arguments)]
fn apply_remote_players(
    mut commands: Commands,
    inbox: Res<NetInbox>,
    net: Res<Network>,
    mut remotes: ResMut<RemotePlayers>,
    assets: Option<Res<SkinAssets>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut query: Query<(&mut RemotePlayer, &mut ModelAnimation)>,
    mut status: ResMut<NetStatus>,
) {
    // Leaving a session removes everyone.
    if net.mode() == NetMode::Offline && !remotes.entities.is_empty() {
        for (_, e) in remotes.entities.drain() {
            commands.entity(e).despawn_recursive();
        }
        remotes.names.clear();
        remotes.skins.clear();
    }
    let Some(assets) = assets else {
        return;
    };
    for event in &inbox.0 {
        match event {
            NetEvent::PlayerJoined {
                player_id,
                name,
                skin,
            } => {
                remotes.names.insert(*player_id, name.clone());
                let image = match Skin::from_rgba(64, 64, skin.clone()) {
                    Ok(s) => images.add(skin_to_image(&s)),
                    Err(_) => assets.default_skin.clone(),
                };
                let material = materials.add(skin_material(image));
                remotes.skins.insert(*player_id, material.clone());
                if let Some(old) = remotes.entities.remove(player_id) {
                    commands.entity(old).despawn_recursive();
                }
                let entity = spawn_player_model(
                    &mut commands,
                    &assets,
                    material,
                    Transform::from_xyz(0.0, -1000.0, 0.0),
                );
                commands.entity(entity).insert((
                    RemotePlayer {
                        id: *player_id,
                        name: name.clone(),
                        target: Vec3::new(0.0, -1000.0, 0.0),
                        yaw: 0.0,
                    },
                    Targetable {
                        player_id: *player_id,
                    },
                    Visibility::Hidden,
                ));
                remotes.entities.insert(*player_id, entity);
            }
            NetEvent::PlayerMoved(snapshot) => {
                let Some(entity) = remotes.entities.get(&snapshot.player_id).copied() else {
                    continue;
                };
                if let Ok((mut remote, mut anim)) = query.get_mut(entity) {
                    let first = remote.target.y < -500.0;
                    remote.target = Vec3::from(snapshot.position);
                    remote.yaw = snapshot.yaw;
                    anim.walk_speed = snapshot.walk_speed;
                    anim.swinging = snapshot.swinging;
                    anim.held = snapshot.held;
                    if first {
                        commands.entity(entity).insert((
                            Transform::from_translation(remote.target)
                                .with_rotation(Quat::from_rotation_y(remote.yaw)),
                            Visibility::Inherited,
                        ));
                    }
                }
            }
            NetEvent::PlayerLeft { player_id } => {
                if let Some(e) = remotes.entities.remove(player_id) {
                    commands.entity(e).despawn_recursive();
                }
                remotes.names.remove(player_id);
                remotes.skins.remove(player_id);
            }
            _ => {}
        }
    }
    if net.is_client() && net.mode() == NetMode::Connected {
        let mut names: Vec<String> = remotes.names.values().cloned().collect();
        names.sort();
        status.players = names;
    }
}

/// Who issued a chat line and where they stand.
struct Speaker {
    id: u32,
    name: String,
    position: Vec3,
}

/// Chat lines and commands. Clients forward everything to the host; the
/// host (or single player) executes commands for whoever sent them.
#[allow(clippy::too_many_arguments)]
fn process_chat(
    mut submits: EventReader<ChatSubmit>,
    mut inbox: ResMut<NetInbox>,
    mut net: ResMut<Network>,
    runtime: NonSend<ModRuntime>,
    world: Res<VoxelWorld>,
    profile: Res<PlayerProfile>,
    (mut chat, mut clock, mut stats, mut inventory): (
        ResMut<ChatLog>,
        ResMut<WorldClock>,
        ResMut<PlayerStats>,
        ResMut<Inventory>,
    ),
    (mut teleports, mut actions): (EventWriter<TeleportPlayer>, EventWriter<ModActionEvent>),
    players: Query<&Transform, With<Player>>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let local_pos = players
        .get_single()
        .map(|t| t.translation)
        .unwrap_or_default();
    let mut lines: Vec<(Speaker, String)> = Vec::new();
    for ChatSubmit(text) in submits.read() {
        let text = truncate_utf8(text.trim(), MAX_CHAT_LEN);
        if text.is_empty() {
            continue;
        }
        if net.is_client() {
            net.send_to_server(Packet::Chat { text }, now);
        } else {
            lines.push((
                Speaker {
                    id: HOST_PLAYER_ID,
                    name: profile.name.clone(),
                    position: local_pos,
                },
                text,
            ));
        }
    }
    // Lines from remote players (host only).
    inbox.0.retain(|event| match event {
        NetEvent::ChatFrom {
            player_id,
            name,
            text,
        } => {
            let position = net.positions.get(player_id).copied().unwrap_or_default();
            lines.push((
                Speaker {
                    id: *player_id,
                    name: name.clone(),
                    position,
                },
                text.clone(),
            ));
            false
        }
        _ => true,
    });

    let mut outgoing = Vec::new();
    let lookup = |p: IVec3| world.get_block(p).key();
    for (speaker, text) in lines {
        let local = speaker.id == HOST_PLAYER_ID;
        let id = speaker.id;
        let say = |msg: String, packets: &mut Vec<(u32, Packet)>, chat: &mut ChatLog| {
            if local {
                chat.push_system(msg);
            } else {
                packets.push((
                    id,
                    Packet::ChatMessage {
                        from: None,
                        text: msg,
                    },
                ));
            }
        };
        let mut packets: Vec<(u32, Packet)> = Vec::new();
        if !text.starts_with('/') {
            chat.push(Some(speaker.name.clone()), text.clone());
            if let Mode::Hosting { session, .. } = &net.mode {
                outgoing.extend(
                    session
                        .broadcast(
                            Packet::ChatMessage {
                                from: Some(speaker.name.clone()),
                                text,
                            },
                            None,
                        )
                        .outgoing,
                );
            }
            continue;
        }
        let command = match chat::parse_command(&text) {
            Ok(c) => c,
            Err(e) => {
                say(e, &mut packets, &mut chat);
                outgoing.extend(to_outgoing(&net, packets));
                continue;
            }
        };
        if let Command::Custom { name, args } = &command {
            let handled = runtime.engine.as_ref().and_then(|e| {
                e.fire_command(
                    name,
                    args,
                    speaker.id,
                    &speaker.name,
                    speaker.position,
                    &lookup,
                )
            });
            if let Some(produced) = handled {
                actions.send_batch(produced.into_iter().map(ModActionEvent));
                continue;
            }
        }
        for effect in chat::execute(&command, speaker.position) {
            match effect {
                CommandEffect::Message(msg) => say(msg, &mut packets, &mut chat),
                CommandEffect::Teleport(p) if local => {
                    teleports.send(TeleportPlayer(p));
                }
                CommandEffect::Teleport(p) => packets.push((
                    speaker.id,
                    Packet::Teleport {
                        position: p.to_array(),
                    },
                )),
                CommandEffect::SetGameMode(mode) if local => stats.mode = mode,
                CommandEffect::SetGameMode(mode) => {
                    packets.push((speaker.id, Packet::SetGameMode { mode }))
                }
                CommandEffect::Give(item, count) if local => {
                    inventory.add(item, count);
                }
                CommandEffect::Give(item, count) => {
                    packets.push((speaker.id, Packet::GiveItem { item, count }))
                }
                CommandEffect::SetTime(t) => {
                    clock.time = t;
                    if let Mode::Hosting { session, .. } = &mut net.mode {
                        outgoing.extend(session.set_time(t).outgoing);
                    }
                }
            }
        }
        outgoing.extend(to_outgoing(&net, packets));
    }
    net.deliver(outgoing, now);
}

/// Addresses packets for remote players by id (host only).
fn to_outgoing(net: &Network, packets: Vec<(u32, Packet)>) -> Vec<Outgoing> {
    let Mode::Hosting { session, .. } = &net.mode else {
        return Vec::new();
    };
    packets
        .into_iter()
        .flat_map(|(id, packet)| session.send_to(id, packet).outgoing)
        .collect()
}

/// Host: mod actions and mob attacks aimed at remote players become packets.
fn forward_mod_actions(
    mut actions: EventReader<ModActionEvent>,
    mut attacks: EventReader<MobAttack>,
    mut net: ResMut<Network>,
    time: Res<Time>,
) {
    if !net.is_hosting() {
        actions.clear();
        attacks.clear();
        return;
    }
    let modify = |speed, jump, health, velocity| Packet::ModifyPlayer {
        speed,
        jump,
        health,
        velocity,
    };
    let mut packets: Vec<(Option<u32>, Packet)> = Vec::new();
    for ModActionEvent(action) in actions.read() {
        let packet = match action.clone() {
            ModAction::Hud { player, text } => (Some(player), Packet::Hud { text }),
            ModAction::Give {
                player,
                item,
                count,
            } => match Item::from_key(&item) {
                Some(item) => (Some(player), Packet::GiveItem { item, count }),
                None => continue,
            },
            ModAction::SetSpeed { player, value } => {
                (Some(player), modify(Some(value), None, None, [None; 3]))
            }
            ModAction::SetJump { player, value } => {
                (Some(player), modify(None, Some(value), None, [None; 3]))
            }
            ModAction::SetHealth { player, value } => {
                (Some(player), modify(None, None, Some(value), [None; 3]))
            }
            ModAction::SetVelocity { player, velocity } => {
                (Some(player), modify(None, None, None, velocity))
            }
            ModAction::Broadcast { text } => (None, Packet::ChatMessage { from: None, text }),
            _ => continue,
        };
        if packet.0 != Some(HOST_PLAYER_ID) {
            packets.push(packet);
        }
    }
    for attack in attacks.read() {
        packets.push((
            Some(attack.player_id),
            Packet::Damage {
                amount: attack.amount,
                reason: "attacked by a mob".into(),
            },
        ));
    }
    let Mode::Hosting { session, .. } = &net.mode else {
        return;
    };
    let mut outgoing = Vec::new();
    for (to, packet) in packets {
        outgoing.extend(match to {
            Some(id) => session.send_to(id, packet).outgoing,
            None => session.broadcast(packet, None).outgoing,
        });
    }
    let now = time.elapsed_secs_f64();
    net.deliver(outgoing, now);
}

/// Periodic state: our position/animation, block edits, mobs and time.
#[allow(clippy::too_many_arguments)]
fn send_updates(
    mut net: ResMut<Network>,
    mut edits: EventReader<BlockEdited>,
    players: Query<(&Transform, &Player)>,
    mobs: Query<(&Mob, &Transform)>,
    inventory: Res<Inventory>,
    clock: Res<WorldClock>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let all_edits: Vec<BlockEdited> = edits.read().copied().collect();
    if net.mode() == NetMode::Offline {
        return;
    }
    let snapshot = players.get_single().ok().map(|(t, p)| PlayerSnapshot {
        player_id: 0,
        position: t.translation.to_array(),
        yaw: p.yaw,
        pitch: p.pitch,
        walk_speed: p.walk_speed,
        swinging: p.swing > 0.0,
        held: inventory.selected_stack().map(|s| s.item),
    });
    let send_state = now - net.last_state >= STATE_INTERVAL;
    if send_state {
        net.last_state = now;
    }
    let send_mobs = now - net.last_mobs >= MOB_INTERVAL;
    if send_mobs {
        net.last_mobs = now;
    }
    let send_time = now - net.last_time_sync >= TIME_SYNC_INTERVAL;
    if send_time {
        net.last_time_sync = now;
    }
    let keepalive = now - net.last_keepalive >= KEEPALIVE_INTERVAL;
    if keepalive {
        net.last_keepalive = now;
    }

    let mut outgoing = Vec::new();
    match &mut net.mode {
        Mode::Offline => {}
        Mode::Hosting { session, .. } => {
            for edit in &all_edits {
                // Remote players' edits were already relayed by the session.
                let local = edit.cause == EditCause::Mod
                    || (edit.cause == EditCause::Player && edit.player == HOST_PLAYER_ID);
                if local {
                    outgoing.extend(
                        session
                            .local_block_change(edit.pos.to_array(), edit.block)
                            .outgoing,
                    );
                }
            }
            if let (true, Some(s)) = (send_state, snapshot) {
                outgoing.extend(session.local_state(s).outgoing);
            }
            if send_mobs {
                outgoing.extend(session.mobs(entities::snapshots(mobs.iter())).outgoing);
            }
            if send_time {
                outgoing.extend(session.set_time(clock.time).outgoing);
            } else {
                session.time_of_day = clock.time;
            }
        }
        Mode::Client {
            session, server, ..
        } => {
            let server = *server;
            if let Some(id) = session.player_id {
                for edit in all_edits.iter().filter(|e| e.cause == EditCause::Player) {
                    outgoing.push(Outgoing {
                        to: server,
                        packet: Packet::BlockChange {
                            pos: edit.pos.to_array(),
                            block: edit.block,
                        },
                    });
                }
                if let (true, Some(mut s)) = (send_state, snapshot) {
                    s.player_id = id;
                    outgoing.push(Outgoing {
                        to: server,
                        packet: Packet::PlayerState(s),
                    });
                } else if keepalive {
                    outgoing.push(Outgoing {
                        to: server,
                        packet: Packet::KeepAlive,
                    });
                }
            }
        }
    }
    net.deliver(outgoing, now);

    // Flush acks and (re)sends.
    match &mut net.mode {
        Mode::Offline => {}
        Mode::Hosting { socket, conns, .. } => {
            for (addr, conn) in conns.iter_mut() {
                for d in conn.poll(now) {
                    send_datagram(socket, *addr, &d);
                }
            }
        }
        Mode::Client {
            socket,
            conn,
            server,
            ..
        } => {
            for d in conn.poll(now) {
                send_datagram(socket, *server, &d);
            }
        }
    }
}

fn smooth_remote_players(time: Res<Time>, mut remotes: Query<(&RemotePlayer, &mut Transform)>) {
    let blend = (time.delta_secs() * 15.0).min(1.0);
    for (remote, mut transform) in &mut remotes {
        if remote.target.y < -500.0 {
            continue;
        }
        transform.translation = transform.translation.lerp(remote.target, blend);
        transform.rotation = transform
            .rotation
            .slerp(Quat::from_rotation_y(remote.yaw), blend);
    }
}

fn tick_chat(time: Res<Time>, mut chat: ResMut<ChatLog>, mut inbox: ResMut<NetInbox>) {
    chat.bypass_change_detection().tick(time.delta_secs());
    inbox.0.clear();
}

/// The game mode a fresh client starts in.
pub fn default_game_mode() -> GameMode {
    GameMode::Survival
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn pump(socket: &UdpSocket, deadline: Duration) -> Vec<(SocketAddr, Vec<u8>)> {
        let end = Instant::now() + deadline;
        loop {
            let got = drain_socket(socket);
            if !got.is_empty() || Instant::now() > end {
                return got;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn local_socket() -> UdpSocket {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_nonblocking(true).unwrap();
        s
    }

    #[test]
    fn discovery_targets_cover_the_subnet() {
        let targets = discovery_targets(Some("192.168.1.20".parse().unwrap()), DEFAULT_PORT);
        assert!(targets.contains(&"255.255.255.255:19132".parse().unwrap()));
        assert!(targets.contains(&"192.168.1.1:19132".parse().unwrap()));
        assert!(targets.contains(&"192.168.1.254:19132".parse().unwrap()));
        assert!(
            !targets.contains(&"192.168.1.20:19132".parse().unwrap()),
            "skips itself"
        );
        // Public addresses are not swept.
        assert_eq!(
            discovery_targets(Some("8.8.8.8".parse().unwrap()), 1).len(),
            2
        );
        assert_eq!(discovery_targets(None, 1).len(), 2);
    }

    /// Full handshake, world sync and a block edit over real loopback UDP,
    /// through the reliable transport.
    #[test]
    fn host_and_client_over_loopback_udp() {
        let host_socket = local_socket();
        let client_socket = local_socket();
        let host_addr = host_socket.local_addr().unwrap();
        let config = HostConfig {
            name: "test".into(),
            motd: String::new(),
            max_players: 4,
            port: host_addr.port(),
        };
        let mut host = HostSession::new(config, 1234, "Host", Vec::new(), WorldContent::default());
        host.record_existing([([1, 70, 1], BlockId::Glass)]);
        let mut host_conns: HashMap<SocketAddr, Connection> = HashMap::default();
        let mut client = ClientSession::default();
        let mut client_conn = Connection::new(0.0);
        let mut client_events = Vec::new();
        let mut t = 0.0;

        // Discovery is connectionless.
        send_datagram(
            &client_socket,
            host_addr,
            &encode_unconnected(&Packet::Discover {
                protocol: PROTOCOL_VERSION,
            }),
        );
        let (from, d) = pump(&host_socket, Duration::from_secs(2)).remove(0);
        assert!(matches!(
            decode_unconnected(&d),
            Some(Packet::Discover { .. })
        ));
        send_datagram(
            &host_socket,
            from,
            &encode_unconnected(&Packet::ServerInfo(host.server_info())),
        );
        let (_, d) = pump(&client_socket, Duration::from_secs(2)).remove(0);
        assert!(matches!(decode_unconnected(&d), Some(Packet::ServerInfo(i)) if i.name == "test"));

        let hello = Packet::Hello {
            name: "Guest".into(),
            protocol: PROTOCOL_VERSION,
            skin: Vec::new(),
        };
        for d in client_conn.send(&hello, t) {
            send_datagram(&client_socket, host_addr, &d);
        }
        let mut ready_sent = false;
        let mut edit_sent = false;
        let mut host_events = Vec::new();
        for _ in 0..200 {
            t += 0.05;
            for d in client_conn.poll(t) {
                send_datagram(&client_socket, host_addr, &d);
            }
            for (from, d) in drain_socket(&host_socket) {
                let conn = host_conns.entry(from).or_insert_with(|| Connection::new(t));
                for p in conn.receive(&d, t).unwrap() {
                    let out = host.handle(from, p, t);
                    host_events.extend(out.events);
                    for o in out.outgoing {
                        let c = host_conns.get_mut(&o.to).unwrap();
                        for d in c.send(&o.packet, t) {
                            send_datagram(&host_socket, o.to, &d);
                        }
                    }
                }
            }
            for (addr, conn) in host_conns.iter_mut() {
                for d in conn.poll(t) {
                    send_datagram(&host_socket, *addr, &d);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
            for (_, d) in drain_socket(&client_socket) {
                for p in client_conn.receive(&d, t).unwrap() {
                    client_events.extend(client.handle(p));
                }
            }
            if client.is_joined() && !ready_sent {
                ready_sent = true;
                for d in client_conn.send(&Packet::Ready, t) {
                    send_datagram(&client_socket, host_addr, &d);
                }
            }
            let synced = client_events
                .iter()
                .any(|e| matches!(e, NetEvent::BlockBatch(_)));
            if synced && !edit_sent {
                edit_sent = true;
                let edit = Packet::BlockChange {
                    pos: [2, 70, 2],
                    block: BlockId::Planks,
                };
                for d in client_conn.send(&edit, t) {
                    send_datagram(&client_socket, host_addr, &d);
                }
            }
            if host_events
                .iter()
                .any(|e| matches!(e, NetEvent::BlockChanged { .. }))
            {
                break;
            }
        }
        assert!(matches!(
            client_events[0],
            NetEvent::Welcomed {
                player_id: 1,
                seed: 1234,
                ..
            }
        ));
        assert!(client_events.iter().any(
            |e| matches!(e, NetEvent::BlockBatch(c) if c == &vec![([1, 70, 1], BlockId::Glass)])
        ));
        assert!(client_events.iter().any(
            |e| matches!(e, NetEvent::PlayerJoined { player_id: 0, name, .. } if name == "Host")
        ));
        assert!(host_events.contains(&NetEvent::BlockChanged {
            pos: [2, 70, 2],
            block: BlockId::Planks,
            player: 1
        }));
    }
}
