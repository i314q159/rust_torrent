//! 配置与任务持久化：config.toml、torrents/<infohash>.torrent 与 .resume.json。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::SessionConfig;
use crate::metainfo::{InfoHash, TorrentMeta};
use crate::storage::StorageError;

pub const RESUME_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml decode error: {0}")]
    TomlDecode(#[from] toml::de::Error),
    #[error("toml encode error: {0}")]
    TomlEncode(#[from] toml::ser::Error),
    #[error("metainfo error: {0}")]
    Metainfo(#[from] crate::metainfo::MetainfoError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("invalid resume data: {0}")]
    InvalidResume(String),
}

/// 持久化到 config.toml 的字段（0 表示不限制）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct StoredConfig {
    listen_port: u16,
    download_limit: u64,
    upload_limit: u64,
    max_active_downloads: usize,
    max_active_seeds: usize,
}

impl Default for StoredConfig {
    fn default() -> Self {
        Self::from_config(&SessionConfig::default())
    }
}

impl StoredConfig {
    fn from_config(config: &SessionConfig) -> Self {
        Self {
            listen_port: config.listen_port,
            download_limit: config.download_limit.unwrap_or(0),
            upload_limit: config.upload_limit.unwrap_or(0),
            max_active_downloads: config.max_active_downloads,
            max_active_seeds: config.max_active_seeds,
        }
    }

    fn to_config(&self) -> SessionConfig {
        SessionConfig {
            listen_port: self.listen_port,
            download_limit: (self.download_limit > 0).then_some(self.download_limit),
            upload_limit: (self.upload_limit > 0).then_some(self.upload_limit),
            max_active_downloads: self.max_active_downloads.max(1),
            max_active_seeds: self.max_active_seeds.max(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeFile {
    pub path: String,
    pub length: u64,
    pub modified: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeData {
    pub version: u32,
    pub info_hash: String,
    pub save_path: PathBuf,
    pub owned_bitfield: String,
    #[serde(default)]
    pub files: Vec<ResumeFile>,
}

/// 把按分片索引的布尔位图打包为 hex 字符串（MSB 优先）。
pub fn pack_bitfield(bits: &[bool]) -> String {
    let mut bytes = vec![0u8; bits.len().div_ceil(8)];
    for (index, &bit) in bits.iter().enumerate() {
        if bit {
            bytes[index / 8] |= 1 << (7 - (index % 8));
        }
    }
    hex::encode(bytes)
}

/// 从 hex 位图还原指定分片数的布尔位图。
pub fn unpack_bitfield(encoded: &str, piece_count: usize) -> Result<Vec<bool>, StoreError> {
    let bytes = hex::decode(encoded)
        .map_err(|_| StoreError::InvalidResume("owned bitfield is not valid hex".into()))?;
    if bytes.len() < piece_count.div_ceil(8) {
        return Err(StoreError::InvalidResume(
            "owned bitfield is shorter than piece count".into(),
        ));
    }
    let mut bits = vec![false; piece_count];
    for (index, slot) in bits.iter_mut().enumerate() {
        *slot = (bytes[index / 8] >> (7 - (index % 8))) & 1 == 1;
    }
    Ok(bits)
}

#[derive(Debug, Clone)]
pub struct Persistence {
    dir: PathBuf,
}

impl Persistence {
    pub fn new(dir: impl AsRef<Path>) -> Result<Self, StoreError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join("torrents"))?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config.toml")
    }

    pub fn torrent_path(&self, info_hash: &InfoHash) -> PathBuf {
        self.dir
            .join("torrents")
            .join(format!("{}.torrent", info_hash.to_hex()))
    }

    pub fn resume_path(&self, info_hash: &InfoHash) -> PathBuf {
        self.dir
            .join("torrents")
            .join(format!("{}.resume.json", info_hash.to_hex()))
    }

    pub fn load_config(&self) -> Result<Option<SessionConfig>, StoreError> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let stored: StoredConfig = toml::from_str(&text)?;
        Ok(Some(stored.to_config()))
    }

    pub fn save_config(&self, config: &SessionConfig) -> Result<(), StoreError> {
        let stored = StoredConfig::from_config(config);
        let text = toml::to_string(&stored)?;
        fs::write(self.config_path(), text)?;
        Ok(())
    }

    pub fn save_torrent(&self, meta: &TorrentMeta) -> Result<(), StoreError> {
        fs::write(self.torrent_path(&meta.info_hash), &meta.raw_bytes)?;
        Ok(())
    }

    pub fn load_torrents(&self) -> Result<Vec<TorrentMeta>, StoreError> {
        let torrents_dir = self.dir.join("torrents");
        let mut paths: Vec<PathBuf> = fs::read_dir(&torrents_dir)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "torrent"))
            .collect();
        paths.sort();
        let mut torrents = Vec::with_capacity(paths.len());
        for path in paths {
            let bytes = fs::read(&path)?;
            torrents.push(TorrentMeta::from_bytes(&bytes)?);
        }
        Ok(torrents)
    }

    pub fn save_resume(&self, resume: &ResumeData) -> Result<(), StoreError> {
        let info_hash = InfoHash::from_hex(&resume.info_hash)
            .ok_or_else(|| StoreError::InvalidResume("invalid info hash".into()))?;
        let text = serde_json::to_string_pretty(resume)?;
        fs::write(self.resume_path(&info_hash), text)?;
        Ok(())
    }

    pub fn load_resume(&self, info_hash: &InfoHash) -> Result<Option<ResumeData>, StoreError> {
        let path = self.resume_path(info_hash);
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let resume: ResumeData = serde_json::from_str(&text)?;
        if resume.version != RESUME_VERSION {
            return Err(StoreError::InvalidResume(format!(
                "unsupported resume version {}",
                resume.version
            )));
        }
        if resume.info_hash != info_hash.to_hex() {
            return Err(StoreError::InvalidResume("info hash mismatch".into()));
        }
        Ok(Some(resume))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::bencode::{Value, encode};
    use crate::metainfo::{InfoHash, TorrentMeta};
    use crate::session::SessionConfig;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rust_torrent_store_test_{}_{}",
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

    fn sha1_of(data: &[u8]) -> [u8; 20] {
        use sha1::{Digest, Sha1};

        let digest = Sha1::digest(data);
        let mut out = [0u8; 20];
        out.copy_from_slice(digest.as_slice());
        out
    }

    fn sample_torrent_raw() -> Vec<u8> {
        let data = b"hello world";
        let mut info = BTreeMap::new();
        info.insert(b"length".to_vec(), Value::Int(data.len() as i64));
        info.insert(b"name".to_vec(), Value::Bytes(b"sample.bin".to_vec()));
        info.insert(b"piece length".to_vec(), Value::Int(16));
        info.insert(b"pieces".to_vec(), Value::Bytes(sha1_of(data).to_vec()));
        let mut root = BTreeMap::new();
        root.insert(
            b"announce".to_vec(),
            Value::Bytes(b"udp://tracker.example:80".to_vec()),
        );
        root.insert(b"info".to_vec(), Value::Dict(info));
        encode(&Value::Dict(root))
    }

    #[test]
    fn config_roundtrip() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        assert!(store.load_config().unwrap().is_none());
        let config = SessionConfig {
            listen_port: 7000,
            download_limit: Some(32_768),
            upload_limit: None,
            max_active_downloads: 2,
            max_active_seeds: 4,
        };
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().unwrap(), Some(config));
    }

    #[test]
    fn torrent_roundtrip_preserves_info_hash_and_raw_bytes() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        store.save_torrent(&meta).unwrap();
        let loaded = store.load_torrents().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].info_hash, meta.info_hash);
        assert_eq!(loaded[0].raw_bytes, raw);
    }

    #[test]
    fn bitfield_pack_unpack_roundtrip_and_validation() {
        let bits = vec![true, false, true, true, false, false, false, false, true];
        let packed = pack_bitfield(&bits);
        assert_eq!(packed, "b080");
        assert_eq!(unpack_bitfield(&packed, bits.len()).unwrap(), bits);
        assert!(matches!(
            unpack_bitfield("zz", 1),
            Err(StoreError::InvalidResume(_))
        ));
        assert!(matches!(
            unpack_bitfield("", 9),
            Err(StoreError::InvalidResume(_))
        ));
    }

    #[test]
    fn resume_roundtrip_and_version_check() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: PathBuf::from("C:/downloads"),
            owned_bitfield: pack_bitfield(&[true]),
            files: vec![ResumeFile {
                path: "sample.bin".into(),
                length: 11,
                modified: Some(1_700_000_000),
            }],
        };
        store.save_resume(&resume).unwrap();
        assert_eq!(
            store.load_resume(&meta.info_hash).unwrap(),
            Some(resume.clone())
        );
        assert!(store
            .load_resume(&InfoHash([0xFF; 20]))
            .unwrap()
            .is_none());

        let mut bad = resume;
        bad.version = 99;
        store.save_resume(&bad).unwrap();
        assert!(matches!(
            store.load_resume(&meta.info_hash),
            Err(StoreError::InvalidResume(_))
        ));
    }
}
