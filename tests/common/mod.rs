#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use rust_torrent::bencode::{Value, encode};
use rust_torrent::bencode::raw_dict_value;
use rust_torrent::metainfo::TorrentMeta;
use rust_torrent::wire::{Handshake, MAX_MESSAGE_LEN, Message};
use rust_torrent::wire::ext::{
    EXT_HANDSHAKE_ID, ExtendedHandshake, METADATA_PIECE_SIZE, MetadataMessage, PexMessage,
    UT_METADATA_ID,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub type SeederRequestLog = Arc<Mutex<Vec<(u32, u32, u32)>>>;

pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust_torrent_m1_test_{}_{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub fn sha1_of(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};

    let digest = Sha1::digest(data);
    let mut out = [0u8; 20];
    out.copy_from_slice(digest.as_slice());
    out
}

fn dict(entries: &[(&[u8], Value)]) -> Value {
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.to_vec(), value.clone());
    }
    Value::Dict(map)
}

/// 构造单文件 torrent（v1），使用指定 tracker URL。
pub fn single_file_torrent(
    name: &str,
    data: &[u8],
    piece_length: u32,
    tracker_url: &str,
) -> TorrentMeta {
    let mut pieces = Vec::new();
    for chunk in data.chunks(piece_length as usize) {
        pieces.extend_from_slice(&sha1_of(chunk));
    }
    let info = dict(&[
        (b"length", Value::Int(data.len() as i64)),
        (b"name", Value::Bytes(name.as_bytes().to_vec())),
        (b"piece length", Value::Int(i64::from(piece_length))),
        (b"pieces", Value::Bytes(pieces)),
    ]);
    let torrent = encode(&dict(&[
        (
            b"announce",
            Value::Bytes(tracker_url.as_bytes().to_vec()),
        ),
        (b"info", info),
    ]));
    TorrentMeta::from_bytes(&torrent).unwrap()
}

/// 构造多文件 torrent（v1），files 的路径均为单层文件名。
pub fn multi_file_torrent(
    root: &str,
    files: &[(&str, &[u8])],
    piece_length: u32,
    tracker_url: &str,
) -> TorrentMeta {
    let mut content = Vec::new();
    for (_, data) in files {
        content.extend_from_slice(data);
    }
    let mut pieces = Vec::new();
    for chunk in content.chunks(piece_length as usize) {
        pieces.extend_from_slice(&sha1_of(chunk));
    }
    let file_values: Vec<Value> = files
        .iter()
        .map(|(name, data)| {
            dict(&[
                (b"length", Value::Int(data.len() as i64)),
                (
                    b"path",
                    Value::List(vec![Value::Bytes(name.as_bytes().to_vec())]),
                ),
            ])
        })
        .collect();
    let info = dict(&[
        (b"files", Value::List(file_values)),
        (b"name", Value::Bytes(root.as_bytes().to_vec())),
        (b"piece length", Value::Int(i64::from(piece_length))),
        (b"pieces", Value::Bytes(pieces)),
    ]);
    let torrent = encode(&dict(&[
        (
            b"announce",
            Value::Bytes(tracker_url.as_bytes().to_vec()),
        ),
        (b"info", info),
    ]));
    TorrentMeta::from_bytes(&torrent).unwrap()
}

/// 极简本地 HTTP tracker：对任意 /announce 请求返回固定 compact peer 列表，并记录请求文本。
pub async fn spawn_http_tracker(
    peers: Vec<SocketAddr>,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_clone = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let requests = Arc::clone(&requests_clone);
            let peers = peers.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let request = String::from_utf8_lossy(&buf).into_owned();
                if let Ok(mut log) = requests.lock() {
                    log.push(request);
                }

                let mut compact = Vec::new();
                for peer in &peers {
                    if let SocketAddr::V4(v4) = peer {
                        compact.extend_from_slice(&v4.ip().octets());
                        compact.extend_from_slice(&v4.port().to_be_bytes());
                    }
                }
                let mut response_dict = BTreeMap::new();
                response_dict.insert(b"interval".to_vec(), Value::Int(60));
                response_dict.insert(b"complete".to_vec(), Value::Int(1));
                response_dict.insert(b"incomplete".to_vec(), Value::Int(0));
                response_dict.insert(b"peers".to_vec(), Value::Bytes(compact));
                let body = encode(&Value::Dict(response_dict));
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    (addr, requests, task)
}

