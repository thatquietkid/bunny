//! Versioned, length-prefixed protocol shared by the audio producer and the
//! local streaming speech-to-text sidecar.
//!
//! Every packet is `u32 little-endian payload length` followed by a payload.
//! PCM payloads carry exactly 640 raw bytes: 320 signed 16-bit little-endian
//! mono samples at 16 kHz (one 20 ms chunk). Text payloads are UTF-8.

use std::io::{self, Read, Write};

pub const PROTOCOL_VERSION: u16 = 1;
pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub const CHANNELS: u8 = 1;
pub const PCM_SAMPLES_PER_CHUNK: usize = 320;
pub const PCM_BYTES_PER_CHUNK: usize = PCM_SAMPLES_PER_CHUNK * 2;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_PACKET_BYTES: usize = MAX_TEXT_BYTES + 9;

#[derive(Debug, Clone, PartialEq, Eq)]
// PCM packets intentionally store one fixed-size audio chunk inline so encoding
// a packet does not allocate a separate buffer for its audio payload.
#[allow(clippy::large_enum_variant)]
pub enum ClientMessage {
    Hello {
        version: u16,
        sample_rate_hz: u32,
        channels: u8,
        samples_per_chunk: u16,
    },
    Start {
        session_id: u64,
    },
    Pcm {
        session_id: u64,
        bytes: [u8; PCM_BYTES_PER_CHUNK],
    },
    Finish {
        session_id: u64,
    },
    Cancel {
        session_id: u64,
    },
    Ping,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMessage {
    Ready {
        version: u16,
    },
    Started {
        session_id: u64,
    },
    Partial {
        session_id: u64,
        text: String,
    },
    Final {
        session_id: u64,
        text: String,
    },
    Failed {
        session_id: Option<u64>,
        message: String,
    },
    Pong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
// Keep protocol messages inline; the larger PCM variant is fixed at 20 ms.
#[allow(clippy::large_enum_variant)]
pub enum Message {
    Client(ClientMessage),
    Server(ServerMessage),
}

impl Message {
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        let payload = self.encode_payload()?;
        let len = u32::try_from(payload.len())
            .map_err(|_| invalid_data("packet exceeds the protocol length limit"))?;
        writer.write_all(&len.to_le_bytes())?;
        writer.write_all(&payload)
    }

    pub fn read_from(reader: &mut impl Read) -> io::Result<Self> {
        let mut length = [0_u8; 4];
        reader.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        if length == 0 || length > MAX_PACKET_BYTES {
            return Err(invalid_data("invalid packet length"));
        }
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload)?;
        Self::decode_payload(&payload)
    }

