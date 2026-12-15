//! Session：torrent 任务生命周期与下载编排（M1 单 torrent 下载）。

mod choke;
mod peer;
mod rate;
pub mod store;
mod torrent;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};
use tokio::task::JoinHandle;

use crate::metainfo::TorrentMeta;
use crate::storage::{StorageError, TorrentStorage};

/// 默认对外通告端口（M2 仍不监听入站连接）。
pub const DEFAULT_LISTEN_PORT: u16 = 6881;
pub const DEFAULT_MAX_ACTIVE_DOWNLOADS: usize = 3;
pub const DEFAULT_MAX_ACTIVE_SEEDS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    pub listen_port: u16,
    pub download_limit: Option<u64>,
    pub upload_limit: Option<u64>,
    pub max_active_downloads: usize,
    pub max_active_seeds: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            listen_port: DEFAULT_LISTEN_PORT,
            download_limit: None,
            upload_limit: None,
            max_active_downloads: DEFAULT_MAX_ACTIVE_DOWNLOADS,
            max_active_seeds: DEFAULT_MAX_ACTIVE_SEEDS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TorrentId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentState {
    Downloading,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentStatus {
    pub id: TorrentId,
    pub state: TorrentState,
    pub name: String,
    pub total_length: u64,
    pub downloaded: u64,
    pub total_pieces: u32,
    pub completed_pieces: u32,
    pub connected_peers: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionSnapshot {
    pub torrents: Vec<TorrentStatus>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("unknown torrent: {0:?}")]
    UnknownTorrent(TorrentId),
    #[error("download failed: {0}")]
    DownloadFailed(String),
    #[error("timed out waiting for torrent")]
    Timeout,
}

pub struct Session {
    inner: Arc<SessionInner>,
    next_id: AtomicU64,
}

struct SessionInner {
    config: SessionConfig,
    peer_id: [u8; 20],
    statuses: Mutex<BTreeMap<TorrentId, TorrentStatus>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(tasks) = self.inner.tasks.lock() {
            for task in tasks.iter() {
                task.abort();
            }
        }
    }
}

impl SessionInner {
    pub(super) fn set_status(&self, status: TorrentStatus) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(status.id, status);
        }
    }

    pub(super) fn config(&self) -> &SessionConfig {
        &self.config
    }

    pub(super) fn peer_id(&self) -> [u8; 20] {
        self.peer_id
    }
}

impl Session {
    /// 在 tokio 运行时上下文中创建；`add_torrent` 会调用 `tokio::spawn`。
    pub fn new(config: SessionConfig) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                config,
                peer_id: generate_peer_id(),
                statuses: Mutex::new(BTreeMap::new()),
                tasks: Mutex::new(Vec::new()),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn peer_id(&self) -> [u8; 20] {
        self.inner.peer_id
    }

    pub fn add_torrent(
        &self,
        meta: TorrentMeta,
        save_path: impl Into<PathBuf>,
    ) -> Result<TorrentId, SessionError> {
        let save_path = save_path.into();
        let storage = Arc::new(TorrentStorage::open(&meta, &save_path)?);
        let id = TorrentId(self.next_id.fetch_add(1, Ordering::Relaxed));
        self.inner.set_status(TorrentStatus {
            id,
            state: TorrentState::Downloading,
            name: meta.name.clone(),
            total_length: meta.total_length,
            downloaded: 0,
            total_pieces: storage.piece_count(),
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
        });
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            torrent::run_torrent(id, meta, storage, inner).await;
        });
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            tasks.push(handle);
        }
        Ok(id)
    }

    pub fn status(&self, id: TorrentId) -> Option<TorrentStatus> {
        self.inner
            .statuses
            .lock()
            .ok()
            .and_then(|statuses| statuses.get(&id).cloned())
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let torrents = self
            .inner
            .statuses
            .lock()
            .map(|statuses| statuses.values().cloned().collect())
            .unwrap_or_default();
        SessionSnapshot { torrents }
    }

    pub async fn wait_for_completion(
        &self,
        id: TorrentId,
        timeout: Duration,
    ) -> Result<(), SessionError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.status(id) {
                None => return Err(SessionError::UnknownTorrent(id)),
                Some(status) => match status.state {
                    TorrentState::Completed => return Ok(()),
                    TorrentState::Failed => {
                        return Err(SessionError::DownloadFailed(
                            status.error.unwrap_or_else(|| "unknown error".to_owned()),
                        ));
                    }
                    TorrentState::Downloading => {}
                },
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(SessionError::Timeout);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn generate_peer_id() -> [u8; 20] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{nanos}-{}-{seq}", std::process::id());
    let digest = Sha1::digest(seed.as_bytes());
    let mut peer_id = [0u8; 20];
    peer_id[..8].copy_from_slice(b"-RT0100-");
    peer_id[8..].copy_from_slice(&digest[..12]);
    peer_id
}
