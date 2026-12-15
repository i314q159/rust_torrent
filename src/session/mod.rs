//! Session：torrent 任务生命周期、队列/限速与持久化（M2）。

mod choke;
mod peer;
mod rate;
pub mod store;
mod torrent;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::metainfo::TorrentMeta;
use crate::storage::{StorageError, TorrentStorage};

use self::rate::RateLimiter;
use self::store::{Persistence, ResumeData, StoreError, RESUME_VERSION, pack_bitfield};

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
    Queued,
    Downloading,
    Completed,
    Paused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentStatus {
    pub id: TorrentId,
    pub state: TorrentState,
    pub name: String,
    pub total_length: u64,
    pub downloaded: u64,
    pub uploaded: u64,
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
    #[error("store error: {0}")]
    Store(#[from] StoreError),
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

struct TorrentEntry {
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
}

struct SessionInner {
    config: Mutex<SessionConfig>,
    peer_id: [u8; 20],
    statuses: Mutex<BTreeMap<TorrentId, TorrentStatus>>,
    entries: Mutex<BTreeMap<TorrentId, TorrentEntry>>,
    tasks: Mutex<HashMap<TorrentId, JoinHandle<()>>>,
    generations: Mutex<HashMap<TorrentId, u64>>,
    next_generation: AtomicU64,
    persistence: Option<Arc<Persistence>>,
    download_slots: Arc<Semaphore>,
    seed_slots: Arc<Semaphore>,
    download_limiter: Arc<RateLimiter>,
    upload_limiter: Arc<RateLimiter>,
}

impl SessionInner {
    pub(super) fn set_status(&self, status: TorrentStatus) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(status.id, status);
        }
    }

    /// 仅当该 torrent 当前任务代际匹配时写入状态；用于忽略已中止旧任务的滞后写入。
    pub(super) fn set_status_for(&self, generation: u64, status: TorrentStatus) {
        let current = self
            .generations
            .lock()
            .ok()
            .and_then(|generations| generations.get(&status.id).copied());
        if current == Some(generation) {
            self.set_status(status);
        }
    }

    pub(super) fn config(&self) -> SessionConfig {
        self.config
            .lock()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    pub(super) fn peer_id(&self) -> [u8; 20] {
        self.peer_id
    }

    pub(super) fn download_slots(&self) -> Arc<Semaphore> {
        Arc::clone(&self.download_slots)
    }

    pub(super) fn seed_slots(&self) -> Arc<Semaphore> {
        Arc::clone(&self.seed_slots)
    }

    /// 读取磁盘上的 resume 位图；无持久化目录或读取失败时返回全 false。
    pub(super) fn load_resume_owned(&self, meta: &TorrentMeta, piece_count: usize) -> Vec<bool> {
        let Some(persistence) = &self.persistence else {
            return vec![false; piece_count];
        };
        match persistence.load_resume(&meta.info_hash) {
            Ok(Some(resume)) => store::unpack_bitfield(&resume.owned_bitfield, piece_count)
                .unwrap_or_else(|_| vec![false; piece_count]),
            _ => vec![false; piece_count],
        }
    }

    pub(super) fn download_limiter(&self) -> Arc<RateLimiter> {
        Arc::clone(&self.download_limiter)
    }

    // Task 9 接入上传限速路径前暂未使用。
    #[allow(dead_code)]
    pub(super) fn upload_limiter(&self) -> Arc<RateLimiter> {
        Arc::clone(&self.upload_limiter)
    }

    /// 保存当前已校验分片位图与文件元数据到 resume 文件；无持久化目录时为空操作。
    pub(super) fn save_progress(
        &self,
        meta: &TorrentMeta,
        storage: &TorrentStorage,
        owned: &[bool],
    ) -> Result<(), StoreError> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        let files = storage.file_stats()?;
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: storage.save_path().to_path_buf(),
            owned_bitfield: pack_bitfield(owned),
            files: files
                .into_iter()
                .map(|(path, length, modified)| store::ResumeFile {
                    path,
                    length,
                    modified,
                })
                .collect(),
        };
        persistence.save_resume(&resume)
    }

    fn persist_torrent(&self, meta: &TorrentMeta, storage: &TorrentStorage) -> Result<(), StoreError> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        persistence.save_torrent(meta)?;
        if persistence.load_resume(&meta.info_hash)?.is_none() {
            let empty = vec![false; storage.piece_count() as usize];
            self.save_progress(meta, storage, &empty)?;
        }
        Ok(())
    }

    fn save_config(&self) -> Result<(), StoreError> {
        if let Some(persistence) = &self.persistence {
            persistence.save_config(&self.config())?;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            for (_, task) in tasks.drain() {
                task.abort();
            }
        }
    }
}

impl Session {
    /// 在 tokio 运行时上下文中创建；`add_torrent` 会调用 `tokio::spawn`。
    pub fn new(config: SessionConfig) -> Self {
        Self::with_persistence(config, None)
    }

