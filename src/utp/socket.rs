//! uTP 套接字、连接状态机与 [`UtpStream`]。
//!
//! 本模块分两层：
//!
//! 1. [`Connection`]：纯协议状态机（不碰 UDP），负责连接 ID、序号/确认、
//!    乱序重组、SACK/重复 ACK 快速重传、RTO 退避、FIN/RESET 与 LEDBAT 联动。
//!    单元测试可直接驱动它。
//! 2. [`UtpSocket`] + 后台 `run_loop`：绑定 UDP，用**单个** `tokio::select!`
//!    同时等待 socket 收包、定时器与应用写通道；每个事件后优先 flush 待发数据，
//!    避免读循环饥饿。
//!
//! 连接 ID 规则（BEP 29 + libtorrent `utp_stream.cpp`）：
//! - 发起方：`recv_id = OsRng 随机`，`send_id = recv_id + 1`；SYN 报文使用
//!   `recv_id`，SYN 之后所有报文使用 `send_id`。
//! - 响应方：收到 SYN 的 `id` 后，`recv_id = id + 1`、`send_id = id`；
//!   回复的 STATE 使用 `send_id`。
//!
//! 序号规则：SYN 占用一个序号（发起方从 1 开始）；每个 ST_DATA 占用一个序号；
//! ST_FIN 占用当前序号（记录为 `eof_pkt`）；纯 ST_STATE 不占用序号。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use rand::TryRngCore;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use super::congestion::{
    Ledbat, CCONTROL_TARGET_US, INITIAL_RTO_MS, MAX_PACKET_SIZE, MAX_RTO_MS, MIN_PACKET_SIZE,
};
use super::packet::{
    build_sack_mask, sack_acked_seq, Extension, PacketType, UtpError, UtpHeader, UtpPacket,
};

/// 发起方连接状态（BEP 29 命名）。
pub const CS_SYN_SENT: u8 = 0;
/// 响应方连接状态（BEP 29 命名）。
pub const CS_SYN_RECV: u8 = 1;
/// 已连接（BEP 29 命名）。
pub const CS_CONNECTED: u8 = 2;

/// SYN 占用的初始序号（BEP 29 图示 `seq_nr = 1`）。
const SYN_SEQ: u16 = 1;
/// 重复 ACK 触发快速重传的阈值（BEP 29：3 个重复 ACK）。
const DUP_ACK_THRESHOLD: u32 = 3;
/// SACK 触发快速重传的阈值（BEP 29：最老未确认包后有 ≥3 个包被 SACK）。
const SACK_THRESHOLD: u32 = 3;
/// 响应方通告的接收窗口（字节）。
const ADVERTISED_WINDOW: u32 = 256 * 1024;
/// 乱序重组缓存上限（字节），超出后丢弃过远的包。
const MAX_RECV_BUFFER_BYTES: usize = 256 * 1024;
/// SYN 最大重传次数，超过后以 [`UtpError::ConnectTimeout`] 失败。
const MAX_SYN_RETRIES: u32 = 5;
/// SACK 掩码最大字节数（受扩展链 256 字节上限约束）。
const MAX_SACK_BYTES: usize = 254;

/// 连接状态（内部枚举，`as_u8` 对应 [`CS_SYN_SENT`] 等常量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    /// 已发送 SYN，等待 SYN-ACK。
    SynSent,
    /// 已收到 SYN，已回复 STATE，等待发起方首个报文。
    SynRecv,
    /// 连接已建立。
    Connected,
    /// 已终止（收到 RESET 或握手超时）。
    Closed,
}

impl ConnState {
    /// 对应的 BEP 29 状态常量值。
    pub fn as_u8(self) -> u8 {
        match self {
            Self::SynSent => CS_SYN_SENT,
            Self::SynRecv => CS_SYN_RECV,
            Self::Connected => CS_CONNECTED,
            Self::Closed => 3,
        }
    }
}

/// 连接表键：对端地址 + 本端接收连接 ID（即入站非 SYN 报文携带的 conn_id）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnKey {
    pub addr: SocketAddr,
    pub recv_id: u16,
}

/// 生成一个 CSPRNG 16 位连接 ID / 初始序号（必须使用 OsRng）。
///
/// rand 0.9 中 [`rand::rngs::OsRng`] 实现的是 fallible [`TryRngCore`]；
/// 这里显式走 OsRng，失败时用单调时钟混合出兜底值（正常不会发生）。
pub(crate) fn random_u16() -> u16 {
    match rand::rngs::OsRng.try_next_u32() {
        Ok(value) => value as u16,
        Err(_) => {
            let t = monotonic_micros();
            ((t ^ (t >> 16) ^ 0x9e37_79b9) & 0xffff) as u16
        }
    }
}

/// 单调时钟微秒（进程启动以来），用于报文时间戳与定时器。
pub(crate) fn monotonic_micros() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    Instant::now().duration_since(*start).as_micros() as u64
}

/// 序号回绕比较：`a <= b`（在半窗口内）。
fn seq_le_wrap(a: u16, b: u16) -> bool {
    (b.wrapping_sub(a) as i16) >= 0
}

/// 序号回绕比较：`a` 严格晚于 `b`（在半窗口内）。
fn seq_after(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

/// 共享给 [`UtpStream`] 的接收状态。
pub(crate) struct ReadState {
    buf: VecDeque<u8>,
    eof: bool,
    reset: Option<UtpError>,
    waker: Option<Waker>,
}

impl ReadState {
    pub(crate) fn new_arc() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            buf: VecDeque::new(),
            eof: false,
            reset: None,
            waker: None,
        }))
    }

    /// 白盒测试用：当前已缓冲字节的副本。
    #[cfg(test)]
    pub(crate) fn buffered_bytes(&self) -> Vec<u8> {
        self.buf.iter().copied().collect()
    }

    /// 白盒测试用：是否已收到 EOF。
    #[cfg(test)]
    pub(crate) fn is_eof(&self) -> bool {
        self.eof
    }
}

/// 锁恢复：即使持锁线程 panic 导致中毒也不影响后续（非测试代码不使用 unwrap）。
fn lock_read(read: &Arc<Mutex<ReadState>>) -> std::sync::MutexGuard<'_, ReadState> {
    read.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 已发送但尚未被累计确认的包。
