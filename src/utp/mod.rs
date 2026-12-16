//! uTP（BEP 29）传输：报文编解码、连接状态机、UDP 收发循环与 LEDBAT 拥塞控制。
//!
//! 模块划分（M5 Task 5，仅模块本体，不含 Session 集成）：
//!
//! - [`packet`]：20 字节大端报文头、扩展链（含选择性 ACK 位掩码）与负载编解码。
//! - [`congestion`]：LEDBAT 延迟驱动拥塞窗口、RTO 估计与包大小自适应。
//! - [`socket`]：[`UtpSocket`]（UDP 绑定 + 单 select! 收发循环 + 连接表）、
//!   [`UtpStream`]（[`AsyncRead`] + [`AsyncWrite`]）与纯状态机 [`socket::Connection`]。
//!
//! 协议依据：BEP 29 <https://www.bittorrent.org/beps/bep_0029.html>，
//! 常量与实现细节对照 libtorrent RC_2_0 `src/utp_stream.cpp`、
//! `src/utp_socket_manager.cpp` 与 `src/settings_pack.cpp`。

pub mod congestion;
pub mod packet;
pub mod socket;

pub use congestion::{
    Ledbat, CCONTROL_TARGET_US, INITIAL_RTO_MS, MAX_PACKET_SIZE, MIN_PACKET_SIZE,
    MIN_RTO_MS,
};
pub use packet::{
    build_sack_mask, sack_acked_seq, Extension, PacketType, UtpError, UtpHeader, UtpPacket,
    HEADER_LEN, MAX_EXTENSION_CHAIN_LEN, MAX_PAYLOAD_LEN, PROTOCOL_VERSION,
};
pub use socket::{
    ConnKey, ConnState, UtpSocket, UtpStream, CS_CONNECTED, CS_SYN_RECV, CS_SYN_SENT,
};

#[cfg(test)]
mod tests;