/// 极简本地 seeder：不记录请求日志（保留既有签名）。
pub async fn spawn_seeder(meta: TorrentMeta, content: Vec<u8>) -> (SocketAddr, JoinHandle<()>) {
    let (addr, _log, task) = spawn_seeder_with_log(meta, content).await;
    (addr, task)
}

/// 极简本地 seeder：记录每个收到的 Request 的 (index, begin, length)。
pub async fn spawn_seeder_with_log(
    meta: TorrentMeta,
    content: Vec<u8>,
) -> (SocketAddr, SeederRequestLog, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: SeederRequestLog = Arc::new(Mutex::new(Vec::new()));
    let log_handle = Arc::clone(&log);
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let meta = meta.clone();
            let content = content.clone();
            let log = Arc::clone(&log_handle);
            tokio::spawn(async move {
                serve_peer(socket, meta, content, log).await;
            });
        }
    });
    (addr, log, task)
}

async fn serve_peer(
    mut socket: TcpStream,
    meta: TorrentMeta,
    content: Vec<u8>,
    log: SeederRequestLog,
) {
    let mut handshake_buf = [0u8; 68];
    if socket.read_exact(&mut handshake_buf).await.is_err() {
        return;
    }
    let Ok(handshake) = Handshake::decode(&handshake_buf) else {
        return;
    };
    if handshake.info_hash != meta.info_hash.0 {
        return;
    }
    let seed_peer_id = *b"-RT9000-seedpeer0001";
    let our_handshake = Handshake::new(meta.info_hash.0, seed_peer_id).encode();
    if socket.write_all(&our_handshake).await.is_err() {
        return;
    }

    let piece_count = meta.pieces.len();
    if piece_count > 0 {
        let mut bitfield = vec![0u8; piece_count.div_ceil(8)];
        for index in 0..piece_count {
            bitfield[index / 8] |= 1 << (7 - (index % 8));
        }
        if socket.write_all(&Message::Bitfield(bitfield).encode()).await.is_err() {
            return;
        }
    }

    loop {
        let Some(message) = read_test_message(&mut socket).await else {
            return;
        };
        match message {
            Message::Interested => {
                if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                    return;
                }
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                if let Ok(mut log) = log.lock() {
                    log.push((index, begin, length));
                }
                let piece_index = index as usize;
                if piece_index >= piece_count {
                    return;
                }
                let piece_start = piece_index as u64 * u64::from(meta.piece_length);
                let piece_len = meta
                    .total_length
                    .saturating_sub(piece_start)
                    .min(u64::from(meta.piece_length)) as u32;
                if begin
                    .checked_add(length)
                    .is_none_or(|end| end > piece_len)
                {
                    return;
                }
                let start = piece_start + u64::from(begin);
                let end = start + u64::from(length);
                if end as usize > content.len() {
                    return;
                }
                let data = content[start as usize..end as usize].to_vec();
                if socket
                    .write_all(&Message::Piece { index, begin, data }.encode())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            _ => {}
        }
    }
}

async fn read_test_message(socket: &mut TcpStream) -> Option<Message> {
    let mut len_buf = [0u8; 4];
    socket.read_exact(&mut len_buf).await.ok()?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_MESSAGE_LEN {
        return None;
    }
    if len == 0 {
        return Some(Message::KeepAlive);
    }
    let mut body = vec![0u8; len];
    socket.read_exact(&mut body).await.ok()?;
    Message::decode(&body).ok()
}

