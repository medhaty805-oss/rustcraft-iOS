//! UDP multiplayer: one device hosts, others join over the LAN.

pub mod protocol;
pub mod server;

use crate::player::{spawn_point, Player};
use crate::skins::{
    skin_material, skin_to_image, spawn_player_model, PlayerSkin, Skin, SkinAssets,
};
use crate::world::{BlockEdited, VoxelWorld};
use bevy::prelude::*;
use bevy::utils::HashMap;
use protocol::{Packet, DEFAULT_PORT};
use server::{ClientSession, HostSession, NetEvent, Outgoing};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;

const STATE_INTERVAL_SECS: f64 = 1.0 / 20.0;
const HELLO_INTERVAL_SECS: f64 = 1.0;
const MAX_DATAGRAM: usize = 65_536;

/// Requests from the UI (or the command line) to change network mode.
#[derive(Event, Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetCommand {
    Host,
    /// Join a specific host, or discover one on the LAN when `None`.
    Join(Option<SocketAddr>),
    Disconnect,
}

/// Human-readable connection status for the HUD.
#[derive(Resource, Clone, Debug)]
pub struct NetStatus(pub String);

impl Default for NetStatus {
    fn default() -> Self {
        NetStatus("Offline".into())
    }
}

enum Mode {
    Offline,
    Hosting {
        socket: UdpSocket,
        session: HostSession,
    },
    Client {
        socket: UdpSocket,
        session: ClientSession,
        target: SocketAddr,
        last_hello: f64,
    },
}

#[derive(Resource)]
pub struct Network {
    mode: Mode,
    last_state_sent: f64,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            mode: Mode::Offline,
            last_state_sent: 0.0,
        }
    }
}

impl Network {
    pub fn is_online(&self) -> bool {
        !matches!(self.mode, Mode::Offline)
    }

    fn socket(&self) -> Option<&UdpSocket> {
        match &self.mode {
            Mode::Offline => None,
            Mode::Hosting { socket, .. } | Mode::Client { socket, .. } => Some(socket),
        }
    }

    fn send_all(&self, outgoing: &[Outgoing]) {
        if let Some(socket) = self.socket() {
            for o in outgoing {
                send(socket, o.to, &o.packet);
            }
        }
    }
}

fn send(socket: &UdpSocket, to: SocketAddr, packet: &Packet) {
    if let Err(e) = socket.send_to(&packet.encode(), to) {
        if e.kind() != ErrorKind::WouldBlock {
            warn!("send to {to} failed: {e}");
        }
    }
}

/// A player controlled by another device.
#[derive(Component, Debug)]
pub struct RemotePlayer {
    pub id: u32,
    pub target: Vec3,
    pub yaw: f32,
}

#[derive(Resource, Default)]
struct RemotePlayers {
    entities: HashMap<u32, Entity>,
    materials: HashMap<u32, Handle<StandardMaterial>>,
}

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Network>()
            .init_resource::<NetStatus>()
            .init_resource::<RemotePlayers>()
            .add_event::<NetCommand>()
            .add_systems(Startup, commands_from_env)
            .add_systems(
                Update,
                (
                    handle_commands,
                    receive_packets,
                    send_updates,
                    smooth_remote_players,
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
        if let Some(addr) = parse_addr(&addr) {
            commands.send(NetCommand::Join(Some(addr)));
        }
    }
}

/// Parses `ip` or `ip:port`, defaulting to [`DEFAULT_PORT`].
pub fn parse_addr(text: &str) -> Option<SocketAddr> {
    let text = text.trim();
    text.parse::<SocketAddr>().ok().or_else(|| {
        text.parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
    })
}

/// `~/Documents/server.txt`, an optional `ip[:port]` to join directly.
fn server_file() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Documents").join("server.txt"))
}

/// Best-effort LAN address of this device (no packets are sent).
pub fn local_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(10, 255, 255, 255), 1)).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

