use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::choke::{ChokeAction, ChokeAlgorithm};
use super::details::{compute_file_downloaded, files_for_piece};
use super::inbound::{InboundPeer, PrefixedStream};
use super::peer::{
    HandshakeRole, PeerCommand, PeerEvent, encode_bitfield, spawn_peer, spawn_peer_stream,
};
use super::{
    PeerDetails, SessionInner, TorrentDetails, TorrentId, TorrentState, TorrentStatus,
};
use crate::metainfo::{MagnetLink, TorrentMeta};
use crate::dht::DhtNode;
use crate::picker::{BlockId, FilePriority, Picker, piece_priority_map};
use crate::storage::TorrentStorage;
use crate::tracker::{self, AnnounceEvent, AnnounceRequest};
use crate::bencode::raw_dict_value;
use crate::wire::HandshakeFlags;
use crate::wire::ext::{
    EXT_HANDSHAKE_ID, ExtendedHandshake, MAX_METADATA_SIZE, METADATA_PIECE_SIZE, MetadataMessage,
    PexMessage, UT_METADATA_ID, UT_PEX_ID,
};

const PER_PEER_PIPELINE: usize = 16;
const ABSOLUTE_MAX_PEERS: usize = 200;
const MAX_SEEN_PEERS: usize = 4096;
const MAX_UNCHOKED: usize = 4;
const EVENT_CHANNEL_CAPACITY: usize = 256;
// 单个 peer 连接最多可请求完整 MAX_METADATA_SIZE 元数据（256 * 16 KiB = 4 MiB）。
const MAX_METADATA_RESPONSES_PER_PEER: u32 = (MAX_METADATA_SIZE / METADATA_PIECE_SIZE) as u32;
/// 每个 peer 的上传请求队列容量：事件循环只做非阻塞入队，限速等待在 worker 内进行。
const UPLOAD_QUEUE_CAPACITY: usize = 32;
/// 运行期磁盘 I/O（写/校验）错误的有限重试次数；超过后判定为不可恢复并置 Failed。
const MAX_PIECE_IO_RETRIES: u32 = 3;
/// BF-PS-01：陈旧在途请求驱逐周期与 TTL（生产默认 30s / 60s）。
const STALE_REQUEST_TICK: Duration = Duration::from_secs(30);
const STALE_REQUEST_TTL: Duration = Duration::from_secs(60);
/// 磁力任务等待 DHT 节点异步启动的最长时间。
const MAGNET_DHT_READY_TIMEOUT: Duration = Duration::from_secs(5);
/// 磁力任务仅靠 DHT 发现 peer 的最长等待时间（期间按短间隔重试）。
const MAGNET_DHT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
/// 单次磁力 DHT `get_peers` 的外层超时（DHT 节点内部另有 10s 上限）。
const MAGNET_DHT_QUERY_TIMEOUT: Duration = Duration::from_secs(3);

/// 上传任务：事件循环校验通过后非阻塞入队，由该 peer 的上传 worker 取令牌、读盘、发送。
struct UploadJob {
    index: u32,
    begin: u32,
    length: u32,
}

/// 上传 worker 完成一个请求后回传事件循环，用于累计上传字节与刷新状态。
struct UploadDone {
    length: u32,
    sent: bool,
}

/// 块写入任务：限速取令牌与磁盘写在写 worker 内完成，避免阻塞串行 peer 事件循环。
struct BlockWriteJob {
    piece: u32,
    begin: u32,
    piece_index: usize,
    data: Vec<u8>,
}

enum BlockWriteOutcome {
    Written,
    /// 任务代际已过期，放弃写入。
    Aborted,
    Failed(String),
}

struct BlockWriteDone {
    piece: u32,
    begin: u32,
    piece_index: usize,
    outcome: BlockWriteOutcome,
}

