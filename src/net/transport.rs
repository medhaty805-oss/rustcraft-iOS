//! Reliable-when-needed UDP transport.
//!
//! Every datagram is `MAGIC + version + bincode(Frame)`. Packets larger than
//! [`FRAGMENT_SIZE`] are split into fragments small enough to avoid IP
//! fragmentation (important on cellular links), and each fragment of a
//! reliable packet is individually acknowledged and resent, so a lost
//! fragment costs one ~1 KB resend instead of the whole packet.
//!
//! A [`Connection`] is pure state: it turns packets into datagrams and back
//! and never touches a socket, which makes it testable with simulated loss.

use super::protocol::{codec, Packet, ProtocolError, MAGIC, PROTOCOL_VERSION};
use bincode::Options;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Payload bytes per datagram (well below typical 1280–1500 byte MTUs).
pub const FRAGMENT_SIZE: usize = 1000;
pub const RESEND_SECS: f64 = 0.25;
/// A reliable datagram unacknowledged after this many sends is dropped.
pub const MAX_ATTEMPTS: u32 = 60;
/// Datagrams emitted per poll (pacing so big transfers don't flood buffers).
pub const SEND_BUDGET: usize = 96;
const MAX_FRAGMENTS: u16 = 16_384;
const DEDUP_WINDOW: usize = 16_384;
const PARTIAL_TIMEOUT_SECS: f64 = 30.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Part {
    Whole(Vec<u8>),
    Fragment {
        msg: u32,
        index: u16,
        total: u16,
        data: Vec<u8>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Frame {
    Data { seq: Option<u32>, part: Part },
    Ack { seqs: Vec<u32> },
}

fn encode_frame(frame: &Frame) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAGMENT_SIZE + 32);
    out.extend_from_slice(&MAGIC);
    out.push(PROTOCOL_VERSION);
    codec()
        .serialize_into(&mut out, frame)
        .expect("frames always serialise");
    out
}

fn decode_frame(datagram: &[u8]) -> Result<Frame, ProtocolError> {
    if datagram.len() < 5 {
        return Err(ProtocolError::TooShort);
    }
    if datagram[..4] != MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    if datagram[4] != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(datagram[4]));
    }
    codec()
        .deserialize(&datagram[5..])
        .map_err(|e| ProtocolError::Malformed(e.to_string()))
}

/// Encodes a small connectionless packet (LAN discovery).
pub fn encode_unconnected(packet: &Packet) -> Vec<u8> {
    encode_frame(&Frame::Data {
        seq: None,
        part: Part::Whole(packet.encode()),
    })
}

/// Decodes a connectionless packet; `None` for anything else.
pub fn decode_unconnected(datagram: &[u8]) -> Option<Packet> {
    match decode_frame(datagram).ok()? {
        Frame::Data {
            seq: None,
            part: Part::Whole(bytes),
        } => Packet::decode(&bytes).ok(),
        _ => None,
    }
}

#[derive(Debug)]
struct Pending {
    datagram: Vec<u8>,
    last_sent: f64,
    attempts: u32,
}

#[derive(Debug)]
struct Partial {
    total: u16,
    parts: Vec<Option<Vec<u8>>>,
    received: u16,
    started: f64,
}

/// Transport state for one remote peer.
#[derive(Debug, Default)]
pub struct Connection {
    next_seq: u32,
    next_msg: u32,
    unacked: BTreeMap<u32, Pending>,
    acks_to_send: Vec<u32>,
    seen: HashSet<u32>,
    seen_order: VecDeque<u32>,
    partial: HashMap<u32, Partial>,
    pub last_heard: f64,
    /// Reliable datagrams given up on (peer probably gone).
    pub dropped: u32,
}

impl Connection {
    pub fn new(now: f64) -> Self {
        Connection {
            last_heard: now,
            ..Default::default()
        }
    }

    pub fn unacked(&self) -> usize {
        self.unacked.len()
    }

    /// Queues a packet. Unreliable datagrams are returned for immediate
    /// sending; reliable ones go out from [`Connection::poll`].
    pub fn send(&mut self, packet: &Packet, _now: f64) -> Vec<Vec<u8>> {
        let reliable = packet.is_reliable();
        let bytes = packet.encode();
        let parts: Vec<Part> = if bytes.len() <= FRAGMENT_SIZE {
            vec![Part::Whole(bytes)]
        } else {
            let msg = self.next_msg;
            self.next_msg = self.next_msg.wrapping_add(1);
            let chunks: Vec<&[u8]> = bytes.chunks(FRAGMENT_SIZE).collect();
            let total = chunks.len().min(MAX_FRAGMENTS as usize) as u16;
            chunks
                .into_iter()
                .take(total as usize)
                .enumerate()
                .map(|(i, c)| Part::Fragment {
                    msg,
                    index: i as u16,
                    total,
                    data: c.to_vec(),
                })
                .collect()
        };
        let mut immediate = Vec::new();
        for part in parts {
            if reliable {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                let datagram = encode_frame(&Frame::Data {
                    seq: Some(seq),
                    part,
                });
                self.unacked.insert(
                    seq,
                    Pending {
                        datagram,
                        last_sent: f64::NEG_INFINITY,
                        attempts: 0,
                    },
                );
            } else {
                immediate.push(encode_frame(&Frame::Data { seq: None, part }));
            }
        }
        immediate
    }

