use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::picker::BlockId;
use crate::wire::{Handshake, MAX_MESSAGE_LEN, Message};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_QUEUE: usize = 64;

/// 编排器发给 peer writer 的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PeerCommand {
    Request(BlockId),
    Unchoke,
    Choke,
    Have(u32),
    Bitfield(Vec<u8>),
    Piece { index: u32, begin: u32, data: Vec<u8> },
}

/// peer 任务上报给 torrent 编排器的事件。
#[derive(Debug)]
pub(super) enum PeerEvent {
    Bitfield { peer: u64, pieces: Vec<bool> },
    Have { peer: u64, piece: u32 },
    Unchoked { peer: u64 },
    Choked { peer: u64 },
    Interested { peer: u64 },
    NotInterested { peer: u64 },
    Request { peer: u64, index: u32, begin: u32, length: u32 },
    Block { peer: u64, block: BlockId, data: Vec<u8> },
    Disconnected { peer: u64, reason: String },
}

/// 编排器持有的 peer 句柄。
pub(super) struct PeerHandle {
    pub(super) cmd_tx: mpsc::Sender<PeerCommand>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn spawn_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::UnboundedSender<PeerEvent>,
) -> PeerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<PeerCommand>(WRITE_QUEUE);
    let task = tokio::spawn(async move {
        let reason = run_peer(
            peer,
            addr,
            info_hash,
            our_peer_id,
            piece_count,
            events_tx.clone(),
            cmd_rx,
        )
        .await;
        let _ = events_tx.send(PeerEvent::Disconnected { peer, reason });
    });
    PeerHandle { cmd_tx, task }
}

async fn run_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::UnboundedSender<PeerEvent>,
    mut cmd_rx: mpsc::Receiver<PeerCommand>,
) -> String {
    let mut stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => return format!("connect failed: {err}"),
        Err(_) => return "connect timed out".to_owned(),
    };
    let _ = stream.set_nodelay(true);

    let our_handshake = Handshake::new(info_hash, our_peer_id).encode();
    match timeout(HANDSHAKE_TIMEOUT, stream.write_all(&our_handshake)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return format!("handshake write failed: {err}"),
        Err(_) => return "handshake write timed out".to_owned(),
    }
    let mut remote_handshake = [0u8; 68];
    match timeout(HANDSHAKE_TIMEOUT, stream.read_exact(&mut remote_handshake)).await {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => return format!("handshake read failed: {err}"),
        Err(_) => return "handshake read timed out".to_owned(),
    }
    let remote = match Handshake::decode(&remote_handshake) {
        Ok(handshake) => handshake,
        Err(err) => return format!("invalid handshake: {err}"),
    };
    if remote.info_hash != info_hash {
        return "info hash mismatch".to_owned();
    }
    if remote.peer_id == our_peer_id {
        return "connected to self".to_owned();
    }
    match timeout(HANDSHAKE_TIMEOUT, stream.write_all(&Message::Interested.encode())).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return format!("interested write failed: {err}"),
        Err(_) => return "interested write timed out".to_owned(),
    }

    let (mut reader, mut writer) = stream.into_split();
    let writer_task = tokio::spawn(async move {
        while let Some(command) = cmd_rx.recv().await {
            let message = match command {
                PeerCommand::Request(block) => Message::Request {
                    index: block.piece,
                    begin: block.begin,
                    length: block.length,
                },
                PeerCommand::Unchoke => Message::Unchoke,
                PeerCommand::Choke => Message::Choke,
                PeerCommand::Have(piece) => Message::Have(piece),
                PeerCommand::Bitfield(bytes) => Message::Bitfield(bytes),
                PeerCommand::Piece { index, begin, data } => Message::Piece { index, begin, data },
            };
            if writer.write_all(&message.encode()).await.is_err() {
                break;
            }
        }
    });

    let reason = loop {
        match read_frame(&mut reader).await {
            Ok(None) => break "connection closed".to_owned(),
            Err(err) => break err,
            Ok(Some(message)) => {
                if let Err(reason) = handle_message(peer, piece_count, message, &events_tx) {
                    break reason;
                }
            }
        }
    };
    writer_task.abort();
    reason
}

async fn read_frame(reader: &mut OwnedReadHalf) -> Result<Option<Message>, String> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(format!("frame length read failed: {err}")),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Ok(Some(Message::KeepAlive));
    }
    if len > MAX_MESSAGE_LEN {
        return Err(format!("message too large: {len} bytes"));
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|err| format!("frame body read failed: {err}"))?;
    Message::decode(&body)
        .map(Some)
        .map_err(|err| format!("invalid message: {err}"))
}

fn handle_message(
    peer: u64,
    piece_count: u32,
    message: Message,
    events_tx: &mpsc::UnboundedSender<PeerEvent>,
) -> Result<(), String> {
    match message {
        Message::KeepAlive => {}
        Message::Choke => {
            let _ = events_tx.send(PeerEvent::Choked { peer });
        }
        Message::Unchoke => {
            let _ = events_tx.send(PeerEvent::Unchoked { peer });
        }
        Message::Interested => {
            let _ = events_tx.send(PeerEvent::Interested { peer });
        }
        Message::NotInterested => {
            let _ = events_tx.send(PeerEvent::NotInterested { peer });
        }
        Message::Request {
            index,
            begin,
            length,
        } => {
            let _ = events_tx.send(PeerEvent::Request {
                peer,
                index,
                begin,
                length,
            });
        }
        Message::Cancel { .. } | Message::Port(_) | Message::Unknown { .. } => {}
        Message::Have(piece) => {
            let _ = events_tx.send(PeerEvent::Have { peer, piece });
        }
        Message::Bitfield(bytes) => {
            let pieces = decode_bitfield(&bytes, piece_count);
            let _ = events_tx.send(PeerEvent::Bitfield { peer, pieces });
        }
        Message::Piece {
            index,
            begin,
            data,
        } => {
            if data.is_empty() {
                return Err("empty piece message".to_owned());
            }
            if data.len() > crate::picker::BLOCK_SIZE as usize {
                return Err("piece block too large".to_owned());
            }
            let block = BlockId {
                piece: index,
                begin,
                length: data.len() as u32,
            };
            let _ = events_tx.send(PeerEvent::Block { peer, block, data });
        }
    }
    Ok(())
}

/// 将 peer 的 bitfield 字节转换为按分片索引的布尔位图（多余位忽略）。
pub(super) fn decode_bitfield(bytes: &[u8], piece_count: u32) -> Vec<bool> {
    let count = piece_count as usize;
    let mut pieces = vec![false; count];
    for (index, slot) in pieces.iter_mut().enumerate() {
        let byte_index = index / 8;
        let bit_index = 7 - (index % 8);
        if let Some(byte) = bytes.get(byte_index) {
            *slot = (byte >> bit_index) & 1 == 1;
        }
    }
    pieces
}

/// 将按分片索引的布尔位图编码为 bitfield 字节（MSB 优先）。
pub(super) fn encode_bitfield(bits: &[bool]) -> Vec<u8> {
    let mut out = vec![0u8; bits.len().div_ceil(8)];
    for (index, &bit) in bits.iter().enumerate() {
        if bit {
            out[index / 8] |= 1 << (7 - (index % 8));
        }
    }
    out
}
