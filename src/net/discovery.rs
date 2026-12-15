//! LAN world discovery and the saved-server list.
//!
//! Browsing works by broadcasting a tiny `Discover` datagram to port 19132
//! every couple of seconds; every host on the Wi-Fi answers with its
//! `ServerInfo`, which is how worlds "appear" in the Multiplayer menu
//! without typing an address.

use super::protocol::{ServerInfo, DEFAULT_PORT};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::Path;

pub const LAN_TIMEOUT_SECS: f64 = 6.0;

/// A host found on the local network.
#[derive(Clone, Debug, PartialEq)]
pub struct LanServer {
    pub addr: SocketAddr,
    pub info: ServerInfo,
    pub last_seen: f64,
}

/// Hosts discovered recently.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct LanServers {
    pub servers: Vec<LanServer>,
}

impl LanServers {
    /// Records a reply. `from` is where it came from; the game port is taken
    /// from the info. Returns true if the list changed visibly.
    pub fn update(&mut self, from: SocketAddr, info: ServerInfo, now: f64) -> bool {
        let addr = SocketAddr::new(from.ip(), info.port);
        match self.servers.iter_mut().find(|s| s.addr == addr) {
            Some(existing) => {
                let changed = existing.info != info;
                existing.info = info;
                existing.last_seen = now;
                changed
            }
            None => {
                self.servers.push(LanServer {
                    addr,
                    info,
                    last_seen: now,
                });
                self.servers.sort_by(|a, b| a.info.name.cmp(&b.info.name));
                true
            }
        }
    }

    /// Forgets hosts that stopped answering. Returns true if any were removed.
    pub fn prune(&mut self, now: f64) -> bool {
        let before = self.servers.len();
        self.servers
            .retain(|s| now - s.last_seen < LAN_TIMEOUT_SECS);
        before != self.servers.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedServer {
    pub name: String,
    pub address: String,
}

/// Servers the player saved (`~/Documents/servers.json`).
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedServers {
    pub servers: Vec<SavedServer>,
}

impl SavedServers {
    pub fn load(path: &Path) -> SavedServers {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }

    /// Adds a server (ignoring duplicates). Returns false if the address is
    /// not valid.
    pub fn add(&mut self, address: &str) -> bool {
        let address = address.trim();
        if parse_address(address).is_none() {
            return false;
        }
        if !self.servers.iter().any(|s| s.address == address) {
            self.servers.push(SavedServer {
                name: address.to_string(),
                address: address.to_string(),
            });
        }
        true
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.servers.len() {
            self.servers.remove(index);
        }
    }
}

/// Parses `ip`, `ip:port`, `[v6]:port` (port defaults to 19132).
pub fn parse_address(text: &str) -> Option<SocketAddr> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<SocketAddr>().ok().or_else(|| {
        text.parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
    })
}

/// Like [`parse_address`] but also resolves host names (blocking DNS).
pub fn resolve_address(text: &str) -> Option<SocketAddr> {
    parse_address(text).or_else(|| {
        let text = text.trim();
        let with_port = if text.contains(':') {
            text.to_string()
        } else {
            format!("{text}:{DEFAULT_PORT}")
        };
        with_port.to_socket_addrs().ok()?.find(|a| a.is_ipv4())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::protocol::PROTOCOL_VERSION;

    fn info(name: &str, port: u16) -> ServerInfo {
        ServerInfo {
            name: name.into(),
            motd: String::new(),
            players: 1,
            max_players: 8,
            port,
            mods: vec![],
            protocol: PROTOCOL_VERSION,
        }
    }

    #[test]
    fn addresses() {
        assert_eq!(
            parse_address("192.168.1.50:19132"),
            Some("192.168.1.50:19132".parse().unwrap())
        );
        assert_eq!(
            parse_address(" 10.0.0.7 "),
            Some("10.0.0.7:19132".parse().unwrap())
        );
        assert_eq!(
            parse_address("[::1]:4000"),
            Some("[::1]:4000".parse().unwrap())
        );
        assert_eq!(parse_address("1.2.3"), None);
        assert_eq!(parse_address(""), None);
        assert_eq!(
            resolve_address("127.0.0.1"),
            Some("127.0.0.1:19132".parse().unwrap())
        );
    }

    #[test]
    fn lan_list_updates_and_expires() {
        let mut lan = LanServers::default();
        let from: SocketAddr = "192.168.1.9:50000".parse().unwrap();
        assert!(lan.update(from, info("B world", 19132), 0.0));
        assert_eq!(
            lan.servers[0].addr,
            "192.168.1.9:19132".parse().unwrap(),
            "uses the advertised port"
        );
        assert!(!lan.update(from, info("B world", 19132), 1.0), "same info");
        assert!(lan.update(
            "192.168.1.3:1".parse().unwrap(),
            info("A world", 19133),
            3.0
        ));
        assert_eq!(lan.servers[0].info.name, "A world", "sorted by name");
        assert!(!lan.prune(5.0));
        assert!(lan.prune(7.5));
        assert_eq!(lan.servers.len(), 1);
        assert_eq!(lan.servers[0].info.name, "A world");
    }

    #[test]
    fn saved_servers_persist() {
        let path =
            std::env::temp_dir().join(format!("rustcraft-servers-{}.json", std::process::id()));
        let mut saved = SavedServers::default();
        assert!(saved.add("192.168.1.50:19132"));
        assert!(saved.add("192.168.1.50:19132"));
        assert!(!saved.add("not an ip"));
        assert_eq!(saved.servers.len(), 1);
        saved.save(&path).unwrap();
        assert_eq!(SavedServers::load(&path), saved);
        saved.remove(0);
        saved.remove(5);
        assert!(saved.servers.is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