fn open_socket(port: u16) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
    socket.set_nonblocking(true)?;
    socket.set_broadcast(true)?;
    Ok(socket)
}

fn handle_commands(
    mut commands: EventReader<NetCommand>,
    mut net: ResMut<Network>,
    mut status: ResMut<NetStatus>,
    world: Res<VoxelWorld>,
    skin: Res<PlayerSkin>,
    time: Res<Time>,
) {
    for command in commands.read() {
        // Leaving any current session first.
        if let Mode::Client {
            socket, session, ..
        } = &net.mode
        {
            if let (Some(server), Some(id)) = (session.server, session.player_id) {
                send(socket, server, &Packet::Leave { player_id: id });
            }
        }
        net.mode = Mode::Offline;
        status.0 = "Offline".into();

        match *command {
            NetCommand::Disconnect => {}
            NetCommand::Host => match open_socket(DEFAULT_PORT) {
                Ok(socket) => {
                    let mut session = HostSession::new(world.seed());
                    session.set_host_skin(skin.skin.rgba().to_vec());
                    let ip = local_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| "?".into());
                    status.0 = format!("Hosting on {ip}:{DEFAULT_PORT}");
                    net.mode = Mode::Hosting { socket, session };
                }
                Err(e) => status.0 = format!("Host failed: {e}"),
            },
            NetCommand::Join(addr) => {
                let target = addr
                    .or_else(|| {
                        server_file()
                            .and_then(|p| std::fs::read_to_string(p).ok())
                            .and_then(|s| parse_addr(&s))
                    })
                    .unwrap_or(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::BROADCAST),
                        DEFAULT_PORT,
                    ));
                match open_socket(0) {
                    Ok(socket) => {
                        status.0 = format!("Searching for host ({target})...");
                        net.mode = Mode::Client {
                            socket,
                            session: ClientSession::default(),
                            target,
                            last_hello: f64::NEG_INFINITY,
                        };
                    }
                    Err(e) => status.0 = format!("Join failed: {e}"),
                }
            }
        }
        net.last_state_sent = time.elapsed_secs_f64();
    }
}