pub(crate) struct SentPacket {
    pub(crate) seq: u16,
    payload: Vec<u8>,
    sent_at_us: u64,
    pub(crate) send_count: u32,
    acked: bool,
    is_fin: bool,
    fast_retx: bool,
}

impl SentPacket {
    fn data(seq: u16, payload: Vec<u8>, now: u64) -> Self {
        Self {
            seq,
            payload,
            sent_at_us: now,
            send_count: 1,
            acked: false,
            is_fin: false,
            fast_retx: false,
        }
    }

    fn fin(seq: u16, now: u64) -> Self {
        Self {
            seq,
            payload: Vec::new(),
            sent_at_us: now,
            send_count: 1,
            acked: false,
            is_fin: true,
            fast_retx: false,
        }
    }
}

/// 乱序缓存项。
pub(crate) enum RecvItem {
    Data(Vec<u8>),
    Fin,
}

/// 单条 uTP 连接的纯状态机。
///
/// 连接表以 [`ConnKey`]（对端地址 + 本端 recv_id）为键，连接内部不再冗余保存该键。
pub(crate) struct Connection {
    pub(crate) remote: SocketAddr,
    pub(crate) state: ConnState,
    /// 本端接收连接 ID（入站非 SYN 报文必须携带它；连接表键）。
    pub(crate) recv_id: u16,
    /// 本端发送连接 ID（出站报文使用；SYN 除外）。
    pub(crate) send_id: u16,
    /// 下一个待分配的发送序号。
    pub(crate) seq_nr: u16,
    /// 已连续收到的最大序号（本端 ACK 号）。
    pub(crate) ack_nr: u16,
    /// 对端 FIN 的序号（eof_pkt）。
    pub(crate) eof_pkt: Option<u16>,
    pub(crate) recv_buffer: BTreeMap<u16, RecvItem>,
    pub(crate) recv_buffered_bytes: usize,
    /// 已按序重组、待交给应用的字节。
    pub(crate) delivered: VecDeque<u8>,
    /// 已发送未确认包（按序号有序）。
    pub(crate) send_window: VecDeque<SentPacket>,
    /// 应用写入、待切包发送的字节。
    pub(crate) send_buffer: VecDeque<u8>,
    pub(crate) bytes_in_flight: u64,
    pub(crate) fin_queued: bool,
    pub(crate) fin_sent: bool,
    /// 对端已累计确认我方 FIN。生产路径在 ACK 处理中置位；当前仅白盒测试读取，
    /// 保留该协议状态供后续 Session 集成的优雅关闭/连接回收使用。
    #[allow(dead_code)]
    pub(crate) fin_acked: bool,
    pub(crate) dup_ack_count: u32,
    pub(crate) last_ack_nr: u16,
    pub(crate) have_last_ack: bool,
    pub(crate) last_activity_us: u64,
    /// 本端最近一次测得的反向延迟（写入出站 timestamp_difference）。
    pub(crate) reply_micro: u32,
    pub(crate) cwnd: Ledbat,
    pub(crate) remote_wnd: u32,
    pub(crate) syn_retries: u32,
    pub(crate) syn_pending: bool,
    pub(crate) syn_seq_nr: u16,
    /// 握手（SYN / SYN-ACK）重传退避（毫秒），独立于数据 RTO，
    /// 握手超时不得复位数据拥塞窗口与包大小。
    pub(crate) handshake_rto_ms: u64,
    pub(crate) ack_pending: bool,
    pub(crate) sack_pending: bool,
    pub(crate) read_state: Option<Arc<Mutex<ReadState>>>,
    pub(crate) connect_reply: Option<oneshot::Sender<io::Result<UtpStream>>>,
    pub(crate) pending_stream: Option<UtpStream>,
    pub(crate) reset: Option<UtpError>,
}

impl Connection {
    /// 发起方连接：`recv_id` 随机，`send_id = recv_id + 1`，SYN 序号为 1。
    pub(crate) fn new_initiator(
        remote: SocketAddr,
        recv_id: u16,
        now: u64,
        cwnd_bytes: f64,
    ) -> Self {
        Self {
            remote,
            state: ConnState::SynSent,
            recv_id,
            send_id: recv_id.wrapping_add(1),
            seq_nr: SYN_SEQ.wrapping_add(1),
            ack_nr: 0,
            eof_pkt: None,
            recv_buffer: BTreeMap::new(),
            recv_buffered_bytes: 0,
            delivered: VecDeque::new(),
            send_window: VecDeque::new(),
            send_buffer: VecDeque::new(),
            bytes_in_flight: 0,
            fin_queued: false,
            fin_sent: false,
            fin_acked: false,
            dup_ack_count: 0,
            last_ack_nr: 0,
            have_last_ack: false,
            last_activity_us: now,
            reply_micro: 0,
            cwnd: Ledbat::with_initial_window(cwnd_bytes, MAX_PACKET_SIZE),
            remote_wnd: 0,
            syn_retries: 0,
            syn_pending: true,
            syn_seq_nr: SYN_SEQ,
            handshake_rto_ms: INITIAL_RTO_MS,
            ack_pending: false,
            sack_pending: false,
            read_state: None,
            connect_reply: None,
            pending_stream: None,
            reset: None,
        }
    }

    /// 响应方连接：由收到的 SYN（`syn_id`、`syn_seq`）创建。
    pub(crate) fn new_responder(
        remote: SocketAddr,
        syn_id: u16,
        syn_seq: u16,
        now: u64,
        cwnd_bytes: f64,
    ) -> Self {
        let recv_id = syn_id.wrapping_add(1);
        let send_id = syn_id;
        Self {
            remote,
            state: ConnState::SynRecv,
            recv_id,
            send_id,
            // 响应方初始发送序号随机（BEP 29 图示 `c.seq_nr = rand()`）。
            seq_nr: random_u16(),
            ack_nr: syn_seq,
            eof_pkt: None,
            recv_buffer: BTreeMap::new(),
            recv_buffered_bytes: 0,
            delivered: VecDeque::new(),
            send_window: VecDeque::new(),
            send_buffer: VecDeque::new(),
            bytes_in_flight: 0,
            fin_queued: false,
            fin_sent: false,
            fin_acked: false,
            dup_ack_count: 0,
            last_ack_nr: syn_seq,
            have_last_ack: true,
            last_activity_us: now,
            reply_micro: 0,
            cwnd: Ledbat::with_initial_window(cwnd_bytes, MAX_PACKET_SIZE),
            remote_wnd: 0,
            syn_retries: 0,
            syn_pending: false,
            syn_seq_nr: syn_seq,
            handshake_rto_ms: INITIAL_RTO_MS,
            // 立即发送 SYN-ACK（ST_STATE）。
            ack_pending: true,
            sack_pending: false,
            read_state: None,
            connect_reply: None,
            pending_stream: None,
            reset: None,
        }
    }