/// 测试 seam：通过环境变量缩短陈旧请求驱逐周期/TTL（仅回环测试使用，默认 30s/60s）。
fn stale_request_timing() -> (Duration, Duration) {
    let tick_ms = std::env::var("RUST_TORRENT_STALE_TICK_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    let ttl_ms = std::env::var("RUST_TORRENT_STALE_TTL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    (
        tick_ms.map(Duration::from_millis).unwrap_or(STALE_REQUEST_TICK),
        ttl_ms.map(Duration::from_millis).unwrap_or(STALE_REQUEST_TTL),
    )
}

/// 判断运行期 I/O 错误是否属于不可恢复错误（磁盘满 / 权限）。
fn is_unrecoverable_io_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    const MARKERS: &[&str] = &[
        "no space left",
        "not enough space",
        "disk full",
        "space on the disk",
        "permission denied",
        "access is denied",
        "read-only file system",
        "read only file system",
        "只读文件系统",
        "磁盘空间不足",
        "空间不足",
        "权限被拒绝",
        "拒绝访问",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

struct PeerState {
    addr: SocketAddr,
    cmd_tx: mpsc::Sender<PeerCommand>,
    ctrl_tx: mpsc::UnboundedSender<PeerCommand>,
    task: JoinHandle<()>,
    /// 该 peer 的上传请求队列与 worker：事件循环只做非阻塞入队。
    upload_tx: mpsc::Sender<UploadJob>,
    upload_task: JoinHandle<()>,
    choked: bool,
    am_choking: bool,
    pieces_have: u32,
    is_seed: bool,
    remote_ut_metadata: Option<u8>,
    remote_ut_pex: Option<u8>,
    metadata_responses_sent: u32,
    pex_announced: bool,
    /// 对端握手保留位宣告的能力（BEP 5/6/10），入站连接在 add_inbound_peer 时记录。
    /// Task 1 仅记录，能力驱动的协商/调度在后续任务接入，故暂未读取。
    #[allow(dead_code)]
    remote_extended: bool,
    #[allow(dead_code)]
    remote_fast: bool,
    #[allow(dead_code)]
    remote_dht: bool,
}

struct Progress {
    downloaded: u64,
    uploaded: u64,
    completed_pieces: u32,
    connected_peers: usize,
    connected_seeds: usize,
    selected_length: u64,
    selected_downloaded: u64,
}

#[allow(clippy::too_many_arguments)]
fn publish_status(
    shared: &SessionInner,
    id: TorrentId,
    meta: &TorrentMeta,
    state: TorrentState,
    progress: &Progress,
    error: Option<String>,
    generation: u64,
    save_path: &Path,
) {
    shared.set_status_for(generation, TorrentStatus {
        id,
        state,
        name: meta.name.clone(),
        total_length: meta.total_length,
        downloaded: progress.downloaded,
        uploaded: progress.uploaded,
        total_pieces: meta.pieces.len() as u32,
        completed_pieces: progress.completed_pieces,
        connected_peers: progress.connected_peers,
        error,
        download_rate: 0,
        upload_rate: 0,
        connected_seeds: progress.connected_seeds,
        selected_length: progress.selected_length,
        selected_downloaded: progress.selected_downloaded,
        save_path: save_path.to_path_buf(),
        ..Default::default()
    });
}

pub(super) async fn run_torrent(
    id: TorrentId,
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
    priorities: Vec<FilePriority>,
    shared: Arc<SessionInner>,
    generation: u64,
    details: Arc<Mutex<TorrentDetails>>,
    inbound_rx: mpsc::Receiver<InboundPeer>,
    peer_hint_rx: mpsc::Receiver<SocketAddr>,
) {
    let _ = run_torrent_inner(
        id,
        &meta,
        &storage,
        priorities,
        &shared,
        generation,
        details,
        inbound_rx,
        peer_hint_rx,
        None,
    )
    .await;
}

pub(super) async fn run_magnet(
    id: TorrentId,
    magnet: MagnetLink,
    save_path: PathBuf,
    shared: Arc<SessionInner>,
    generation: u64,
    details: Arc<Mutex<TorrentDetails>>,
    inbound_rx: mpsc::Receiver<InboundPeer>,
    mut peer_hint_rx: mpsc::Receiver<SocketAddr>,
) {
    let setup = match prepare_magnet(
        id,
        &magnet,
        &save_path,
        &shared,
        generation,
        &details,
        &mut peer_hint_rx,
    )
    .await
    {
        Ok(setup) => setup,
        Err(message) => {
            shared.fail_torrent(generation, id, message);
            return;
        }
    };
    let priorities = vec![FilePriority::Normal; setup.meta.files.len()];
    // 元数据已注册后，下载器的 publish_status 会按代际门控发布 Failed/Completed；
    // 忽略其终止错误，避免完成后的错误（如做种阶段上传失败）把 Completed 覆盖为 Failed。
    let _ = run_torrent_inner(
        id,
        &setup.meta,
        &setup.storage,
        priorities,
        &shared,
        generation,
        details,
        inbound_rx,
        peer_hint_rx,
        None,
    )
    .await;
}

/// recheck 全量校验任务：在 blocking 线程池逐分片 `verify_piece` 并写回 Checking 进度，
/// 完成后以新位图落盘 resume（保留原 paused 标志）；原暂停则回到 Paused 并结束任务，
/// 否则以同一代际重启下载循环（跳过重复启动校验）。校验阶段不访问 tracker/peer 网络。
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_recheck(
    id: TorrentId,
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
    priorities: Vec<FilePriority>,
    shared: Arc<SessionInner>,
    generation: u64,
    details: Arc<Mutex<TorrentDetails>>,
    base_status: TorrentStatus,
    was_paused: bool,
    peer_hint_rx: mpsc::Receiver<SocketAddr>,
) {
    let piece_count = storage.piece_count() as usize;
    let shared_block = Arc::clone(&shared);
    let storage_block = Arc::clone(&storage);
    let meta_block = meta.clone();
    let priorities_block = priorities.clone();
    let base_block = base_status.clone();
    let verified = tokio::task::spawn_blocking(move || -> Option<(Vec<bool>, u32, u64, u64)> {
        let files_layout: Vec<(u64, u64)> = meta_block
            .files
            .iter()
            .map(|file| (file.offset, file.length))
            .collect();
        let piece_priorities = piece_priority_map(
            meta_block.total_length,
            meta_block.piece_length,
            &files_layout,
            &priorities_block,
        );
        let mut valid = vec![false; piece_count];
        let mut completed = 0u32;
        let mut downloaded = 0u64;
        let mut selected_downloaded = 0u64;
        let mut status = base_block;
        for index in 0..piece_count {
            if !shared_block.is_current_generation(id, generation) {
                return None;
            }
            let piece = index as u32;
            let ok = storage_block.verify_piece(piece).unwrap_or(false);
            valid[index] = ok;
            if ok {
                completed = completed.saturating_add(1);
                let priority = piece_priorities
                    .get(index)
                    .copied()
                    .unwrap_or(FilePriority::Normal);
                if priority != FilePriority::Skip {
                    downloaded = downloaded
                        .saturating_add(storage_block.piece_length(piece) as u64);
                }
                for (file_index, _, length) in storage_block.piece_span(piece) {
                    if priorities_block
                        .get(file_index)
                        .copied()
                        .unwrap_or_default()
                        != FilePriority::Skip
                    {
                        selected_downloaded = selected_downloaded
                            .saturating_add(length as u64);
                    }
                }
            }
            status.state = TorrentState::Checking;
            status.error = None;
            status.total_pieces = piece_count as u32;
            status.completed_pieces = completed;
            status.downloaded = downloaded;
            status.selected_downloaded = selected_downloaded;
            status.connected_peers = 0;
            status.connected_seeds = 0;
            status.download_rate = 0;
            status.upload_rate = 0;
            shared_block.set_status_for(generation, status.clone());
        }
        if !shared_block.is_current_generation(id, generation) {
            return None;
        }
        Some((valid, completed, downloaded, selected_downloaded))
    })
    .await;
    let Ok(Some((valid, completed, downloaded, selected_downloaded))) = verified else {
        return;
    };
    if !shared.is_current_generation(id, generation) {
        return;
    }
    // 用新位图落盘 resume（保留 was_paused 标志）；代际门控避免覆盖 pause/remove。
    let save = {
        let shared = Arc::clone(&shared);
        let meta = meta.clone();
        let storage = Arc::clone(&storage);
        let owned = valid.clone();
        let priorities = priorities.clone();
        tokio::task::spawn_blocking(move || {
            shared.save_progress_if_current(
                id,
                generation,
                &meta,
                &storage,
                &owned,
                &priorities,
                was_paused,
            )
        })
        .await
    };
    if !shared.is_current_generation(id, generation) {
        return;
    }
    let saved_ok = match save {
        Ok(Ok(())) => true,
        Ok(Err(err)) => {
            shared.emit_event(super::SessionEvent::Error {
                id,
                name: base_status.name.clone(),
                message: format!("failed to persist recheck progress: {err}"),
            });
            false
        }
        Err(join_error) => {
            shared.emit_event(super::SessionEvent::Error {
                id,
                name: base_status.name.clone(),
                message: format!("recheck progress save task failed: {join_error}"),
            });
            false
        }
    };
    if shared.is_current_generation(id, generation) {
        let file_downloaded = compute_file_downloaded(&meta, &valid);
        if let Ok(mut details) = details.lock() {
            details.pieces_owned = valid.clone();
            for (index, file) in details.files.iter_mut().enumerate() {
                file.downloaded = file_downloaded.get(index).copied().unwrap_or(0);
                if let Some(priority) = priorities.get(index) {
                    file.priority = *priority;
                }
            }
        }
    }
    if !shared.is_current_generation(id, generation) {
        return;
    }
    let mut final_status = base_status;
    final_status.state = if was_paused {
        TorrentState::Paused
    } else {
        TorrentState::Queued
    };
    final_status.total_pieces = piece_count as u32;
    final_status.completed_pieces = completed;
    final_status.downloaded = downloaded;
    final_status.selected_downloaded = selected_downloaded;
    final_status.error = None;
    final_status.connected_peers = 0;
    final_status.connected_seeds = 0;
    final_status.download_rate = 0;
    final_status.upload_rate = 0;
    shared.set_status_for(generation, final_status);
    if was_paused {
        return;
    }
    let inbound_rx = shared.register_inbound(id);
    if !shared.is_current_generation(id, generation) {
        shared.unregister_inbound(id);
        return;
    }
    // 保存成功时直接使用刚校验的位图（内存会话没有持久化目录也能保持结果）；
    // 保存失败则回退启动校验以修正旧的磁盘位图。
    let trusted_owned = if saved_ok { Some(valid) } else { None };
    let _ = run_torrent_inner(
        id,
        &meta,
        &storage,
        priorities,
        &shared,
        generation,
        details,
        inbound_rx,
        peer_hint_rx,
        trusted_owned,
    )
    .await;
}

struct MagnetSetup {
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
}

fn tracker_ok_message(peer_count: usize) -> String {
    if peer_count > 0 {
        format!("正常（{peer_count} 个 peer）")
    } else {
        "无可用 peer".to_owned()
    }
}

fn tracker_error_message(error: &dyn std::fmt::Display) -> String {
    format!("错误：{error}").chars().take(200).collect()
}

/// 更新详情中对应 tracker URL 的通告消息；仅持锁做内存更新，不跨 await。
/// 代际已过期的旧任务不得覆盖新任务的详情。
fn update_tracker_message(
    shared: &SessionInner,
    id: TorrentId,
    generation: u64,
    details: &Mutex<TorrentDetails>,
    url: &str,
    message: String,
) {
    if !shared.is_current_generation(id, generation) {
        return;
    }
    if let Ok(mut details) = details.lock() {
        for tracker in &mut details.trackers {
            if tracker.url == url {
                tracker.message = message.clone();
            }
        }
    }
}

async fn prepare_magnet(
    id: TorrentId,
    magnet: &MagnetLink,
    save_path: &PathBuf,
    shared: &Arc<SessionInner>,
    generation: u64,
    details: &Arc<Mutex<TorrentDetails>>,
    peer_hint_rx: &mut mpsc::Receiver<SocketAddr>,
) -> Result<MagnetSetup, String> {
    let peer_addresses =
        discover_magnet_peers(magnet, shared, id, generation, details, peer_hint_rx).await?;
    let config = shared.config();
    let max_peers = config.max_connections.clamp(1, ABSOLUTE_MAX_PEERS);
    let info_bytes = fetch_metadata(
        magnet.info_hash.0,
        shared.peer_id(),
        shared.announce_port(),
        &peer_addresses,
        max_peers,
    )
    .await?;
    let raw_torrent = build_torrent_bytes(magnet, &info_bytes);
    let meta = TorrentMeta::from_bytes(&raw_torrent)
        .map_err(|err| format!("invalid fetched metadata: {err}"))?;
    if meta.info_hash != magnet.info_hash {
        return Err("metadata info hash mismatch".to_owned());
    }
    // 元数据拉取完成后、创建存储之前再次确认任务代际：若任务已在拉取期间被移除/重启，
    // 直接返回错误（run_magnet 的 fail_torrent 按代际门控为空操作），不再创建目录与数据文件。
    if !shared.is_current_generation(id, generation) {
        return Err("task was removed before metadata storage".to_owned());
    }
    let selected = vec![true; meta.files.len()];
    let storage = Arc::new(
        TorrentStorage::open_lazy(&meta, save_path, &selected)
            .map_err(|err| format!("storage open failed: {err}"))?,
    );
    shared.set_metadata(id, generation, meta.clone(), Arc::clone(&storage))?;
    Ok(MagnetSetup { meta, storage })
}

/// 等待 DHT 节点完成异步启动；DHT 未启用/未在启动时立即返回 `None`。
async fn wait_for_dht_node(shared: &SessionInner, wait: Duration) -> Option<Arc<DhtNode>> {
    if let Some(node) = shared.dht_node() {
        return Some(node);
    }
    if !shared.dht_start_pending() {
        return None;
    }
    let deadline = Instant::now() + wait;
    loop {
        if let Some(node) = shared.dht_node() {
            return Some(node);
        }
        if !shared.dht_start_pending() || Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 磁力任务 peer 发现：先尝试 tracker；无 tracker 或 tracker 未返回 peer 时回退 DHT。
///
/// DHT 查询在 [`MAGNET_DHT_DISCOVERY_TIMEOUT`] 内按短间隔重试（引导刚完成时路由表可能
/// 尚为空），同时消费 DHT 服务经 peer 提示通道投递的地址。
async fn discover_magnet_peers(
    magnet: &MagnetLink,
    shared: &SessionInner,
    id: TorrentId,
    generation: u64,
    details: &Mutex<TorrentDetails>,
    peer_hint_rx: &mut mpsc::Receiver<SocketAddr>,
) -> Result<Vec<SocketAddr>, String> {
    let mut last_error = None;
    if !magnet.trackers.is_empty() {
        let request = AnnounceRequest {
            info_hash: magnet.info_hash.0,
            peer_id: shared.peer_id(),
            port: shared.announce_port(),
            uploaded: 0,
            downloaded: 0,
            // 元数据阶段未知总大小，使用非零占位值避免 tracker 将任务视为已完成。
            left: 1,
            event: AnnounceEvent::Started,
            // BF-TD-04：session 层尚未持久化 tracker id，首次 announce 传 None。
            tracker_id: None,
        };
        for url in &magnet.trackers {
            match tracker::announce(url, &request).await {
                Ok(response) => {
                    if !response.peers.is_empty() {
                        update_tracker_message(
                            shared,
                            id,
                            generation,
                            details,
                            url,
                            tracker_ok_message(response.peers.len()),
                        );
                        return Ok(response.peers);
                    }
                    update_tracker_message(
                        shared,
                        id,
                        generation,
                        details,
                        url,
                        tracker_ok_message(0),
                    );
                    last_error = Some(format!("{url}: tracker returned no peers"));
                }
                Err(err) => {
                    update_tracker_message(
                        shared,
                        id,
                        generation,
                        details,
                        url,
                        tracker_error_message(&err),
                    );
                    last_error = Some(format!("{url}: {err}"));
                }
            }
        }
    }

    let Some(node) = wait_for_dht_node(shared, MAGNET_DHT_READY_TIMEOUT).await else {
        return Err(match last_error {
            Some(message) => format!("tracker announce failed: {message}"),
            None => "magnet has no trackers (DHT is not available)".to_owned(),
        });
    };

    let mut peers: Vec<SocketAddr> = Vec::new();
    let deadline = Instant::now() + MAGNET_DHT_DISCOVERY_TIMEOUT;
    loop {
        while let Ok(addr) = peer_hint_rx.try_recv() {
            if !peers.contains(&addr) {
                peers.push(addr);
            }
        }
        if !peers.is_empty() {
            return Ok(peers);
        }
        match timeout(
            MAGNET_DHT_QUERY_TIMEOUT,
            node.get_peers(magnet.info_hash.0),
        )
        .await
        {
            Ok(Ok(found)) => {
                for addr in found {
                    if !peers.contains(&addr) {
                        peers.push(addr);
                    }
                }
            }
            Ok(Err(err)) => last_error = Some(format!("DHT get_peers failed: {err}")),
            Err(_) => last_error = Some("DHT get_peers timed out".to_owned()),
        }
        if !peers.is_empty() {
            return Ok(peers);
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::select! {
            hint = peer_hint_rx.recv() => {
                if let Some(addr) = hint {
                    if !peers.contains(&addr) {
                        peers.push(addr);
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
    Err(match last_error {
        Some(message) => format!("DHT discovery failed: {message}"),
        None => "DHT returned no peers".to_owned(),
    })
}

fn append_bencode_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes.len().to_string().as_bytes());
    out.push(b':');
    out.extend_from_slice(bytes);
}

/// 用首个 tracker 作为 announce、全部 tracker 作为 announce-list、原始 info 字典字节
/// 作为 info 构造 .torrent 字节（键按 bencode 字典序排列）。
fn build_torrent_bytes(magnet: &MagnetLink, info_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'd');
    if let Some(tracker) = magnet.trackers.first() {
        append_bencode_bytes(&mut out, b"announce");
        append_bencode_bytes(&mut out, tracker.as_bytes());
        append_bencode_bytes(&mut out, b"announce-list");
        out.push(b'l');
        for tracker in &magnet.trackers {
            out.push(b'l');
            append_bencode_bytes(&mut out, tracker.as_bytes());
            out.push(b'e');
        }
        out.push(b'e');
    }
    append_bencode_bytes(&mut out, b"info");
    out.extend_from_slice(info_bytes);
    out.push(b'e');
    out
}

struct MetadataPeer {
    cmd_tx: mpsc::Sender<PeerCommand>,
    ctrl_tx: mpsc::UnboundedSender<PeerCommand>,
    remote_metadata_id: Option<u8>,
    handshake_done: bool,
}

/// 元数据拉取阶段已建立 peer 任务的 Drop 守卫：暂停/删除磁力任务导致
/// `fetch_metadata` 被取消（或正常返回）时，统一 abort 全部 peer 任务，
/// 与主下载路径 [`Downloader`] 的 Drop 行为对齐，避免连接与任务泄漏。
struct MetadataPeerGuard {
    handles: Vec<JoinHandle<()>>,
}

impl Drop for MetadataPeerGuard {
    fn drop(&mut self) {
        for handle in &self.handles {
            handle.abort();
        }
    }
}

impl MetadataPeer {
    fn send_request(&self, piece: u32) {
        if let Some(remote_id) = self.remote_metadata_id {
            let _ = self.ctrl_tx.send(PeerCommand::Extended {
                id: remote_id,
                payload: MetadataMessage::Request { piece }.encode(),
            });
        }
    }

    /// 元数据响应（Data/Reject）走有界数据通道；队列满时由 try_send 失败并丢弃。
    fn send_response(&self, remote_id: u8, message: &MetadataMessage) {
        let _ = self.cmd_tx.try_send(PeerCommand::Extended {
            id: remote_id,
            payload: message.encode(),
        });
    }
}

/// 单一来源元数据获取尝试：同一时刻只向一个 peer 请求，分片不跨 peer 混合。
struct Attempt {
    peer: u64,
    total_size: Option<usize>,
    chunks: HashMap<u32, Vec<u8>>,
    started: Instant,
}

/// 当前应请求的最低缺失分片；总大小未知时始终为 piece 0。
fn lowest_missing_piece(
    total_size: Option<usize>,
    chunks: &HashMap<u32, Vec<u8>>,
) -> Option<u32> {
    match total_size {
        Some(total) => {
            let chunk_count = total.div_ceil(METADATA_PIECE_SIZE);
            (0..chunk_count as u32).find(|index| !chunks.contains_key(index))
        }
        None => Some(0),
    }
}

/// 选取最低 peer id 的合格来源：未标记为恶意且已宣告非零 ut_metadata id。
/// 每次失败尝试都会把对应 peer 加入 bad_peers，因此每个 peer 至多被尝试一次。
fn pick_attempt_peer(
    peer_links: &HashMap<u64, MetadataPeer>,
    bad_peers: &HashSet<u64>,
) -> Option<u64> {
    peer_links
        .iter()
        .filter(|(id, link)| !bad_peers.contains(id) && link.remote_metadata_id.is_some())
        .map(|(id, _)| *id)
        .min()
}

async fn fetch_metadata(
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    listen_port: u16,
    peers: &[SocketAddr],
    max_peers: usize,
) -> Result<Vec<u8>, String> {
    const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
    const METADATA_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(6);
    const MAX_METADATA_ATTEMPTS: usize = 4;
    let (events_tx, mut events_rx) = mpsc::channel::<PeerEvent>(256);
    let mut peer_guard = MetadataPeerGuard {
        handles: Vec::new(),
    };
    let mut peer_links: HashMap<u64, MetadataPeer> = HashMap::new();
    let mut seen = HashSet::new();
    let handshake_payload = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: None,
        listen_port: Some(listen_port),
    }
    .encode();
    let mut next_peer = 1u64;
    for addr in peers
        .iter()
        .copied()
        .filter(|addr| seen.insert(*addr))
        .take(max_peers)
    {
        let peer = next_peer;
        next_peer += 1;
        let handle = spawn_peer(
            peer,
            addr,
            info_hash,
            our_peer_id,
            0,
            events_tx.clone(),
        );
        let ctrl_tx = handle.ctrl_tx.clone();
        let _ = ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: handshake_payload.clone(),
        });
        let _ = ctrl_tx.send(PeerCommand::Interested);
        peer_links.insert(
            peer,
            MetadataPeer {
                cmd_tx: handle.cmd_tx,
                ctrl_tx,
                remote_metadata_id: None,
                handshake_done: false,
            },
        );
        peer_guard.handles.push(handle.task);
    }
    drop(events_tx);
    if peer_links.is_empty() {
        // guard 在返回时统一 abort（此时为空）。
        return Err("no peers available for metadata".to_owned());
    }

    let exchange = timeout(METADATA_TIMEOUT, async move {
        let mut attempt: Option<Attempt> = None;
        let mut bad_peers: HashSet<u64> = HashSet::new();
        let mut attempts_made: usize = 0;
        let mut last_error: Option<String> = None;
        loop {
            // 没有进行中的尝试时，选取最低 peer id 的合格来源并只向它请求 piece 0。
            if attempt.is_none() {
                if attempts_made >= MAX_METADATA_ATTEMPTS {
                    return Err(last_error
                        .unwrap_or_else(|| "metadata hash mismatch".to_owned()));
                }
                match pick_attempt_peer(&peer_links, &bad_peers) {
                    Some(next) => {
                        attempts_made += 1;
                        if let Some(link) = peer_links.get(&next) {
                            link.send_request(0);
                        }
                        attempt = Some(Attempt {
                            peer: next,
                            total_size: None,
                            chunks: HashMap::new(),
                            started: Instant::now(),
                        });
                    }
                    None => {
                        if peer_links.is_empty() {
                            return Err("all peers disconnected before metadata".to_owned());
                        }
                        let pending_handshake = peer_links
                            .iter()
                            .any(|(id, link)| !bad_peers.contains(id) && !link.handshake_done);
                        if !pending_handshake {
                            // 没有可用来源且不会再有新握手：无需等到整体超时。
                            return Err(last_error
                                .unwrap_or_else(|| "no peer supports ut_metadata".to_owned()));
                        }
                    }
                }
            }
            let event = if let Some(active_peer) = attempt.as_ref().map(|current| current.peer) {
                let elapsed = attempt
                    .as_ref()
                    .map(|current| current.started.elapsed())
                    .unwrap_or_default();
                match METADATA_ATTEMPT_TIMEOUT.checked_sub(elapsed) {
                    Some(remaining) => match timeout(remaining, events_rx.recv()).await {
                        Ok(Some(event)) => event,
                        Ok(None) => {
                            return Err("all peers disconnected before metadata".to_owned());
                        }
                        Err(_) => {
                            bad_peers.insert(active_peer);
                            last_error = Some("metadata attempt timed out".to_owned());
                            attempt = None;
                            continue;
                        }
                    },
                    None => {
                        bad_peers.insert(active_peer);
                        last_error = Some("metadata attempt timed out".to_owned());
                        attempt = None;
                        continue;
                    }
                }
            } else {
                match events_rx.recv().await {
                    Some(event) => event,
                    None => {
                        return Err("all peers disconnected before metadata".to_owned());
                    }
                }
            };
            match event {
                PeerEvent::Extended { peer, id, payload } => {
                    if bad_peers.contains(&peer) {
                        continue;
                    }
                    if id == EXT_HANDSHAKE_ID {
                        let Ok(handshake) = ExtendedHandshake::decode(&payload) else {
                            continue;
                        };
                        let Some(link) = peer_links.get_mut(&peer) else {
                            continue;
                        };
                        link.handshake_done = true;
                        if let Some(id) = handshake.ut_metadata {
                            // BEP 10：仅当本次握手显式携带 ut_metadata 时更新映射；
                            // 0 表示禁用，缺席表示保持原值。
                            let updated = if id == 0 { None } else { Some(id) };
                            link.remote_metadata_id = updated;
                            if updated.is_none()
                                && attempt.as_ref().is_some_and(|current| current.peer == peer)
                            {
                                // 当前来源在尝试过程中禁用 ut_metadata：该尝试作废。
                                bad_peers.insert(peer);
                                attempt = None;
                                last_error = Some("metadata disabled by peer".to_owned());
                            }
                        }
                    } else if id == UT_METADATA_ID {
                        let Ok(message) = MetadataMessage::decode(&payload) else {
                            continue;
                        };
                        match message {
                            MetadataMessage::Data {
                                piece,
                                total_size: declared,
                                metadata,
                            } => {
                                // 只接受当前单一来源 peer 的 Data；其他 peer 的数据一律忽略，
                                // 避免把不同来源的分片混合后误伤诚实 peer。
                                let Some(active_peer) = attempt.as_ref().map(|current| current.peer)
                                else {
                                    continue;
                                };
                                if active_peer != peer {
                                    continue;
                                }
                                // 先完整校验再提交 total_size 与分片，
                                // 非法/不一致的数据不改变当前尝试状态。
                                let total = declared as usize;
                                if total == 0 || total > MAX_METADATA_SIZE {
                                    continue;
                                }
                                let completed = {
                                    let Some(current) = attempt.as_mut() else {
                                        continue;
                                    };
                                    if let Some(existing) = current.total_size {
                                        if existing != total {
                                            continue;
                                        }
                                    }
                                    let chunk_count = total.div_ceil(METADATA_PIECE_SIZE);
                                    if piece as usize >= chunk_count {
                                        continue;
                                    }
                                    let expected_len = (total
                                        - piece as usize * METADATA_PIECE_SIZE)
                                        .min(METADATA_PIECE_SIZE);
                                    if metadata.len() != expected_len {
                                        continue;
                                    }
                                    current.total_size = Some(total);
                                    current.chunks.entry(piece).or_insert(metadata);
                                    if current.chunks.len() == chunk_count {
                                        let mut info_bytes = Vec::with_capacity(total);
                                        let mut complete = true;
                                        for index in 0..chunk_count {
                                            if let Some(chunk) = current.chunks.get(&(index as u32))
                                            {
                                                info_bytes.extend_from_slice(chunk);
                                            } else {
                                                complete = false;
                                                break;
                                            }
                                        }
                                        if complete { Some(info_bytes) } else { None }
                                    } else {
                                        // 继续向同一来源请求最低缺失分片。
                                        if let Some(next) = lowest_missing_piece(
                                            current.total_size,
                                            &current.chunks,
                                        ) {
                                            if let Some(link) = peer_links.get(&active_peer) {
                                                link.send_request(next);
                                            }
                                        }
                                        continue;
                                    }
                                };
                                let Some(info_bytes) = completed else {
                                    continue;
                                };
                                use sha1::{Digest, Sha1};
                                let digest = Sha1::digest(&info_bytes);
                                let mut hash = [0u8; 20];
                                hash.copy_from_slice(digest.as_slice());
                                if hash == info_hash {
                                    return Ok(info_bytes);
                                }
                                // 单源组装结果哈希不符：唯一供给者即恶意 peer，标记后
                                // 丢弃本次尝试，下一轮改向其他 peer 从 piece 0 重试。
                                let failed_peer = attempt.as_ref().map(|current| current.peer);
                                if let Some(failed_peer) = failed_peer {
                                    bad_peers.insert(failed_peer);
                                }
                                attempt = None;
                                last_error = Some("metadata hash mismatch".to_owned());
                            }
                            MetadataMessage::Reject { .. } => {
                                // 仅当前来源的 Reject 会使本次尝试失败；其他 peer 的忽略。
                                if attempt.as_ref().is_some_and(|current| current.peer == peer) {
                                    bad_peers.insert(peer);
                                    attempt = None;
                                    last_error =
                                        Some("metadata request rejected by peer".to_owned());
                                }
                            }
                            MetadataMessage::Request { piece } => {
                                // 元数据尚未取得，按 BEP 9 向请求方返回 Reject（有界通道）。
                                if let Some(link) = peer_links.get(&peer) {
                                    if let Some(remote_id) = link.remote_metadata_id {
                                        link.send_response(
                                            remote_id,
                                            &MetadataMessage::Reject { piece },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                PeerEvent::Disconnected { peer, .. } => {
                    peer_links.remove(&peer);
                    bad_peers.remove(&peer);
                    if attempt.as_ref().is_some_and(|current| current.peer == peer) {
                        attempt = None;
                        last_error = Some("metadata peer disconnected".to_owned());
                    }
                    if peer_links.is_empty() {
                        return Err("all peers disconnected before metadata".to_owned());
                    }
                }
                _ => {}
            }
        }
    })
    .await;
    // peer_guard 在函数返回（含被取消）时 abort 全部 metadata peer 任务。
    match exchange {
        Ok(result) => result,
        Err(_) => Err("metadata fetch timed out".to_owned()),
    }
}

async fn run_torrent_inner(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    priorities: Vec<FilePriority>,
    shared: &Arc<SessionInner>,
    generation: u64,
    details: Arc<Mutex<TorrentDetails>>,
    inbound_rx: mpsc::Receiver<InboundPeer>,
    peer_hint_rx: mpsc::Receiver<SocketAddr>,
    trusted_owned: Option<Vec<bool>>,
) -> Result<(), String> {
    let piece_count = storage.piece_count() as usize;
    let (verified_owned, corrected) = match trusted_owned {
        Some(valid) => {
            // recheck 刚完成全量校验：直接使用该位图，避免二次读盘。
            (valid, false)
        }
        None => {
            let claimed = shared.load_resume_owned(meta, piece_count);
            let storage_clone = Arc::clone(storage);
            match tokio::task::spawn_blocking(move || {
                let skip = storage_clone.uncreated_unowned_skip_bitmap(&claimed);
                let mut valid = claimed.clone();
                let mut corrected = false;
                for index in 0..piece_count {
                    if skip.get(index).copied().unwrap_or(false) {
                        // 懒创建文件未落盘且 resume 未拥有：读盘必为全 0，跳过校验保持未拥有。
                        continue;
                    }
                    let verified = storage_clone.verify_piece(index as u32).unwrap_or(false);
                    if verified != claimed[index] {
                        valid[index] = verified;
                        corrected = true;
                    }
                }
                (valid, corrected)
            })
            .await
            {
                Ok(result) => result,
                Err(err) => {
                    let message = format!("storage verify task failed: {err}");
                    let empty = Progress {
                        downloaded: 0,
                        uploaded: 0,
                        completed_pieces: 0,
                        connected_peers: 0,
                        connected_seeds: 0,
                        selected_length: 0,
                        selected_downloaded: 0,
                    };
                    publish_status(
                        shared,
                        id,
                        meta,
                        TorrentState::Failed,
                        &empty,
                        Some(message.clone()),
                        generation,
                        storage.save_path(),
                    );
                    return Err(message);
                }
            }
        }
    };
    if corrected {
        let shared = Arc::clone(shared);
        let meta = meta.clone();
        let storage = Arc::clone(storage);
        let owned = verified_owned.clone();
        let priorities_for_save = priorities.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = shared.save_progress_if_current(
                id,
                generation,
                &meta,
                &storage,
                &owned,
                &priorities_for_save,
                false,
            );
        })
        .await;
    }

    let mut picker = Picker::new(meta.total_length, meta.piece_length);
    let files_layout: Vec<(u64, u64)> = meta
        .files
        .iter()
        .map(|file| (file.offset, file.length))
        .collect();
    let piece_priorities = piece_priority_map(
        meta.total_length,
        meta.piece_length,
        &files_layout,
        &priorities,
    );
    picker.set_piece_priorities(&piece_priorities);
    let file_downloaded = compute_file_downloaded(meta, &verified_owned);
    let selected_length = meta
        .files
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            priorities.get(*index).copied().unwrap_or_default() != FilePriority::Skip
        })
        .fold(0u64, |total, (_, file)| total.saturating_add(file.length));
    let selected_downloaded = file_downloaded
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            priorities.get(*index).copied().unwrap_or_default() != FilePriority::Skip
        })
        .fold(0u64, |total, (_, bytes)| total.saturating_add(*bytes));
    if shared.is_current_generation(id, generation) {
        if let Ok(mut details) = details.lock() {
            details.pieces_owned = verified_owned.clone();
            for (index, file) in details.files.iter_mut().enumerate() {
                file.downloaded = file_downloaded.get(index).copied().unwrap_or(0);
                if let Some(priority) = priorities.get(index) {
                    file.priority = *priority;
                }
            }
        }
    }
    let mut progress = Progress {
        downloaded: 0,
        uploaded: 0,
        completed_pieces: 0,
        connected_peers: 0,
        connected_seeds: 0,
        selected_length,
        selected_downloaded,
    };
    for (index, &owned) in verified_owned.iter().enumerate() {
        if owned && picker.mark_piece_owned(index as u32) {
            progress.completed_pieces += 1;
            // BF-PS-05：downloaded 统计口径与选择性下载一致——Skip 分片即使已在磁盘
            // 上校验通过，其字节也不计入 downloaded（announce left 与选中口径对齐）。
            if picker.piece_priority(index as u32) != FilePriority::Skip {
                progress.downloaded += storage.piece_length(index as u32) as u64;
            }
        }
    }

    let (download_permit, seed_permit) = if picker.is_complete() {
        let slots = shared.seed_slots();
        let permit = match slots.acquire_owned().await {
            Ok(permit) => permit,
            Err(err) => {
                let message = format!("seed queue closed: {err}");
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Failed,
                    &progress,
                    Some(message.clone()),
                    generation,
                    storage.save_path(),
                );
                return Err(message);
            }
        };
        (None, Some(permit))
    } else {
        let slots = shared.download_slots();
        let permit = match slots.acquire_owned().await {
            Ok(permit) => permit,
            Err(err) => {
                let message = format!("download queue closed: {err}");
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Failed,
                    &progress,
                    Some(message.clone()),
                    generation,
                    storage.save_path(),
                );
                return Err(message);
            }
        };
        (Some(permit), None)
    };

    download(
        id,
        meta,
        storage,
        priorities,
        shared,
        generation,
        details,
        picker,
        progress,
        download_permit,
        seed_permit,
        inbound_rx,
        peer_hint_rx,
    )
    .await
}

async fn discover_peers(
    meta: &TorrentMeta,
    shared: &SessionInner,
    progress: &Progress,
    id: TorrentId,
    generation: u64,
    details: &Mutex<TorrentDetails>,
) -> Result<Vec<SocketAddr>, String> {
    let dht_available = wait_for_dht_node(shared, MAGNET_DHT_READY_TIMEOUT)
        .await
        .is_some();
    if meta.trackers.is_empty() {
        return if dht_available {
            // 仅 DHT 发现：先以空 peer 集合进入下载循环，等待 DHT 服务的 peer 提示。
            Ok(Vec::new())
        } else {
            Err("torrent has no trackers".to_owned())
        };
    }
    let request = AnnounceRequest {
        info_hash: meta.info_hash.0,
        peer_id: shared.peer_id(),
        port: shared.announce_port(),
        uploaded: progress.uploaded,
        downloaded: progress.downloaded,
        left: meta.total_length.saturating_sub(progress.downloaded),
        event: AnnounceEvent::Started,
        // BF-TD-04：session 层尚未持久化 tracker id，首次 announce 传 None。
        tracker_id: None,
    };
    let mut last_error = None;
    for url in &meta.trackers {
        match tracker::announce(url, &request).await {
            Ok(response) => {
                if !response.peers.is_empty() {
                    update_tracker_message(
                        shared,
                        id,
                        generation,
                        details,
                        url,
                        tracker_ok_message(response.peers.len()),
                    );
                    return Ok(response.peers);
                }
                update_tracker_message(shared, id, generation, details, url, tracker_ok_message(0));
                last_error = Some(format!("{url}: tracker returned no peers"));
            }
            Err(err) => {
                update_tracker_message(
                    shared,
                    id,
                    generation,
                    details,
                    url,
                    tracker_error_message(&err),
                );
                last_error = Some(format!("{url}: {err}"));
            }
        }
    }
    if dht_available {
        // tracker 不可用/无 peer 时回退 DHT：空集合启动，由 DHT 服务的 peer 提示继续发现。
        return Ok(Vec::new());
    }
    Err(match last_error {
        Some(message) => format!("tracker announce failed: {message}"),
        None => "tracker returned no peers".to_owned(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn download(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    priorities: Vec<FilePriority>,
    shared: &Arc<SessionInner>,
    generation: u64,
    details: Arc<Mutex<TorrentDetails>>,
    picker: Picker,
    mut progress: Progress,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
    inbound_rx: mpsc::Receiver<InboundPeer>,
    peer_hint_rx: mpsc::Receiver<SocketAddr>,
) -> Result<(), String> {
    let seeding_only = picker.is_complete();
    let peer_addresses =
        match discover_peers(meta, shared, &progress, id, generation, &details).await {
        Ok(addresses) => addresses,
        Err(message) => {
            if seeding_only {
                // 做种任务即使 tracker 无 peer / 通告失败也保持运行：入站通道已注册，
                // 等待对端主动连入（add_inbound_peer），不能在此提前结束任务。
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Completed,
                    &progress,
                    None,
                    generation,
                    storage.save_path(),
                );
                Vec::new()
            } else {
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Failed,
                    &progress,
                    Some(message.clone()),
                    generation,
                    storage.save_path(),
                );
                return Err(message);
            }
        }
    };

    let config = shared.config();
    let ext_handshake = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: if config.pex_enabled {
            Some(UT_PEX_ID)
        } else {
            None
        },
        // 通告实际监听端口（未监听时退回配置值）。
        listen_port: Some(shared.announce_port()),
    }
    .encode();
    let max_peers = config.max_connections.clamp(1, ABSOLUTE_MAX_PEERS);
    let metadata_bytes = raw_dict_value(&meta.raw_bytes, b"info")
        .ok()
        .flatten()
        .map(|bytes| bytes.to_vec());

    let (events_tx, events_rx) = mpsc::channel::<PeerEvent>(EVENT_CHANNEL_CAPACITY);
    // 上传 worker 完成回传通道（事件循环串行累计 uploaded / 刷新状态）。
    let (upload_done_tx, upload_done_rx) = mpsc::channel::<UploadDone>(EVENT_CHANNEL_CAPACITY);
    // 块写入任务通道：事件循环非阻塞入队，单一写 worker 串行执行限速取令牌与磁盘写。
    let (write_tx, write_rx) = mpsc::unbounded_channel::<BlockWriteJob>();
    let (write_done_tx, write_done_rx) = mpsc::channel::<BlockWriteDone>(EVENT_CHANNEL_CAPACITY);
    let write_task = spawn_block_write_worker(
        write_rx,
        Arc::clone(storage),
        Arc::clone(shared),
        id,
        generation,
        write_done_tx,
    );
    let (stale_tick, stale_ttl) = stale_request_timing();
    let mut choke = ChokeAlgorithm::new(MAX_UNCHOKED);
    let initial_bitfield = encode_bitfield(&picker.owned_bits());
    let mut peers = HashMap::new();
    let mut seen = HashSet::new();
    let mut next_peer = 1u64;
    for address in peer_addresses
        .into_iter()
        .filter(|address| seen.insert(*address))
        .take(max_peers)
    {
        let peer = next_peer;
        next_peer += 1;
        let handle = spawn_peer(
            peer,
            address,
            meta.info_hash.0,
            shared.peer_id(),
            storage.piece_count(),
            events_tx.clone(),
        );
        choke.add_peer(peer);
        let _ = handle.ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: ext_handshake.clone(),
        });
        let _ = handle
            .ctrl_tx
            .send(PeerCommand::Bitfield(initial_bitfield.clone()));
        let _ = handle.ctrl_tx.send(PeerCommand::Interested);
        let (upload_tx, upload_rx) = mpsc::channel::<UploadJob>(UPLOAD_QUEUE_CAPACITY);
        let upload_task = spawn_upload_worker(
            upload_rx,
            handle.cmd_tx.clone(),
            Arc::clone(storage),
            Arc::clone(shared),
            upload_done_tx.clone(),
        );
        peers.insert(
            peer,
            PeerState {
                addr: address,
                cmd_tx: handle.cmd_tx,
                ctrl_tx: handle.ctrl_tx,
                task: handle.task,
                upload_tx,
                upload_task,
                choked: true,
                am_choking: true,
                pieces_have: 0,
                is_seed: false,
                remote_ut_metadata: None,
                remote_ut_pex: None,
                metadata_responses_sent: 0,
                pex_announced: false,
                // 出站连接的对端能力位由 peer 任务持有，这里默认 false；
                // 入站连接在 add_inbound_peer 中从握手保留位记录。
                remote_extended: false,
                remote_fast: false,
                remote_dht: false,
            },
        );
    }
    progress.connected_peers = peers.len();

    let downloader = Downloader {
        id,
        meta,
        storage: Arc::clone(storage),
        priorities,
        shared: Arc::clone(shared),
        generation,
        progress,
        picker,
        peers,
        received_blocks: (0..storage.piece_count())
            .map(|_| HashSet::new())
            .collect(),
        written_blocks: (0..storage.piece_count())
            .map(|_| HashSet::new())
            .collect(),
        events_rx,
        events_tx,
        inbound_rx,
        peer_hint_rx,
        upload_done_tx,
        upload_done_rx,
        write_tx,
        write_done_rx,
        write_task,
        stale_tick,
        stale_ttl,
        io_retries: HashMap::new(),
        next_peer,
        seen_peers: seen,
        ext_handshake,
        metadata_bytes,
        download_permit,
        seed_permit,
        seed_slots: shared.seed_slots(),
        seeding: seeding_only,
        choke,
        details,
    };
    downloader.run().await
}

struct Downloader<'a> {
    id: TorrentId,
    meta: &'a TorrentMeta,
    storage: Arc<TorrentStorage>,
    priorities: Vec<FilePriority>,
    shared: Arc<SessionInner>,
    generation: u64,
    progress: Progress,
    picker: Picker,
    peers: HashMap<u64, PeerState>,
    received_blocks: Vec<HashSet<u32>>,
    /// 已由写 worker 成功落盘的块（按分片），用于判断整片何时可校验。
    written_blocks: Vec<HashSet<u32>>,
    events_rx: mpsc::Receiver<PeerEvent>,
    events_tx: mpsc::Sender<PeerEvent>,
    inbound_rx: mpsc::Receiver<InboundPeer>,
    /// DHT/LSD 等发现来源投递的 peer 提示地址。
    peer_hint_rx: mpsc::Receiver<SocketAddr>,
    /// 上传 worker 完成回传。
    upload_done_tx: mpsc::Sender<UploadDone>,
    upload_done_rx: mpsc::Receiver<UploadDone>,
    /// 块写入任务入队（事件循环非阻塞发送）。
    write_tx: mpsc::UnboundedSender<BlockWriteJob>,
    /// 块写入完成回传。
    write_done_rx: mpsc::Receiver<BlockWriteDone>,
    /// 块写入 worker 句柄，Drop 时 abort。
    write_task: JoinHandle<()>,
    /// BF-PS-01 陈旧在途请求驱逐周期/TTL。
    stale_tick: Duration,
    stale_ttl: Duration,
    /// BF-PS-02 每个分片的运行期 I/O 错误重试计数。
    io_retries: HashMap<u32, u32>,
    next_peer: u64,
    seen_peers: HashSet<SocketAddr>,
    ext_handshake: Vec<u8>,
    metadata_bytes: Option<Vec<u8>>,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
    seed_slots: Arc<Semaphore>,
    seeding: bool,
    choke: ChokeAlgorithm,
    details: Arc<Mutex<TorrentDetails>>,
}

impl Drop for Downloader<'_> {
    fn drop(&mut self) {
        for state in self.peers.values() {
            state.task.abort();
            state.upload_task.abort();
        }
        self.write_task.abort();
    }
}

