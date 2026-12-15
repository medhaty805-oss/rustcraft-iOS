//! Versioned binary wire format for UDP packets.
//!
//! Layout: `b"RCFT"` magic, protocol version byte, packet tag byte, payload.
//! All integers are little-endian.

use crate::world::BlockId;
use std::fmt;

pub const MAGIC: [u8; 4] = *b"RCFT";
pub const PROTOCOL_VERSION: u8 = 1;
pub const DEFAULT_PORT: u16 = 25570;
pub const MAX_NAME_LEN: usize = 32;
/// Raw RGBA bytes of a 64×64 skin.
pub const SKIN_BYTES: usize = 64 * 64 * 4;

#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    /// Client → host: request to join (also used for LAN discovery).
    Hello {
        name: String,
    },
    /// Host → client: accepted, with the assigned id and world seed.
    Welcome {
        player_id: u32,
        seed: u32,
    },
    PlayerState {
        player_id: u32,
        position: [f32; 3],
        yaw: f32,
        pitch: f32,
    },
    BlockChange {
        pos: [i32; 3],
        block: BlockId,
    },
    Skin {
        player_id: u32,
        rgba: Vec<u8>,
    },
    Leave {
        player_id: u32,
    },
    KeepAlive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownTag(u8),
    InvalidBlock(u8),
    InvalidString,
    InvalidSkinSize(usize),
    TrailingBytes,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooShort => write!(f, "packet truncated"),
            ProtocolError::BadMagic => write!(f, "not a RustCraft packet"),
            ProtocolError::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            ProtocolError::UnknownTag(t) => write!(f, "unknown packet tag {t}"),
            ProtocolError::InvalidBlock(b) => write!(f, "invalid block id {b}"),
            ProtocolError::InvalidString => write!(f, "invalid UTF-8 string"),
            ProtocolError::InvalidSkinSize(n) => write!(f, "skin payload of {n} bytes"),
            ProtocolError::TrailingBytes => write!(f, "unexpected trailing bytes"),
        }
    }
}

impl std::error::Error for ProtocolError {}