    /// 对端是否已累计确认我方 FIN（白盒测试读取；该状态也供后续 Session 集成的
    /// 优雅关闭/连接回收使用）。
    #[cfg(test)]
    pub(crate) fn is_fin_acked(&self) -> bool {
        self.fin_acked
    }

    /// 对端通告的接收窗口（字节）。
    fn advertised_window(&self) -> u32 {
        let used = self.recv_buffered_bytes as u32;
        ADVERTISED_WINDOW.saturating_sub(used)
    }

    /// 构造一个出站报文（自动填充时间戳、ACK 号、通告窗口与可选 SACK）。
    fn make_packet(
        &self,
        type_: PacketType,
        seq: u16,
        payload: Vec<u8>,
        now: u64,
        include_sack: bool,
    ) -> UtpPacket {
        let mut header = UtpHeader::new(type_, self.send_id);
        header.timestamp_microseconds = now as u32;
        header.timestamp_difference_microseconds = self.reply_micro;
        header.wnd_size = self.advertised_window();
        header.seq_nr = seq;
        header.ack_nr = self.ack_nr;
        let mut pkt = UtpPacket {
            header,
            extensions: Vec::new(),
            payload,
        };
        if include_sack && self.sack_pending {
            let seqs = self.recv_buffer.keys().copied().collect::<Vec<_>>();
            let mask = build_sack_mask(self.ack_nr, seqs, MAX_SACK_BYTES);
            if !mask.is_empty() {
                pkt.extensions
                    .push(Extension::SelectiveAck { mask });
            }
        }
        pkt
    }

    /// 构造一个针对未知连接的 RESET（连接 ID 回显入站报文）。
    pub(crate) fn make_unknown_reset(pkt: &UtpPacket, now: u64) -> UtpPacket {
        let mut header = UtpHeader::new(PacketType::Reset, pkt.header.connection_id);
        header.timestamp_microseconds = now as u32;
        header.wnd_size = 0;
        header.seq_nr = random_u16();
        header.ack_nr = pkt.header.ack_nr;
        UtpPacket::new(header)
    }

    fn make_reset(&self, ack_nr: u16, now: u64) -> UtpPacket {
        let mut header = UtpHeader::new(PacketType::Reset, self.send_id);
        header.timestamp_microseconds = now as u32;
        header.timestamp_difference_microseconds = self.reply_micro;
        header.wnd_size = 0;
        header.seq_nr = random_u16();
        header.ack_nr = ack_nr;
        UtpPacket::new(header)
    }

    /// 记录延迟样本并驱动 LEDBAT 窗口与包大小自适应。
    fn record_delay(&mut self, pkt: &UtpPacket, now: u64) {
        let sample = pkt.header.timestamp_difference_microseconds;
        if sample == 0 {
            return;
        }
        self.cwnd
            .record_delay_sample(sample, now, self.bytes_in_flight);
        if self.cwnd.our_delay_us() < CCONTROL_TARGET_US as i64 {
            self.cwnd.grow_packet_size();
        } else {
            self.cwnd.shrink_packet_size();
        }
    }

    /// 处理入站报文，返回需要立即发送的报文（RESET / 快速重传）。
    /// 常规 ACK/DATA/FIN 的应答由随后的 [`Connection::poll_transmit`] 统一发出。
    pub(crate) fn handle_packet(&mut self, pkt: &UtpPacket, now: u64) -> Vec<UtpPacket> {
        let mut out = Vec::new();
        self.last_activity_us = now;

        // 计算本端反向延迟测量：当前时钟 - 对端发送时间戳（u32 回绕安全）。
        if pkt.header.timestamp_microseconds != 0 {
            self.reply_micro = (now as u32).wrapping_sub(pkt.header.timestamp_microseconds);
        }
        self.remote_wnd = pkt.header.wnd_size;
        self.record_delay(pkt, now);

        let Some(packet_type) = pkt.packet_type() else {
            return out;
        };

        // ST_RESET：立即终止。
        if packet_type == PacketType::Reset {
            self.state = ConnState::Closed;
            self.reset = Some(UtpError::Reset);
            return out;
        }

        // 非 SYN 报文的连接 ID 必须匹配本端 recv_id。
        if packet_type != PacketType::Syn && pkt.header.connection_id != self.recv_id {
            out.push(self.make_reset(pkt.header.ack_nr, now));
            return out;
        }

        match self.state {
            ConnState::SynSent => self.handle_syn_sent(pkt, packet_type, now, &mut out),
            ConnState::SynRecv => {
                if packet_type == PacketType::Syn {
                    // 重传的 SYN：重新发送 SYN-ACK。
                    self.ack_pending = true;
                    return out;
                }
                // 发起方首个非 SYN 报文到达，连接建立。
                self.state = ConnState::Connected;
                self.handle_established(pkt, packet_type, now, &mut out);
            }
            ConnState::Connected => {
                self.handle_established(pkt, packet_type, now, &mut out);
            }
            ConnState::Closed => {}
        }
        out
    }

