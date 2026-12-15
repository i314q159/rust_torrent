#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use rust_torrent::bencode::{Value, encode};
use rust_torrent::metainfo::TorrentMeta;
use rust_torrent::wire::{Handshake, MAX_MESSAGE_LEN, Message};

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
