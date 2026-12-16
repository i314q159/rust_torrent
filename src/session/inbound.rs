//! 入站 TCP 监听与路由（M5 Task 1）。
//!
//! 监听循环接受连接后，在独立任务里完成：
//! 1. `HANDSHAKE_TIMEOUT` 内读取 68 字节握手并解码；
//! 2. 用 `meta.info_hash` 或 `magnet.info_hash` 在 `SessionInner::entries` 中反查 `TorrentId`；
//! 3. 命中则把 [`InboundPeer`] 投递给该 torrent 任务的入站通道（容量 32，满则关闭连接）；
//! 4. 找不到 torrent 或通道已关闭则直接关闭连接。
//!
//! 全程不在持有 `entries` / `inbound` 锁时做任何 I/O。

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{SessionInner, TorrentId};
use crate::wire::Handshake;

/// 入站握手读取超时（与 peer 出站握手一致）。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// 每个 torrent 入站通道的容量；满了直接关闭新连接（背压，避免无界堆积）。
pub(super) const INBOUND_CHANNEL_CAPACITY: usize = 32;

/// 一个已完成握手、等待投递到对应 torrent 任务的入站 peer。
pub(super) struct InboundPeer {
    /// 目标 torrent；通道按 id 隔离，接收端已知自身 id，故该字段当前仅用于路由/调试。
    #[allow(dead_code)]
    pub id: TorrentId,
    pub addr: SocketAddr,
    pub stream: TcpStream,
    /// 监听器已解码的对端握手（含保留位能力位），供 `add_inbound_peer` 记录能力。
    pub remote: Handshake,
}

/// 启动 TCP 监听 accept 循环；返回的任务在 listener 被 drop / abort 时结束。
pub(super) fn spawn_tcp_listener(
    inner: Arc<SessionInner>,
    listener: TcpListener,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, addr)) => {
                    let inner = Arc::clone(&inner);
                    // 每个连接独立任务，避免慢握手阻塞 accept。
                    tokio::spawn(async move {
                        handle_inbound(inner, stream, addr).await;
                    });
                }
                Err(_) => break,
            }
        }
    })
}

/// 依次尝试 `configured`、`configured+1` … `configured+20` 绑定监听端口。
///
/// 成功返回 tokio [`TcpListener`] 与实际端口；全部失败返回最后一次错误。
pub(super) fn bind_listener(configured: u16) -> Result<(TcpListener, u16), String> {
    let mut last_error = String::from("no available port in fallback range");
    for offset in 0..=20u32 {
        let Some(port) = configured.checked_add(offset as u16) else {
            break;
        };
        match std::net::TcpListener::bind(("0.0.0.0", port)) {
            Ok(std_listener) => {
                std_listener
                    .set_nonblocking(true)
                    .map_err(|err| format!("set nonblocking on {port}: {err}"))?;
                let listener = TcpListener::from_std(std_listener)
                    .map_err(|err| format!("convert listener on {port}: {err}"))?;
                return Ok((listener, port));
            }
            Err(err) => {
                last_error = format!("bind 0.0.0.0:{port} failed: {err}");
            }
        }
    }
    Err(last_error)
}

async fn handle_inbound(inner: Arc<SessionInner>, mut stream: TcpStream, addr: SocketAddr) {
    let _ = stream.set_nodelay(true);

    // 1) 读取并解码握手（不持任何锁）。
    let mut handshake_buf = [0u8; 68];
    let read = timeout(HANDSHAKE_TIMEOUT, stream.read_exact(&mut handshake_buf)).await;
    if read.is_err() || read.unwrap().is_err() {
        return;
    }
    let Ok(remote) = Handshake::decode(&handshake_buf) else {
        return;
    };

    // 2) 短暂持锁反查 TorrentId（meta 或 magnet 的 info_hash），随后立即释放锁。
    let id = {
        let Ok(entries) = inner.entries.lock() else {
            return;
        };
        entries.iter().find_map(|(tid, entry)| {
            let hash = entry
                .meta
                .as_ref()
                .map(|meta| meta.info_hash.0)
                .or_else(|| entry.magnet.as_ref().map(|magnet| magnet.info_hash.0))?;
            (hash == remote.info_hash).then_some(*tid)
        })
    };
    let Some(id) = id else {
        // 未知 info_hash：直接关闭连接（不写本端握手）。
        return;
    };

    // 3) 短暂持锁取出该 torrent 的入站通道发送端，随后释放锁再投递。
    let sender = {
        let Ok(inbound) = inner.inbound.lock() else {
            return;
        };
        inbound.get(&id).cloned()
    };
    let Some(sender) = sender else {
        // 任务尚未注册 / 已注销：关闭连接。
        return;
    };

    // 4) 非阻塞投递；通道满或接收端已关闭则丢弃（drop stream 即关闭连接）。
    let peer = InboundPeer {
        id,
        addr,
        stream,
        remote,
    };
    let _ = sender.try_send(peer);
}

/// 前缀重放流：监听器已消费掉握手的 68 字节，而 `spawn_peer_stream` 的 Acceptor
/// 仍需从流里读一次握手以走统一的校验/握手流程。这里把已读字节作为前缀重放，
/// 之后透传底层 [`TcpStream`]。
pub(super) struct PrefixedStream {
    prefix: Vec<u8>,
    position: usize,
    inner: TcpStream,
}

impl PrefixedStream {
    pub(super) fn new(inner: TcpStream, prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            position: 0,
            inner,
        }
    }
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.position < this.prefix.len() {
            let remaining = &this.prefix[this.position..];
            let unfilled = buf.initialize_unfilled();
            let n = io::Read::read(&mut &remaining[..], unfilled)?;
            this.position += n;
            buf.advance(n);
            if n > 0 {
                return Poll::Ready(Ok(()));
            }
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}