    fn handle_syn_sent(
        &mut self,
        pkt: &UtpPacket,
        packet_type: PacketType,
        now: u64,
        out: &mut Vec<UtpPacket>,
    ) {
        match packet_type {
            PacketType::State => {
                // SYN-ACK 必须确认我们的 SYN 序号。
                if pkt.header.ack_nr != self.syn_seq_nr {
                    return;
                }
                self.state = ConnState::Connected;
                // STATE 不占用序号：其 seq 是对端初始发送序号 R，
                // 首个 DATA 序号为 R，故本端接收窗口初始化为 R-1。
                self.ack_nr = pkt.header.seq_nr.wrapping_sub(1);
                self.ack_pending = true;
                self.deliver_connect();
                self.process_peer_ack(pkt, now, out);
            }
            PacketType::Data => {
                // 容错：个别实现可能在 SYN-ACK 中直接携带数据。
                self.state = ConnState::Connected;
                self.ack_nr = pkt.header.seq_nr.wrapping_sub(1);
                self.ack_pending = true;
                self.deliver_connect();
                self.handle_established(pkt, packet_type, now, out);
            }
            _ => {}
        }
    }

    fn deliver_connect(&mut self) {
        if let (Some(tx), Some(stream)) = (self.connect_reply.take(), self.pending_stream.take()) {
            let _ = tx.send(Ok(stream));
        }
    }

    fn handle_established(
        &mut self,
        pkt: &UtpPacket,
        packet_type: PacketType,
        now: u64,
        out: &mut Vec<UtpPacket>,
    ) {
        // 先处理对端对我方发送数据的确认（含 SACK / 快速重传）。
        self.process_peer_ack(pkt, now, out);
        match packet_type {
            PacketType::Data => self.receive_data(pkt),
            PacketType::Fin => self.receive_fin(pkt),
            PacketType::State | PacketType::Syn | PacketType::Reset => {}
        }
    }

    /// 处理对端累计 ACK 与 SACK，更新发送窗口并触发快速重传。
    fn process_peer_ack(&mut self, pkt: &UtpPacket, now: u64, out: &mut Vec<UtpPacket>) {
        let ack = pkt.header.ack_nr;
        let advanced = !self.have_last_ack || ack != self.last_ack_nr;

        // 累计 ACK：移除所有 seq <= ack 的包。
        let mut freed_bytes = 0u64;
        let mut rtt_samples = Vec::new();
        let mut fin_acked_now = false;
        self.send_window.retain(|sp| {
            if seq_le_wrap(sp.seq, ack) {
                if !sp.acked {
                    freed_bytes = freed_bytes.saturating_add(sp.payload.len() as u64);
                    if sp.send_count == 1 {
                        rtt_samples.push(now.saturating_sub(sp.sent_at_us) as f64 / 1000.0);
                    }
                    if sp.is_fin {
                        fin_acked_now = true;
                    }
                }
                false
            } else {
                true
            }
        });
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(freed_bytes);
        if fin_acked_now {
            self.fin_acked = true;
        }
        for rtt in rtt_samples {
            self.cwnd.update_rtt(rtt);
        }

        // SACK：标记被选择性确认的包（保留在窗口中，直到累计 ACK 移除）。
        if let Some(mask) = pkt.sack_mask() {
            let mut sack_count = 0u32;
            for seq in sack_acked_seq(ack, mask) {
                for sp in self.send_window.iter_mut() {
                    if sp.seq == seq && !sp.acked {
                        sp.acked = true;
                        sack_count = sack_count.saturating_add(1);
                        self.bytes_in_flight =
                            self.bytes_in_flight.saturating_sub(sp.payload.len() as u64);
                        if sp.send_count == 1 {
                            let rtt = now.saturating_sub(sp.sent_at_us) as f64 / 1000.0;
                            self.cwnd.update_rtt(rtt);
                        }
                        break;
                    }
                }
            }
            if sack_count > 0 {
                // BEP 29：每个被 SACK 确认的包计为一个重复 ACK。
                self.dup_ack_count = self.dup_ack_count.saturating_add(sack_count);
            }
        }

        // 重复 ACK 计数。
        if advanced {
            self.dup_ack_count = 0;
        } else if !self.send_window.is_empty() {
            self.dup_ack_count = self.dup_ack_count.saturating_add(1);
        }
        self.last_ack_nr = ack;
        self.have_last_ack = true;

        self.detect_fast_retransmit(now, out);
    }

    /// 快速重传判定：SACK 阈值与 3 个重复 ACK。
    fn detect_fast_retransmit(&mut self, now: u64, out: &mut Vec<UtpPacket>) {
        // (b) SACK：某个未确认包之后有 ≥3 个包已被 SACK 确认。
        let n = self.send_window.len();
        for i in 0..n {
            if self.send_window[i].acked || self.send_window[i].fast_retx {
                continue;
            }
            let p_seq = self.send_window[i].seq;
            let mut acked_after = 0u32;
            for j in (i + 1)..n {
                if self.send_window[j].acked && seq_after(self.send_window[j].seq, p_seq) {
                    acked_after = acked_after.saturating_add(1);
                }
            }
            if acked_after >= SACK_THRESHOLD {
                if let Some(pkt) = self.retransmit_index(i, now) {
                    out.push(pkt);
                    self.cwnd.on_packet_loss();
                }
                break;
            }
        }

        // (a) 3 个重复 ACK：重传最老的未确认包。
        if self.dup_ack_count >= DUP_ACK_THRESHOLD {
            if let Some(idx) = self
                .send_window
                .iter()
                .position(|sp| !sp.acked && !sp.fast_retx)
            {
                if let Some(pkt) = self.retransmit_index(idx, now) {
                    out.push(pkt);
                    self.cwnd.on_packet_loss();
                }
            }
            self.dup_ack_count = 0;
        }
    }

    /// 重传发送窗口中指定位置的包（不改变序号）。
    fn retransmit_index(&mut self, idx: usize, now: u64) -> Option<UtpPacket> {
        let (seq, payload, is_fin) = {
            let sp = self.send_window.get_mut(idx)?;
            if sp.acked {
                return None;
            }
            sp.send_count = sp.send_count.saturating_add(1);
            sp.sent_at_us = now;
            sp.fast_retx = true;
            (sp.seq, sp.payload.clone(), sp.is_fin)
        };
        let packet_type = if is_fin {
            PacketType::Fin
        } else {
            PacketType::Data
        };
        Some(self.make_packet(packet_type, seq, payload, now, false))
    }

