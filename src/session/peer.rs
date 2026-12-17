use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::picker::BlockId;
use crate::wire::ext::MAX_EXTENDED_PAYLOAD;
use crate::wire::{Handshake, HandshakeFlags, MAX_MESSAGE_LEN, Message};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 读空闲超时：对端在该时长内未发来任何帧（含 keep-alive）即判定连接死亡。
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// 单次写包超时：对端只收不读导致发送缓冲阻塞时，超时即断开并上报 Disconnected。
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// 空闲 keep-alive 周期，须小于读空闲超时，避免健康空闲连接被对端误判超时。
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(60);
const WRITE_QUEUE: usize = 64;

/// 握手角色：主动拨号方（Initiator）或入站接受方（Acceptor）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HandshakeRole {
    /// 主动连接：先写本端握手，再读对端握手。
    Initiator,
    /// 接受连接：先读对端握手并校验，再写本端握手。
    Acceptor,
}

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
    // BEP 6 fast extension（仅在双方协商一致时发送/接受）。
    // Task 1 仅落地协议地基与接收解析，主动调度在后续任务接入，故这些命令暂未构造。
    #[allow(dead_code)]
    AllowedFast(u32),
    #[allow(dead_code)]
    Suggest(u32),
    #[allow(dead_code)]
    Reject { index: u32, begin: u32, length: u32 },
    #[allow(dead_code)]
    HaveAll,
    #[allow(dead_code)]
    HaveNone,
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
    // BEP 6 fast extension 事件。
    HaveAll { peer: u64 },
    HaveNone { peer: u64 },
    // 以下事件在 Task 1 仅接收/记录，payload 字段待后续 fast 调度任务读取。
    Suggest {
        peer: u64,
        #[allow(dead_code)]
        piece: u32,
    },
    AllowedFast {
        peer: u64,
        #[allow(dead_code)]
        piece: u32,
    },
    Rejected {
        peer: u64,
        #[allow(dead_code)]
        index: u32,
        #[allow(dead_code)]
        begin: u32,
        #[allow(dead_code)]
        length: u32,
    },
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
            | PeerEvent::Extended { peer, .. }
            | PeerEvent::HaveAll { peer }
            | PeerEvent::HaveNone { peer }
            | PeerEvent::Suggest { peer, .. }
            | PeerEvent::AllowedFast { peer, .. }
            | PeerEvent::Rejected { peer, .. } => *peer,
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

/// 用任意异步字节流（TCP、MSE 包装流、uTP 流、代理流等）启动一个 peer 任务。
///
/// `role` 决定握手顺序；`expected_info_hash` 用于校验对端握手；`our_flags` 是本端在
/// 保留位中宣告的能力（BEP 5/6/10）。握手完成后进入共用帧循环（默认超时参数）。
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_peer_stream<S>(
    peer: u64,
    remote: SocketAddr,
    stream: S,
    role: HandshakeRole,
    expected_info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    our_flags: HandshakeFlags,
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
) -> PeerHandle
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    spawn_peer_stream_with_timing(
        peer,
        remote,
        stream,
        role,
        expected_info_hash,
        our_peer_id,
        our_flags,
        piece_count,
        events_tx,
        PeerTiming::default(),
    )
}