impl Downloader<'_> {
    fn publish_state(&self, state: TorrentState, error: Option<String>) {
        publish_status(
            &self.shared,
            self.id,
            self.meta,
            state,
            &self.progress,
            error,
            self.generation,
            self.storage.save_path(),
        );
    }

    /// 将 peers 同步到详情（按地址排序）并更新已连接 seed peer 数量。
    fn sync_peer_details(&mut self) {
        let total_pieces = self.storage.piece_count();
        let mut peer_details: Vec<PeerDetails> = self
            .peers
            .values()
            .map(|state| PeerDetails {
                addr: state.addr,
                pieces_have: state.pieces_have,
                total_pieces,
                is_seed: state.is_seed,
                is_choked: state.choked,
                am_choking: state.am_choking,
                ..Default::default()
            })
            .collect();
        peer_details.sort_by_key(|peer| peer.addr);
        self.progress.connected_peers = self.peers.len();
        self.progress.connected_seeds = peer_details.iter().filter(|peer| peer.is_seed).count();
        if self.shared.is_current_generation(self.id, self.generation) {
            if let Ok(mut details) = self.details.lock() {
                details.peers = peer_details;
            }
        }
    }

    async fn run(mut self) -> Result<(), String> {
        self.sync_peer_details();
        if self.seeding {
            self.publish_state(TorrentState::Completed, None);
        } else {
            self.publish_state(TorrentState::Downloading, None);
        }
        let result = self.run_loop().await;
        match &result {
            Ok(()) => self.publish_state(TorrentState::Completed, None),
            Err(message) => {
                if self.picker.is_complete() {
                    self.publish_state(TorrentState::Completed, None);
                } else {
                    self.publish_state(TorrentState::Failed, Some(message.clone()));
                }
            }
        }
        result
    }

    async fn run_loop(&mut self) -> Result<(), String> {
        // 把接收端移出 self，避免 select 分支内调用 &mut self 方法时的借用冲突。
        let mut events_rx = std::mem::replace(&mut self.events_rx, mpsc::channel(1).1);
        let mut inbound_rx = std::mem::replace(&mut self.inbound_rx, mpsc::channel(1).1);
        let mut inbound_open = true;
        let mut peer_hint_rx = std::mem::replace(&mut self.peer_hint_rx, mpsc::channel(1).1);
        let mut peer_hint_open = true;
        let mut upload_done_rx = std::mem::replace(&mut self.upload_done_rx, mpsc::channel(1).1);
        let mut write_done_rx = std::mem::replace(&mut self.write_done_rx, mpsc::channel(1).1);
        let mut stale_interval = tokio::time::interval_at(
            tokio::time::Instant::now() + self.stale_tick,
            self.stale_tick,
        );
        let mut upload_done_open = true;
        let mut write_done_open = true;
        loop {
            tokio::select! {
                biased;
                maybe_event = events_rx.recv() => {
                    let Some(event) = maybe_event else {
                        if self.picker.is_complete() {
                            return Ok(());
                        }
                        return Err("all peers disconnected before completion".to_owned());
                    };
                    self.handle_peer_event(event).await?;
                }
                maybe_inbound = async {
                    if inbound_open {
                        inbound_rx.recv().await
                    } else {
                        std::future::pending::<Option<InboundPeer>>().await
                    }
                } => {
                    match maybe_inbound {
                        Some(inbound) => self.add_inbound_peer(inbound),
                        None => inbound_open = false,
                    }
                }
                maybe_hint = async {
                    if peer_hint_open {
                        peer_hint_rx.recv().await
                    } else {
                        std::future::pending::<Option<SocketAddr>>().await
                    }
                } => {
                    match maybe_hint {
                        Some(addr) => {
                            if self.shared.peer_allowed(addr.ip()) {
                                self.add_discovered_peer(addr).await;
                            }
                        }
                        None => peer_hint_open = false,
                    }
                }
                maybe_done = upload_done_rx.recv(), if upload_done_open => {
                    match maybe_done {
                        Some(done) => self.handle_upload_done(done),
                        None => upload_done_open = false,
                    }
                }
                maybe_done = write_done_rx.recv(), if write_done_open => {
                    match maybe_done {
                        Some(done) => self.handle_block_write_done(done).await?,
                        None => write_done_open = false,
                    }
                }
                _ = stale_interval.tick() => {
                    // BF-PS-01：周期性驱逐超时在途请求并重新填充流水线，
                    // 避免只发 keep-alive 不交付块的 peer 永久占用请求槽。
                    let expired = self
                        .picker
                        .expire_stale_requests(Instant::now(), self.stale_ttl);
                    if expired > 0 {
                        self.fill_unchoked().await;
                    }
                }
            }
        }
    }

    async fn handle_peer_event(&mut self, event: PeerEvent) -> Result<(), String> {
        // peer 首次产生活动事件即视为连接已建立：向其他 peer 广播 PEX added。
        if !matches!(&event, PeerEvent::Disconnected { .. }) {
            self.note_peer_activity(event.peer());
        }
        match event {
                PeerEvent::Bitfield { peer, pieces } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        let total_pieces = self.storage.piece_count();
                        let pieces_have = pieces
                            .iter()
                            .take(total_pieces as usize)
                            .filter(|&&has| has)
                            .count() as u32;
                        state.pieces_have = pieces_have;
                        state.is_seed = total_pieces > 0 && pieces_have >= total_pieces;
                    }
                    if self.peers.contains_key(&peer) {
                        self.picker.add_peer(peer, &pieces);
                        self.sync_peer_details();
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Have { peer, piece } => {
                    if self.peers.contains_key(&peer) {
                        if self.picker.peer_has_piece(peer, piece) {
                            let total_pieces = self.storage.piece_count();
                            if let Some(state) = self.peers.get_mut(&peer) {
                                state.pieces_have =
                                    state.pieces_have.saturating_add(1).min(total_pieces);
                                if total_pieces > 0 && state.pieces_have >= total_pieces {
                                    state.is_seed = true;
                                }
                            }
                        }
                        self.sync_peer_details();
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Unchoked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = false;
                    }
                    self.sync_peer_details();
                    self.fill_pipeline(peer).await;
                }
                PeerEvent::Choked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = true;
                    }
                    self.sync_peer_details();
                    self.picker.cancel_peer(peer);
                }
                PeerEvent::Interested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, true);
                        self.apply_choke_actions();
                    }
                }
                PeerEvent::NotInterested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, false);
                        self.apply_choke_actions();
                    }
                }
                PeerEvent::Request {
                    peer,
                    index,
                    begin,
                    length,
                } => {
                    self.handle_request(peer, index, begin, length).await?;
                }
                PeerEvent::Disconnected { peer, reason } => {
                    if let Some(state) = self.peers.get(&peer) {
                        if state.pex_announced && self.shared.config().pex_enabled {
                            let pex_payload = PexMessage {
                                added: Vec::new(),
                                dropped: vec![state.addr],
                            }
                            .encode();
                            for (other, other_state) in self.peers.iter() {
                                if *other == peer {
                                    continue;
                                }
                                if let Some(remote_id) = other_state.remote_ut_pex {
                                    let _ = other_state.ctrl_tx.send(PeerCommand::Extended {
                                        id: remote_id,
                                        payload: pex_payload.clone(),
                                    });
                                }
                            }
                        }
                    }
                    if let Some(state) = self.peers.remove(&peer) {
                        state.task.abort();
                        state.upload_task.abort();
                        self.seen_peers.remove(&state.addr);
                    }
                    self.picker.remove_peer(peer);
                    let choke_actions = self.choke.remove_peer(peer);
                    self.apply_choke_action_list(choke_actions);
                    self.sync_peer_details();
                    self.publish_state(
                        if self.picker.is_complete() {
                            TorrentState::Completed
                        } else {
                            TorrentState::Downloading
                        },
                        None,
                    );
                    if self.peers.is_empty() {
                        if self.picker.is_complete() {
                            // 已完成/做种任务保持运行，继续等待入站连接（inbound 通道），
                            // 不随最后一个 peer 断开而结束；任务在暂停/移除/Session Drop 时中止。
                            return Ok(());
                        }
                        return Err(format!("all peers disconnected before completion: {reason}"));
                    }
                }
                PeerEvent::Block { peer, block, data } => {
                    self.handle_block(peer, block, data).await?;
                }
                PeerEvent::Extended { peer, id, payload } => {
                    self.handle_extended(peer, id, payload).await?;
                }
                // ---- BEP 6 fast extension 事件（Task 1 仅接收/记录，不主动调度）----
                PeerEvent::HaveAll { peer } => {
                    if self.peers.contains_key(&peer) {
                        let total = self.storage.piece_count();
                        if let Some(state) = self.peers.get_mut(&peer) {
                            state.pieces_have = total;
                            state.is_seed = true;
                        }
                        let all = vec![true; total as usize];
                        self.picker.add_peer(peer, &all);
                        self.sync_peer_details();
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::HaveNone { peer } => {
                    if self.peers.contains_key(&peer) {
                        if let Some(state) = self.peers.get_mut(&peer) {
                            state.pieces_have = 0;
                            state.is_seed = false;
                        }
                        let none = vec![false; self.storage.piece_count() as usize];
                        self.picker.add_peer(peer, &none);
                        self.sync_peer_details();
                    }
                }
                PeerEvent::Suggest { .. } => {}
                PeerEvent::AllowedFast { .. } => {}
                PeerEvent::Rejected { .. } => {}
            }
            Ok(())
    }

    /// 处理监听器路由来的入站连接：按 `max_connections` 截断、生成 peer id、
    /// 以 Acceptor 角色启动 peer 流，并把对端握手能力位记入 [`PeerState`]。
    fn add_inbound_peer(&mut self, inbound: InboundPeer) {
        let max_peers = self
            .shared
            .config()
            .max_connections
            .clamp(1, ABSOLUTE_MAX_PEERS);
        // 同一地址已连接：关闭新连接。
        if self.seen_peers.contains(&inbound.addr) {
            return;
        }
        // 达到连接上限：直接丢弃 InboundPeer（drop 其 stream 即关闭连接）。
        if self.peers.len() >= max_peers {
            return;
        }
        let peer = self.next_peer;
        self.next_peer += 1;
        self.seen_peers.insert(inbound.addr);

        // 监听器已读走 68 字节握手；用前缀重放让 Acceptor 走统一的校验/握手流程。
        let replay = PrefixedStream::new(inbound.stream, inbound.remote.encode().to_vec());
        let handle = spawn_peer_stream(
            peer,
            inbound.addr,
            replay,
            HandshakeRole::Acceptor,
            self.meta.info_hash.0,
            self.shared.peer_id(),
            HandshakeFlags::all(),
            self.storage.piece_count(),
            self.events_tx.clone(),
        );
        self.choke.add_peer(peer);
        let _ = handle.ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: self.ext_handshake.clone(),
        });
        let _ = handle.ctrl_tx.send(PeerCommand::Bitfield(encode_bitfield(
            &self.picker.owned_bits(),
        )));
        let _ = handle.ctrl_tx.send(PeerCommand::Interested);
        let (upload_tx, upload_rx) = mpsc::channel::<UploadJob>(UPLOAD_QUEUE_CAPACITY);
        let upload_task = spawn_upload_worker(
            upload_rx,
            handle.cmd_tx.clone(),
            Arc::clone(&self.storage),
            Arc::clone(&self.shared),
            self.upload_done_tx.clone(),
        );
        self.peers.insert(
            peer,
            PeerState {
                addr: inbound.addr,
                cmd_tx: handle.cmd_tx,
                ctrl_tx: handle.ctrl_tx,
                task: handle.task,
                upload_tx,
                upload_task,
                choked: true,
                am_choking: true,
                pieces_have: 0,
                is_seed: false,
                remote_ut_metadata: None,
                remote_ut_pex: None,
                metadata_responses_sent: 0,
                pex_announced: false,
                remote_extended: inbound.remote.supports_extended(),
                remote_fast: inbound.remote.supports_fast(),
                remote_dht: inbound.remote.supports_dht(),
            },
        );
        self.sync_peer_details();
        self.publish_state(
            if self.picker.is_complete() {
                TorrentState::Completed
            } else {
                TorrentState::Downloading
            },
            None,
        );
    }

    async fn handle_extended(&mut self, peer: u64, id: u8, payload: Vec<u8>) -> Result<(), String> {
        if id == EXT_HANDSHAKE_ID {
            let Ok(handshake) = ExtendedHandshake::decode(&payload) else {
                return Ok(());
            };
            if let Some(state) = self.peers.get_mut(&peer) {
                // BEP 10：仅当本次握手显式携带对应键时更新映射；0 表示禁用（清空），
                // 缺席保持旧值。远端 id 0 只用于握手，绝不保存为可发送的扩展 id。
                if let Some(id) = handshake.ut_metadata {
                    state.remote_ut_metadata = (id != 0).then_some(id);
                }
                if let Some(id) = handshake.ut_pex {
                    state.remote_ut_pex = (id != 0).then_some(id);
                }
            }
            return Ok(());
        }
        if id == UT_METADATA_ID {
            let Ok(message) = MetadataMessage::decode(&payload) else {
                return Ok(());
            };
            if let MetadataMessage::Request { piece } = message {
                let Some((remote_id, cmd_tx)) = self.peers.get_mut(&peer).and_then(|state| {
                    let remote_id = state.remote_ut_metadata?;
                    if state.metadata_responses_sent >= MAX_METADATA_RESPONSES_PER_PEER {
                        return None;
                    }
                    state.metadata_responses_sent =
                        state.metadata_responses_sent.saturating_add(1);
                    Some((remote_id, state.cmd_tx.clone()))
                }) else {
                    return Ok(());
                };
                let response = match &self.metadata_bytes {
                    Some(info_bytes) => {
                        let total = info_bytes.len();
                        let start = (piece as usize).checked_mul(METADATA_PIECE_SIZE);
                        match start {
                            Some(start) if start < total => {
                                let end = (start + METADATA_PIECE_SIZE).min(total);
                                MetadataMessage::Data {
                                    piece,
                                    total_size: total as u32,
                                    metadata: info_bytes[start..end].to_vec(),
                                }
                            }
                            _ => MetadataMessage::Reject { piece },
                        }
                    }
                    None => MetadataMessage::Reject { piece },
                };
                // 元数据 Data/Reject 响应走有界数据通道；队列满时丢弃该响应，
                // 由对端按 BEP 9 超时重试，避免无界内存增长。
                let _ = cmd_tx.try_send(PeerCommand::Extended {
                    id: remote_id,
                    payload: response.encode(),
                });
            }
            return Ok(());
        }
        if id == UT_PEX_ID {
            if !self.shared.config().pex_enabled {
                return Ok(());
            }
            let Ok(pex) = PexMessage::decode(&payload) else {
                return Ok(());
            };
            for addr in pex.added {
                self.add_discovered_peer(addr).await;
            }
        }
        Ok(())
    }

    async fn add_discovered_peer(&mut self, addr: SocketAddr) {
        if !self.seen_peers.contains(&addr) && self.seen_peers.len() >= MAX_SEEN_PEERS {
            return;
        }
        let max_peers = self
            .shared
            .config()
            .max_connections
            .clamp(1, ABSOLUTE_MAX_PEERS);
        if self.peers.len() >= max_peers || !self.seen_peers.insert(addr) {
            return;
        }
        let peer = self.next_peer;
        self.next_peer += 1;
        let handle = spawn_peer(
            peer,
            addr,
            self.meta.info_hash.0,
            self.shared.peer_id(),
            self.storage.piece_count(),
            self.events_tx.clone(),
        );
        self.choke.add_peer(peer);
        let _ = handle.ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: self.ext_handshake.clone(),
        });
        let _ = handle
            .ctrl_tx
            .send(PeerCommand::Bitfield(encode_bitfield(&self.picker.owned_bits())));
        let _ = handle.ctrl_tx.send(PeerCommand::Interested);
        let (upload_tx, upload_rx) = mpsc::channel::<UploadJob>(UPLOAD_QUEUE_CAPACITY);
        let upload_task = spawn_upload_worker(
            upload_rx,
            handle.cmd_tx.clone(),
            Arc::clone(&self.storage),
            Arc::clone(&self.shared),
            self.upload_done_tx.clone(),
        );
        self.peers.insert(
            peer,
            PeerState {
                addr,
                cmd_tx: handle.cmd_tx,
                ctrl_tx: handle.ctrl_tx,
                task: handle.task,
                upload_tx,
                upload_task,
                choked: true,
                am_choking: true,
                pieces_have: 0,
                is_seed: false,
                remote_ut_metadata: None,
                remote_ut_pex: None,
                metadata_responses_sent: 0,
                pex_announced: false,
                remote_extended: false,
                remote_fast: false,
                remote_dht: false,
            },
        );
        self.sync_peer_details();
        self.publish_state(
            if self.picker.is_complete() {
                TorrentState::Completed
            } else {
                TorrentState::Downloading
            },
            None,
        );
    }

    /// peer 首次产生活动事件时，向其他已通告 ut_pex 的 peer 广播该 peer 的 added，
    /// 只在连接真正建立后通告，而不是在地址刚被 spawn 时。
    fn note_peer_activity(&mut self, peer: u64) {
        if !self.shared.config().pex_enabled {
            return;
        }
        let addr = match self.peers.get_mut(&peer) {
            Some(state) if !state.pex_announced => {
                state.pex_announced = true;
                state.addr
            }
            _ => return,
        };
        let pex_payload = PexMessage {
            added: vec![addr],
            dropped: Vec::new(),
        }
        .encode();
        for (other, state) in self.peers.iter() {
            if *other == peer {
                continue;
            }
            if let Some(remote_id) = state.remote_ut_pex {
                let _ = state.ctrl_tx.send(PeerCommand::Extended {
                    id: remote_id,
                    payload: pex_payload.clone(),
                });
            }
        }
    }

    async fn fill_pipeline(&mut self, peer: u64) {
        let Some(state) = self.peers.get_mut(&peer) else {
            return;
        };
        if state.choked {
            return;
        }
        while self.picker.in_flight_for(peer) < PER_PEER_PIPELINE {
            let Some(block) = self.picker.pick_for_peer(peer) else {
                break;
            };
            match state.cmd_tx.try_send(PeerCommand::Request(block)) {
                Ok(()) => {}
                Err(_) => {
                    self.picker.take_block(peer, &block);
                    break;
                }
            }
        }
    }

    async fn fill_unchoked(&mut self) {
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, state)| !state.choked)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in ids {
            self.fill_pipeline(peer).await;
        }
    }

    async fn save_resume(&self) {
        let shared = Arc::clone(&self.shared);
        let meta = self.meta.clone();
        let storage = Arc::clone(&self.storage);
        let owned = self.picker.owned_bits();
        let priorities = self.priorities.clone();
        let id = self.id;
        let generation = self.generation;
        let _ = tokio::task::spawn_blocking(move || {
            shared.save_progress_if_current(
                id,
                generation,
                &meta,
                &storage,
                &owned,
                &priorities,
                false,
            )
        })
        .await;
    }

    async fn enter_seeding(&mut self) -> Result<(), String> {
        self.seeding = true;
        self.download_permit = None;
        self.publish_state(TorrentState::Completed, None);
        let slots = Arc::clone(&self.seed_slots);
        let permit = slots
            .acquire_owned()
            .await
            .map_err(|err| format!("seed queue closed: {err}"))?;
        self.seed_permit = Some(permit);
        Ok(())
    }

    async fn handle_block(&mut self, peer: u64, block: BlockId, data: Vec<u8>) -> Result<(), String> {
        let piece = block.piece;
        let was_requested = self.picker.take_block(peer, &block);
        if was_requested {
            let piece_index = piece as usize;
            if piece_index < self.received_blocks.len() && !self.picker.is_piece_owned(piece) {
                let expected_len = self.storage.piece_length(piece);
                let valid = block.length as usize == data.len()
                    && (block.begin as usize)
                        .checked_add(data.len())
                        .is_some_and(|end| end <= expected_len);
                if valid {
                    self.choke.record_download(peer, u64::from(block.length));
                    // BF-RATE-01：校验通过后非阻塞入队写 worker；限速取令牌与磁盘写
                    // 均在 worker 内进行，事件循环不再 await 限速器。
                    let job = BlockWriteJob {
                        piece,
                        begin: block.begin,
                        piece_index,
                        data,
                    };
                    if self.write_tx.send(job).is_ok()
                        && self.received_blocks[piece_index].insert(block.begin)
                    {
                        // 仅在成功入队后标记 received，避免写队列异常时丢块却占用去重集合。
                        self.picker.mark_block_received(&block);
                    }
                }
            }
        }
        self.apply_choke_actions();
        self.fill_unchoked().await;
        Ok(())
    }

    /// 处理块写 worker 的完成回传：成功则在整片收齐后校验，失败按 BF-PS-02 容错重试。
    async fn handle_block_write_done(
        &mut self,
        done: BlockWriteDone,
    ) -> Result<(), String> {
        let BlockWriteDone {
            piece,
            begin,
            piece_index,
            outcome,
        } = done;
        match outcome {
            BlockWriteOutcome::Aborted => {
                // BF-PS-04：任务代际已过期（暂停/删除/重启），放弃该块写入。
                return Ok(());
            }
            BlockWriteOutcome::Failed(message) => {
                if is_unrecoverable_io_error(&message) {
                    return Err(format!("storage write failed: {message}"));
                }
                let retries = self.io_retries.entry(piece).or_insert(0);
                *retries += 1;
                if *retries > MAX_PIECE_IO_RETRIES {
                    return Err(format!("storage write failed after retries: {message}"));
                }
                // 与哈希不符一致：丢弃整片、清空 received，由 fill_unchoked 重新请求。
                self.picker.discard_piece(piece);
                if piece_index < self.received_blocks.len() {
                    self.received_blocks[piece_index].clear();
                }
                if piece_index < self.written_blocks.len() {
                    self.written_blocks[piece_index].clear();
                }
                self.fill_unchoked().await;
                return Ok(());
            }
            BlockWriteOutcome::Written => {
                if piece_index < self.written_blocks.len() {
                    self.written_blocks[piece_index].insert(begin);
                }
            }
        }
        if piece_index < self.written_blocks.len()
            && self.written_blocks[piece_index].len()
                == self.picker.blocks_per_piece(piece) as usize
            && !self.picker.is_piece_owned(piece)
        {
            self.verify_and_finalize_piece(piece, piece_index).await?;
        }
        Ok(())
    }

    /// 整片收齐后执行校验并落地：BF-PS-04 代际门控，BF-PS-02 校验 I/O 错误有限重试。
    async fn verify_and_finalize_piece(
        &mut self,
        piece: u32,
        piece_index: usize,
    ) -> Result<(), String> {
        let storage = Arc::clone(&self.storage);
        let shared = Arc::clone(&self.shared);
        let id = self.id;
        let generation = self.generation;
        let verify = tokio::task::spawn_blocking(move || {
            // BF-PS-04：执行前检查代际，过期则放弃校验。
            if !shared.is_current_generation(id, generation) {
                return Ok(None);
            }
            match storage.verify_piece(piece) {
                Ok(verified) => {
                    // 执行后再次检查，避免校验期间任务已被暂停/删除。
                    if shared.is_current_generation(id, generation) {
                        Ok(Some(verified))
                    } else {
                        Ok(None)
                    }
                }
                Err(err) => Err(err.to_string()),
            }
        })
        .await;
        let verified = match verify {
            Ok(Ok(Some(verified))) => verified,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(message)) => {
                if is_unrecoverable_io_error(&message) {
                    return Err(format!("storage verify failed: {message}"));
                }
                let retries = self.io_retries.entry(piece).or_insert(0);
                *retries += 1;
                if *retries > MAX_PIECE_IO_RETRIES {
                    return Err(format!("storage verify failed after retries: {message}"));
                }
                self.picker.discard_piece(piece);
                if piece_index < self.received_blocks.len() {
                    self.received_blocks[piece_index].clear();
                }
                if piece_index < self.written_blocks.len() {
                    self.written_blocks[piece_index].clear();
                }
                self.fill_unchoked().await;
                return Ok(());
            }
            Err(err) => {
                // spawn_blocking 任务本身异常（panic/join 失败）：按可恢复错误有限重试。
                let retries = self.io_retries.entry(piece).or_insert(0);
                *retries += 1;
                if *retries > MAX_PIECE_IO_RETRIES {
                    return Err(format!("storage verify task failed: {err}"));
                }
                self.picker.discard_piece(piece);
                if piece_index < self.received_blocks.len() {
                    self.received_blocks[piece_index].clear();
                }
                if piece_index < self.written_blocks.len() {
                    self.written_blocks[piece_index].clear();
                }
                self.fill_unchoked().await;
                return Ok(());
            }
        };
        if verified {
            if self.picker.mark_piece_owned(piece) {
                self.io_retries.remove(&piece);
                let overlaps = files_for_piece(self.meta, piece);
                if self.shared.is_current_generation(self.id, self.generation) {
                    if let Ok(mut details) = self.details.lock() {
                        if let Some(owned) =
                            details.pieces_owned.get_mut(piece as usize)
                        {
                            *owned = true;
                        }
                        for (index, overlap) in overlaps.iter().copied() {
                            if let Some(file) = details.files.get_mut(index) {
                                file.downloaded =
                                    file.downloaded.saturating_add(overlap);
                            }
                        }
                    }
                }
                for (index, overlap) in overlaps {
                    if self.priorities.get(index).copied().unwrap_or_default()
                        != FilePriority::Skip
                    {
                        self.progress.selected_downloaded =
                            self.progress.selected_downloaded.saturating_add(overlap);
                    }
                }
                self.progress.completed_pieces += 1;
                self.progress.downloaded += self.storage.piece_length(piece) as u64;
                let have = PeerCommand::Have(piece);
                for state in self.peers.values() {
                    let _ = state.ctrl_tx.send(have.clone());
                }
                self.save_resume().await;
                if self.picker.is_complete() {
                    self.enter_seeding().await?;
                } else {
                    self.publish_state(TorrentState::Downloading, None);
                }
            }
        } else {
            self.picker.discard_piece(piece);
            self.received_blocks[piece_index].clear();
            if piece_index < self.written_blocks.len() {
                self.written_blocks[piece_index].clear();
            }
        }
        Ok(())
    }

    fn apply_choke_actions(&mut self) {
        let actions = self.choke.recompute();
        self.apply_choke_action_list(actions);
    }

    fn apply_choke_action_list(&mut self, actions: Vec<(u64, ChokeAction)>) {
        for (peer, action) in actions {
            let Some(state) = self.peers.get_mut(&peer) else {
                continue;
            };
            match action {
                ChokeAction::Unchoke => {
                    if state.am_choking && state.ctrl_tx.send(PeerCommand::Unchoke).is_ok() {
                        state.am_choking = false;
                    }
                }
                ChokeAction::Choke => {
                    if !state.am_choking && state.ctrl_tx.send(PeerCommand::Choke).is_ok() {
                        state.am_choking = true;
                    }
                }
            }
        }
        self.sync_peer_details();
    }

    async fn handle_request(
        &mut self,
        peer: u64,
        index: u32,
        begin: u32,
        length: u32,
    ) -> Result<(), String> {
        let Some(state) = self.peers.get(&peer) else {
            return Ok(());
        };
        if state.am_choking || length == 0 || length > crate::picker::BLOCK_SIZE {
            return Ok(());
        }
        if state.cmd_tx.capacity() == 0 {
            return Ok(());
        }
        if index >= self.storage.piece_count() || !self.picker.is_piece_owned(index) {
            return Ok(());
        }
        let piece_len = self.storage.piece_length(index) as u64;
        if u64::from(begin) + u64::from(length) > piece_len {
            return Ok(());
        }
        // BF-RATE-01：仅做非阻塞入队；限速取令牌、读盘与发送都在该 peer 的上传
        // worker 内进行，串行事件循环不再被 upload_limiter.acquire 队头阻塞。
        let job = UploadJob {
            index,
            begin,
            length,
        };
        // 队列满（worker 正忙于慢速令牌）时丢弃本次请求，对端会重发。
        let _ = state.upload_tx.try_send(job);
        Ok(())
    }

    /// 上传 worker 完成回传：仅在确实发出 Piece 时累计上传字节并刷新状态。
    fn handle_upload_done(&mut self, done: UploadDone) {
        if done.sent {
            self.progress.uploaded += u64::from(done.length);
            self.publish_state(
                if self.picker.is_complete() {
                    TorrentState::Completed
                } else {
                    TorrentState::Downloading
                },
                None,
            );
        }
    }
}