    fn receive_data(&mut self, pkt: &UtpPacket) {
        let seq = pkt.header.seq_nr;
        let payload = pkt.payload.clone();

        // 重复/过期序号：不重复交付，仅触发 ACK。
        if seq_le_wrap(seq, self.ack_nr) {
            self.ack_pending = true;
            return;
        }

        if seq == self.ack_nr.wrapping_add(1) {
            // 按序到达：交付并排空连续的乱序缓存。
            self.delivered.extend(payload);
            self.ack_nr = seq;
            self.advance_reorder();
        } else if !self.recv_buffer.contains_key(&seq) {
            // 乱序：缓存并请求 SACK。
            self.recv_buffer
                .insert(seq, RecvItem::Data(payload.clone()));
            self.recv_buffered_bytes =
                self.recv_buffered_bytes.saturating_add(payload.len());
            if self.recv_buffered_bytes > MAX_RECV_BUFFER_BYTES {
                // 超出重组缓存：丢弃最老的乱序包以避免内存膨胀（不 panic）。
                if let Some((oldest, _)) = self.recv_buffer.iter().next() {
                    let oldest = *oldest;
                    if let Some(RecvItem::Data(data)) = self.recv_buffer.remove(&oldest) {
                        self.recv_buffered_bytes =
                            self.recv_buffered_bytes.saturating_sub(data.len());
                    }
                }
            }
            self.sack_pending = true;
        }
        self.ack_pending = true;
    }

    fn receive_fin(&mut self, pkt: &UtpPacket) {
        let seq = pkt.header.seq_nr;
        if self.eof_pkt.is_none() {
            self.eof_pkt = Some(seq);
        }
        if seq_le_wrap(seq, self.ack_nr) {
            self.ack_pending = true;
            return;
        }
        if !self.recv_buffer.contains_key(&seq) {
            self.recv_buffer.insert(seq, RecvItem::Fin);
        }
        if seq == self.ack_nr.wrapping_add(1) {
            self.advance_reorder();
        } else {
            self.sack_pending = true;
        }
        self.ack_pending = true;
    }

    /// 推进连续序号：把乱序缓存中 `ack_nr+1, ack_nr+2, ...` 的包依次交付。
    fn advance_reorder(&mut self) {
        loop {
            let next = self.ack_nr.wrapping_add(1);
            match self.recv_buffer.remove(&next) {
                Some(RecvItem::Data(data)) => {
                    let data_len = data.len();
                    self.delivered.extend(data);
                    self.recv_buffered_bytes =
                        self.recv_buffered_bytes.saturating_sub(data_len);
                    self.ack_nr = next;
                }
                Some(RecvItem::Fin) => {
                    self.ack_nr = next;
                    self.eof_pkt = Some(next);
                    break;
                }
                None => break,
            }
        }
    }

    /// 把已重组字节与 EOF/RESET 状态同步到 [`UtpStream`] 的共享接收缓冲并唤醒。
    pub(crate) fn drain_to_reader(&mut self) {
        let Some(read) = &self.read_state else {
            return;
        };
        let mut guard = lock_read(read);
        if !self.delivered.is_empty() {
            guard.buf.extend(self.delivered.drain(..));
        }
        if let Some(eof) = self.eof_pkt {
            if self.ack_nr == eof && self.recv_buffer.is_empty() {
                guard.eof = true;
            }
        }
        if let Some(err) = self.reset.take() {
            guard.reset = Some(err);
        }
        if let Some(waker) = guard.waker.take() {
            waker.wake();
        }
    }

    /// 计算下一次超时时刻（monotonic 微秒）；无在途包时返回 `None`。
    pub(crate) fn deadline_us(&self) -> Option<u64> {
        match self.state {
            // 握手阶段使用独立的握手退避定时器（不依赖数据 RTO/窗口）。
            ConnState::SynSent | ConnState::SynRecv => Some(
                self.last_activity_us
                    .saturating_add(self.handshake_rto_ms.saturating_mul(1000)),
            ),
            ConnState::Connected => {
                let rto_us = self.cwnd.rto_ms().saturating_mul(1000);
                self.send_window
                    .iter()
                    .find(|sp| !sp.acked)
                    .map(|sp| sp.sent_at_us.saturating_add(rto_us))
            }
            ConnState::Closed => None,
        }
    }