/// 与 [`spawn_peer_stream`] 相同，但允许注入超时参数（测试可注入短超时）。
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_peer_stream_with_timing<S>(
    peer: u64,
    remote: SocketAddr,
    stream: S,
    role: HandshakeRole,
    expected_info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    our_flags: HandshakeFlags,
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    timing: PeerTiming,
) -> PeerHandle
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (cmd_tx, cmd_rx) = mpsc::channel::<PeerCommand>(WRITE_QUEUE);
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<PeerCommand>();
    let task = tokio::spawn(async move {
        let reason = run_peer_stream(
            peer,
            remote,
            stream,
            role,
            expected_info_hash,
            our_peer_id,
            our_flags,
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
    PeerHandle {
        cmd_tx,
        ctrl_tx,
        task,
    }
}

/// 保留的 TCP 拨号 + Initiator 薄封装：拨号成功后交给共用的 [`run_peer_stream`] 逻辑。
///
/// 生产出站连接统一通过本函数（或直接 [`spawn_peer_stream`]）以 `with_flags` 宣告能力，
/// 不再发送全 0 保留位握手。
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
        let stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => {
                let _ = events_tx
                    .send(PeerEvent::Disconnected {
                        peer,
                        reason: format!("connect failed: {err}"),
                    })
                    .await;
                return;
            }
            Err(_) => {
                let _ = events_tx
                    .send(PeerEvent::Disconnected {
                        peer,
                        reason: "connect timed out".to_owned(),
                    })
                    .await;
                return;
            }
        };
        let _ = stream.set_nodelay(true);
        let reason = run_peer_stream(
            peer,
            addr,
            stream,
            HandshakeRole::Initiator,
            info_hash,
            our_peer_id,
            HandshakeFlags::all(),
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
    spawn_peer_stream_with_timing(
        peer,
        SocketAddr::from(([127, 0, 0, 1], 0)),
        stream,
        HandshakeRole::Initiator,
        info_hash,
        our_peer_id,
        HandshakeFlags::all(),
        piece_count,
        events_tx,
        timing,
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_peer_stream<S>(
    peer: u64,
    remote_addr: SocketAddr,
    mut stream: S,
    role: HandshakeRole,
    expected_info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    our_flags: HandshakeFlags,
    piece_count: u32,
    events_tx: mpsc::Sender<PeerEvent>,
    mut cmd_rx: mpsc::Receiver<PeerCommand>,
    mut ctrl_rx: mpsc::UnboundedReceiver<PeerCommand>,
    timing: PeerTiming,
) -> String
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let our_handshake =
        Handshake::with_flags(expected_info_hash, our_peer_id, our_flags).encode();

    // 握手顺序按角色区分：Initiator 先写后读；Acceptor 先读（校验 info hash）后写。
    let remote_handshake = match role {
        HandshakeRole::Initiator => {
            if let Err(reason) = write_handshake(&mut stream, &our_handshake).await {
                return reason;
            }
            match read_handshake(&mut stream).await {
                Ok(bytes) => bytes,
                Err(reason) => return reason,
            }
        }
        HandshakeRole::Acceptor => {
            let bytes = match read_handshake(&mut stream).await {
                Ok(bytes) => bytes,
                Err(reason) => return reason,
            };
            // 入站：先校验 info hash，不匹配则不写本端握手直接关闭。
            match Handshake::decode(&bytes) {
                Ok(handshake) if handshake.info_hash == expected_info_hash => {}
                Ok(_) => return format!("info hash mismatch from {remote_addr}"),
                Err(err) => return format!("invalid handshake: {err}"),
            }
            if let Err(reason) = write_handshake(&mut stream, &our_handshake).await {
                return reason;
            }
            bytes
        }
    };

    let remote = match Handshake::decode(&remote_handshake) {
        Ok(handshake) => handshake,
        Err(err) => return format!("invalid handshake: {err}"),
    };
    if remote.info_hash != expected_info_hash {
        return format!("info hash mismatch from {remote_addr}");
    }
    if remote.peer_id == our_peer_id {
        return "connected to self".to_owned();
    }

    // BEP 6 fast extension 仅在双方保留位都置位时协商成功。
    let fast_negotiated = our_flags.fast && remote.supports_fast();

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
                PeerCommand::AllowedFast(piece) => Message::AllowedFast(piece),
                PeerCommand::Suggest(piece) => Message::Suggest(piece),
                PeerCommand::Reject {
                    index,
                    begin,
                    length,
                } => Message::Reject {
                    index,
                    begin,
                    length,
                },
                PeerCommand::HaveAll => Message::HaveAll,
                PeerCommand::HaveNone => Message::HaveNone,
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

    // 握手后状态消息（Bitfield/HaveAll/HaveNone）的唯一性与顺序校验。
    let mut state_message: Option<StateKind> = None;
    let mut data_seen = false;
    let reason = loop {
        tokio::select! {
            result = timeout(timing.read_idle, read_frame(&mut reader)) => {
                match result {
                    Ok(Ok(None)) => break "connection closed".to_owned(),
                    Ok(Err(err)) => break err,
                    Ok(Ok(Some(message))) => {
                        if let Err(reason) = handle_message(
                            peer,
                            piece_count,
                            message,
                            fast_negotiated,
                            &mut state_message,
                            &mut data_seen,
                            &events_tx,
                        )
                        .await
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

async fn write_handshake<S: AsyncWrite + Unpin>(
    stream: &mut S,
    handshake: &[u8; 68],
) -> Result<(), String> {
    match timeout(HANDSHAKE_TIMEOUT, stream.write_all(handshake)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(format!("handshake write failed: {err}")),
        Err(_) => Err("handshake write timed out".to_owned()),
    }
}

async fn read_handshake<S: AsyncRead + Unpin>(stream: &mut S) -> Result<[u8; 68], String> {
    let mut buf = [0u8; 68];
    match timeout(HANDSHAKE_TIMEOUT, stream.read_exact(&mut buf)).await {
        Ok(Ok(_)) => Ok(buf),
        Ok(Err(err)) => Err(format!("handshake read failed: {err}")),
        Err(_) => Err("handshake read timed out".to_owned()),
    }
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

/// 握手后首个状态消息的种类（Bitfield / HaveAll / HaveNone 三选一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateKind {
    Bitfield,
    HaveAll,
    HaveNone,
}

#[allow(clippy::too_many_arguments)]
async fn handle_message(
    peer: u64,
    piece_count: u32,
    message: Message,
    fast_negotiated: bool,
    state_message: &mut Option<StateKind>,
    data_seen: &mut bool,
    events_tx: &mpsc::Sender<PeerEvent>,
) -> Result<(), String> {
    match message {
        Message::KeepAlive => {}
        Message::Extended { id, payload } => {
            if payload.len() > MAX_EXTENDED_PAYLOAD {
                return Err("extended message too large".to_owned());
            }
            send_event(events_tx, PeerEvent::Extended { peer, id, payload }).await?;
        }
        // ---- 握手后状态消息 ----
        // HaveAll/HaveNone 必须恰好出现一次且不能与 Bitfield 混用；Bitfield 允许重复
        // 出现（部分对端会以更新形式再次通告位图），作为对端拥有的最新视图处理。
        Message::Bitfield(bytes) => {
            if matches!(state_message, Some(StateKind::HaveAll | StateKind::HaveNone)) {
                return Err(
                    "duplicate or mixed bitfield/have-all/have-none state message".to_owned(),
                );
            }
            *state_message = Some(StateKind::Bitfield);
            let pieces = decode_bitfield(&bytes, piece_count);
            send_event(events_tx, PeerEvent::Bitfield { peer, pieces }).await?;
        }
        Message::HaveAll => {
            if state_message.is_some() {
                return Err(
                    "duplicate or mixed bitfield/have-all/have-none state message".to_owned(),
                );
            }
            if *data_seen {
                return Err("have-all arrived after data messages".to_owned());
            }
            *state_message = Some(StateKind::HaveAll);
            send_event(events_tx, PeerEvent::HaveAll { peer }).await?;
        }
        Message::HaveNone => {
            if state_message.is_some() {
                return Err(
                    "duplicate or mixed bitfield/have-all/have-none state message".to_owned(),
                );
            }
            if *data_seen {
                return Err("have-none arrived after data messages".to_owned());
            }
            *state_message = Some(StateKind::HaveNone);
            send_event(events_tx, PeerEvent::HaveNone { peer }).await?;
        }
        // ---- BEP 6 fast extension：未协商却收到则断开 ----
        Message::Suggest(piece) => {
            if !fast_negotiated {
                return Err("fast extension not negotiated: unexpected suggest".to_owned());
            }
            send_event(events_tx, PeerEvent::Suggest { peer, piece }).await?;
        }
        Message::AllowedFast(piece) => {
            if !fast_negotiated {
                return Err(
                    "fast extension not negotiated: unexpected allowed-fast".to_owned(),
                );
            }
            send_event(events_tx, PeerEvent::AllowedFast { peer, piece }).await?;
        }
        Message::Reject {
            index,
            begin,
            length,
        } => {
            if !fast_negotiated {
                return Err("fast extension not negotiated: unexpected reject".to_owned());
            }
            send_event(
                events_tx,
                PeerEvent::Rejected {
                    peer,
                    index,
                    begin,
                    length,
                },
            )
            .await?;
        }
        // ---- 常规数据/控制消息 ----
        Message::Choke => {
            *data_seen = true;
            send_event(events_tx, PeerEvent::Choked { peer }).await?;
        }
        Message::Unchoke => {
            *data_seen = true;
            send_event(events_tx, PeerEvent::Unchoked { peer }).await?;
        }
        Message::Interested => {
            *data_seen = true;
            send_event(events_tx, PeerEvent::Interested { peer }).await?;
        }
        Message::NotInterested => {
            *data_seen = true;
            send_event(events_tx, PeerEvent::NotInterested { peer }).await?;
        }
        Message::Request {
            index,
            begin,
            length,
        } => {
            *data_seen = true;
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
        Message::Cancel { .. } | Message::Port(_) | Message::Unknown { .. } => {
            *data_seen = true;
        }
        Message::Have(piece) => {
            *data_seen = true;
            send_event(events_tx, PeerEvent::Have { peer, piece }).await?;
        }
        Message::Piece {
            index,
            begin,
            data,
        } => {
            *data_seen = true;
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