/// 双向假 peer：先作为 seeder 供客户端下载；客户端拥有全部分片后，反向请求客户端
/// 的分片 0 全部块并把收到的数据写入返回的共享槽。
pub async fn spawn_bidirectional_peer(
    meta: TorrentMeta,
    content: Vec<u8>,
) -> (SocketAddr, Arc<Mutex<Option<Vec<u8>>>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let uploaded: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let uploaded_handle = Arc::clone(&uploaded);
    let task = tokio::spawn(async move {
        let Ok((socket, _)) = listener.accept().await else {
            return;
        };
        serve_bidirectional_peer(socket, meta, content, uploaded_handle).await;
    });
    (addr, uploaded, task)
}

async fn serve_bidirectional_peer(
    mut socket: TcpStream,
    meta: TorrentMeta,
    content: Vec<u8>,
    uploaded: Arc<Mutex<Option<Vec<u8>>>>,
) {
    let mut handshake_buf = [0u8; 68];
    if socket.read_exact(&mut handshake_buf).await.is_err() {
        return;
    }
    let Ok(handshake) = Handshake::decode(&handshake_buf) else {
        return;
    };
    if handshake.info_hash != meta.info_hash.0 {
        return;
    }
    let duel_peer_id = *b"-RT9001-dualpeer0001";
    if socket
        .write_all(&Handshake::new(meta.info_hash.0, duel_peer_id).encode())
        .await
        .is_err()
    {
        return;
    }

    let piece_count = meta.pieces.len();
    let mut bitfield = vec![0u8; piece_count.div_ceil(8)];
    for index in 0..piece_count {
        bitfield[index / 8] |= 1 << (7 - (index % 8));
    }
    if socket.write_all(&Message::Bitfield(bitfield).encode()).await.is_err() {
        return;
    }

    let piece_len_of = |piece_index: usize| -> u64 {
        let start = piece_index as u64 * u64::from(meta.piece_length);
        meta.total_length
            .saturating_sub(start)
            .min(u64::from(meta.piece_length))
    };

    let mut have_count = 0usize;
    loop {
        let Some(message) = read_test_message(&mut socket).await else {
            return;
        };
        match message {
            Message::Interested => {
                if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                    return;
                }
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let piece_index = index as usize;
                if piece_index >= piece_count {
                    return;
                }
                let piece_len = piece_len_of(piece_index) as u32;
                if begin
                    .checked_add(length)
                    .is_none_or(|end| end > piece_len)
                {
                    return;
                }
                let start = piece_index as u64 * u64::from(meta.piece_length) + u64::from(begin);
                let end = start + u64::from(length);
                if end as usize > content.len() {
                    return;
                }
                let data = content[start as usize..end as usize].to_vec();
                if socket
                    .write_all(&Message::Piece { index, begin, data }.encode())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Message::Have(_) => {
                have_count += 1;
                if have_count == piece_count {
                    if socket.write_all(&Message::Interested.encode()).await.is_err() {
                        return;
                    }
                    let piece0_len = piece_len_of(0) as u32;
                    let mut assembled = vec![0u8; piece0_len as usize];
                    let mut begin = 0u32;
                    while begin < piece0_len {
                        let length = (piece0_len - begin).min(16 * 1024);
                        if socket
                            .write_all(
                                &Message::Request {
                                    index: 0,
                                    begin,
                                    length,
                                }
                                .encode(),
                            )
                            .await
                            .is_err()
                        {
                            return;
                        }
                        loop {
                            let Some(reply) = read_test_message(&mut socket).await else {
                                return;
                            };
                            match reply {
                                Message::Unchoke
                                | Message::Bitfield(_)
                                | Message::Have(_)
                                | Message::KeepAlive => {}
                                Message::Piece {
                                    index,
                                    begin: piece_begin,
                                    data,
                                } => {
                                    if index == 0
                                        && piece_begin == begin
                                        && data.len() == length as usize
                                    {
                                        assembled
                                            [begin as usize..begin as usize + data.len()]
                                            .copy_from_slice(&data);
                                    }
                                    break;
                                }
                                _ => {}
                            }
                        }
                        begin += length;
                    }
                    if let Ok(mut slot) = uploaded.lock() {
                        *slot = Some(assembled);
                    }
                    return;
                }
            }
            _ => {}
        }
    }
}