    /// 超时处理。
    ///
    /// - 握手阶段（SYN_SENT / SYN_RECV）：仅做握手重传与独立退避，**不**复位
    ///   数据拥塞窗口/包大小（握手丢包不等于数据丢包，避免污染后续传输）。
    /// - 已连接：重传最老未确认包，并按 BEP 29 把窗口/包大小降到最小、RTO 翻倍。
    pub(crate) fn handle_timeout(&mut self, now: u64) -> Vec<UtpPacket> {
        let mut out = Vec::new();
        match self.state {
            ConnState::SynSent => {
                self.syn_retries = self.syn_retries.saturating_add(1);
                if self.syn_retries > MAX_SYN_RETRIES {
                    self.state = ConnState::Closed;
                    self.reset = Some(UtpError::ConnectTimeout);
                    if let Some(tx) = self.connect_reply.take() {
                        let _ = tx.send(Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            UtpError::ConnectTimeout,
                        )));
                    }
                    self.pending_stream = None;
                    self.drain_to_reader();
                    return out;
                }
                let mut syn = self.make_packet(PacketType::Syn, SYN_SEQ, Vec::new(), now, false);
                // SYN 必须使用发起方 recv_id（随机 ID），而非 send_id。
                syn.header.connection_id = self.recv_id;
                out.push(syn);
                self.last_activity_us = now;
                self.handshake_rto_ms = self
                    .handshake_rto_ms
                    .saturating_mul(2)
                    .min(MAX_RTO_MS);
            }
            ConnState::SynRecv => {
                // 重传 SYN-ACK（ST_STATE）：置位 ack_pending，由随后的
                // poll_transmit 统一发出（SynRecv 不发送数据）。
                self.ack_pending = true;
                self.last_activity_us = now;
                self.handshake_rto_ms = self
                    .handshake_rto_ms
                    .saturating_mul(2)
                    .min(MAX_RTO_MS);
            }
            ConnState::Connected => {
                if let Some(idx) = self.send_window.iter().position(|sp| !sp.acked) {
                    if let Some(pkt) = self.retransmit_index(idx, now) {
                        out.push(pkt);
                    }
                }
                self.cwnd.on_timeout();
                self.last_activity_us = now;
            }
            ConnState::Closed => {}
        }
        out
    }

    /// 发送引擎：切包发送新数据、发送 FIN、发送纯 ACK/SACK。
    pub(crate) fn poll_transmit(&mut self, now: u64) -> Vec<UtpPacket> {
        let mut out = Vec::new();
        if self.state == ConnState::Closed {
            return out;
        }

        // SYN 初始发送。
        if self.state == ConnState::SynSent {
            if self.syn_pending {
                let mut syn = self.make_packet(PacketType::Syn, SYN_SEQ, Vec::new(), now, false);
                syn.header.connection_id = self.recv_id;
                out.push(syn);
                self.syn_pending = false;
                self.last_activity_us = now;
            }
            return out;
        }

        // SynRecv 只允许发送 SYN-ACK（STATE），不发送数据。
        let can_send_data = self.state == ConnState::Connected;

        if can_send_data {
            let mss = self.cwnd.packet_size() as usize;
            while !self.send_buffer.is_empty() {
                let available =
                    self.cwnd
                        .available_bytes(self.bytes_in_flight, self.remote_wnd) as usize;
                if available < MIN_PACKET_SIZE as usize {
                    break;
                }
                let take = available.min(mss).min(self.send_buffer.len());
                if take == 0 {
                    break;
                }
                let payload: Vec<u8> = self.send_buffer.drain(..take).collect();
                let seq = self.seq_nr;
                self.seq_nr = self.seq_nr.wrapping_add(1);
                self.bytes_in_flight = self.bytes_in_flight.saturating_add(payload.len() as u64);
                self.send_window
                    .push_back(SentPacket::data(seq, payload.clone(), now));
                let pkt = self.make_packet(PacketType::Data, seq, payload, now, true);
                out.push(pkt);
                self.sack_pending = false;
                self.ack_pending = false;
                self.last_activity_us = now;
            }

            // FIN：所有数据已切包后发送，占用当前序号（不递增）。
            if self.fin_queued && !self.fin_sent && self.send_buffer.is_empty() {
                let seq = self.seq_nr;
                self.fin_sent = true;
                self.send_window.push_back(SentPacket::fin(seq, now));
                let pkt = self.make_packet(PacketType::Fin, seq, Vec::new(), now, true);
                out.push(pkt);
                self.sack_pending = false;
                self.ack_pending = false;
                self.last_activity_us = now;
            }
        }

        // 纯 ACK / SACK（SynRecv 的 SYN-ACK 也走这里）。
        if self.ack_pending || self.sack_pending {
            let pkt = self.make_packet(PacketType::State, self.seq_nr, Vec::new(), now, true);
            out.push(pkt);
            self.ack_pending = false;
            self.sack_pending = false;
            self.last_activity_us = now;
        }

        out
    }

    /// 应用写入数据（追加到发送缓冲，由 poll_transmit 切包）。
    pub(crate) fn enqueue_write(&mut self, data: &[u8]) {
        self.send_buffer.extend(data.iter().copied());
    }

    /// 应用请求关闭写方向（排队 FIN）。
    pub(crate) fn request_fin(&mut self) {
        self.fin_queued = true;
    }
}

/// 应用层读写句柄，实现 [`AsyncRead`] + [`AsyncWrite`] + [`Send`] + [`Unpin`]。
pub struct UtpStream {
    key: ConnKey,
    cmd_tx: UnboundedSender<SocketCmd>,
    read: Arc<Mutex<ReadState>>,
}

impl UtpStream {
    fn new(
        key: ConnKey,
        cmd_tx: UnboundedSender<SocketCmd>,
        read: Arc<Mutex<ReadState>>,
    ) -> Self {
        Self { key, cmd_tx, read }
    }
}

impl Unpin for UtpStream {}

impl AsyncRead for UtpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut guard = lock_read(&self.read);
        if let Some(err) = guard.reset.take() {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, err)));
        }
        if !guard.buf.is_empty() {
            let n = buf.remaining().min(guard.buf.len());
            let data: Vec<u8> = guard.buf.drain(..n).collect();
            buf.put_slice(&data);
            return Poll::Ready(Ok(()));
        }
        if guard.eof {
            return Poll::Ready(Ok(()));
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl AsyncWrite for UtpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // 命令通道为 unbounded：写入立即入队，实际发送由循环按窗口调度，
        // 背压体现在连接的发送窗口与 send_buffer 上。
        match self.cmd_tx.send(SocketCmd::Write {
            key: self.key,
            data: buf.to_vec(),
        }) {
            Ok(()) => Poll::Ready(Ok(buf.len())),
            Err(_) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "uTP socket loop closed",
            ))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // 数据已进入循环的发送缓冲，无需额外 flush。
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let _ = self.cmd_tx.send(SocketCmd::Close { key: self.key });
        Poll::Ready(Ok(()))
    }
}

impl Drop for UtpStream {
    fn drop(&mut self) {
        // 尽力通知循环发送 FIN；通道已关闭时忽略。
        let _ = self.cmd_tx.send(SocketCmd::Close { key: self.key });
    }
}

/// 循环内部命令。
pub(crate) enum SocketCmd {
    Connect {
        addr: SocketAddr,
        reply: oneshot::Sender<io::Result<UtpStream>>,
    },
    Write {
        key: ConnKey,
        data: Vec<u8>,
    },
    Close {
        key: ConnKey,
    },
}

/// 一个绑定本地 UDP 端口、可承载多条 uTP 连接的套接字。
pub struct UtpSocket {
    udp: Arc<UdpSocket>,
    cmd_tx: UnboundedSender<SocketCmd>,
    accept_rx: tokio::sync::Mutex<UnboundedReceiver<UtpStream>>,
    local_addr: SocketAddr,
    /// 测试注入：出站数据报丢弃率（千分比）。运行循环持有同名 Arc，
    /// 此处仅为测试 setter 提供写入入口，故只在测试构建保留。
    #[cfg(test)]
    drop_permille: Arc<AtomicU32>,
    /// 测试注入：新连接初始拥塞窗口（字节），同上仅测试构建保留。
    #[cfg(test)]
    initial_cwnd: Arc<AtomicU64>,
}

