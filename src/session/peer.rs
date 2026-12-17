use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::picker::BlockId;
use crate::wire::ext::MAX_EXTENDED_PAYLOAD;
use crate::wire::{Handshake, MAX_MESSAGE_LEN, Message};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 读空闲超时：对端在该时长内未发来任何帧（含 keep-alive）即判定连接死亡。
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// 单次写包超时：对端只收不读导致发送缓冲阻塞时，超时即断开并上报 Disconnected。
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// 空闲 keep-alive 周期，须小于读空闲超时，避免健康空闲连接被对端误判超时。
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(60);
const WRITE_QUEUE: usize = 64;

/// peer 连接的超时参数；生产使用 [`PeerTiming::default`]，测试可注入短超时。
#[derive(Clone, Copy, Debug)]
pub(super) struct PeerTiming {
    pub(super) read_idle: Duration,
    pub(super) write_timeout: Duration,
    pub(super) keepalive_interval: Duration,
}

impl Default for PeerTiming {
    fn default() -> Self {
        Self {
            read_idle: READ_IDLE_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
            keepalive_interval: KEEPALIVE_INTERVAL,
        }
    }
}

/// 编排器发给 peer writer 的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PeerCommand {
    Request(BlockId),
    Unchoke,
    Choke,
    Interested,
    Have(u32),
    Bitfield(Vec<u8>),
    Piece { index: u32, begin: u32, data: Vec<u8> },
    Extended { id: u8, payload: Vec<u8> },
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
    Extended { peer: u64, id: u8, payload: Vec<u8> },
}

impl PeerEvent {
    /// 事件所属的 peer id（所有事件都携带 peer 字段）。
    pub(super) fn peer(&self) -> u64 {
        match self {
            PeerEvent::Bitfield { peer, .. }
            | PeerEvent::Have { peer, .. }
            | PeerEvent::Unchoked { peer }
            | PeerEvent::Choked { peer }
            | PeerEvent::Interested { peer }
            | PeerEvent::NotInterested { peer }
            | PeerEvent::Request { peer, .. }
            | PeerEvent::Block { peer, .. }
            | PeerEvent::Disconnected { peer, .. }
            | PeerEvent::Extended { peer, .. } => *peer,
        }
    }
}

/// 编排器持有的 peer 句柄。
///
/// 数据通道（Request/Piece）有界，用于通过背压限制内存；控制通道（Unchoke/Choke/Have/Bitfield）
/// 无界，确保控制消息不会被丢弃。
pub(super) struct PeerHandle {
    pub(super) cmd_tx: mpsc::Sender<PeerCommand>,
    pub(super) ctrl_tx: mpsc::UnboundedSender<PeerCommand>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn spawn_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
) -> PeerHandle {
    spawn_peer_with_timing(
        peer,
        addr,
        info_hash,
        our_peer_id,
        piece_count,
        events_tx,
        PeerTiming::default(),
    )
}

/// 与 [`spawn_peer`] 相同，但允许注入超时参数（仅测试使用短超时）。
pub(super) fn spawn_peer_with_timing(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    timing: PeerTiming,
) -> PeerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<PeerCommand>(WRITE_QUEUE);
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<PeerCommand>();
    let task = tokio::spawn(async move {
        let reason = run_peer(
            peer,
            addr,
            info_hash,
            our_peer_id,
            piece_count,
            events_tx.clone(),
            cmd_rx,
            ctrl_rx,
            timing,
        )
        .await;
        let _ = events_tx
            .send(PeerEvent::Disconnected { peer, reason })
            .await;
    });
    PeerHandle { cmd_tx, ctrl_tx, task }
}