/// 同时支持 ut_metadata 与普通下载的假 peer（每个连接独立处理，接受多次连接）。
pub async fn spawn_metadata_peer(
    meta: TorrentMeta,
    content: Vec<u8>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let meta = meta.clone();
            let content = content.clone();
            tokio::spawn(async move {
                serve_metadata_peer(socket, meta, content).await;
            });
        }
    });
    (addr, task)
}

async fn serve_metadata_peer(mut socket: TcpStream, meta: TorrentMeta, content: Vec<u8>) {
    let mut handshake_buf = [0u8; 68];
    if socket.read_exact(&mut handshake_buf).await.is_err() {
        return;
    }
    let Ok(handshake) = Handshake::decode(&handshake_buf) else {
        return;
    };
    if handshake.info_hash != meta.info_hash.0 {
        return;
    }
    let peer_id = *b"-RT9002-metapeer0001";
    if socket
        .write_all(&Handshake::new(meta.info_hash.0, peer_id).encode())
        .await
        .is_err()
    {
        return;
    }
    let Some(info_bytes) = raw_dict_value(&meta.raw_bytes, b"info")
        .ok()
        .flatten()
        .map(|bytes| bytes.to_vec())
    else {
        return;
    };
    let ext_handshake = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: None,
        listen_port: None,
    }
    .encode();
    if socket
        .write_all(
            &Message::Extended {
                id: EXT_HANDSHAKE_ID,
                payload: ext_handshake,
            }
            .encode(),
        )
        .await
        .is_err()
    {
        return;
    }
    let piece_count = meta.pieces.len();
    let mut bitfield = vec![0u8; piece_count.div_ceil(8)];
    for index in 0..piece_count {
        bitfield[index / 8] |= 1 << (7 - (index % 8));
    }
    if socket.write_all(&Message::Bitfield(bitfield).encode()).await.is_err() {
        return;
    }
    loop {
        let Some(message) = read_test_message(&mut socket).await else {
            return;
        };
        match message {
            Message::Interested => {
                if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                    return;
                }
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let piece_index = index as usize;
                if piece_index >= piece_count {
                    return;
                }
                let piece_start = piece_index as u64 * u64::from(meta.piece_length);
                let piece_len = meta
                    .total_length
                    .saturating_sub(piece_start)
                    .min(u64::from(meta.piece_length)) as u32;
                if begin.checked_add(length).is_none_or(|end| end > piece_len) {
                    return;
                }
                let start = piece_start + u64::from(begin);
                let end = start + u64::from(length);
                if end as usize > content.len() {
                    return;
                }
                let data = content[start as usize..end as usize].to_vec();
                if socket
                    .write_all(&Message::Piece { index, begin, data }.encode())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Message::Extended { id, payload } => {
                if id == UT_METADATA_ID {
                    if let Ok(MetadataMessage::Request { piece }) =
                        MetadataMessage::decode(&payload)
                    {
                        let total = info_bytes.len();
                        let start = piece as usize * METADATA_PIECE_SIZE;
                        let response = if start >= total {
                            MetadataMessage::Reject { piece }
                        } else {
                            let end = (start + METADATA_PIECE_SIZE).min(total);
                            MetadataMessage::Data {
                                piece,
                                total_size: total as u32,
                                metadata: info_bytes[start..end].to_vec(),
                            }
                        };
                        let frame = Message::Extended {
                            id: UT_METADATA_ID,
                            payload: response.encode(),
                        }
                        .encode();
                        if socket.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 仅用于 PEX 发现的假 peer：完成握手并通告 ut_pex，收到客户端扩展握手的 ut_pex id 后
/// 发送一条 PEX added 消息，然后保持连接。
pub async fn spawn_pex_announcer(
    info_hash: [u8; 20],
    added: Vec<SocketAddr>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let added = added.clone();
            tokio::spawn(async move {
                let mut hs = [0u8; 68];
                if socket.read_exact(&mut hs).await.is_err() {
                    return;
                }
                let Ok(handshake) = Handshake::decode(&hs) else {
                    return;
                };
                if handshake.info_hash != info_hash {
                    return;
                }
                let peer_id = *b"-RT9003-pexpeer00001";
                if socket
                    .write_all(&Handshake::new(info_hash, peer_id).encode())
                    .await
                    .is_err()
                {
                    return;
                }
                let exth = ExtendedHandshake {
                    ut_metadata: None,
                    ut_pex: Some(1),
                    listen_port: None,
                }
                .encode();
                if socket
                    .write_all(
                        &Message::Extended {
                            id: EXT_HANDSHAKE_ID,
                            payload: exth,
                        }
                        .encode(),
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                let mut sent_pex = false;
                loop {
                    let Some(message) = read_test_message(&mut socket).await else {
                        return;
                    };
                    match message {
                        Message::Interested => {
                            let _ = socket.write_all(&Message::Unchoke.encode()).await;
                        }
                        Message::Extended { id: 0, payload } if !sent_pex => {
                            let remote_ut_pex = ExtendedHandshake::decode(&payload)
                                .ok()
                                .and_then(|remote| remote.ut_pex);
                            if let Some(remote_id) = remote_ut_pex {
                                let pex = PexMessage {
                                    added: added.clone(),
                                    dropped: Vec::new(),
                                }
                                .encode();
                                let _ = socket
                                    .write_all(
                                        &Message::Extended {
                                            id: remote_id,
                                            payload: pex,
                                        }
                                        .encode(),
                                    )
                                    .await;
                                sent_pex = true;
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, task)
}

/// 恶意元数据 peer：完成握手并通告 ut_metadata=1；收到 Request 后返回语法合法但哈希错误的
/// Data（total_size=1、metadata=[0xFF]），不提供任何真实分片。
pub async fn spawn_poison_metadata_peer(info_hash: [u8; 20]) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut hs = [0u8; 68];
                if socket.read_exact(&mut hs).await.is_err() {
                    return;
                }
                let Ok(handshake) = Handshake::decode(&hs) else {
                    return;
                };
                if handshake.info_hash != info_hash {
                    return;
                }
                let peer_id = *b"-RT9004-evilpeer0001";
                if socket
                    .write_all(&Handshake::new(info_hash, peer_id).encode())
                    .await
                    .is_err()
                {
                    return;
                }
                let exth = ExtendedHandshake {
                    ut_metadata: Some(UT_METADATA_ID),
                    ut_pex: None,
                    listen_port: None,
                }
                .encode();
                if socket
                    .write_all(
                        &Message::Extended {
                            id: EXT_HANDSHAKE_ID,
                            payload: exth,
                        }
                        .encode(),
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    let Some(message) = read_test_message(&mut socket).await else {
                        return;
                    };
                    match message {
                        Message::Interested => {
                            if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                                return;
                            }
                        }
                        Message::Extended { id, payload } if id == UT_METADATA_ID => {
                            if let Ok(MetadataMessage::Request { .. }) =
                                MetadataMessage::decode(&payload)
                            {
                                let poison = MetadataMessage::Data {
                                    piece: 0,
                                    total_size: 1,
                                    metadata: vec![0xFF],
                                }
                                .encode();
                                if socket
                                    .write_all(
                                        &Message::Extended {
                                            id: UT_METADATA_ID,
                                            payload: poison,
                                        }
                                        .encode(),
                                    )
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, task)
}

/// 既作为 seeder 供客户端下载，又作为 ut_metadata 请求方（使用非默认 id 5）验证客户端的
/// 元数据服务：请求 piece 0 校验 Data 内容，并请求越界分片 99 校验 Reject；两者都收到后
/// 将组装出的 info 字节写入共享槽。
pub async fn spawn_metadata_requester(
    meta: TorrentMeta,
    content: Vec<u8>,
) -> (SocketAddr, Arc<Mutex<Option<Vec<u8>>>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let result: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let result_handle = Arc::clone(&result);
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let meta = meta.clone();
            let content = content.clone();
            let result = Arc::clone(&result_handle);
            tokio::spawn(async move {
                serve_metadata_requester(socket, meta, content, result).await;
            });
        }
    });
    (addr, result, task)
}

async fn serve_metadata_requester(
    mut socket: TcpStream,
    meta: TorrentMeta,
    content: Vec<u8>,
    result: Arc<Mutex<Option<Vec<u8>>>>,
) {
    const REQUESTER_UT_METADATA_ID: u8 = 5;
    let mut handshake_buf = [0u8; 68];
    if socket.read_exact(&mut handshake_buf).await.is_err() {
        return;
    }
    let Ok(handshake) = Handshake::decode(&handshake_buf) else {
        return;
    };
    if handshake.info_hash != meta.info_hash.0 {
        return;
    }
    let requester_peer_id = *b"-RT9005-reqpeer00001";
    if socket
        .write_all(&Handshake::new(meta.info_hash.0, requester_peer_id).encode())
        .await
        .is_err()
    {
        return;
    }
    let ext_handshake = ExtendedHandshake {
        ut_metadata: Some(REQUESTER_UT_METADATA_ID),
        ut_pex: None,
        listen_port: None,
    }
    .encode();
    if socket
        .write_all(
            &Message::Extended {
                id: EXT_HANDSHAKE_ID,
                payload: ext_handshake,
            }
            .encode(),
        )
        .await
        .is_err()
    {
        return;
    }
    let piece_count = meta.pieces.len();
    let mut bitfield = vec![0u8; piece_count.div_ceil(8)];
    for index in 0..piece_count {
        bitfield[index / 8] |= 1 << (7 - (index % 8));
    }
    if socket.write_all(&Message::Bitfield(bitfield).encode()).await.is_err() {
        return;
    }

    let mut requested = false;
    let mut got_data = false;
    let mut got_reject = false;
    let mut metadata_buf = Vec::new();
    loop {
        let Some(message) = read_test_message(&mut socket).await else {
            return;
        };
        match message {
            Message::Interested => {
                if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                    return;
                }
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let piece_index = index as usize;
                if piece_index >= piece_count {
                    return;
                }
                let piece_start = piece_index as u64 * u64::from(meta.piece_length);
                let piece_len = meta
                    .total_length
                    .saturating_sub(piece_start)
                    .min(u64::from(meta.piece_length)) as u32;
                if begin.checked_add(length).is_none_or(|end| end > piece_len) {
                    return;
                }
                let start = piece_start + u64::from(begin);
                let end = start + u64::from(length);
                if end as usize > content.len() {
                    return;
                }
                let data = content[start as usize..end as usize].to_vec();
                if socket
                    .write_all(&Message::Piece { index, begin, data }.encode())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Message::Extended { id, payload } => {
                if id == EXT_HANDSHAKE_ID {
                    let Ok(remote) = ExtendedHandshake::decode(&payload) else {
                        continue;
                    };
                    if let Some(client_metadata_id) = remote.ut_metadata.filter(|id| *id != 0) {
                        if !requested {
                            requested = true;
                            for piece in [0u32, 99u32] {
                                let request = MetadataMessage::Request { piece }.encode();
                                if socket
                                    .write_all(
                                        &Message::Extended {
                                            id: client_metadata_id,
                                            payload: request,
                                        }
                                        .encode(),
                                    )
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                } else if id == REQUESTER_UT_METADATA_ID {
                    let Ok(metadata_message) = MetadataMessage::decode(&payload) else {
                        continue;
                    };
                    match metadata_message {
                        MetadataMessage::Data { piece: 0, metadata, .. } => {
                            got_data = true;
                            metadata_buf = metadata;
                        }
                        MetadataMessage::Reject { piece: 99 } => {
                            got_reject = true;
                        }
                        _ => {}
                    }
                    if got_data && got_reject {
                        // 即使内容不符也写入槽位，让测试断言给出明确失败。
                        if let Ok(mut slot) = result.lock() {
                            *slot = Some(metadata_buf.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 错误 total_size 的卡死 peer：通告 ut_metadata=1；对 piece 0 返回语法合法且与所宣告
/// total_size=20000 一致的 16 KiB 分片（chunk_count=2），随后对 piece 1 的请求保持沉默，
/// 用于验证单一来源尝试会超时放弃并切换到诚实 peer，而不是阻塞到整体超时。
pub async fn spawn_stall_metadata_peer(info_hash: [u8; 20]) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut hs = [0u8; 68];
                if socket.read_exact(&mut hs).await.is_err() {
                    return;
                }
                let Ok(handshake) = Handshake::decode(&hs) else {
                    return;
                };
                if handshake.info_hash != info_hash {
                    return;
                }
                let peer_id = *b"-RT9006-stallpeer001";
                if socket
                    .write_all(&Handshake::new(info_hash, peer_id).encode())
                    .await
                    .is_err()
                {
                    return;
                }
                let exth = ExtendedHandshake {
                    ut_metadata: Some(UT_METADATA_ID),
                    ut_pex: None,
                    listen_port: None,
                }
                .encode();
                if socket
                    .write_all(
                        &Message::Extended {
                            id: EXT_HANDSHAKE_ID,
                            payload: exth,
                        }
                        .encode(),
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    let Some(message) = read_test_message(&mut socket).await else {
                        return;
                    };
                    match message {
                        Message::Interested => {
                            if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                                return;
                            }
                        }
                        Message::Extended { id, payload } if id == UT_METADATA_ID => {
                            if let Ok(MetadataMessage::Request { piece: 0 }) =
                                MetadataMessage::decode(&payload)
                            {
                                let chunk0 = MetadataMessage::Data {
                                    piece: 0,
                                    total_size: 20_000,
                                    metadata: vec![0xAA; METADATA_PIECE_SIZE],
                                }
                                .encode();
                                if socket
                                    .write_all(
                                        &Message::Extended {
                                            id: UT_METADATA_ID,
                                            payload: chunk0,
                                        }
                                        .encode(),
                                    )
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, task)
}

/// 极简本地 HTTP 文件服务器：对每个连接读取请求头至 `\r\n\r\n` 后返回固定状态码与 body，
/// 附带 Content-Length 与 Connection: close；连接错误忽略并继续 accept。
pub async fn spawn_http_file(body: Vec<u8>, status: u16) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    _ => "Status",
                };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (addr, task)
}

// ---------- 可复用 HTTP 响应服务器（M6 集成测试辅助） ----------

fn http_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

/// 读取一个 HTTP 请求头（直到 `\r\n\r\n`），返回原始请求字节；连接关闭或超长时返回 None。
async fn read_http_request_head(socket: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                    return Some(buf);
                }
                if buf.len() > 64 * 1024 {
                    return None;
                }
            }
        }
    }
}

async fn write_http_response(
    socket: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        http_reason(status),
        body.len()
    );
    if socket.write_all(header.as_bytes()).await.is_err() {
        return;
    }
    let _ = socket.write_all(body).await;
    let _ = socket.shutdown().await;
}

/// 对每个 GET 请求返回固定 status/content_type/body 的本地 HTTP 服务器。
/// 返回 base URL（形如 `http://127.0.0.1:PORT`）、请求计数器与服务器任务句柄。
pub async fn spawn_http_response(
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
) -> (String, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_handle = Arc::clone(&requests);
    let body = Arc::new(body);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let requests = Arc::clone(&requests_handle);
            let body = Arc::clone(&body);
            tokio::spawn(async move {
                if read_http_request_head(&mut socket).await.is_none() {
                    return;
                }
                requests.fetch_add(1, Ordering::SeqCst);
                write_http_response(&mut socket, status, content_type, body.as_slice()).await;
            });
        }
    });
    (base_url, requests, task)
}

/// 脚本化本地 HTTP 服务器：第 N 个请求（从 0 开始）返回 `responses[min(N, len-1)]`，
/// 即最后一个响应会重复；`responses` 为空时返回 500。
/// 返回 base URL（形如 `http://127.0.0.1:PORT`）、请求计数器与服务器任务句柄。
pub async fn spawn_http_scripted(
    responses: Vec<(u16, &'static str, Vec<u8>)>,
) -> (String, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_handle = Arc::clone(&requests);
    let responses = Arc::new(responses);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let requests = Arc::clone(&requests_handle);
            let responses = Arc::clone(&responses);
            tokio::spawn(async move {
                if read_http_request_head(&mut socket).await.is_none() {
                    return;
                }
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let (status, content_type, body) =
                    match responses.get(index).or_else(|| responses.last()) {
                        Some((status, content_type, body)) => {
                            (*status, *content_type, body.as_slice())
                        }
                        None => (500, "text/plain", b"no scripted responses".as_slice()),
                    };
                write_http_response(&mut socket, status, content_type, body).await;
            });
        }
    });
    (base_url, requests, task)
}

fn escape_xml(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// 生成合法的 RSS 2.0 XML 文档。
/// `items` 每项为 `(guid, title, enclosure_url)`；有 enclosure 时附带
/// `<enclosure url="..." type="application/x-bittorrent" length="1"/>`。
pub fn rss_document(title: &str, items: &[(&str, &str, Option<&str>)]) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<rss version=\"2.0\">\n");
    xml.push_str("  <channel>\n");
    xml.push_str(&format!("    <title>{}</title>\n", escape_xml(title)));
    xml.push_str("    <link>http://127.0.0.1/feed</link>\n");
    xml.push_str(&format!(
        "    <description>{}</description>\n",
        escape_xml(title)
    ));
    for (index, (guid, item_title, enclosure_url)) in items.iter().enumerate() {
        xml.push_str("    <item>\n");
        xml.push_str(&format!(
            "      <title>{}</title>\n",
            escape_xml(item_title)
        ));
        xml.push_str(&format!(
            "      <guid isPermaLink=\"false\">{}</guid>\n",
            escape_xml(guid)
        ));
        xml.push_str(&format!("      <link>http://127.0.0.1/item/{index}</link>\n"));
        xml.push_str("      <pubDate>Mon, 16 Dec 2024 12:34:56 +0000</pubDate>\n");
        if let Some(url) = enclosure_url {
            xml.push_str(&format!(
                "      <enclosure url=\"{}\" type=\"application/x-bittorrent\" length=\"1\"/>\n",
                escape_xml(url)
            ));
        }
        xml.push_str("    </item>\n");
    }
    xml.push_str("  </channel>\n");
    xml.push_str("</rss>\n");
    xml
}

/// 生成合法的 Atom 1.0 feed XML 文档。
/// `entries` 每项为 `(id, title, link)`。
pub fn atom_document(title: &str, entries: &[(&str, &str, &str)]) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<feed xmlns=\"http://www.w3.org/2005/Atom\">\n");
    xml.push_str(&format!("  <title>{}</title>\n", escape_xml(title)));
    xml.push_str("  <id>urn:rust-torrent:feed</id>\n");
    xml.push_str("  <updated>2024-12-16T12:00:00Z</updated>\n");
    xml.push_str("  <link href=\"http://127.0.0.1/feed\" rel=\"alternate\"/>\n");
    for (id, entry_title, link) in entries {
        xml.push_str("  <entry>\n");
        xml.push_str(&format!(
            "    <id>{}</id>\n",
            escape_xml(id)
        ));
        xml.push_str(&format!(
            "    <title>{}</title>\n",
            escape_xml(entry_title)
        ));
        xml.push_str(&format!(
            "    <link href=\"{}\" rel=\"alternate\"/>\n",
            escape_xml(link)
        ));
        xml.push_str("    <published>2024-12-16T12:00:00Z</published>\n");
        xml.push_str("    <updated>2024-12-16T12:00:00Z</updated>\n");
        xml.push_str("  </entry>\n");
    }
    xml.push_str("</feed>\n");
    xml
}

/// 生成 JSON 搜索结果数组：每项含 title、size、seeders(3)、leechers(1)、magnet。
/// `results` 每项为 `(title, size, magnet)`。
pub fn json_search_document(results: &[(&str, u64, &str)]) -> String {
    let items: Vec<serde_json::Value> = results
        .iter()
        .map(|(title, size, magnet)| {
            serde_json::json!({
                "title": title,
                "size": size,
                "seeders": 3,
                "leechers": 1,
                "magnet": magnet,
            })
        })
        .collect();
    serde_json::Value::Array(items).to_string()
}