    /// Processes one datagram from this peer and returns completed packets.
    pub fn receive(&mut self, datagram: &[u8], now: f64) -> Result<Vec<Packet>, ProtocolError> {
        let frame = decode_frame(datagram)?;
        self.last_heard = now;
        match frame {
            Frame::Ack { seqs } => {
                for s in seqs {
                    self.unacked.remove(&s);
                }
                Ok(Vec::new())
            }
            Frame::Data { seq, part } => {
                if let Some(s) = seq {
                    self.acks_to_send.push(s);
                    if !self.seen.insert(s) {
                        return Ok(Vec::new()); // duplicate (our ack was lost)
                    }
                    self.seen_order.push_back(s);
                    if self.seen_order.len() > DEDUP_WINDOW {
                        if let Some(old) = self.seen_order.pop_front() {
                            self.seen.remove(&old);
                        }
                    }
                }
                match part {
                    Part::Whole(bytes) => Ok(vec![Packet::decode(&bytes)?]),
                    Part::Fragment {
                        msg,
                        index,
                        total,
                        data,
                    } => {
                        if total == 0
                            || total > MAX_FRAGMENTS
                            || index >= total
                            || data.len() > FRAGMENT_SIZE
                        {
                            return Err(ProtocolError::BadFragment);
                        }
                        let entry = self.partial.entry(msg).or_insert_with(|| Partial {
                            total,
                            parts: vec![None; total as usize],
                            received: 0,
                            started: now,
                        });
                        if entry.total != total {
                            return Err(ProtocolError::BadFragment);
                        }
                        let slot = &mut entry.parts[index as usize];
                        if slot.is_none() {
                            *slot = Some(data);
                            entry.received += 1;
                        }
                        if entry.received < entry.total {
                            return Ok(Vec::new());
                        }
                        let partial = self.partial.remove(&msg).unwrap();
                        let bytes: Vec<u8> =
                            partial.parts.into_iter().flatten().flatten().collect();
                        Ok(vec![Packet::decode(&bytes)?])
                    }
                }
            }
        }
    }