#[allow(clippy::too_many_arguments)]
fn receive_packets(
    mut commands: Commands,
    mut net: ResMut<Network>,
    mut status: ResMut<NetStatus>,
    mut world: ResMut<VoxelWorld>,
    mut remotes: ResMut<RemotePlayers>,
    mut edits: EventWriter<BlockEdited>,
    mut players: Query<(&mut Transform, &mut Player), Without<RemotePlayer>>,
    mut remote_query: Query<&mut RemotePlayer>,
    skin: Res<PlayerSkin>,
    skin_assets: Option<Res<SkinAssets>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let mut events = Vec::new();
    let mut outgoing = Vec::new();
    let mut buf = vec![0u8; MAX_DATAGRAM];

    match &mut net.mode {
        Mode::Offline => return,
        Mode::Hosting { socket, session } => {
            loop {
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) => match Packet::decode(&buf[..n]) {
                        Ok(packet) => {
                            let out = session.handle(from, packet, now);
                            outgoing.extend(out.outgoing);
                            events.extend(out.events);
                        }
                        Err(e) => debug!("bad packet from {from}: {e}"),
                    },
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        // ICMP "port unreachable" from a vanished peer surfaces here.
                        debug!("recv error: {e}");
                        break;
                    }
                }
            }
            let out = session.prune(now);
            outgoing.extend(out.outgoing);
            events.extend(out.events);
            let ip = local_ip()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "?".into());
            status.0 = format!(
                "Hosting on {ip}:{DEFAULT_PORT} ({} joined)",
                session.peer_count()
            );
        }
        Mode::Client {
            socket,
            session,
            target,
            last_hello,
        } => {
            if !session.is_connected() && now - *last_hello >= HELLO_INTERVAL_SECS {
                *last_hello = now;
                send(
                    socket,
                    *target,
                    &Packet::Hello {
                        name: "Player".into(),
                    },
                );
            }
            loop {
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) => {
                        if let Ok(packet) = Packet::decode(&buf[..n]) {
                            events.extend(session.handle(from, packet));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        debug!("recv error: {e}");
                        break;
                    }
                }
            }
            if let (Some(server), Some(id)) = (session.server, session.player_id) {
                status.0 = format!("Connected to {server} as player {id}");
            }
        }
    }
    net.send_all(&outgoing);

    for event in events {
        match event {
            NetEvent::Welcomed { player_id, seed } => {
                info!("joined as player {player_id}, seed {seed}");
                world.reset(seed);
                for (mut transform, mut player) in &mut players {
                    let p = transform.translation;
                    transform.translation =
                        spawn_point(&world, p.x.floor() as i32, p.z.floor() as i32);
                    player.body = Default::default();
                }
                if let Mode::Client {
                    socket,
                    session:
                        ClientSession {
                            server: Some(server),
                            ..
                        },
                    ..
                } = &net.mode
                {
                    send(
                        socket,
                        *server,
                        &Packet::Skin {
                            player_id,
                            rgba: skin.skin.rgba().to_vec(),
                        },
                    );
                }
            }
            NetEvent::PlayerJoined { player_id } => info!("player {player_id} joined"),
            NetEvent::PlayerMoved {
                player_id,
                position,
                yaw,
                ..
            } => {
                let target = Vec3::from(position);
                let existing = remotes.entities.get(&player_id).copied();
                if let Some(mut remote) = existing.and_then(|e| remote_query.get_mut(e).ok()) {
                    remote.target = target;
                    remote.yaw = yaw;
                } else if let Some(assets) = &skin_assets {
                    let material = remotes
                        .materials
                        .entry(player_id)
                        .or_insert_with(|| {
                            materials.add(skin_material(assets.default_skin.clone()))
                        })
                        .clone();
                    let entity = spawn_player_model(
                        &mut commands,
                        assets,
                        material,
                        Transform::from_translation(target)
                            .with_rotation(Quat::from_rotation_y(yaw)),
                    );
                    commands.entity(entity).insert(RemotePlayer {
                        id: player_id,
                        target,
                        yaw,
                    });
                    remotes.entities.insert(player_id, entity);
                }
            }
            NetEvent::BlockChanged { pos, block } => {
                let pos = IVec3::from(pos);
                if world.set_block(pos, block) {
                    edits.send(BlockEdited {
                        pos,
                        block,
                        local: false,
                    });
                }
            }
            NetEvent::SkinReceived { player_id, rgba } => match Skin::from_rgba(64, 64, rgba) {
                Ok(remote_skin) => {
                    let image = images.add(skin_to_image(&remote_skin));
                    match remotes.materials.get(&player_id) {
                        Some(handle) => {
                            if let Some(m) = materials.get_mut(handle) {
                                m.base_color_texture = Some(image);
                            }
                        }
                        None => {
                            let handle = materials.add(skin_material(image));
                            remotes.materials.insert(player_id, handle);
                        }
                    }
                }
                Err(e) => warn!("invalid skin from player {player_id}: {e}"),
            },
            NetEvent::PlayerLeft { player_id } => {
                if let Some(entity) = remotes.entities.remove(&player_id) {
                    commands.entity(entity).despawn_recursive();
                }
                remotes.materials.remove(&player_id);
            }
        }
    }
}

