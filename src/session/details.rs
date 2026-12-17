//! 任务详情、事件类型与纯计算 helper（速率、文件分片重叠）。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crate::metainfo::TorrentMeta;
use crate::picker::FilePriority;

use super::TorrentId;

/// 单个任务的完整详情快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentDetails {
    pub id: TorrentId,
    pub name: String,
    pub info_hash: Option<String>,
    pub save_path: PathBuf,
    pub files: Vec<FileDetails>,
    pub trackers: Vec<TrackerDetails>,
    pub peers: Vec<PeerDetails>,
    pub pieces_owned: Vec<bool>,
    /// 任务类别（`None` 表示未分类）。
    pub category: Option<String>,
    /// 任务标签（升序去重）。
    pub tags: Vec<String>,
}

/// 单个文件的下载详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDetails {
    pub index: usize,
    pub path: String,
    pub length: u64,
    pub downloaded: u64,
    pub priority: FilePriority,
}

/// 单个 tracker 的通告状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerDetails {
    pub url: String,
    pub message: String,
}

/// peer 传输层类型（M5 Task 5 接入 uTP；此处仅为详情接缝）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Transport {
    /// 传统 TCP 传输（默认）。
    #[default]
    Tcp,
    /// uTP（BEP 29）传输。
    Utp,
}

/// peer 来源（M5 Task 2/6/11 等接入；此处仅为详情接缝）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PeerSource {
    /// tracker 通告（默认）。
    #[default]
    Tracker,
    /// DHT 发现。
    Dht,
    /// PEX 对等交换。
    Pex,
    /// LSD 本地发现（BEP 14）。
    Lsd,
    /// 入站连接。
    Inbound,
    /// web seed（BEP 19/17）。
    WebSeed,
}

/// 单个已连接 peer 的详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDetails {
    pub addr: SocketAddr,
    pub pieces_have: u32,
    pub total_pieces: u32,
    pub is_seed: bool,
    pub is_choked: bool,
    pub am_choking: bool,
    /// peer 来源（默认 [`PeerSource::Tracker`]；后续任务填充）。
    pub source: PeerSource,
    /// 传输层（默认 [`Transport::Tcp`]；Task 5 填充 uTP）。
    pub transport: Transport,
    /// 是否经过 MSE/PE 加密（默认 false；Task 4 填充）。
    pub encrypted: bool,
}

impl Default for PeerDetails {
    /// 零值语义：地址 `0.0.0.0:0`、计数为 0、布尔为 false，
    /// 来源/传输取各自枚举默认值（Tracker/Tcp）。
    fn default() -> Self {
        Self {
            addr: SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0)),
            pieces_have: 0,
            total_pieces: 0,
            is_seed: false,
            is_choked: false,
            am_choking: false,
            source: PeerSource::default(),
            transport: Transport::default(),
            encrypted: false,
        }
    }
}

/// 会话事件（状态跃迁时广播）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    TorrentAdded { id: TorrentId, name: String },
    MetadataLoaded { id: TorrentId, name: String },
    Completed { id: TorrentId, name: String },
    Error { id: TorrentId, name: String, message: String },
    Removed { id: TorrentId, name: String },
}

/// 速率样本间隔上限：超过 5 秒的间隔视为断档，速率归零。
const MAX_RATE_SAMPLE_GAP: Duration = Duration::from_secs(5);
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// 根据前后两次累计字节与经过时间计算速率（字节/秒）。
///
/// 经过时间为 0、增量不大于 0 或间隔超过 5 秒时返回 0；
/// 中间计算使用 u128 饱和运算防止溢出。
pub fn compute_rate(previous: u64, current: u64, elapsed: Duration) -> u64 {
    let elapsed_nanos = elapsed.as_nanos();
    if elapsed_nanos == 0 || elapsed > MAX_RATE_SAMPLE_GAP {
        return 0;
    }
    let delta = current.saturating_sub(previous);
    if delta == 0 {
        return 0;
    }
    let rate = u128::from(delta)
        .saturating_mul(NANOS_PER_SECOND)
        .saturating_div(elapsed_nanos.max(1));
    u64::try_from(rate).unwrap_or(u64::MAX)
}

/// 返回与指定分片相交的 `(文件索引, 该分片落在文件内的字节数)` 列表。
///
/// 文件按 offset 有序且连续，先用二分定位首个可能相交的文件，避免遍历全部文件。
pub(crate) fn files_for_piece(meta: &TorrentMeta, piece: u32) -> Vec<(usize, u64)> {
    if meta.piece_length == 0 {
        return Vec::new();
    }
    let piece_len = u64::from(meta.piece_length);
    let piece_start = u64::from(piece).saturating_mul(piece_len);
    if piece_start >= meta.total_length {
        return Vec::new();
    }
    let piece_end = piece_start.saturating_add(piece_len).min(meta.total_length);
    let start = meta
        .files
        .partition_point(|file| file.offset.saturating_add(file.length) <= piece_start);
    let mut overlaps = Vec::new();
    for (index, file) in meta.files.iter().enumerate().skip(start) {
        if file.offset >= piece_end {
            break;
        }
        let file_end = file.offset.saturating_add(file.length);
        let overlap_start = file.offset.max(piece_start);
        let overlap_end = file_end.min(piece_end);
        if overlap_end > overlap_start {
            overlaps.push((index, overlap_end - overlap_start));
        }
    }
    overlaps
}

/// 按已拥有分片累计每个文件已下载的字节数。
///
/// 文件范围与分片范围按重叠字节累加；`owned` 中超出元数据分片数的尾部被忽略。
pub(crate) fn compute_file_downloaded(meta: &TorrentMeta, owned: &[bool]) -> Vec<u64> {
    let mut downloaded = vec![0u64; meta.files.len()];
    let piece_count = meta.pieces.len().min(owned.len());
    for (piece, is_owned) in owned.iter().enumerate().take(piece_count) {
        if !*is_owned {
            continue;
        }
        let Ok(piece_index) = u32::try_from(piece) else {
            break;
        };
        for (file_index, overlap) in files_for_piece(meta, piece_index) {
            if let Some(slot) = downloaded.get_mut(file_index) {
                *slot = slot.saturating_add(overlap);
            }
        }
    }
    downloaded
}