    /// Datagrams to send now: pending acks plus due (re)sends, paced.
    pub fn poll(&mut self, now: f64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for chunk in self.acks_to_send.chunks(200) {
            out.push(encode_frame(&Frame::Ack {
                seqs: chunk.to_vec(),
            }));
        }
        self.acks_to_send.clear();

        let mut expired = Vec::new();
        for (seq, pending) in self.unacked.iter_mut() {
            if out.len() >= SEND_BUDGET {
                break;
            }
            if now - pending.last_sent < RESEND_SECS {
                continue;
            }
            if pending.attempts >= MAX_ATTEMPTS {
                expired.push(*seq);
                continue;
            }
            pending.attempts += 1;
            pending.last_sent = now;
            out.push(pending.datagram.clone());
        }
        for seq in expired {
            self.unacked.remove(&seq);
            self.dropped += 1;
        }
        self.partial
            .retain(|_, p| now - p.started < PARTIAL_TIMEOUT_SECS);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::protocol::SKIN_BYTES;
    use crate::world::BlockId;

    /// Delivers datagrams between two connections, dropping every `drop_nth`.
    fn exchange(
        a: &mut Connection,
        b: &mut Connection,
        now: f64,
        drop_nth: usize,
        counter: &mut usize,
    ) -> (Vec<Packet>, Vec<Packet>) {
        let mut to_b = a.poll(now);
        let mut to_a = b.poll(now);
        let mut got_a = Vec::new();
        let mut got_b = Vec::new();
        for d in to_b.drain(..) {
            *counter += 1;
            if drop_nth > 0 && (*counter).is_multiple_of(drop_nth) {
                continue;
            }
            got_b.extend(b.receive(&d, now).unwrap());
        }
        for d in to_a.drain(..) {
            *counter += 1;
            if drop_nth > 0 && (*counter).is_multiple_of(drop_nth) {
                continue;
            }
            got_a.extend(a.receive(&d, now).unwrap());
        }
        (got_a, got_b)
    }

    #[test]
    fn small_reliable_packet_is_acked() {
        let mut a = Connection::new(0.0);
        let mut b = Connection::new(0.0);
        assert!(a
            .send(
                &Packet::Chat {
                    text: "hello".into()
                },
                0.0
            )
            .is_empty());
        assert_eq!(a.unacked(), 1);
        let mut n = 0;
        let (_, got) = exchange(&mut a, &mut b, 0.0, 0, &mut n);
        assert_eq!(
            got,
            vec![Packet::Chat {
                text: "hello".into()
            }]
        );
        exchange(&mut a, &mut b, 0.01, 0, &mut n);
        assert_eq!(a.unacked(), 0, "ack received");
    }

    #[test]
    fn unreliable_packets_are_sent_immediately() {
        let mut a = Connection::new(0.0);
        let mut b = Connection::new(0.0);
        let dgrams = a.send(&Packet::KeepAlive, 0.0);
        assert_eq!(dgrams.len(), 1);
        assert_eq!(a.unacked(), 0);
        assert_eq!(b.receive(&dgrams[0], 1.0).unwrap(), vec![Packet::KeepAlive]);
        assert_eq!(b.last_heard, 1.0);
    }

    #[test]
    fn large_packet_survives_loss_and_duplicates() {
        let mut a = Connection::new(0.0);
        let mut b = Connection::new(0.0);
        let skin: Vec<u8> = (0..SKIN_BYTES).map(|i| (i % 251) as u8).collect();
        let packet = Packet::Hello {
            name: "x".into(),
            protocol: 2,
            skin,
        };
        a.send(&packet, 0.0);
        assert!(a.unacked() >= 16, "split into fragments");
        let mut received = Vec::new();
        let mut n = 0;
        let mut t = 0.0;
        for _ in 0..200 {
            let (_, got) = exchange(&mut a, &mut b, t, 3, &mut n);
            received.extend(got);
            t += RESEND_SECS;
            if a.unacked() == 0 {
                break;
            }
        }
        assert_eq!(
            received,
            vec![packet],
            "delivered exactly once despite 1/3 loss"
        );
        assert_eq!(a.unacked(), 0);
    }

    #[test]
    fn ordering_and_many_packets() {
        let mut a = Connection::new(0.0);
        let mut b = Connection::new(0.0);
        for i in 0..300 {
            a.send(
                &Packet::BlockChange {
                    pos: [i, 0, 0],
                    block: BlockId::Dirt,
                },
                0.0,
            );
        }
        let mut got = Vec::new();
        let mut n = 0;
        let mut t = 0.0;
        while a.unacked() > 0 && t < 30.0 {
            let (_, g) = exchange(&mut a, &mut b, t, 7, &mut n);
            got.extend(g);
            t += RESEND_SECS;
        }
        assert_eq!(got.len(), 300);
        let mut xs: Vec<i32> = got
            .iter()
            .map(|p| match p {
                Packet::BlockChange { pos, .. } => pos[0],
                _ => unreachable!(),
            })
            .collect();
        xs.sort();
        assert_eq!(xs, (0..300).collect::<Vec<_>>());
    }

    #[test]
    fn gives_up_on_dead_peers() {
        let mut a = Connection::new(0.0);
        a.send(&Packet::Leave, 0.0);
        let mut t = 0.0;
        for _ in 0..(MAX_ATTEMPTS + 5) {
            a.poll(t);
            t += RESEND_SECS;
        }
        assert_eq!(a.unacked(), 0);
        assert_eq!(a.dropped, 1);
    }

    #[test]
    fn pacing_limits_burst_size() {
        let mut a = Connection::new(0.0);
        let big = Packet::Hello {
            name: "x".into(),
            protocol: 2,
            skin: vec![0; 200_000],
        };
        a.send(&big, 0.0);
        assert!(a.poll(0.0).len() <= SEND_BUDGET);
    }

    #[test]
    fn unconnected_and_invalid_datagrams() {
        let d = encode_unconnected(&Packet::Discover { protocol: 2 });
        assert_eq!(
            decode_unconnected(&d),
            Some(Packet::Discover { protocol: 2 })
        );
        let mut c = Connection::new(0.0);
        assert_eq!(c.receive(b"RC", 0.0), Err(ProtocolError::TooShort));
        assert_eq!(
            c.receive(b"XXXX\x02\x00", 0.0),
            Err(ProtocolError::BadMagic)
        );
        assert_eq!(
            c.receive(b"RCFT\x09\x00", 0.0),
            Err(ProtocolError::UnsupportedVersion(9))
        );
        let bad = encode_frame(&Frame::Data {
            seq: None,
            part: Part::Fragment {
                msg: 0,
                index: 5,
                total: 2,
                data: vec![],
            },
        });
        assert_eq!(c.receive(&bad, 0.0), Err(ProtocolError::BadFragment));
        assert!(decode_unconnected(&bad).is_none());
    }
}