fn send_updates(
    mut net: ResMut<Network>,
    mut edits: EventReader<BlockEdited>,
    players: Query<(&Transform, &Player), Without<RemotePlayer>>,
    time: Res<Time>,
) {
    let local_edits: Vec<BlockEdited> = edits.read().filter(|e| e.local).copied().collect();
    let now = time.elapsed_secs_f64();
    let send_state = now - net.last_state_sent >= STATE_INTERVAL_SECS;
    if send_state {
        net.last_state_sent = now;
    }
    let state = players
        .get_single()
        .ok()
        .map(|(t, p)| (t.translation.to_array(), p.yaw, p.pitch));

    let mut outgoing = Vec::new();
    match &mut net.mode {
        Mode::Offline => return,
        Mode::Hosting { session, .. } => {
            for edit in &local_edits {
                outgoing.extend(
                    session
                        .local_block_change(edit.pos.to_array(), edit.block)
                        .outgoing,
                );
            }
            if let (true, Some((position, yaw, pitch))) = (send_state, state) {
                outgoing.extend(session.local_state(position, yaw, pitch).outgoing);
            }
        }
        Mode::Client { session, .. } => {
            let (Some(server), Some(player_id)) = (session.server, session.player_id) else {
                return;
            };
            for edit in &local_edits {
                outgoing.push(Outgoing {
                    to: server,
                    packet: Packet::BlockChange {
                        pos: edit.pos.to_array(),
                        block: edit.block,
                    },
                });
            }
            if let (true, Some((position, yaw, pitch))) = (send_state, state) {
                outgoing.push(Outgoing {
                    to: server,
                    packet: Packet::PlayerState {
                        player_id,
                        position,
                        yaw,
                        pitch,
                    },
                });
            }
        }
    }
    net.send_all(&outgoing);
}

fn smooth_remote_players(time: Res<Time>, mut remotes: Query<(&RemotePlayer, &mut Transform)>) {
    let blend = (time.delta_secs() * 15.0).min(1.0);
    for (remote, mut transform) in &mut remotes {
        transform.translation = transform.translation.lerp(remote.target, blend);
        transform.rotation = transform
            .rotation
            .slerp(Quat::from_rotation_y(remote.yaw), blend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::BlockId;
    use std::time::{Duration, Instant};

    #[test]
    fn parses_addresses() {
        assert_eq!(
            parse_addr("192.168.0.5"),
            Some("192.168.0.5:25570".parse().unwrap())
        );
        assert_eq!(
            parse_addr(" 10.0.0.2:4000\n"),
            Some("10.0.0.2:4000".parse().unwrap())
        );
        assert_eq!(parse_addr("not an address"), None);
    }

    fn recv_packet(socket: &UdpSocket) -> (Packet, SocketAddr) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buf = vec![0u8; MAX_DATAGRAM];
        loop {
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => return (Packet::decode(&buf[..n]).unwrap(), from),
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("no packet received: {e}"),
            }
        }
    }

    #[test]
    fn host_and_client_talk_over_loopback_udp() {
        let host_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        host_socket.set_nonblocking(true).unwrap();
        let client_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        client_socket.set_nonblocking(true).unwrap();
        let host_addr = host_socket.local_addr().unwrap();

        let mut host = HostSession::new(1234);
        let mut client = ClientSession::default();

        send(
            &client_socket,
            host_addr,
            &Packet::Hello {
                name: "test".into(),
            },
        );
        let (packet, from) = recv_packet(&host_socket);
        let out = host.handle(from, packet, 0.0);
        for o in &out.outgoing {
            send(&host_socket, o.to, &o.packet);
        }
        let (packet, from) = recv_packet(&client_socket);
        assert_eq!(from, host_addr);
        let events = client.handle(from, packet);
        assert_eq!(
            events,
            vec![NetEvent::Welcomed {
                player_id: 1,
                seed: 1234
            }]
        );

        send(
            &client_socket,
            host_addr,
            &Packet::BlockChange {
                pos: [1, 70, 2],
                block: BlockId::Planks,
            },
        );
        let (packet, from) = recv_packet(&host_socket);
        let out = host.handle(from, packet, 0.1);
        assert_eq!(
            out.events,
            vec![NetEvent::BlockChanged {
                pos: [1, 70, 2],
                block: BlockId::Planks
            }]
        );
    }
}