/// 每个 peer 一个上传 worker：在 worker 内排队取上传令牌、读盘并发送 Piece。
/// 读盘失败（BF-PS-02）只跳过该请求，绝不终止 run_loop。
fn spawn_upload_worker(
    mut rx: mpsc::Receiver<UploadJob>,
    cmd_tx: mpsc::Sender<PeerCommand>,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
    done_tx: mpsc::Sender<UploadDone>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            shared.upload_limiter().acquire(job.length as usize).await;
            let read = tokio::task::spawn_blocking({
                let storage = Arc::clone(&storage);
                let (index, begin, length) = (job.index, job.begin, job.length);
                move || storage.read_block(index, begin, length)
            })
            .await;
            let mut sent = false;
            match read {
                Ok(Ok(data)) => {
                    if cmd_tx
                        .try_send(PeerCommand::Piece {
                            index: job.index,
                            begin: job.begin,
                            data,
                        })
                        .is_ok()
                    {
                        sent = true;
                    }
                }
                // BF-PS-02：上传路径 read_block 失败只跳过该请求，不 return Err。
                Ok(Err(_)) => {}
                Err(_) => {}
            }
            let _ = done_tx
                .send(UploadDone {
                    length: job.length,
                    sent,
                })
                .await;
        }
    })
}