mod tag {
    pub const HELLO: u8 = 1;
    pub const WELCOME: u8 = 2;
    pub const PLAYER_STATE: u8 = 3;
    pub const BLOCK_CHANGE: u8 = 4;
    pub const SKIN: u8 = 5;
    pub const LEAVE: u8 = 6;
    pub const KEEP_ALIVE: u8 = 7;
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.data.len() < n {
            return Err(ProtocolError::TooShort);
        }
        let (head, rest) = self.data.split_at(n);
        self.data = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ProtocolError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, ProtocolError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, ProtocolError> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

impl Packet {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&MAGIC);
        out.push(PROTOCOL_VERSION);
        match self {
            Packet::Hello { name } => {
                out.push(tag::HELLO);
                let name = truncate_utf8(name, MAX_NAME_LEN);
                out.push(name.len() as u8);
                out.extend_from_slice(name.as_bytes());
            }
            Packet::Welcome { player_id, seed } => {
                out.push(tag::WELCOME);
                out.extend_from_slice(&player_id.to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            Packet::PlayerState {
                player_id,
                position,
                yaw,
                pitch,
            } => {
                out.push(tag::PLAYER_STATE);
                out.extend_from_slice(&player_id.to_le_bytes());
                for v in position.iter().chain([yaw, pitch]) {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            Packet::BlockChange { pos, block } => {
                out.push(tag::BLOCK_CHANGE);
                for v in pos {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                out.push(block.as_u8());
            }
            Packet::Skin { player_id, rgba } => {
                out.push(tag::SKIN);
                out.extend_from_slice(&player_id.to_le_bytes());
                out.extend_from_slice(&(rgba.len() as u16).to_le_bytes());
                out.extend_from_slice(rgba);
            }
            Packet::Leave { player_id } => {
                out.push(tag::LEAVE);
                out.extend_from_slice(&player_id.to_le_bytes());
            }
            Packet::KeepAlive => out.push(tag::KEEP_ALIVE),
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Packet, ProtocolError> {
        let mut r = Reader { data: bytes };
        if r.take(4)? != MAGIC {
            return Err(ProtocolError::BadMagic);
        }
        let version = r.u8()?;
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }
        let packet = match r.u8()? {
            tag::HELLO => {
                let len = r.u8()? as usize;
                if len > MAX_NAME_LEN {
                    return Err(ProtocolError::InvalidString);
                }
                let name = std::str::from_utf8(r.take(len)?)
                    .map_err(|_| ProtocolError::InvalidString)?
                    .to_owned();
                Packet::Hello { name }
            }
            tag::WELCOME => Packet::Welcome {
                player_id: r.u32()?,
                seed: r.u32()?,
            },
            tag::PLAYER_STATE => Packet::PlayerState {
                player_id: r.u32()?,
                position: [r.f32()?, r.f32()?, r.f32()?],
                yaw: r.f32()?,
                pitch: r.f32()?,
            },
            tag::BLOCK_CHANGE => {
                let pos = [r.i32()?, r.i32()?, r.i32()?];
                let raw = r.u8()?;
                let block = BlockId::from_u8(raw).ok_or(ProtocolError::InvalidBlock(raw))?;
                Packet::BlockChange { pos, block }
            }
            tag::SKIN => {
                let player_id = r.u32()?;
                let len = r.u16()? as usize;
                if len != SKIN_BYTES {
                    return Err(ProtocolError::InvalidSkinSize(len));
                }
                Packet::Skin {
                    player_id,
                    rgba: r.take(len)?.to_vec(),
                }
            }
            tag::LEAVE => Packet::Leave {
                player_id: r.u32()?,
            },
            tag::KEEP_ALIVE => Packet::KeepAlive,
            other => return Err(ProtocolError::UnknownTag(other)),
        };
        if !r.data.is_empty() {
            return Err(ProtocolError::TrailingBytes);
        }
        Ok(packet)
    }
}

fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(p: Packet) {
        let bytes = p.encode();
        assert_eq!(Packet::decode(&bytes), Ok(p));
    }

    #[test]
    fn all_packets_roundtrip() {
        roundtrip(Packet::Hello {
            name: "Steve".into(),
        });
        roundtrip(Packet::Welcome {
            player_id: 7,
            seed: 0xDEAD_BEEF,
        });
        roundtrip(Packet::PlayerState {
            player_id: 3,
            position: [1.5, 70.25, -9.0],
            yaw: 1.2,
            pitch: -0.4,
        });
        roundtrip(Packet::BlockChange {
            pos: [-5, 64, 1000],
            block: BlockId::Glass,
        });
        roundtrip(Packet::Skin {
            player_id: 2,
            rgba: vec![128; SKIN_BYTES],
        });
        roundtrip(Packet::Leave { player_id: 9 });
        roundtrip(Packet::KeepAlive);
    }

    #[test]
    fn skin_fits_in_one_datagram() {
        let bytes = Packet::Skin {
            player_id: 1,
            rgba: vec![0; SKIN_BYTES],
        }
        .encode();
        assert!(bytes.len() < 65_507);
    }

    #[test]
    fn long_names_are_truncated_on_char_boundary() {
        let name = "é".repeat(40);
        let bytes = Packet::Hello { name }.encode();
        match Packet::decode(&bytes).unwrap() {
            Packet::Hello { name } => {
                assert!(name.len() <= MAX_NAME_LEN);
                assert!(name.chars().all(|c| c == 'é'));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(Packet::decode(b"RC"), Err(ProtocolError::TooShort));
        assert_eq!(
            Packet::decode(b"XXXX\x01\x07"),
            Err(ProtocolError::BadMagic)
        );
        assert_eq!(
            Packet::decode(b"RCFT\x09\x07"),
            Err(ProtocolError::UnsupportedVersion(9))
        );
        assert_eq!(
            Packet::decode(b"RCFT\x01\xff"),
            Err(ProtocolError::UnknownTag(255))
        );
        let mut bad_block = Packet::BlockChange {
            pos: [0; 3],
            block: BlockId::Dirt,
        }
        .encode();
        *bad_block.last_mut().unwrap() = 250;
        assert_eq!(
            Packet::decode(&bad_block),
            Err(ProtocolError::InvalidBlock(250))
        );
        let mut trailing = Packet::KeepAlive.encode();
        trailing.push(0);
        assert_eq!(Packet::decode(&trailing), Err(ProtocolError::TrailingBytes));
        let mut truncated = Packet::Welcome {
            player_id: 1,
            seed: 2,
        }
        .encode();
        truncated.pop();
        assert_eq!(Packet::decode(&truncated), Err(ProtocolError::TooShort));
        let mut short_skin = MAGIC.to_vec();
        short_skin.extend_from_slice(&[PROTOCOL_VERSION, 5, 1, 0, 0, 0, 10, 0]);
        short_skin.extend_from_slice(&[0; 10]);
        assert_eq!(
            Packet::decode(&short_skin),
            Err(ProtocolError::InvalidSkinSize(10))
        );
    }
}