/// 测试专用：在任意双向字节流（如 `tokio::io::duplex` 内存管道）上启动 peer 任务，
/// 以便确定性地构造写阻塞/读空闲等场景。
#[cfg(test)]
pub(super) fn spawn_peer_on_stream_for_test<S>(
    stream: S,
    peer: u64,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    timing: PeerTiming,
) -> PeerHandle
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (cmd_tx, cmd_rx) = mpsc::channel::<PeerCommand>(WRITE_QUEUE);
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<PeerCommand>();
    let task = tokio::spawn(async move {
        let reason = run_peer_on_stream(
            stream,
            peer,
            info_hash,
            our_peer_id,
            piece_count,
            events_tx.clone(),
            cmd_rx,
            ctrl_rx,
            timing,
        )
        .await;
        let _ = events_tx
            .send(PeerEvent::Disconnected { peer, reason })
            .await;
    });
    PeerHandle { cmd_tx, ctrl_tx, task }
}

async fn run_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    cmd_rx: mpsc::Receiver<PeerCommand>,
    ctrl_rx: mpsc::UnboundedReceiver<PeerCommand>,
    timing: PeerTiming,
) -> String {
    let stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => return format!("connect failed: {err}"),
        Err(_) => return "connect timed out".to_owned(),
    };
    let _ = stream.set_nodelay(true);

    run_peer_on_stream(
        stream,
        peer,
        info_hash,
        our_peer_id,
        piece_count,
        events_tx,
        cmd_rx,
        ctrl_rx,
        timing,
    )
    .await
}

/// 在已建立的双向字节流上运行 peer 协议（握手 + writer/reader 任务）。
///
/// 抽成泛型是为了让测试可用 `tokio::io::duplex` 内存管道确定性地制造“对端只收不读”
/// 的写阻塞，而不必依赖真实 TCP 回环的内核缓冲行为。
async fn run_peer_on_stream<S>(
    mut stream: S,
    peer: u64,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    mut cmd_rx: mpsc::Receiver<PeerCommand>,
    mut ctrl_rx: mpsc::UnboundedReceiver<PeerCommand>,
    timing: PeerTiming,
) -> String
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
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

    let (mut reader, mut writer) = tokio::io::split(stream);
    // writer 因写超时/写错误退出时，通过 oneshot 通知 reader 立即结束，避免 reader
    // 继续等待读空闲超时（对端可能持续发 keep-alive 使读超时永不触发）。
    let (write_error_tx, mut write_error_rx) = tokio::sync::oneshot::channel::<String>();
    let _writer_task = AbortOnDrop(tokio::spawn(async move {
        let mut ctrl_open = true;
        let mut cmd_open = true;
        let mut last_write = Instant::now();
        while ctrl_open || cmd_open {
            // 空闲达到 keep-alive 周期：主动发送 4 字节 keep-alive。
            if last_write.elapsed() >= timing.keepalive_interval {
                let frame = Message::KeepAlive.encode();
                match write_all_timed(&mut writer, &frame, timing.write_timeout).await {
                    Ok(()) => last_write = Instant::now(),
                    Err(reason) => {
                        let _ = write_error_tx.send(reason);
                        break;
                    }
                }
                continue;
            }
            let remaining = timing
                .keepalive_interval
                .saturating_sub(last_write.elapsed());
            let command = tokio::select! {
                biased;
                maybe = ctrl_rx.recv(), if ctrl_open => {
                    if maybe.is_none() {
                        ctrl_open = false;
                    }
                    maybe
                }
                maybe = cmd_rx.recv(), if cmd_open => {
                    if maybe.is_none() {
                        cmd_open = false;
                    }
                    maybe
                }
                _ = tokio::time::sleep(remaining) => None,
                else => None,
            };
            let Some(command) = command else {
                continue;
            };
            let message = match command {
                PeerCommand::Request(block) => Message::Request {
                    index: block.piece,
                    begin: block.begin,
                    length: block.length,
                },
                PeerCommand::Unchoke => Message::Unchoke,
                PeerCommand::Choke => Message::Choke,
                PeerCommand::Interested => Message::Interested,
                PeerCommand::Have(piece) => Message::Have(piece),
                PeerCommand::Bitfield(bytes) => Message::Bitfield(bytes),
                PeerCommand::Piece { index, begin, data } => Message::Piece { index, begin, data },
                PeerCommand::Extended { id, payload } => Message::Extended { id, payload },
            };
            let frame = message.encode();
            match write_all_timed(&mut writer, &frame, timing.write_timeout).await {
                Ok(()) => {
                    last_write = Instant::now();
                }
                Err(reason) => {
                    let _ = write_error_tx.send(reason);
                    break;
                }
            }
        }
    }));

    let reason = loop {
        tokio::select! {
            result = timeout(timing.read_idle, read_frame(&mut reader)) => {
                match result {
                    Ok(Ok(None)) => break "connection closed".to_owned(),
                    Ok(Err(err)) => break err,
                    Ok(Ok(Some(message))) => {
                        if let Err(reason) =
                            handle_message(peer, piece_count, message, &events_tx).await
                        {
                            break reason;
                        }
                    }
                    Err(_) => break "read timed out".to_owned(),
                }
            }
            write_error = &mut write_error_rx => {
                // writer 已因写超时/写错误退出；若 sender 被丢弃（writer 正常结束），
                // 也直接断开，避免连接半开占用 peer 槽。
                break write_error.unwrap_or_else(|_| "peer writer closed".to_owned());
            }
        }
    };
    reason
}