    /// 从数据目录加载 config.toml 与已保存的 torrent/resume，并自动恢复任务。
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, SessionError> {
        let persistence = Arc::new(Persistence::new(data_dir)?);
        let config = match persistence.load_config()? {
            Some(config) => config,
            None => {
                let config = SessionConfig::default();
                persistence.save_config(&config)?;
                config
            }
        };
        let session = Self::with_persistence(config, Some(Arc::clone(&persistence)));
        for meta in persistence.load_torrents()? {
            let save_path = match persistence.load_resume(&meta.info_hash) {
                Ok(Some(resume)) => resume.save_path,
                Ok(None) => {
                    return Err(SessionError::Store(StoreError::InvalidResume(format!(
                        "missing resume data for {}",
                        meta.info_hash
                    ))));
                }
                Err(err) => return Err(err.into()),
            };
            session.add_torrent(meta, save_path)?;
        }
        Ok(session)
    }

    fn with_persistence(config: SessionConfig, persistence: Option<Arc<Persistence>>) -> Self {
        let download_slots = Arc::new(Semaphore::new(config.max_active_downloads.max(1)));
        let seed_slots = Arc::new(Semaphore::new(config.max_active_seeds.max(1)));
        let download_limiter = Arc::new(RateLimiter::new(config.download_limit));
        let upload_limiter = Arc::new(RateLimiter::new(config.upload_limit));
        let inner = SessionInner {
            config: Mutex::new(config),
            peer_id: generate_peer_id(),
            statuses: Mutex::new(BTreeMap::new()),
            entries: Mutex::new(BTreeMap::new()),
            tasks: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            next_generation: AtomicU64::new(1),
            persistence,
            download_slots,
            seed_slots,
            download_limiter,
            upload_limiter,
        };
        Self {
            inner: Arc::new(inner),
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
        self.inner.persist_torrent(&meta, &storage)?;
        self.inner.set_status(TorrentStatus {
            id,
            state: TorrentState::Queued,
            name: meta.name.clone(),
            total_length: meta.total_length,
            downloaded: 0,
            uploaded: 0,
            total_pieces: storage.piece_count(),
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
        });
        if let Ok(mut entries) = self.inner.entries.lock() {
            entries.insert(
                id,
                TorrentEntry {
                    meta: meta.clone(),
                    storage: Arc::clone(&storage),
                },
            );
        }
        self.spawn_task(id);
        Ok(id)
    }

    fn spawn_task(&self, id: TorrentId) {
        let task_data = self.inner.entries.lock().ok().and_then(|entries| {
            entries
                .get(&id)
                .map(|entry| (entry.meta.clone(), Arc::clone(&entry.storage)))
        });
        let Some((meta, storage)) = task_data else {
            return;
        };
        let generation = self.inner.next_generation.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut generations) = self.inner.generations.lock() {
            generations.insert(id, generation);
        }
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            torrent::run_torrent(id, meta, storage, inner, generation).await;
        });
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            if let Some(old) = tasks.insert(id, handle) {
                old.abort();
            }
        }
    }

    /// 暂停 torrent：中止任务并保留当前进度计数，不删除已保存的续传文件。
    pub fn pause_torrent(&self, id: TorrentId) -> Result<(), SessionError> {
        let Some(mut status) = self.status(id) else {
            return Err(SessionError::UnknownTorrent(id));
        };
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            if let Some(handle) = tasks.remove(&id) {
                handle.abort();
            }
        }
        if let Ok(mut generations) = self.inner.generations.lock() {
            generations.remove(&id);
        }
        if status.state != TorrentState::Paused {
            status.state = TorrentState::Paused;
            self.inner.set_status(status);
        }
        Ok(())
    }

    /// 恢复已暂停的 torrent：置为 Queued 并重新启动任务（会重新读取磁盘续传数据）。
    pub fn resume_torrent(&self, id: TorrentId) -> Result<(), SessionError> {
        if let Ok(entries) = self.inner.entries.lock() {
            if !entries.contains_key(&id) {
                return Err(SessionError::UnknownTorrent(id));
            }
        }
        let Some(mut status) = self.status(id) else {
            return Err(SessionError::UnknownTorrent(id));
        };
        if status.state == TorrentState::Paused {
            status.state = TorrentState::Queued;
            status.error = None;
            self.inner.set_status(status);
            self.spawn_task(id);
        }
        Ok(())
    }

    pub fn set_download_limit(&self, limit: Option<u64>) -> Result<(), SessionError> {
        let limit = limit.filter(|&value| value > 0);
        self.inner.download_limiter.set_limit(limit);
        self.update_config(|config| config.download_limit = limit)
    }

    pub fn set_upload_limit(&self, limit: Option<u64>) -> Result<(), SessionError> {
        let limit = limit.filter(|&value| value > 0);
        self.inner.upload_limiter.set_limit(limit);
        self.update_config(|config| config.upload_limit = limit)
    }

    pub fn download_limit(&self) -> Option<u64> {
        self.inner.download_limiter.limit()
    }

    pub fn upload_limit(&self) -> Option<u64> {
        self.inner.upload_limiter.limit()
    }

    fn update_config(&self, update: impl FnOnce(&mut SessionConfig)) -> Result<(), SessionError> {
        if let Ok(mut config) = self.inner.config.lock() {
            update(&mut config);
        }
        self.inner.save_config()?;
        Ok(())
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
                    TorrentState::Queued | TorrentState::Downloading | TorrentState::Paused => {}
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