impl UtpSocket {
    /// 绑定到指定地址（`127.0.0.1:0` 表示由系统分配端口）并启动收发循环。
    pub async fn bind(addr: impl tokio::net::ToSocketAddrs) -> io::Result<Arc<Self>> {
        let udp = UdpSocket::bind(addr).await?;
        let local_addr = udp.local_addr()?;
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (accept_tx, accept_rx) = tokio::sync::mpsc::unbounded_channel();
        let drop_permille = Arc::new(AtomicU32::new(0));
        let initial_cwnd = Arc::new(AtomicU64::new(
            super::congestion::INITIAL_CWND_BYTES as u64,
        ));

        let socket = Arc::new(Self {
            udp: Arc::new(udp),
            cmd_tx,
            accept_rx: tokio::sync::Mutex::new(accept_rx),
            local_addr,
            #[cfg(test)]
            drop_permille: drop_permille.clone(),
            #[cfg(test)]
            initial_cwnd: initial_cwnd.clone(),
        });

        tokio::spawn(run_loop(
            socket.udp.clone(),
            socket.cmd_tx.clone(),
            cmd_rx,
            accept_tx,
            drop_permille,
            initial_cwnd,
        ));

        Ok(socket)
    }

    /// 本地绑定地址。
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// 主动连接对端，握手完成后返回 [`UtpStream`]。
    pub async fn connect(&self, addr: SocketAddr) -> io::Result<UtpStream> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx.send(SocketCmd::Connect { addr, reply: tx }).map_err(|_| {
            io::Error::new(io::ErrorKind::BrokenPipe, "uTP socket loop closed")
        })?;
        match rx.await {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "uTP connect cancelled",
            )),
        }
    }

    /// 接受一条入站连接（收到 SYN 后即返回流）。
    pub async fn accept(&self) -> io::Result<UtpStream> {
        let mut rx = self.accept_rx.lock().await;
        rx.recv().await.ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "uTP accept channel closed")
        })
    }

    /// 测试钩子：设置出站数据报丢弃率（千分比，0..=1000），用于注入丢包。
    #[cfg(test)]
    #[doc(hidden)]
    pub(crate) fn set_drop_permille(&self, permille: u32) {
        self.drop_permille
            .store(permille.min(1000), Ordering::Relaxed);
    }

    /// 测试钩子：设置新连接的初始拥塞窗口（字节）。
    #[cfg(test)]
    #[doc(hidden)]
    pub(crate) fn set_initial_cwnd_bytes(&self, bytes: u64) {
        self.initial_cwnd.store(bytes, Ordering::Relaxed);
    }
}

/// 确定性伪随机丢包判定（测试注入用）。
fn should_drop(drop_permille: &AtomicU32) -> bool {
    let p = drop_permille.load(Ordering::Relaxed);
    if p == 0 {
        return false;
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut x = n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    (x % 1000) < p as u64
}

/// 发送一个已编码报文（经过丢包钩子）。
async fn send_packet(
    udp: &UdpSocket,
    pkt: &UtpPacket,
    addr: SocketAddr,
    drop_permille: &AtomicU32,
) {
    let Ok(bytes) = pkt.encode() else {
        return;
    };
    if should_drop(drop_permille) {
        return;
    }
    let _ = udp.send_to(&bytes, addr).await;
}

/// 单个 UDP 收发循环：socket recv + 定时器 + 应用写通道，全部由一个 select! 驱动。
async fn run_loop(
    udp: Arc<UdpSocket>,
    cmd_tx: UnboundedSender<SocketCmd>,
    mut cmd_rx: UnboundedReceiver<SocketCmd>,
    accept_tx: UnboundedSender<UtpStream>,
    drop_permille: Arc<AtomicU32>,
    initial_cwnd: Arc<AtomicU64>,
) {
    let mut conns: HashMap<ConnKey, Connection> = HashMap::new();
    let mut recv_buf = vec![0u8; 65535];

    loop {
        let now = monotonic_micros();

        // 1) 优先非阻塞排空应用写/控制命令。
        while let Ok(cmd) = cmd_rx.try_recv() {
            handle_cmd(
                cmd,
                &mut conns,
                &cmd_tx,
                &udp,
                &drop_permille,
                &initial_cwnd,
                now,
            )
            .await;
        }

        // 2) 优先发送：窗口允许时把所有连接的待发数据/ACK/重传发出。
        flush_all(&mut conns, &udp, &drop_permille, now).await;

        // 3) 计算最早定时器并进入单个 select! 等待事件。
        let deadline = earliest_deadline(&conns);
        let sleep_duration = match deadline {
            Some(d) => Duration::from_micros(d.saturating_sub(now)),
            None => Duration::from_secs(3600),
        };

        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        handle_cmd(
                            cmd,
                            &mut conns,
                            &cmd_tx,
                            &udp,
                            &drop_permille,
                            &initial_cwnd,
                            monotonic_micros(),
                        )
                        .await;
                    }
                    None => break,
                }
            }
            recv = udp.recv_from(&mut recv_buf) => {
                match recv {
                    Ok((n, src)) => {
                        handle_udp(
                            &recv_buf[..n],
                            src,
                            &mut conns,
                            &cmd_tx,
                            &accept_tx,
                            &udp,
                            &drop_permille,
                            &initial_cwnd,
                            monotonic_micros(),
                        )
                        .await;
                    }
                    Err(_) => {
                        // 瞬时 UDP 错误（如 ICMP 端口不可达）不终止循环。
                    }
                }
            }
            _ = tokio::time::sleep(sleep_duration) => {
                handle_timeouts(&mut conns, &udp, &drop_permille, monotonic_micros()).await;
            }
        }
    }
}