/// 全局块写 worker：在 worker 内排队取下载令牌、执行代际门控并写盘，完成后回传。
fn spawn_block_write_worker(
    mut rx: mpsc::UnboundedReceiver<BlockWriteJob>,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
    id: TorrentId,
    generation: u64,
    done_tx: mpsc::Sender<BlockWriteDone>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            shared.download_limiter().acquire(job.data.len()).await;
            let storage = Arc::clone(&storage);
            let shared = Arc::clone(&shared);
            let piece = job.piece;
            let begin = job.begin;
            let data = job.data;
            let write = tokio::task::spawn_blocking(move || {
                // BF-PS-04：执行前检查代际，过期即放弃写入。
                if !shared.is_current_generation(id, generation) {
                    return BlockWriteOutcome::Aborted;
                }
                match storage.write_block(piece, begin, &data) {
                    Ok(()) => {
                        // 执行后再次检查，避免写入期间任务被暂停/删除。
                        if shared.is_current_generation(id, generation) {
                            BlockWriteOutcome::Written
                        } else {
                            BlockWriteOutcome::Aborted
                        }
                    }
                    Err(err) => BlockWriteOutcome::Failed(err.to_string()),
                }
            })
            .await;
            let outcome = match write {
                Ok(outcome) => outcome,
                Err(err) => BlockWriteOutcome::Failed(format!("storage task failed: {err}")),
            };
            let _ = done_tx
                .send(BlockWriteDone {
                    piece: job.piece,
                    begin: job.begin,
                    piece_index: job.piece_index,
                    outcome,
                })
                .await;
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sha1::{Digest, Sha1};

    use super::*;
    use crate::bencode::{Value, encode};

    #[test]
    fn build_torrent_bytes_preserves_all_trackers() {
        let mut info = BTreeMap::new();
        info.insert(b"length".to_vec(), Value::Int(4));
        info.insert(b"name".to_vec(), Value::Bytes(b"data.bin".to_vec()));
        info.insert(b"piece length".to_vec(), Value::Int(4));
        info.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 20]));
        let info_bytes = encode(&Value::Dict(info));
        let info_hash = hex::encode(Sha1::digest(&info_bytes).as_slice());
        let magnet = MagnetLink::parse(&format!(
            "magnet:?xt=urn:btih:{info_hash}&tr=http%3A%2F%2Ftracker1.example%2Fannounce&tr=udp%3A%2F%2Ftracker2.example%3A80"
        ))
        .unwrap();
        let raw = build_torrent_bytes(&magnet, &info_bytes);
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        assert_eq!(meta.info_hash, magnet.info_hash);
        assert_eq!(
            meta.trackers,
            vec![
                "http://tracker1.example/announce".to_owned(),
                "udp://tracker2.example:80".to_owned(),
            ]
        );
    }
}
