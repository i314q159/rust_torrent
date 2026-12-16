//! Peer 握手与 peer wire 协议消息编解码（含扩展消息与扩展协议）。

#[cfg(test)]
mod tests;

pub mod ext;
pub mod mse;

pub const PROTOCOL_NAME: &[u8; 19] = b"BitTorrent protocol";
pub const HANDSHAKE_LEN: usize = 68;
pub const MAX_MESSAGE_LEN: usize = 4 * 1024 * 1024;

const MSG_CHOKE: u8 = 0;
const MSG_UNCHOKE: u8 = 1;
const MSG_INTERESTED: u8 = 2;
const MSG_NOT_INTERESTED: u8 = 3;
const MSG_HAVE: u8 = 4;
const MSG_BITFIELD: u8 = 5;
const MSG_REQUEST: u8 = 6;
const MSG_PIECE: u8 = 7;
const MSG_CANCEL: u8 = 8;
const MSG_PORT: u8 = 9;
pub const MSG_EXTENDED: u8 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub reserved: [u8; 8],
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
}

impl Handshake {
    pub fn new(info_hash: [u8; 20], peer_id: [u8; 20]) -> Self {
        Self {
            reserved: [0; 8],
            info_hash,
            peer_id,
        }
    }

    pub fn encode(&self) -> [u8; HANDSHAKE_LEN] {
        let mut out = [0u8; HANDSHAKE_LEN];
        out[0] = 19;
        out[1..20].copy_from_slice(PROTOCOL_NAME);
        out[20..28].copy_from_slice(&self.reserved);
        out[28..48].copy_from_slice(&self.info_hash);
        out[48..68].copy_from_slice(&self.peer_id);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() != HANDSHAKE_LEN {
            return Err(WireError::InvalidHandshake("handshake must be 68 bytes"));
        }
        if bytes[0] != 19 || &bytes[1..20] != PROTOCOL_NAME {
            return Err(WireError::InvalidHandshake("unsupported protocol header"));
        }
        let mut reserved = [0u8; 8];
        reserved.copy_from_slice(&bytes[20..28]);
        let mut info_hash = [0u8; 20];
        info_hash.copy_from_slice(&bytes[28..48]);
        let mut peer_id = [0u8; 20];
        peer_id.copy_from_slice(&bytes[48..68]);
        Ok(Self {
            reserved,
            info_hash,
            peer_id,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    KeepAlive,
    Choke,
    Unchoke,
    Interested,
    NotInterested,
    Have(u32),
    Bitfield(Vec<u8>),
    Request {
        index: u32,
        begin: u32,
        length: u32,
    },
    Piece {
        index: u32,
        begin: u32,
        data: Vec<u8>,
    },
    Cancel {
        index: u32,
        begin: u32,
        length: u32,
    },
    Extended {
        id: u8,
        payload: Vec<u8>,
    },
    Port(u16),
    Unknown {
        id: u8,
        payload: Vec<u8>,
    },
}

impl Message {
    /// 编码为带 4 字节长度前缀的完整消息。
    pub fn encode(&self) -> Vec<u8> {
        let body = match self {
            Message::KeepAlive => return vec![0, 0, 0, 0],
            Message::Choke => vec![MSG_CHOKE],
            Message::Unchoke => vec![MSG_UNCHOKE],
            Message::Interested => vec![MSG_INTERESTED],
            Message::NotInterested => vec![MSG_NOT_INTERESTED],
            Message::Have(index) => {
                let mut body = vec![MSG_HAVE];
                body.extend_from_slice(&index.to_be_bytes());
                body
            }
            Message::Bitfield(bytes) => {
                let mut body = Vec::with_capacity(1 + bytes.len());
                body.push(MSG_BITFIELD);
                body.extend_from_slice(bytes);
                body
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let mut body = vec![MSG_REQUEST];
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(&length.to_be_bytes());
                body
            }
            Message::Piece {
                index,
                begin,
                data,
            } => {
                let mut body = Vec::with_capacity(9 + data.len());
                body.push(MSG_PIECE);
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(data);
                body
            }
            Message::Cancel {
                index,
                begin,
                length,
            } => {
                let mut body = vec![MSG_CANCEL];
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(&length.to_be_bytes());
                body
            }
            Message::Extended { id, payload } => {
                let mut body = Vec::with_capacity(2 + payload.len());
                body.push(MSG_EXTENDED);
                body.push(*id);
                body.extend_from_slice(payload);
                body
            }
            Message::Port(port) => {
                let mut body = vec![MSG_PORT];
                body.extend_from_slice(&port.to_be_bytes());
                body
            }
            Message::Unknown { id, payload } => {
                let mut body = Vec::with_capacity(1 + payload.len());
                body.push(*id);
                body.extend_from_slice(payload);
                body
            }
        };
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// 解码不带长度前缀的消息体（id + payload）；空体表示 keep-alive。
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        if body.len() > MAX_MESSAGE_LEN {
            return Err(WireError::MessageTooLarge(body.len()));
        }
        let Some(&id) = body.first() else {
            return Ok(Message::KeepAlive);
        };
        let payload = &body[1..];
        match id {
            MSG_CHOKE => expect_empty(id, payload).map(|_| Message::Choke),
            MSG_UNCHOKE => expect_empty(id, payload).map(|_| Message::Unchoke),
            MSG_INTERESTED => expect_empty(id, payload).map(|_| Message::Interested),
            MSG_NOT_INTERESTED => expect_empty(id, payload).map(|_| Message::NotInterested),
            MSG_HAVE => {
                if payload.len() != 4 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Have(read_u32(payload, 0)))
            }
            MSG_BITFIELD => Ok(Message::Bitfield(payload.to_vec())),
            MSG_REQUEST => {
                if payload.len() != 12 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Request {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    length: read_u32(payload, 8),
                })
            }
            MSG_PIECE => {
                if payload.len() < 8 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Piece {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    data: payload[8..].to_vec(),
                })
            }
            MSG_CANCEL => {
                if payload.len() != 12 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Cancel {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    length: read_u32(payload, 8),
                })
            }
            MSG_PORT => {
                if payload.len() != 2 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Port(u16::from_be_bytes([payload[0], payload[1]])))
            }
            MSG_EXTENDED => {
                if payload.is_empty() {
                    return Err(WireError::InvalidMessageLength { id, len: 0 });
                }
                Ok(Message::Extended {
                    id: payload[0],
                    payload: payload[1..].to_vec(),
                })
            }
            _ => Ok(Message::Unknown {
                id,
                payload: payload.to_vec(),
            }),
        }
    }
}

fn expect_empty(id: u8, payload: &[u8]) -> Result<(), WireError> {
    if payload.is_empty() {
        Ok(())
    } else {
        Err(WireError::InvalidMessageLength {
            id,
            len: payload.len(),
        })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("invalid handshake: {0}")]
    InvalidHandshake(&'static str),
    #[error("message too large: {0} bytes")]
    MessageTooLarge(usize),
    #[error("invalid message length for id {id}: {len}")]
    InvalidMessageLength { id: u8, len: usize },
}