/// 处理一条应用命令。
async fn handle_cmd(
    cmd: SocketCmd,
    conns: &mut HashMap<ConnKey, Connection>,
    cmd_tx: &UnboundedSender<SocketCmd>,
    udp: &UdpSocket,
    drop_permille: &AtomicU32,
    initial_cwnd: &AtomicU64,
    now: u64,
) {
    match cmd {
        SocketCmd::Connect { addr, reply } => {
            // 生成不冲突的随机 recv_id。
            let mut recv_id = random_u16();
            for _ in 0..16 {
                if !conns.contains_key(&ConnKey { addr, recv_id }) {
                    break;
                }
                recv_id = random_u16();
            }
            let key = ConnKey { addr, recv_id };
            let read = ReadState::new_arc();
            let mut conn = Connection::new_initiator(
                addr,
                recv_id,
                now,
                initial_cwnd.load(Ordering::Relaxed) as f64,
            );
            conn.read_state = Some(read.clone());
            let stream = UtpStream::new(key, cmd_tx.clone(), read);
            conn.connect_reply = Some(reply);
            conn.pending_stream = Some(stream);
            conns.insert(key, conn);
        }
        SocketCmd::Write { key, data } => {
            if let Some(conn) = conns.get_mut(&key) {
                conn.enqueue_write(&data);
            }
        }
        SocketCmd::Close { key } => {
            if let Some(conn) = conns.get_mut(&key) {
                conn.request_fin();
            }
        }
    }
    // 命令处理后立即尝试发送（尤其 Connect 的 SYN）。
    flush_all(conns, udp, drop_permille, now).await;
}

/// 处理一个入站 UDP 数据报。
async fn handle_udp(
    data: &[u8],
    src: SocketAddr,
    conns: &mut HashMap<ConnKey, Connection>,
    cmd_tx: &UnboundedSender<SocketCmd>,
    accept_tx: &UnboundedSender<UtpStream>,
    udp: &UdpSocket,
    drop_permille: &AtomicU32,
    initial_cwnd: &AtomicU64,
    now: u64,
) {
    let Ok(pkt) = UtpPacket::decode(data) else {
        // 畸形报文直接忽略，不 panic。
        return;
    };

    // SYN 走连接创建/重传路径。
    if pkt.header.type_ == PacketType::Syn.as_u8() {
        handle_syn_with_tx(
            pkt,
            src,
            conns,
            cmd_tx,
            accept_tx,
            udp,
            drop_permille,
            initial_cwnd,
            now,
        )
        .await;
        return;
    }

    let key = ConnKey {
        addr: src,
        recv_id: pkt.header.connection_id,
    };

    let Some(conn) = conns.get_mut(&key) else {
        // 未知连接：best-effort 回 RESET，帮助对端清理。
        let reset = Connection::make_unknown_reset(&pkt, now);
        send_packet(udp, &reset, src, drop_permille).await;
        return;
    };

    let immediate = conn.handle_packet(&pkt, now);
    for out in immediate {
        send_packet(udp, &out, src, drop_permille).await;
    }
    conn.drain_to_reader();

    let outgoing = conn.poll_transmit(now);
    for out in outgoing {
        send_packet(udp, &out, src, drop_permille).await;
    }
    conn.drain_to_reader();
}

/// 处理入站 SYN（带写通道，用于构造响应方 [`UtpStream`]）。
async fn handle_syn_with_tx(
    pkt: UtpPacket,
    src: SocketAddr,
    conns: &mut HashMap<ConnKey, Connection>,
    cmd_tx: &UnboundedSender<SocketCmd>,
    accept_tx: &UnboundedSender<UtpStream>,
    udp: &UdpSocket,
    drop_permille: &AtomicU32,
    initial_cwnd: &AtomicU64,
    now: u64,
) {
    let syn_id = pkt.header.connection_id;
    let key = ConnKey {
        addr: src,
        recv_id: syn_id.wrapping_add(1),
    };

    if let Some(conn) = conns.get_mut(&key) {
        if conn.state == ConnState::SynRecv {
            conn.ack_pending = true;
            let outgoing = conn.poll_transmit(now);
            for out in outgoing {
                send_packet(udp, &out, src, drop_permille).await;
            }
        }
        return;
    }

    let read = ReadState::new_arc();
    let mut conn = Connection::new_responder(
        src,
        syn_id,
        pkt.header.seq_nr,
        now,
        initial_cwnd.load(Ordering::Relaxed) as f64,
    );
    conn.read_state = Some(read.clone());
    let stream = UtpStream::new(key, cmd_tx.clone(), read);
    conns.insert(key, conn);

    // 通知 accept()。
    if accept_tx.send(stream).is_err() {
        // 没有等待 accept 的调用方：移除连接并忽略。
        conns.remove(&key);
        return;
    }

    // 立即发送 SYN-ACK。
    if let Some(conn) = conns.get_mut(&key) {
        let outgoing = conn.poll_transmit(now);
        for out in outgoing {
            send_packet(udp, &out, src, drop_permille).await;
        }
    }
}

/// 遍历所有连接，发送窗口允许的待发报文。
async fn flush_all(
    conns: &mut HashMap<ConnKey, Connection>,
    udp: &UdpSocket,
    drop_permille: &AtomicU32,
    now: u64,
) {
    for conn in conns.values_mut() {
        let addr = conn.remote;
        let outgoing = conn.poll_transmit(now);
        for out in outgoing {
            send_packet(udp, &out, addr, drop_permille).await;
        }
        conn.drain_to_reader();
    }
}

/// 最早的定时器截止时刻。
fn earliest_deadline(conns: &HashMap<ConnKey, Connection>) -> Option<u64> {
    conns.values().filter_map(Connection::deadline_us).min()
}

/// 处理所有到期连接的超时。
async fn handle_timeouts(
    conns: &mut HashMap<ConnKey, Connection>,
    udp: &UdpSocket,
    drop_permille: &AtomicU32,
    now: u64,
) {
    let due: Vec<ConnKey> = conns
        .iter()
        .filter(|(_, c)| c.deadline_us().map_or(false, |d| d <= now))
        .map(|(k, _)| *k)
        .collect();

    for key in due {
        let Some(conn) = conns.get_mut(&key) else {
            continue;
        };
        let addr = conn.remote;
        let outgoing = conn.handle_timeout(now);
        for out in outgoing {
            send_packet(udp, &out, addr, drop_permille).await;
        }
        conn.drain_to_reader();
        let more = conn.poll_transmit(now);
        for out in more {
            send_packet(udp, &out, addr, drop_permille).await;
        }
        conn.drain_to_reader();
    }
}