/// 任务句柄的 Drop 守卫：外层 peer 任务被 abort/取消时，确保其派生的 writer 任务
/// 也被 abort，避免 writer 半连接泄漏导致 TCP 连接无法关闭、peer 槽被长期占用。
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 带超时的整帧写入；超时或底层错误均返回可读原因，调用方据此断开并上报。
async fn write_all_timed<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    write_timeout: Duration,
) -> Result<(), String> {
    match timeout(write_timeout, writer.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(format!("write failed: {err}")),
        Err(_) => Err("write timed out".to_owned()),
    }
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<Message>, String> {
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

async fn send_event(
    events_tx: &mpsc::Sender<PeerEvent>,
    event: PeerEvent,
) -> Result<(), String> {
    events_tx
        .send(event)
        .await
        .map_err(|_| "event channel closed".to_owned())
}

async fn handle_message(
    peer: u64,
    piece_count: u32,
    message: Message,
    events_tx: &mpsc::Sender<PeerEvent>,
) -> Result<(), String> {
    match message {
        Message::KeepAlive => {}
        Message::Choke => {
            send_event(events_tx, PeerEvent::Choked { peer }).await?;
        }
        Message::Unchoke => {
            send_event(events_tx, PeerEvent::Unchoked { peer }).await?;
        }
        Message::Interested => {
            send_event(events_tx, PeerEvent::Interested { peer }).await?;
        }
        Message::NotInterested => {
            send_event(events_tx, PeerEvent::NotInterested { peer }).await?;
        }
        Message::Request {
            index,
            begin,
            length,
        } => {
            send_event(
                events_tx,
                PeerEvent::Request {
                    peer,
                    index,
                    begin,
                    length,
                },
            )
            .await?;
        }
        Message::Extended { id, payload } => {
            if payload.len() > MAX_EXTENDED_PAYLOAD {
                return Err("extended message too large".to_owned());
            }
            send_event(events_tx, PeerEvent::Extended { peer, id, payload }).await?;
        }
        Message::Cancel { .. } | Message::Port(_) | Message::Unknown { .. } => {}
        Message::Have(piece) => {
            send_event(events_tx, PeerEvent::Have { peer, piece }).await?;
        }
        Message::Bitfield(bytes) => {
            let pieces = decode_bitfield(&bytes, piece_count);
            send_event(events_tx, PeerEvent::Bitfield { peer, pieces }).await?;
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
            send_event(events_tx, PeerEvent::Block { peer, block, data }).await?;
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