    pub fn encode_payload(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(PCM_BYTES_PER_CHUNK + 16);
        match self {
            Self::Client(ClientMessage::Hello {
                version,
                sample_rate_hz,
                channels,
                samples_per_chunk,
            }) => {
                out.push(0x01);
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&sample_rate_hz.to_le_bytes());
                out.push(*channels);
                out.extend_from_slice(&samples_per_chunk.to_le_bytes());
            }
            Self::Client(ClientMessage::Start { session_id }) => {
                out.push(0x02);
                put_session_id(&mut out, *session_id);
            }
            Self::Client(ClientMessage::Pcm { session_id, bytes }) => {
                out.push(0x03);
                put_session_id(&mut out, *session_id);
                out.extend_from_slice(bytes);
            }
            Self::Client(ClientMessage::Finish { session_id }) => {
                out.push(0x04);
                put_session_id(&mut out, *session_id);
            }
            Self::Client(ClientMessage::Cancel { session_id }) => {
                out.push(0x05);
                put_session_id(&mut out, *session_id);
            }
            Self::Client(ClientMessage::Ping) => out.push(0x06),
            Self::Client(ClientMessage::Shutdown) => out.push(0x07),
            Self::Server(ServerMessage::Ready { version }) => {
                out.push(0x81);
                out.extend_from_slice(&version.to_le_bytes());
            }
            Self::Server(ServerMessage::Started { session_id }) => {
                out.push(0x82);
                put_session_id(&mut out, *session_id);
            }
            Self::Server(ServerMessage::Partial { session_id, text }) => {
                put_text(&mut out, 0x83, *session_id, text)?;
            }
            Self::Server(ServerMessage::Final { session_id, text }) => {
                put_text(&mut out, 0x84, *session_id, text)?;
            }
            Self::Server(ServerMessage::Failed {
                session_id,
                message,
            }) => {
                if message.len() > MAX_TEXT_BYTES {
                    return Err(invalid_data("error message exceeds the protocol limit"));
                }
                out.push(0x85);
                match session_id {
                    Some(id) => {
                        out.push(1);
                        put_session_id(&mut out, *id);
                    }
                    None => out.push(0),
                }
                out.extend_from_slice(message.as_bytes());
            }
            Self::Server(ServerMessage::Pong) => out.push(0x86),
        }
        if out.len() > MAX_PACKET_BYTES {
            return Err(invalid_data("packet exceeds the protocol limit"));
        }
        Ok(out)
    }

    pub fn decode_payload(payload: &[u8]) -> io::Result<Self> {
        let (&tag, rest) = payload
            .split_first()
            .ok_or_else(|| invalid_data("empty packet"))?;
        let message = match tag {
            0x01 if rest.len() == 9 => Self::Client(ClientMessage::Hello {
                version: u16::from_le_bytes([rest[0], rest[1]]),
                sample_rate_hz: u32::from_le_bytes([rest[2], rest[3], rest[4], rest[5]]),
                channels: rest[6],
                samples_per_chunk: u16::from_le_bytes([rest[7], rest[8]]),
            }),
            0x02 if rest.len() == 8 => Self::Client(ClientMessage::Start {
                session_id: get_session_id(rest)?,
            }),
            0x03 if rest.len() == 8 + PCM_BYTES_PER_CHUNK => {
                let mut bytes = [0; PCM_BYTES_PER_CHUNK];
                bytes.copy_from_slice(&rest[8..]);
                Self::Client(ClientMessage::Pcm {
                    session_id: get_session_id(rest)?,
                    bytes,
                })
            }
            0x04 if rest.len() == 8 => Self::Client(ClientMessage::Finish {
                session_id: get_session_id(rest)?,
            }),
            0x05 if rest.len() == 8 => Self::Client(ClientMessage::Cancel {
                session_id: get_session_id(rest)?,
            }),
            0x06 if rest.is_empty() => Self::Client(ClientMessage::Ping),
            0x07 if rest.is_empty() => Self::Client(ClientMessage::Shutdown),
            0x81 if rest.len() == 2 => Self::Server(ServerMessage::Ready {
                version: u16::from_le_bytes([rest[0], rest[1]]),
            }),
            0x82 if rest.len() == 8 => Self::Server(ServerMessage::Started {
                session_id: get_session_id(rest)?,
            }),
            0x83 | 0x84 if rest.len() >= 8 && rest.len() <= 8 + MAX_TEXT_BYTES => {
                let session_id = get_session_id(rest)?;
                let text = decode_text(&rest[8..])?;
                if tag == 0x83 {
                    Self::Server(ServerMessage::Partial { session_id, text })
                } else {
                    Self::Server(ServerMessage::Final { session_id, text })
                }
            }
            0x85 if !rest.is_empty() && rest.len() <= MAX_TEXT_BYTES + 9 => {
                let (session_id, message_start) = match rest[0] {
                    0 if rest.len() <= MAX_TEXT_BYTES + 1 => (None, 1),
                    1 if rest.len() >= 9 => (Some(get_session_id(&rest[1..9])?), 9),
                    _ => return Err(invalid_data("invalid error packet session id")),
                };
                Self::Server(ServerMessage::Failed {
                    session_id,
                    message: decode_text(&rest[message_start..])?,
                })
            }
            0x86 if rest.is_empty() => Self::Server(ServerMessage::Pong),
            _ => return Err(invalid_data("unknown packet type or invalid packet size")),
        };
        Ok(message)
    }
}

fn put_text(out: &mut Vec<u8>, tag: u8, session_id: u64, text: &str) -> io::Result<()> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(invalid_data("transcript exceeds the protocol limit"));
    }
    out.push(tag);
    put_session_id(out, session_id);
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn put_session_id(out: &mut Vec<u8>, session_id: u64) {
    out.extend_from_slice(&session_id.to_le_bytes());
}

fn get_session_id(bytes: &[u8]) -> io::Result<u64> {
    let id: [u8; 8] = bytes
        .get(..8)
        .ok_or_else(|| invalid_data("packet is missing a session id"))?
        .try_into()
        .map_err(|_| invalid_data("invalid session id"))?;
    Ok(u64::from_le_bytes(id))
}

fn decode_text(bytes: &[u8]) -> io::Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| invalid_data("text payload is not UTF-8"))
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn round_trip(message: Message) {
        let mut bytes = Vec::new();
        message.write_to(&mut bytes).unwrap();
        assert_eq!(
            Message::read_from(&mut Cursor::new(bytes)).unwrap(),
            message
        );
    }

    #[test]
    fn pcm_packet_round_trips_exactly() {
        let mut pcm = [0_u8; PCM_BYTES_PER_CHUNK];
        for (i, byte) in pcm.iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        round_trip(Message::Client(ClientMessage::Pcm {
            session_id: 42,
            bytes: pcm,
        }));
    }

    #[test]
    fn transcript_and_lifecycle_packets_round_trip() {
        round_trip(Message::Client(ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            samples_per_chunk: PCM_SAMPLES_PER_CHUNK as u16,
        }));
        round_trip(Message::Server(ServerMessage::Partial {
            session_id: 7,
            text: "hello there".into(),
        }));
        round_trip(Message::Server(ServerMessage::Final {
            session_id: 7,
            text: "hello there".into(),
        }));
        round_trip(Message::Server(ServerMessage::Failed {
            session_id: Some(7),
            message: "decode failed".into(),
        }));
    }

    #[test]
    fn rejects_oversized_packet_before_allocating_payload() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let error = Message::read_from(&mut Cursor::new(bytes)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
