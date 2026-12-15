# M2 可做种与恢复 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成设计 spec 中 M2 里程碑：在基础上传与 choking（简化 tit-for-tat）、暂停/恢复、续传加载与启动校验、全局限速令牌桶、下载/做种并发队列、配置与任务持久化；集成测试验证双向传完、暂停后无下载流量、限速生效、重启后按续传数据恢复进度及启动校验。

**Architecture:** 保持单 Cargo package 与模块边界。新增 `session::store`（config.toml、torrents/<infohash>.torrent、.resume.json）、`session::rate`（令牌桶限速器）、`session::choke`（简化 tit-for-tat 选择器）。`Session` 通过 `tokio::sync::Semaphore` 管理最大活跃下载/做种数，通过可中止的 torrent 任务实现暂停/恢复；`torrent.rs` 的 `Downloader` 负责续传校验、进度落盘、下载/做种生命周期与上传服务；`peer.rs` 增加 writer 命令枚举与上传相关事件。

**Tech Stack:** Rust edition 2024（rustc 1.99.1）、已有依赖 tokio 1.54.2 / reqwest 0.13.5 / sha1 0.10 / hex 0.4.3 / percent-encoding 2.3.2 / thiserror 2.0.21 / proptest 1.12.0（dev），新增 serde 1.0.230（features ["derive"]）、serde_json 1.0.157、toml 1.2.3。

## Global Constraints

- 单 git 仓库、单 Cargo package：不得创建 Cargo workspace 或第二份 `Cargo.toml`。
- 从零实现 BitTorrent 协议逻辑，不引入 librqbit、libtorrent 等 BT 引擎依赖；M2 只新增 serde / serde_json / toml。
- 解析不可信输入不 panic、不使用 `unwrap` / `expect`（测试代码除外）；peer 单条消息长度上限 4 MiB；piece length 2 的幂且 ≤ 32 MiB；bencode 深度上限 64；所有网络交互有超时；上传块长度限制 `0 < length <= picker::BLOCK_SIZE` 且落入已拥有分片边界。
- 许可证 MIT，保留 `LICENSE` 与 `license = "MIT"`；Windows 优先，命令按 PowerShell（pwsh）语法执行；每个任务结束都要 git commit。
- bencode、metainfo、picker、wire、storage 保持同步、不依赖 tokio；异步网络 I/O 与限速等待位于 tracker 与 session。
- 不破坏 M1 行为与测试：既有 `tests/m1_download.rs`、`tests/m0_acceptance.rs` 与全部单元测试必须继续通过。

## M2 Scope Boundaries

- 做种：通过已建立的 peer 连接提供服务（收到 Interested 后按 choking 结果 Unchoke，收到 Request 后从 storage 读取并发送 Piece，分片完成时向对端广播 Have）；**不新增入站 TCP 监听**（无 listen socket），入站接受留到后续里程碑。
- choking：简化 tit-for-tat——在 interested 的 peer 中按从该 peer 下载的字节数降序（平局按 peer id 升序）选出最多 `MAX_UNCHOKED = 4` 个 unchoke；在 Interested/NotInterested/Block/Disconnected 事件时重新计算，无周期性 optimistic unchoke 轮换与定时重算（留到 M3+）。
- 暂停/恢复：`pause_torrent` 中止该 torrent 任务并置 `Paused`（保留进度计数）；`resume_torrent` 重新启动任务并从磁盘续传数据继续；暂停不持久化：通过 `Session::open` 重开的 torrent 自动继续（不恢复暂停状态）。
- 队列：`max_active_downloads` / `max_active_seeds` 用信号量实现；等待下载槽的 torrent 状态为 `Queued`；下载完成后释放下载槽并进入做种（`Completed`），再做种任务等待/持有做种槽。
- 持久化：`config.toml`、`torrents/<infohash>.torrent`（保存原始 .torrent 字节以保持 info hash）、`torrents/<infohash>.resume.json`（版本号 1，hex 位图 + save_path + 文件大小/修改时间）；每个已校验分片完成后保存 resume，`add_torrent` 时若不存在则写入初始 resume；启动时对 resume 中已拥有分片逐个 `verify_piece`，失败的位被清除并重新下载；续传数据保存失败不影响下载继续。
- 限速：全局令牌桶（下载/上传各一），初始令牌 0、容量等于 1 秒配额，0/None 表示不限制；限速等待在下载块写入前与上传块发送前进行；不做每 torrent 限速与替代限速。
- 不做：remove/recheck/文件优先级、super seeding、入站监听、DHT/PEX/扩展协议、uTP/加密/v2、GUI/WebUI。

## File Structure

- `Cargo.toml`（修改）：新增 serde / serde_json / toml
- `src/session/mod.rs`（修改）：`SessionConfig` 扩展；M2 的 `Session::{open, pause_torrent, resume_torrent, set_download_limit, set_upload_limit, download_limit, upload_limit}`、新状态与 SessionInner 字段/方法
- `src/session/store.rs`（新建）：`Persistence`、`ResumeData`、`ResumeFile`、`StoreError`、`pack_bitfield`/`unpack_bitfield`、内联单元测试
- `src/session/rate.rs`（新建）：`RateLimiter` 令牌桶、内联单元测试
- `src/session/choke.rs`（新建）：`ChokeAlgorithm`、`ChokeAction`、内联单元测试
- `src/session/peer.rs`（修改）：`PeerCommand`、上传事件、writer 支持、`encode_bitfield`
- `src/session/torrent.rs`（修改）：M2 下载/续传/做种/上传编排器
- `src/session/tests.rs`（修改）：更新既有测试并新增 Session 配置/暂停恢复/启动加载/bitfield 测试
- `src/metainfo/torrent.rs`、`src/metainfo/tests.rs`（修改）：`TorrentMeta.raw_bytes` 与测试
- `src/storage/mod.rs`、`src/storage/tests.rs`（修改）：`save_path`、`file_stats` 与测试
- `src/picker/mod.rs`、`src/picker/tests.rs`（修改）：`owned_bits` 与测试
- `tests/common/mod.rs`（修改）：可记录请求的假 seeder、双向假 peer
- `tests/m2_resume.rs`（新建）：限速、暂停无流量、队列、重启续传、启动校验集成测试
- `tests/m2_upload.rs`（新建）：双向传完集成测试

---

### Task 1: 新增持久化依赖并扩展 SessionConfig

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/session/mod.rs`
- Modify: `src/session/tests.rs`

**Interfaces:**
- Consumes: 无
- Produces: 依赖 serde 1.0.230（derive）、serde_json 1.0.157、toml 1.2.3；`SessionConfig { listen_port: u16, download_limit: Option<u64>, upload_limit: Option<u64>, max_active_downloads: usize, max_active_seeds: usize }`（derive `Debug, Clone, PartialEq, Eq`）；`DEFAULT_MAX_ACTIVE_DOWNLOADS = 3`、`DEFAULT_MAX_ACTIVE_SEEDS = 3`

- [ ] **Step 1: 写失败测试**

在 `src/session/tests.rs` 末尾追加：

```rust
#[test]
fn default_config_has_expected_limits_and_queue_sizes() {
    let config = SessionConfig::default();
    assert_eq!(config.listen_port, DEFAULT_LISTEN_PORT);
    assert_eq!(config.download_limit, None);
    assert_eq!(config.upload_limit, None);
    assert_eq!(config.max_active_downloads, DEFAULT_MAX_ACTIVE_DOWNLOADS);
    assert_eq!(config.max_active_seeds, DEFAULT_MAX_ACTIVE_SEEDS);
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::tests`
Expected: FAIL，编译错误提示 `SessionConfig` 没有 `download_limit` 等字段（预期的失败测试状态）。

- [ ] **Step 3: 更新 Cargo.toml 与 SessionConfig**

在 `Cargo.toml` 的 `[dependencies]` 末尾追加：

```toml
serde = { version = "1.0.230", features = ["derive"] }
serde_json = "1.0.157"
toml = "1.2.3"
```

把 `src/session/mod.rs` 中的常量与 `SessionConfig` 定义替换为：

```rust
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
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test`
Expected: PASS（新增的 `default_config_has_expected_limits_and_queue_sizes` 通过，既有全部单元/集成测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add Cargo.toml Cargo.lock src/session/mod.rs src/session/tests.rs
git commit -m "chore: 添加持久化依赖并扩展 SessionConfig"
```

---

### Task 2: metainfo 保留原始 .torrent 字节；storage 暴露路径与文件统计

**Files:**
- Modify: `src/metainfo/torrent.rs`
- Modify: `src/metainfo/tests.rs`
- Modify: `src/storage/mod.rs`
- Modify: `src/storage/tests.rs`

**Interfaces:**
- Consumes: `TorrentMeta::from_bytes`、`TorrentStorage`
- Produces:
  - `metainfo::TorrentMeta.raw_bytes: Vec<u8>`（构造时保存原始 `.torrent` 字节）
  - `storage::TorrentStorage::save_path(&self) -> &Path`
  - `storage::TorrentStorage::file_stats(&self) -> Result<Vec<(String, u64, Option<u64>)>, StorageError>`（完整路径字符串、文件长度、unix 秒修改时间）

- [ ] **Step 1: 写失败测试**

在 `src/metainfo/tests.rs` 末尾追加：

```rust
#[test]
fn keeps_original_raw_torrent_bytes() {
    let data = b"hello world";
    let info = dict(&[
        (b"length", Value::Int(data.len() as i64)),
        (b"name", Value::Bytes(b"raw.bin".to_vec())),
        (b"piece length", Value::Int(16)),
        (b"pieces", Value::Bytes(sha1_of(data).to_vec())),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.raw_bytes, torrent);
    let reparsed = TorrentMeta::from_bytes(&meta.raw_bytes).unwrap();
    assert_eq!(reparsed.info_hash, meta.info_hash);
}
```

在 `src/storage/tests.rs` 末尾追加：

```rust
#[test]
fn exposes_save_path_and_file_stats() {
    let dir = TempDir::new();
    let data: Vec<u8> = (0..40u8).collect();
    let meta = single_file_meta("stats.bin", &data, 32);
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    assert_eq!(storage.save_path(), dir.path.as_path());
    let stats = storage.file_stats().unwrap();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].1, 40);
    assert!(stats[0].0.ends_with("stats.bin"));
    assert!(stats[0].2.is_some());
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib metainfo::tests` 与 `cargo test --lib storage::tests`
Expected: FAIL，编译错误提示 `TorrentMeta` 无 `raw_bytes` 字段、`TorrentStorage` 无 `save_path`/`file_stats`（预期的失败测试状态）。

- [ ] **Step 3: 实现**

在 `src/metainfo/torrent.rs` 的 `TorrentMeta` 结构体中追加字段：

```rust
    /// 原始 `.torrent` 字节（持久化重载时保持 info hash 不变）。
    pub raw_bytes: Vec<u8>,
```

在 `TorrentMeta::from_bytes` 的 `Ok(TorrentMeta { ... })` 中追加：

```rust
            raw_bytes: data.to_vec(),
```

在 `src/storage/mod.rs` 的 `TorrentStorage` 结构体中追加字段 `save_path: PathBuf`；在 `open` 里先保存 `let root_path = save_path.as_ref().to_path_buf();` 并把文件路径拼接改用 `root_path`，在 `Ok(Self { ... })` 中追加 `save_path: root_path,`。

在 `impl TorrentStorage` 中追加方法：

```rust
    pub fn save_path(&self) -> &Path {
        &self.save_path
    }

    /// 返回 (完整路径, 长度, 修改时间 unix 秒) 列表，用于续传数据。
    pub fn file_stats(&self) -> Result<Vec<(String, u64, Option<u64>)>, StorageError> {
        let mut stats = Vec::with_capacity(self.files.len());
        for file in &self.files {
            let metadata = std::fs::metadata(&file.path)?;
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs());
            stats.push((
                file.path.to_string_lossy().into_owned(),
                metadata.len(),
                modified,
            ));
        }
        Ok(stats)
    }
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib metainfo::tests`；`cargo test --lib storage::tests`；然后 `cargo test`
Expected: PASS，新增测试通过，既有全部测试通过。

- [ ] **Step 5: 提交**

```powershell
git add src/metainfo src/storage
git commit -m "feat: 保留原始 torrent 字节并暴露 storage 路径与文件统计"
```

---

### Task 3: `session::store` 持久化模块

**Files:**
- Create: `src/session/store.rs`
- Modify: `src/session/mod.rs`

**Interfaces:**
- Consumes: `SessionConfig`、`metainfo::{InfoHash, TorrentMeta}`、`hex`、`serde`、`serde_json`、`toml`、`storage::StorageError`
- Produces（`pub mod store`）：
  - `store::RESUME_VERSION = 1`
  - `store::StoreError { Io(std::io::Error), Json(serde_json::Error), TomlDecode(toml::de::Error), TomlEncode(toml::ser::Error), Metainfo(MetainfoError), Storage(StorageError), InvalidResume(String) }`
  - `store::ResumeFile { path: String, length: u64, modified: Option<u64> }`
  - `store::ResumeData { version: u32, info_hash: String, save_path: PathBuf, owned_bitfield: String, files: Vec<ResumeFile> }`
  - `store::pack_bitfield(bits: &[bool]) -> String`、`store::unpack_bitfield(encoded: &str, piece_count: usize) -> Result<Vec<bool>, StoreError>`
  - `store::Persistence`：`new(dir) -> Result<Self, StoreError>`、`dir(&self) -> &Path`、`config_path(&self) -> PathBuf`、`torrent_path(&self, &InfoHash) -> PathBuf`、`resume_path(&self, &InfoHash) -> PathBuf`、`load_config(&self) -> Result<Option<SessionConfig>, StoreError>`、`save_config(&self, &SessionConfig) -> Result<(), StoreError>`、`save_torrent(&self, &TorrentMeta) -> Result<(), StoreError>`、`load_torrents(&self) -> Result<Vec<TorrentMeta>, StoreError>`、`save_resume(&self, &ResumeData) -> Result<(), StoreError>`、`load_resume(&self, &InfoHash) -> Result<Option<ResumeData>, StoreError>`

- [ ] **Step 1: 写失败测试与模块声明**

在 `src/session/mod.rs` 的模块声明区追加一行 `pub mod store;`，创建 `src/session/store.rs`（本步骤先只写测试模块，实现留到 Step 3）：

```rust
//! 配置与任务持久化。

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
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::store::tests`
Expected: FAIL，编译错误提示缺少 `Persistence` / `ResumeData` / `StoreError` 等（预期的失败测试状态）。

- [ ] **Step 3: 实现 store 模块**

在 `src/session/store.rs` 的 `#[cfg(test)] mod tests` 之前写入以下实现（保留 Step 1 写入的测试块不变）：

```rust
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
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::store::tests` 然后 `cargo test`
Expected: PASS（store 的 4 个测试通过，既有全部测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add src/session/mod.rs src/session/store.rs
git commit -m "feat: 实现 session 持久化 store（config/torrent/resume）"
```

---

### Task 4: `session::rate` 全局限速令牌桶

**Files:**
- Create: `src/session/rate.rs`
- Modify: `src/session/mod.rs`

**Interfaces:**
- Consumes: `tokio::time::sleep`、`std::time`
- Produces（`mod rate` 私有，`pub(super)` 项）：`RateLimiter`：`new(limit: Option<u64>) -> Self`、`set_limit(&self, limit: Option<u64>)`、`limit(&self) -> Option<u64>`、`acquire(&self, bytes: usize)`（async；限速时等待令牌；None 立即返回）

- [ ] **Step 1: 写失败测试**

在 `src/session/mod.rs` 的模块声明区追加 `mod rate;`，创建 `src/session/rate.rs`（本步骤先只写测试模块）：

```rust
//! 全局令牌桶限速器。

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test]
    async fn unlimited_acquire_returns_immediately() {
        let limiter = RateLimiter::new(None);
        let start = Instant::now();
        limiter.acquire(1024 * 1024).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(limiter.limit(), None);
    }

    #[tokio::test]
    async fn limited_acquire_waits_for_tokens() {
        let limiter = RateLimiter::new(Some(2_000));
        let start = Instant::now();
        limiter.acquire(400).await;
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(150), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    }

    #[tokio::test]
    async fn set_limit_changes_rate_and_unlimited_bypasses() {
        let limiter = RateLimiter::new(Some(1_000));
        limiter.set_limit(None);
        assert_eq!(limiter.limit(), None);
        let start = Instant::now();
        limiter.acquire(10_000).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        limiter.set_limit(Some(4_000));
        assert_eq!(limiter.limit(), Some(4_000));
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::rate::tests`
Expected: FAIL，编译错误提示找不到 `RateLimiter`（预期的失败测试状态）。

- [ ] **Step 3: 实现 RateLimiter**

把 `src/session/rate.rs` 替换为：

```rust
//! 全局令牌桶限速器（limit 为 0/None 表示不限制）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) struct RateLimiter {
    limit: AtomicU64,
    state: Mutex<Bucket>,
}

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub(super) fn new(limit: Option<u64>) -> Self {
        Self {
            limit: AtomicU64::new(limit.unwrap_or(0)),
            state: Mutex::new(Bucket {
                tokens: 0.0,
                last: Instant::now(),
            }),
        }
    }

    pub(super) fn set_limit(&self, limit: Option<u64>) {
        self.limit.store(limit.unwrap_or(0), Ordering::Relaxed);
        let mut bucket = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bucket.tokens = 0.0;
        bucket.last = Instant::now();
    }

    pub(super) fn limit(&self) -> Option<u64> {
        match self.limit.load(Ordering::Relaxed) {
            0 => None,
            value => Some(value),
        }
    }

    /// 获取 `bytes` 字节配额；超过速率上限时等待令牌。
    pub(super) async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        loop {
            let limit = self.limit.load(Ordering::Relaxed);
            if limit == 0 {
                return;
            }
            let wait_seconds = {
                let mut bucket = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = Instant::now();
                let elapsed = now.duration_since(bucket.last).as_secs_f64();
                bucket.last = now;
                bucket.tokens = (bucket.tokens + elapsed * limit as f64).min(limit as f64);
                if bucket.tokens >= bytes as f64 {
                    bucket.tokens -= bytes as f64;
                    return;
                }
                (bytes as f64 - bucket.tokens) / limit as f64
            };
            tokio::time::sleep(Duration::from_secs_f64(wait_seconds.max(0.001))).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test]
    async fn unlimited_acquire_returns_immediately() {
        let limiter = RateLimiter::new(None);
        let start = Instant::now();
        limiter.acquire(1024 * 1024).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(limiter.limit(), None);
    }

    #[tokio::test]
    async fn limited_acquire_waits_for_tokens() {
        let limiter = RateLimiter::new(Some(2_000));
        let start = Instant::now();
        limiter.acquire(400).await;
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(150), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    }

    #[tokio::test]
    async fn set_limit_changes_rate_and_unlimited_bypasses() {
        let limiter = RateLimiter::new(Some(1_000));
        limiter.set_limit(None);
        assert_eq!(limiter.limit(), None);
        let start = Instant::now();
        limiter.acquire(10_000).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        limiter.set_limit(Some(4_000));
        assert_eq!(limiter.limit(), Some(4_000));
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::rate::tests` 然后 `cargo test`
Expected: PASS（rate 的 3 个测试通过，既有全部测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add src/session/mod.rs src/session/rate.rs
git commit -m "feat: 添加全局令牌桶限速器"
```

---

### Task 5: `session::choke` 简化 tit-for-tat 阻塞选择器

**Files:**
- Create: `src/session/choke.rs`
- Modify: `src/session/mod.rs`

**Interfaces:**
- Consumes: 无（纯同步逻辑）
- Produces（`mod choke` 私有，`pub(super)` 项）：
  - `ChokeAction { Choke, Unchoke }`（Copy/PartialEq）
  - `ChokeAlgorithm`：`new(max_unchoked: usize) -> Self`、`add_peer(&mut self, peer: u64)`、`remove_peer(&mut self, peer: u64) -> Vec<(u64, ChokeAction)>`、`set_interested(&mut self, peer: u64, interested: bool)`、`record_download(&mut self, peer: u64, bytes: u64)`、`is_choking(&self, peer: u64) -> bool`、`recompute(&mut self) -> Vec<(u64, ChokeAction)>`（只返回发生变化的动作）

- [ ] **Step 1: 写失败测试**

在 `src/session/mod.rs` 的模块声明区追加 `mod choke;`，创建 `src/session/choke.rs`（本步骤先只写测试模块）：

```rust
//! 简化 tit-for-tat choking 选择器。

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchokes_top_downloaded_interested_peers() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Unchoke)));
        assert!(actions.contains(&(3, ChokeAction::Unchoke)));
        assert!(!actions.iter().any(|(peer, _)| *peer == 1));
        assert!(!choke.is_choking(2));
        assert!(!choke.is_choking(3));
        assert!(choke.is_choking(1));
        assert!(choke.recompute().is_empty());
    }

    #[test]
    fn chokes_on_not_interested_and_promotes_next_peer() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let _ = choke.recompute();
        choke.set_interested(2, false);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Choke)));
        assert!(actions.contains(&(1, ChokeAction::Unchoke)));
        assert!(choke.is_choking(2));
        assert!(!choke.is_choking(1));
    }

    #[test]
    fn ties_break_by_peer_id_and_remove_peer_promotes_waiting_peer() {
        let mut choke = ChokeAlgorithm::new(1);
        choke.add_peer(5);
        choke.add_peer(4);
        choke.set_interested(5, true);
        choke.set_interested(4, true);
        let actions = choke.recompute();
        assert_eq!(actions, vec![(4, ChokeAction::Unchoke)]);
        let actions = choke.remove_peer(4);
        assert_eq!(actions, vec![(5, ChokeAction::Unchoke)]);
        assert!(!choke.is_choking(5));
        assert!(choke.is_choking(4));
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::choke::tests`
Expected: FAIL，编译错误提示找不到 `ChokeAlgorithm` / `ChokeAction`（预期的失败测试状态）。

- [ ] **Step 3: 实现 ChokeAlgorithm**

把 `src/session/choke.rs` 替换为：

```rust
//! 简化 tit-for-tat choking 选择器（纯同步逻辑）。

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChokeAction {
    Choke,
    Unchoke,
}

/// 在 interested 的 peer 中按已下载字节数降序（平局按 peer id 升序）选出最多 max_unchoked 个 unchoke。
pub(super) struct ChokeAlgorithm {
    max_unchoked: usize,
    interested: HashSet<u64>,
    choking: HashMap<u64, bool>,
    downloaded: HashMap<u64, u64>,
}

impl ChokeAlgorithm {
    pub(super) fn new(max_unchoked: usize) -> Self {
        Self {
            max_unchoked: max_unchoked.max(1),
            interested: HashSet::new(),
            choking: HashMap::new(),
            downloaded: HashMap::new(),
        }
    }

    pub(super) fn add_peer(&mut self, peer: u64) {
        self.choking.entry(peer).or_insert(true);
        self.downloaded.entry(peer).or_insert(0);
    }

    pub(super) fn remove_peer(&mut self, peer: u64) -> Vec<(u64, ChokeAction)> {
        self.interested.remove(&peer);
        self.choking.remove(&peer);
        self.downloaded.remove(&peer);
        self.recompute()
    }

    pub(super) fn set_interested(&mut self, peer: u64, interested: bool) {
        if interested {
            self.interested.insert(peer);
        } else {
            self.interested.remove(&peer);
        }
    }

    pub(super) fn record_download(&mut self, peer: u64, bytes: u64) {
        *self.downloaded.entry(peer).or_insert(0) += bytes;
    }

    pub(super) fn is_choking(&self, peer: u64) -> bool {
        self.choking.get(&peer).copied().unwrap_or(true)
    }

    /// 重新计算 choking 关系，只返回发生变化的动作。
    pub(super) fn recompute(&mut self) -> Vec<(u64, ChokeAction)> {
        let mut candidates: Vec<(u64, u64)> = self
            .interested
            .iter()
            .map(|peer| (*peer, self.downloaded.get(peer).copied().unwrap_or(0)))
            .collect();
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let unchoked: HashSet<u64> = candidates
            .into_iter()
            .take(self.max_unchoked)
            .map(|(peer, _)| peer)
            .collect();

        let mut peers: Vec<u64> = self.choking.keys().copied().collect();
        peers.sort_unstable();
        let mut actions = Vec::new();
        for peer in peers {
            let currently_choking = self.choking.get(&peer).copied().unwrap_or(true);
            let should_choke = !unchoked.contains(&peer);
            if currently_choking != should_choke {
                self.choking.insert(peer, should_choke);
                actions.push((
                    peer,
                    if should_choke {
                        ChokeAction::Choke
                    } else {
                        ChokeAction::Unchoke
                    },
                ));
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchokes_top_downloaded_interested_peers() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Unchoke)));
        assert!(actions.contains(&(3, ChokeAction::Unchoke)));
        assert!(!actions.iter().any(|(peer, _)| *peer == 1));
        assert!(!choke.is_choking(2));
        assert!(!choke.is_choking(3));
        assert!(choke.is_choking(1));
        assert!(choke.recompute().is_empty());
    }

    #[test]
    fn chokes_on_not_interested_and_promotes_next_peer() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let _ = choke.recompute();
        choke.set_interested(2, false);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Choke)));
        assert!(actions.contains(&(1, ChokeAction::Unchoke)));
        assert!(choke.is_choking(2));
        assert!(!choke.is_choking(1));
    }

    #[test]
    fn ties_break_by_peer_id_and_remove_peer_promotes_waiting_peer() {
        let mut choke = ChokeAlgorithm::new(1);
        choke.add_peer(5);
        choke.add_peer(4);
        choke.set_interested(5, true);
        choke.set_interested(4, true);
        let actions = choke.recompute();
        assert_eq!(actions, vec![(4, ChokeAction::Unchoke)]);
        let actions = choke.remove_peer(4);
        assert_eq!(actions, vec![(5, ChokeAction::Unchoke)]);
        assert!(!choke.is_choking(5));
        assert!(choke.is_choking(4));
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::choke::tests` 然后 `cargo test`
Expected: PASS（choke 的 3 个测试通过，既有全部测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add src/session/mod.rs src/session/choke.rs
git commit -m "feat: 添加简化 tit-for-tat choking 选择器"
```

---

### Task 6: peer writer 命令枚举与上传消息事件

**Files:**
- Modify: `src/session/peer.rs`
- Modify: `src/session/torrent.rs`
- Modify: `src/session/tests.rs`

**Interfaces:**
- Consumes: `wire::{Handshake, Message, MAX_MESSAGE_LEN}`、`picker::BlockId`、`tokio::sync::mpsc`
- Produces（session 内部）：
  - `peer::PeerCommand { Request(BlockId), Unchoke, Choke, Have(u32), Bitfield(Vec<u8>), Piece { index: u32, begin: u32, data: Vec<u8> } }`（Clone/PartialEq/Eq）
  - `peer::PeerHandle.cmd_tx: mpsc::Sender<PeerCommand>`（`spawn_peer` 签名不变，返回的 `PeerHandle` 中 `cmd_tx` 类型变更）
  - `peer::PeerEvent` 新增 `Interested { peer: u64 }`、`NotInterested { peer: u64 }`、`Request { peer: u64, index: u32, begin: u32, length: u32 }`

- [ ] **Step 1: 写失败测试**

在 `src/session/tests.rs` 末尾追加：

```rust
#[tokio::test]
async fn peer_worker_surfaces_interested_and_request_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x44u8; 20];
    let our_peer_id = [0x55u8; 20];
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        let handshake = Handshake::decode(&hs).unwrap();
        assert_eq!(handshake.info_hash, info_hash);
        socket
            .write_all(&Handshake::new(info_hash, [0x66u8; 20]).encode())
            .await
            .unwrap();
        let mut interested = [0u8; 5];
        socket.read_exact(&mut interested).await.unwrap();
        socket.write_all(&Message::Interested.encode()).await.unwrap();
        socket
            .write_all(
                &Message::Request {
                    index: 1,
                    begin: 0,
                    length: 16,
                }
                .encode(),
            )
            .await
            .unwrap();
    });

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let handle = peer::spawn_peer(9, addr, info_hash, our_peer_id, 4, events_tx);
    let mut saw_interested = false;
    let mut saw_request = None;
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            PeerEvent::Interested { peer } => {
                assert_eq!(peer, 9);
                saw_interested = true;
            }
            PeerEvent::Request {
                peer,
                index,
                begin,
                length,
            } => {
                assert_eq!(peer, 9);
                saw_request = Some((index, begin, length));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(saw_interested);
    assert_eq!(saw_request, Some((1, 0, 16)));
    server.await.unwrap();
    handle.task.await.unwrap();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::tests`
Expected: FAIL，编译错误提示 `PeerEvent` 没有 `Interested` / `Request` 变体（预期的失败测试状态）。

- [ ] **Step 3: 实现 PeerCommand 与事件**

把 `src/session/peer.rs` 替换为：

```rust
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::picker::BlockId;
use crate::wire::{Handshake, MAX_MESSAGE_LEN, Message};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_QUEUE: usize = 64;

/// 编排器发给 peer writer 的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PeerCommand {
    Request(BlockId),
    Unchoke,
    Choke,
    Have(u32),
    Bitfield(Vec<u8>),
    Piece { index: u32, begin: u32, data: Vec<u8> },
}

/// peer 任务上报给 torrent 编排器的事件。
#[derive(Debug)]
pub(super) enum PeerEvent {
    Bitfield { peer: u64, pieces: Vec<bool> },
    Have { peer: u64, piece: u32 },
    Unchoked { peer: u64 },
    Choked { peer: u64 },
    Interested { peer: u64 },
    NotInterested { peer: u64 },
    Request { peer: u64, index: u32, begin: u32, length: u32 },
    Block { peer: u64, block: BlockId, data: Vec<u8> },
    Disconnected { peer: u64, reason: String },
}

/// 编排器持有的 peer 句柄。
pub(super) struct PeerHandle {
    pub(super) cmd_tx: mpsc::Sender<PeerCommand>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn spawn_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::UnboundedSender<PeerEvent>,
) -> PeerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<PeerCommand>(WRITE_QUEUE);
    let task = tokio::spawn(async move {
        let reason = run_peer(
            peer,
            addr,
            info_hash,
            our_peer_id,
            piece_count,
            events_tx.clone(),
            cmd_rx,
        )
        .await;
        let _ = events_tx.send(PeerEvent::Disconnected { peer, reason });
    });
    PeerHandle { cmd_tx, task }
}

async fn run_peer(
    peer: u64,
    addr: SocketAddr,
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    piece_count: u32,
    events_tx: mpsc::UnboundedSender<PeerEvent>,
    mut cmd_rx: mpsc::Receiver<PeerCommand>,
) -> String {
    let mut stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => return format!("connect failed: {err}"),
        Err(_) => return "connect timed out".to_owned(),
    };
    let _ = stream.set_nodelay(true);

    let our_handshake = Handshake::new(info_hash, our_peer_id).encode();
    match timeout(HANDSHAKE_TIMEOUT, stream.write_all(&our_handshake)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return format!("handshake write failed: {err}"),
        Err(_) => return "handshake write timed out".to_owned(),
    }
    let mut remote_handshake = [0u8; 68];
    match timeout(HANDSHAKE_TIMEOUT, stream.read_exact(&mut remote_handshake)).await {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => return format!("handshake read failed: {err}"),
        Err(_) => return "handshake read timed out".to_owned(),
    }
    let remote = match Handshake::decode(&remote_handshake) {
        Ok(handshake) => handshake,
        Err(err) => return format!("invalid handshake: {err}"),
    };
    if remote.info_hash != info_hash {
        return "info hash mismatch".to_owned();
    }
    if remote.peer_id == our_peer_id {
        return "connected to self".to_owned();
    }
    match timeout(HANDSHAKE_TIMEOUT, stream.write_all(&Message::Interested.encode())).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return format!("interested write failed: {err}"),
        Err(_) => return "interested write timed out".to_owned(),
    }

    let (mut reader, mut writer) = stream.into_split();
    let writer_task = tokio::spawn(async move {
        while let Some(command) = cmd_rx.recv().await {
            let message = match command {
                PeerCommand::Request(block) => Message::Request {
                    index: block.piece,
                    begin: block.begin,
                    length: block.length,
                },
                PeerCommand::Unchoke => Message::Unchoke,
                PeerCommand::Choke => Message::Choke,
                PeerCommand::Have(piece) => Message::Have(piece),
                PeerCommand::Bitfield(bytes) => Message::Bitfield(bytes),
                PeerCommand::Piece { index, begin, data } => Message::Piece { index, begin, data },
            };
            if writer.write_all(&message.encode()).await.is_err() {
                break;
            }
        }
    });

    let reason = loop {
        match read_frame(&mut reader).await {
            Ok(None) => break "connection closed".to_owned(),
            Err(err) => break err,
            Ok(Some(message)) => {
                if let Err(reason) = handle_message(peer, piece_count, message, &events_tx) {
                    break reason;
                }
            }
        }
    };
    writer_task.abort();
    reason
}

async fn read_frame(reader: &mut OwnedReadHalf) -> Result<Option<Message>, String> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(format!("frame length read failed: {err}")),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Ok(Some(Message::KeepAlive));
    }
    if len > MAX_MESSAGE_LEN {
        return Err(format!("message too large: {len} bytes"));
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|err| format!("frame body read failed: {err}"))?;
    Message::decode(&body)
        .map(Some)
        .map_err(|err| format!("invalid message: {err}"))
}

fn handle_message(
    peer: u64,
    piece_count: u32,
    message: Message,
    events_tx: &mpsc::UnboundedSender<PeerEvent>,
) -> Result<(), String> {
    match message {
        Message::KeepAlive => {}
        Message::Choke => {
            let _ = events_tx.send(PeerEvent::Choked { peer });
        }
        Message::Unchoke => {
            let _ = events_tx.send(PeerEvent::Unchoked { peer });
        }
        Message::Interested => {
            let _ = events_tx.send(PeerEvent::Interested { peer });
        }
        Message::NotInterested => {
            let _ = events_tx.send(PeerEvent::NotInterested { peer });
        }
        Message::Request {
            index,
            begin,
            length,
        } => {
            let _ = events_tx.send(PeerEvent::Request {
                peer,
                index,
                begin,
                length,
            });
        }
        Message::Cancel { .. } | Message::Port(_) | Message::Unknown { .. } => {}
        Message::Have(piece) => {
            let _ = events_tx.send(PeerEvent::Have { peer, piece });
        }
        Message::Bitfield(bytes) => {
            let pieces = decode_bitfield(&bytes, piece_count);
            let _ = events_tx.send(PeerEvent::Bitfield { peer, pieces });
        }
        Message::Piece {
            index,
            begin,
            data,
        } => {
            if data.is_empty() {
                return Err("empty piece message".to_owned());
            }
            if data.len() > crate::picker::BLOCK_SIZE as usize {
                return Err("piece block too large".to_owned());
            }
            let block = BlockId {
                piece: index,
                begin,
                length: data.len() as u32,
            };
            let _ = events_tx.send(PeerEvent::Block { peer, block, data });
        }
    }
    Ok(())
}

/// 将 peer 的 bitfield 字节转换为按分片索引的布尔位图（多余位忽略）。
pub(super) fn decode_bitfield(bytes: &[u8], piece_count: u32) -> Vec<bool> {
    let count = piece_count as usize;
    let mut pieces = vec![false; count];
    for (index, slot) in pieces.iter_mut().enumerate() {
        let byte_index = index / 8;
        let bit_index = 7 - (index % 8);
        if let Some(byte) = bytes.get(byte_index) {
            *slot = (byte >> bit_index) & 1 == 1;
        }
    }
    pieces
}
```

对 `src/session/torrent.rs` 做最小适配：
- 导入改为 `use super::peer::{PeerCommand, PeerEvent, spawn_peer};`；
- `PeerState` 中 `cmd_tx` 类型改为 `mpsc::Sender<PeerCommand>`；
- `fill_pipeline` 中发送改为 `state.cmd_tx.try_send(PeerCommand::Request(block))`；
- `run_loop` 的 `match event` 增加一个忽略分支 `PeerEvent::Interested { .. } | PeerEvent::NotInterested { .. } | PeerEvent::Request { .. } => {}`（其它逻辑不变）。

对 `src/session/tests.rs` 的既有测试 `peer_worker_handshakes_and_emits_events` 做一行适配：把
`handle.cmd_tx.send(BlockId { piece: 2, begin: 0, length: 16 }).await.unwrap();`
替换为
`handle.cmd_tx.send(peer::PeerCommand::Request(BlockId { piece: 2, begin: 0, length: 16 })).await.unwrap();`

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::tests` 然后 `cargo test`
Expected: PASS（新增 `peer_worker_surfaces_interested_and_request_events` 通过，既有全部测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add src/session
git commit -m "feat: peer writer 支持上传命令并上报 Interested/Request 事件"
```

---

### Task 7: Session M2 公共 API、持久化开关、限速设置与队列/暂停基础设施

**Files:**
- Modify: `src/session/mod.rs`
- Modify: `src/session/torrent.rs`
- Modify: `src/session/tests.rs`

**Interfaces:**
- Consumes: `store::{Persistence, ResumeData, StoreError, RESUME_VERSION, pack_bitfield}`、`rate::RateLimiter`、`storage::TorrentStorage`、`metainfo::TorrentMeta`
- Produces:
  - `TorrentState { Queued, Downloading, Completed, Paused, Failed }`
  - `TorrentStatus` 新增 `pub uploaded: u64`
  - `SessionError::Store(#[from] StoreError)`
  - `Session` 新增/保留方法：`new(config)`、`open(data_dir: impl AsRef<Path>) -> Result<Self, SessionError>`、`peer_id()`、`add_torrent(meta, save_path)`、`pause_torrent(id) -> Result<(), SessionError>`、`resume_torrent(id) -> Result<(), SessionError>`、`set_download_limit(limit: Option<u64>)`、`set_upload_limit(limit: Option<u64>)`、`download_limit(&self) -> Option<u64>`、`upload_limit(&self) -> Option<u64>`、`status(id)`、`snapshot()`、`wait_for_completion(id, timeout)`
  - `SessionInner` 内部：`config: Mutex<SessionConfig>`、`entries: Mutex<BTreeMap<TorrentId, TorrentEntry>>`、`tasks: Mutex<HashMap<TorrentId, JoinHandle<()>>>`、`persistence: Option<Arc<Persistence>>`、`download_slots: Arc<Semaphore>`、`download_limiter: Arc<RateLimiter>`、`upload_limiter: Arc<RateLimiter>`；`set_status`、`config() -> SessionConfig`、`peer_id()`、`download_slots() -> Arc<Semaphore>`、`download_limiter()/upload_limiter() -> Arc<RateLimiter>`、`load_resume?`（本任务不实现，Task 8 添加）、`save_progress(&self, meta, storage, owned: &[bool]) -> Result<(), StoreError>`
  - `Session` 实现 `Drop`：drain `tasks` 并 abort 每个 `JoinHandle`

- [ ] **Step 1: 更新/新增测试**

把 `src/session/tests.rs` 中既有测试 `dropping_session_aborts_running_tasks` 的
`session.inner.tasks.lock().unwrap().push(handle);`
替换为
`session.inner.tasks.lock().unwrap().insert(TorrentId(99), handle);`

在 `src/session/tests.rs` 末尾追加：

```rust
fn temp_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "rust_torrent_session_test_{tag}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn sample_meta() -> crate::metainfo::TorrentMeta {
    use std::collections::BTreeMap;

    use crate::bencode::{Value, encode};

    let mut info = BTreeMap::new();
    info.insert(b"length".to_vec(), Value::Int(4));
    info.insert(b"name".to_vec(), Value::Bytes(b"a.bin".to_vec()));
    info.insert(b"piece length".to_vec(), Value::Int(16));
    info.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 20]));
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    crate::metainfo::TorrentMeta::from_bytes(&encode(&Value::Dict(root))).unwrap()
}

#[tokio::test]
async fn pause_resume_state_transitions() {
    let save_dir = temp_dir("pause_resume");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    session.resume_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    assert!(matches!(
        session.pause_torrent(TorrentId(999)),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    assert!(matches!(
        session.resume_torrent(TorrentId(999)),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn open_loads_persisted_config_and_torrent() {
    let data_dir = temp_dir("open_data");
    let save_dir = temp_dir("open_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let config = SessionConfig {
        listen_port: 7777,
        download_limit: Some(2048),
        upload_limit: Some(1024),
        max_active_downloads: 1,
        max_active_seeds: 2,
    };
    persistence.save_config(&config).unwrap();
    let meta = sample_meta();
    persistence.save_torrent(&meta).unwrap();
    let resume = store::ResumeData {
        version: store::RESUME_VERSION,
        info_hash: meta.info_hash.to_hex(),
        save_path: save_dir.clone(),
        owned_bitfield: store::pack_bitfield(&[false]),
        files: Vec::new(),
    };
    persistence.save_resume(&resume).unwrap();

    let session = Session::open(&data_dir).unwrap();
    assert_eq!(session.download_limit(), Some(2048));
    assert_eq!(session.upload_limit(), Some(1024));
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    assert_eq!(snapshot.torrents[0].name, "a.bin");
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn set_limits_updates_config_and_persists_to_disk() {
    let data_dir = temp_dir("limits_data");
    let session = Session::open(&data_dir).unwrap();
    session.set_download_limit(Some(1234));
    session.set_upload_limit(Some(5678));
    assert_eq!(session.download_limit(), Some(1234));
    assert_eq!(session.upload_limit(), Some(5678));
    drop(session);
    let reloaded = Session::open(&data_dir).unwrap();
    assert_eq!(reloaded.download_limit(), Some(1234));
    assert_eq!(reloaded.upload_limit(), Some(5678));
    let _ = std::fs::remove_dir_all(&data_dir);
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::tests`
Expected: FAIL，编译错误提示缺少 `Session::open` / `pause_torrent` / `resume_torrent` / `set_download_limit` 等（预期的失败测试状态）。

- [ ] **Step 3: 实现 Session M2 基础设施**

把 `src/session/mod.rs` 替换为：

```rust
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
    persistence: Option<Arc<Persistence>>,
    download_slots: Arc<Semaphore>,
    download_limiter: Arc<RateLimiter>,
    upload_limiter: Arc<RateLimiter>,
}

impl SessionInner {
    pub(super) fn set_status(&self, status: TorrentStatus) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(status.id, status);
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

    pub(super) fn download_limiter(&self) -> Arc<RateLimiter> {
        Arc::clone(&self.download_limiter)
    }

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

    fn save_config(&self) {
        if let Some(persistence) = &self.persistence {
            let _ = persistence.save_config(&self.config());
        }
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
                Ok(None) => std::env::temp_dir(),
                Err(err) => return Err(err.into()),
            };
            session.add_torrent(meta, save_path)?;
        }
        Ok(session)
    }

    fn with_persistence(config: SessionConfig, persistence: Option<Arc<Persistence>>) -> Self {
        let download_slots = Arc::new(Semaphore::new(config.max_active_downloads.max(1)));
        let download_limiter = Arc::new(RateLimiter::new(config.download_limit));
        let upload_limiter = Arc::new(RateLimiter::new(config.upload_limit));
        let inner = SessionInner {
            config: Mutex::new(config),
            peer_id: generate_peer_id(),
            statuses: Mutex::new(BTreeMap::new()),
            entries: Mutex::new(BTreeMap::new()),
            tasks: Mutex::new(HashMap::new()),
            persistence,
            download_slots,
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
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            torrent::run_torrent(id, meta, storage, inner).await;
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

    pub fn set_download_limit(&self, limit: Option<u64>) {
        self.inner.download_limiter.set_limit(limit);
        self.update_config(|config| config.download_limit = limit);
    }

    pub fn set_upload_limit(&self, limit: Option<u64>) {
        self.inner.upload_limiter.set_limit(limit);
        self.update_config(|config| config.upload_limit = limit);
    }

    pub fn download_limit(&self) -> Option<u64> {
        self.inner.download_limiter.limit()
    }

    pub fn upload_limit(&self) -> Option<u64> {
        self.inner.upload_limiter.limit()
    }

    fn update_config(&self, update: impl FnOnce(&mut SessionConfig)) {
        if let Ok(mut config) = self.inner.config.lock() {
            update(&mut config);
        }
        self.inner.save_config();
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
```

对 `src/session/torrent.rs` 做最小适配（Task 8 会重构该文件）：
- `Progress` 结构体增加 `uploaded: u64` 字段；所有 `Progress { ... }` 初始化处补 `uploaded: 0`；
- `publish_status` 构造的 `TorrentStatus` 补上 `uploaded: progress.uploaded`；
- `discover_peers` 中 `shared.config().listen_port` 保持不变（`config()` 现返回 `SessionConfig` 值，字段访问有效）；
- `run_torrent` 函数体改为在等待下载队列后再执行 download：

```rust
pub(super) async fn run_torrent(
    id: TorrentId,
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
) {
    let slots = shared.download_slots();
    let Ok(permit) = slots.acquire_owned().await else {
        return;
    };
    let _ = download(id, &meta, &storage, &shared).await;
    drop(permit);
}
```

- `PeerEvent::Disconnected` 处理与其它分支保持 M1 行为不变（此任务不做做种/上传）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::tests` 然后 `cargo test`
Expected: PASS（新增 `pause_resume_state_transitions`、`open_loads_persisted_config_and_torrent`、`set_limits_updates_config_and_persists_to_disk` 通过，既有全部测试通过）。

- [ ] **Step 5: 提交**

```powershell
git add src/session
git commit -m "feat: Session M2 API（持久化目录、暂停恢复、限速设置、下载队列）"
```

---

### Task 8: torrent 下载生命周期重构（续传/校验/落盘/下载限速/转入做种）与恢复集成测试

**Files:**
- Modify: `src/picker/mod.rs`、`src/picker/tests.rs`
- Modify: `src/session/mod.rs`
- Modify: `src/session/torrent.rs`
- Modify: `tests/common/mod.rs`
- Create: `tests/m2_resume.rs`

**Interfaces:**
- Consumes: `SessionInner::{download_slots, seed_slots, download_limiter, load_resume_owned, save_progress}`、`store::unpack_bitfield`、`Picker::{mark_piece_owned, owned_bits}`、`TorrentStorage::{piece_length, verify_piece, write_block, save_path, file_stats}`
- Produces:
  - `session::SessionInner` 新增字段 `seed_slots: Arc<Semaphore>` 与方法 `seed_slots(&self) -> Arc<Semaphore>`、`load_resume_owned(&self, meta: &TorrentMeta, piece_count: usize) -> Vec<bool>`
  - `picker::Picker::owned_bits(&self) -> Vec<bool>`
  - `torrent::run_torrent` 完整 M2 生命周期：启动校验续传位图 → 初始化 picker → 队列等待（下载槽或做种槽）→ 下载（每块受下载限速）→ 每分片校验后保存 resume → 完成时释放下载槽、获取做种槽、发布 `Completed` 并保持连接（做种事件在本任务暂不处理）→ 全部 peer 断开后退出
  - `tests/common::spawn_seeder_with_log(meta, content) -> (SocketAddr, SeederRequestLog, JoinHandle<()>)`，其中 `SeederRequestLog = Arc<Mutex<Vec<(u32, u32, u32)>>>` 记录收到的 Request 的 `(index, begin, length)`
  - `tests/m2_resume.rs`：限速、暂停无流量并恢复、下载队列、重启续传、启动校验破坏文件 5 个集成测试

- [ ] **Step 1: 写失败测试**

在 `src/picker/tests.rs` 末尾追加：

```rust
#[test]
fn owned_bits_reflects_piece_state() {
    let mut picker = Picker::new(2 * 16, 16);
    assert_eq!(picker.owned_bits(), vec![false, false]);
    picker.mark_piece_owned(1);
    assert_eq!(picker.owned_bits(), vec![false, true]);
}
```

修改 `tests/common/mod.rs`：
- 在 `TempDir` 定义之前新增类型别名：

```rust
pub type SeederRequestLog = Arc<Mutex<Vec<(u32, u32, u32)>>>;
```

- 把现有 `spawn_seeder` 与 `serve_peer` 替换为：

```rust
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
```

创建 `tests/m2_resume.rs`：

```rust
mod common;

use std::time::{Duration, Instant};

use rust_torrent::session::store::{Persistence, unpack_bitfield};
use rust_torrent::session::{Session, SessionConfig, TorrentId, TorrentState};

async fn wait_until_completed_pieces(
    session: &Session,
    id: TorrentId,
    minimum: u32,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let status = session.status(id).unwrap();
        if status.completed_pieces >= minimum {
            return;
        }
        if status.state == TorrentState::Failed {
            panic!("download failed: {:?}", status.error);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {minimum} completed pieces: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn download_limit_bounds_speed() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let start = Instant::now();
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1_500),
        "download was not rate limited enough: {elapsed:?}"
    );
    assert_eq!(session.status(id).unwrap().downloaded, content.len() as u64);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn pause_stops_download_traffic_and_resume_completes() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 241) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;

    session.pause_torrent(id).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let paused = session.status(id).unwrap();
    assert_eq!(paused.state, TorrentState::Paused);
    let downloaded_at_pause = paused.downloaded;
    let requests_at_pause = requests.lock().unwrap().len();

    tokio::time::sleep(Duration::from_millis(400)).await;
    let paused_later = session.status(id).unwrap();
    assert_eq!(paused_later.state, TorrentState::Paused);
    assert_eq!(paused_later.downloaded, downloaded_at_pause);
    assert_eq!(requests.lock().unwrap().len(), requests_at_pause);

    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn queue_limits_active_downloads() {
    let content_a: Vec<u8> = (0..20_000u32).map(|i| (i % 211) as u8).collect();
    let content_b: Vec<u8> = (0..20_000u32).map(|i| (i % 223) as u8).collect();

    let placeholder_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let placeholder_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_a, task_a) =
        common::spawn_seeder(placeholder_a, content_a.clone()).await;
    let (seeder_b, task_b) =
        common::spawn_seeder(placeholder_b, content_b.clone()).await;
    let (tracker_a, _ra, tracker_task_a) =
        common::spawn_http_tracker(vec![seeder_a]).await;
    let (tracker_b, _rb, tracker_task_b) =
        common::spawn_http_tracker(vec![seeder_b]).await;
    let meta_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        &format!("http://{tracker_a}/announce"),
    );
    let meta_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        &format!("http://{tracker_b}/announce"),
    );

    let dir_a = common::TempDir::new();
    let dir_b = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        max_active_downloads: 1,
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id_a = session.add_torrent(meta_a, dir_a.path.clone()).unwrap();
    let id_b = session.add_torrent(meta_b, dir_b.path.clone()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = session.snapshot();
        let states: Vec<TorrentState> = snapshot.torrents.iter().map(|s| s.state).collect();
        if states.contains(&TorrentState::Downloading) {
            assert!(
                states.contains(&TorrentState::Queued),
                "expected one queued torrent, got {states:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for queue state: {states:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    session
        .wait_for_completion(id_a, Duration::from_secs(15))
        .await
        .unwrap();
    session
        .wait_for_completion(id_b, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir_a.path.join("a.bin")).unwrap(), content_a);
    assert_eq!(std::fs::read(dir_b.path.join("b.bin")).unwrap(), content_b);

    task_a.abort();
    task_b.abort();
    tracker_task_a.abort();
    tracker_task_b.abort();
}

#[tokio::test]
async fn restart_restores_resume_progress() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 239) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));
    let owned_piece_bytes: u64 = owned
        .iter()
        .enumerate()
        .filter(|(_, bit)| **bit)
        .map(|(index, _)| {
            let start = index as u64 * 32_768;
            (content.len() as u64 - start).min(32_768)
        })
        .sum();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    assert_eq!(session.download_limit(), Some(32_768));
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(
        post_restart_bytes,
        content.len() as u64 - owned_piece_bytes,
        "already-owned pieces should not be downloaded again"
    );
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn startup_verification_discards_corrupt_owned_pieces() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 233) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));

    // 破坏已写出的文件内容，重启后启动校验应清除受影响的已拥有位并重新下载
    std::fs::write(save_dir.path.join("data.bin"), vec![0u8; content.len()]).unwrap();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(post_restart_bytes, content.len() as u64);
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --test m2_resume` 与 `cargo test --lib picker::tests`
Expected: FAIL，编译错误提示 `spawn_seeder_with_log` / `owned_bits` / `seed_slots` 等缺失（预期的失败测试状态）。

- [ ] **Step 3: 实现续传/校验/落盘/做种生命周期**

在 `src/picker/mod.rs` 的 `impl Picker` 中（`mark_piece_owned` 之后）追加：

```rust
    /// 返回按分片索引的已拥有位图副本。
    pub fn owned_bits(&self) -> Vec<bool> {
        self.owned.clone()
    }
```

在 `src/session/mod.rs` 中：
- `SessionInner` 结构体在 `download_slots: Arc<Semaphore>,` 之后追加字段 `seed_slots: Arc<Semaphore>,`；
- `with_persistence` 中在 `let download_slots = ...;` 之后追加：

```rust
        let seed_slots = Arc::new(Semaphore::new(config.max_active_seeds.max(1)));
```

并在 `SessionInner { ... }` 初始化中于 `download_slots,` 之后追加 `seed_slots,`；
- 在 `impl SessionInner` 中追加：

```rust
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
```

把 `src/session/torrent.rs` 替换为：

```rust
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;

use super::peer::{PeerCommand, PeerEvent, spawn_peer};
use super::{SessionInner, TorrentId, TorrentState, TorrentStatus};
use crate::metainfo::TorrentMeta;
use crate::picker::{BlockId, Picker};
use crate::storage::TorrentStorage;
use crate::tracker::{self, AnnounceEvent, AnnounceRequest};

const PER_PEER_PIPELINE: usize = 16;
const MAX_PEERS: usize = 50;

struct PeerState {
    cmd_tx: mpsc::Sender<PeerCommand>,
    task: JoinHandle<()>,
    choked: bool,
}

struct Progress {
    downloaded: u64,
    uploaded: u64,
    completed_pieces: u32,
    connected_peers: usize,
}

fn publish_status(
    shared: &SessionInner,
    id: TorrentId,
    meta: &TorrentMeta,
    state: TorrentState,
    progress: &Progress,
    error: Option<String>,
) {
    shared.set_status(TorrentStatus {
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
    });
}

pub(super) async fn run_torrent(
    id: TorrentId,
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
) {
    let _ = run_torrent_inner(id, &meta, &storage, &shared).await;
}

async fn run_torrent_inner(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    shared: &Arc<SessionInner>,
) -> Result<(), String> {
    let piece_count = storage.piece_count() as usize;
    let claimed = shared.load_resume_owned(meta, piece_count);
    let storage_clone = Arc::clone(storage);
    let verified_owned = match tokio::task::spawn_blocking(move || {
        let mut valid = claimed.clone();
        for (index, claimed_bit) in claimed.iter().enumerate() {
            if *claimed_bit && !storage_clone.verify_piece(index as u32).unwrap_or(false) {
                valid[index] = false;
            }
        }
        valid
    })
    .await
    {
        Ok(valid) => valid,
        Err(err) => {
            let message = format!("storage verify task failed: {err}");
            let empty = Progress {
                downloaded: 0,
                uploaded: 0,
                completed_pieces: 0,
                connected_peers: 0,
            };
            publish_status(shared, id, meta, TorrentState::Failed, &empty, Some(message.clone()));
            return Err(message);
        }
    };

    let mut picker = Picker::new(meta.total_length, meta.piece_length);
    let mut progress = Progress {
        downloaded: 0,
        uploaded: 0,
        completed_pieces: 0,
        connected_peers: 0,
    };
    for (index, &owned) in verified_owned.iter().enumerate() {
        if owned && picker.mark_piece_owned(index as u32) {
            progress.completed_pieces += 1;
            progress.downloaded += storage.piece_length(index as u32) as u64;
        }
    }

    let (download_permit, seed_permit) = if picker.is_complete() {
        let slots = shared.seed_slots();
        let permit = match slots.acquire_owned().await {
            Ok(permit) => permit,
            Err(err) => {
                let message = format!("seed queue closed: {err}");
                publish_status(shared, id, meta, TorrentState::Failed, &progress, Some(message.clone()));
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
                publish_status(shared, id, meta, TorrentState::Failed, &progress, Some(message.clone()));
                return Err(message);
            }
        };
        (Some(permit), None)
    };

    download(
        id,
        meta,
        storage,
        shared,
        picker,
        progress,
        download_permit,
        seed_permit,
    )
    .await
}

async fn discover_peers(meta: &TorrentMeta, shared: &SessionInner) -> Result<Vec<SocketAddr>, String> {
    if meta.trackers.is_empty() {
        return Err("torrent has no trackers".to_owned());
    }
    let request = AnnounceRequest {
        info_hash: meta.info_hash.0,
        peer_id: shared.peer_id(),
        port: shared.config().listen_port,
        uploaded: 0,
        downloaded: 0,
        left: meta.total_length,
        event: AnnounceEvent::Started,
    };
    let mut last_error = None;
    for url in &meta.trackers {
        match tracker::announce(url, &request).await {
            Ok(response) => {
                if !response.peers.is_empty() {
                    return Ok(response.peers);
                }
                last_error = Some(format!("{url}: tracker returned no peers"));
            }
            Err(err) => {
                last_error = Some(format!("{url}: {err}"));
            }
        }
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
    shared: &Arc<SessionInner>,
    picker: Picker,
    progress: Progress,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
) -> Result<(), String> {
    let seeding_only = picker.is_complete();
    let peer_addresses = match discover_peers(meta, shared).await {
        Ok(addresses) => addresses,
        Err(message) => {
            if seeding_only {
                publish_status(shared, id, meta, TorrentState::Completed, &progress, None);
                return Ok(());
            }
            publish_status(
                shared,
                id,
                meta,
                TorrentState::Failed,
                &progress,
                Some(message.clone()),
            );
            return Err(message);
        }
    };

    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let mut peers = HashMap::new();
    let mut seen = HashSet::new();
    let mut next_peer = 1u64;
    for address in peer_addresses
        .into_iter()
        .filter(|address| seen.insert(*address))
        .take(MAX_PEERS)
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
        peers.insert(
            peer,
            PeerState {
                cmd_tx: handle.cmd_tx,
                task: handle.task,
                choked: true,
            },
        );
    }
    drop(events_tx);

    let downloader = Downloader {
        id,
        meta,
        storage: Arc::clone(storage),
        shared: Arc::clone(shared),
        progress,
        picker,
        peers,
        received_blocks: (0..storage.piece_count())
            .map(|_| HashSet::new())
            .collect(),
        events_rx,
        download_permit,
        seed_permit,
        seed_slots: shared.seed_slots(),
        seeding: seeding_only,
    };
    downloader.run().await
}

struct Downloader<'a> {
    id: TorrentId,
    meta: &'a TorrentMeta,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
    progress: Progress,
    picker: Picker,
    peers: HashMap<u64, PeerState>,
    received_blocks: Vec<HashSet<u32>>,
    events_rx: mpsc::UnboundedReceiver<PeerEvent>,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
    seed_slots: Arc<Semaphore>,
    seeding: bool,
}

impl Drop for Downloader<'_> {
    fn drop(&mut self) {
        for state in self.peers.values() {
            state.task.abort();
        }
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
        );
    }

    async fn run(mut self) -> Result<(), String> {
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
        loop {
            let Some(event) = self.events_rx.recv().await else {
                if self.picker.is_complete() {
                    return Ok(());
                }
                return Err("all peers disconnected before completion".to_owned());
            };
            match event {
                PeerEvent::Bitfield { peer, pieces } => {
                    if self.peers.contains_key(&peer) {
                        self.picker.add_peer(peer, &pieces);
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Have { peer, piece } => {
                    if self.peers.contains_key(&peer) {
                        self.picker.peer_has_piece(peer, piece);
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Unchoked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = false;
                    }
                    self.fill_pipeline(peer).await;
                }
                PeerEvent::Choked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = true;
                    }
                    self.picker.cancel_peer(peer);
                }
                PeerEvent::Interested { .. }
                | PeerEvent::NotInterested { .. }
                | PeerEvent::Request { .. } => {}
                PeerEvent::Disconnected { peer, reason } => {
                    if let Some(state) = self.peers.remove(&peer) {
                        state.task.abort();
                    }
                    self.picker.remove_peer(peer);
                    self.progress.connected_peers = self.peers.len();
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
                            return Ok(());
                        }
                        return Err(format!("all peers disconnected before completion: {reason}"));
                    }
                }
                PeerEvent::Block { peer, block, data } => {
                    self.handle_block(peer, block, data).await?;
                }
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
        let _ = tokio::task::spawn_blocking(move || {
            shared.save_progress(&meta, &storage, &owned)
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
                    self.shared.download_limiter().acquire(data.len()).await;
                }
                let mut piece_ready = false;
                if valid && self.received_blocks[piece_index].insert(block.begin) {
                    let storage = Arc::clone(&self.storage);
                    let begin = block.begin;
                    let write_result = tokio::task::spawn_blocking(move || {
                        storage.write_block(piece, begin, &data)
                    })
                    .await;
                    match write_result {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => return Err(format!("storage write failed: {err}")),
                        Err(err) => return Err(format!("storage task failed: {err}")),
                    }
                    if self.received_blocks[piece_index].len()
                        == self.picker.blocks_per_piece(piece) as usize
                    {
                        piece_ready = true;
                    }
                }
                if piece_ready {
                    let storage = Arc::clone(&self.storage);
                    let verified = match tokio::task::spawn_blocking(move || {
                        storage.verify_piece(piece)
                    })
                    .await
                    {
                        Ok(Ok(verified)) => verified,
                        Ok(Err(err)) => return Err(format!("storage verify failed: {err}")),
                        Err(err) => return Err(format!("storage task failed: {err}")),
                    };
                    if verified {
                        if self.picker.mark_piece_owned(piece) {
                            self.progress.completed_pieces += 1;
                            self.progress.downloaded += self.storage.piece_length(piece) as u64;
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
                    }
                }
            }
        }
        self.fill_unchoked().await;
        Ok(())
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --test m2_resume`
Expected: PASS（5 个 M2 集成测试通过；单文件需 ~2-4 s）。

Run: `cargo test`
Expected: PASS（含 M0/M1 全部集成测试与新增 m2_resume 测试，无警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/picker src/session tests/common tests/m2_resume.rs
git commit -m "feat: torrent 续传校验、下载限速、队列与转入做种生命周期"
```

---

### Task 9: 上传服务、choking 接入与上传限速；双向传完验收测试

**Files:**
- Modify: `src/session/peer.rs`
- Modify: `src/session/torrent.rs`
- Modify: `src/session/tests.rs`
- Modify: `tests/common/mod.rs`
- Create: `tests/m2_upload.rs`

**Interfaces:**
- Consumes: `choke::{ChokeAlgorithm, ChokeAction}`、`peer::PeerCommand::{Unchoke, Choke, Have, Bitfield, Piece, Request}`、`Picker::{owned_bits, is_piece_owned}`、`TorrentStorage::read_block`、`SessionInner::{upload_limiter, choke?}`
- Produces:
  - `peer::encode_bitfield(bits: &[bool]) -> Vec<u8>`（MSB 优先，与 `decode_bitfield` 互逆）
  - `Downloader` 做种/上传行为：连接建立后发送初始 `Bitfield`；每校验完成一个分片向所有 peer 广播 `Have(piece)`；收到 `Interested/NotInterested` 后按 `ChokeAlgorithm` 结果发送 `Unchoke/Choke`；收到 `Request` 时校验（未 choke 该 peer、0 < length ≤ 16 KiB、分片已拥有且 `begin+length <= piece_length`），经上传限速器等待后用 `spawn_blocking` 读取块并发送 `Piece`，累计 `progress.uploaded` 并发布状态
  - `tests/common::spawn_bidirectional_peer(meta, content) -> (SocketAddr, Arc<Mutex<Option<Vec<u8>>>>, JoinHandle<()>)`：既作为 seeder 提供下载，又在客户端拥有全部分片后请求客户端 `piece 0` 的全部块并返回收到的数据
  - `tests/m2_upload.rs`：`downloads_from_and_uploads_to_peer`

- [ ] **Step 1: 写失败测试与测试工具**

在 `src/session/tests.rs` 末尾追加：

```rust
#[test]
fn encode_bitfield_matches_wire_order() {
    assert_eq!(
        peer::encode_bitfield(&[
            true, false, true, false, false, false, false, false, false, true
        ]),
        vec![0b1010_0000, 0b0100_0000]
    );
}
```

在 `tests/common/mod.rs` 末尾追加：

```rust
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
    let mut upload_started = false;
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
                if have_count >= piece_count && !upload_started {
                    upload_started = true;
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
```

创建 `tests/m2_upload.rs`：

```rust
mod common;

use std::time::{Duration, Instant};

use rust_torrent::session::{Session, SessionConfig};

#[tokio::test]
async fn downloads_from_and_uploads_to_peer() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 229) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (peer_addr, uploaded, peer_task) =
        common::spawn_bidirectional_peer(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    let deadline = Instant::now() + Duration::from_secs(10);
    let received_from_client = loop {
        if let Some(piece) = uploaded.lock().unwrap().clone() {
            break piece;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for client to serve uploaded piece"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(received_from_client.len(), 32_768);
    assert_eq!(received_from_client, content[..32_768]);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if session.status(id).unwrap().uploaded >= 32_768 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "uploaded counter was not updated"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(session.status(id).unwrap().uploaded, 32_768);

    drop(session);
    peer_task.abort();
    tracker_task.abort();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --test m2_upload` 与 `cargo test --lib session::tests`
Expected: FAIL，编译错误提示 `encode_bitfield` 不存在（预期的失败测试状态；实现 `encode_bitfield` 前测试无法编译）。

- [ ] **Step 3: 实现上传服务、choking 与上传限速**

在 `src/session/peer.rs` 的 `decode_bitfield` 之后追加：

```rust
/// 将按分片索引的布尔位图编码为 bitfield 字节（MSB 优先）。
pub(super) fn encode_bitfield(bits: &[bool]) -> Vec<u8> {
    let mut out = vec![0u8; bits.len().div_ceil(8)];
    for (index, &bit) in bits.iter().enumerate() {
        if bit {
            out[index / 8] |= 1 << (7 - (index % 8));
        }
    }
    out
}
```

对 `src/session/torrent.rs` 做以下修改（其余保持不变）：

1. 导入区：
   - 增加 `use super::choke::{ChokeAction, ChokeAlgorithm};`
   - 把 peer 导入改为 `use super::peer::{PeerCommand, PeerEvent, encode_bitfield, spawn_peer};`
2. 常量区增加 `const MAX_UNCHOKED: usize = 4;`
3. `PeerState` 增加字段 `am_choking: bool,`
4. `Downloader` 增加字段 `choke: ChokeAlgorithm,`
5. `download()`：
   - 在 `let (events_tx, events_rx) = ...;` 之后增加：

```rust
    let mut choke = ChokeAlgorithm::new(MAX_UNCHOKED);
    let initial_bitfield = encode_bitfield(&picker.owned_bits());
```

   - 把 `peers.insert(peer, PeerState { ... });` 改为（并在 spawn_peer 后加入 choke 注册与初始 bitfield 发送）：

```rust
        choke.add_peer(peer);
        let _ = handle.cmd_tx.try_send(PeerCommand::Bitfield(initial_bitfield.clone()));
        peers.insert(
            peer,
            PeerState {
                cmd_tx: handle.cmd_tx,
                task: handle.task,
                choked: true,
                am_choking: true,
            },
        );
```

   - `Downloader { ... }` 初始化中增加 `choke,` 字段。
6. `run_loop`：
   - 把 `PeerEvent::Interested { .. } | PeerEvent::NotInterested { .. } | PeerEvent::Request { .. } => {}` 替换为：

```rust
                PeerEvent::Interested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, true);
                        self.apply_choke_actions().await;
                    }
                }
                PeerEvent::NotInterested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, false);
                        self.apply_choke_actions().await;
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
```

   - `PeerEvent::Disconnected` 分支中在 `self.picker.remove_peer(peer);` 之后、`self.progress.connected_peers = ...;` 之前加入：

```rust
                    self.choke.remove_peer(peer);
                    self.apply_choke_actions().await;
```

7. 在 `impl Downloader<'_>` 中增加以下方法：

```rust
    async fn apply_choke_actions(&mut self) {
        let actions = self.choke.recompute();
        for (peer, action) in actions {
            let Some(state) = self.peers.get_mut(&peer) else {
                continue;
            };
            match action {
                ChokeAction::Unchoke => {
                    if state.am_choking {
                        state.am_choking = false;
                        let _ = state.cmd_tx.try_send(PeerCommand::Unchoke);
                    }
                }
                ChokeAction::Choke => {
                    if !state.am_choking {
                        state.am_choking = true;
                        let _ = state.cmd_tx.try_send(PeerCommand::Choke);
                    }
                }
            }
        }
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
        if index >= self.storage.piece_count() || !self.picker.is_piece_owned(index) {
            return Ok(());
        }
        let piece_len = self.storage.piece_length(index) as u64;
        if u64::from(begin) + u64::from(length) > piece_len {
            return Ok(());
        }
        self.shared.upload_limiter().acquire(length as usize).await;
        let storage = Arc::clone(&self.storage);
        let data = match tokio::task::spawn_blocking(move || {
            storage.read_block(index, begin, length)
        })
        .await
        {
            Ok(Ok(data)) => data,
            Ok(Err(err)) => return Err(format!("storage read failed: {err}")),
            Err(err) => return Err(format!("storage task failed: {err}")),
        };
        let sent = match self.peers.get(&peer) {
            Some(state) => state
                .cmd_tx
                .try_send(PeerCommand::Piece { index, begin, data })
                .is_ok(),
            None => false,
        };
        if sent {
            self.progress.uploaded += u64::from(length);
            self.publish_state(
                if self.picker.is_complete() {
                    TorrentState::Completed
                } else {
                    TorrentState::Downloading
                },
                None,
            );
        }
        Ok(())
    }
```

8. `handle_block`：
   - 在 `let was_requested = self.picker.take_block(peer, &block);` 之后加入 `record_download`：

```rust
        if was_requested {
            self.choke.record_download(peer, data.len() as u64);
        }
```

   - 在 `self.progress.downloaded += self.storage.piece_length(piece) as u64;` 之后、`self.save_resume().await;` 之前加入 `Have` 广播：

```rust
                            let have = PeerCommand::Have(piece);
                            for state in self.peers.values() {
                                let _ = state.cmd_tx.try_send(have.clone());
                            }
```

   - 在 `handle_block` 末尾的 `self.fill_unchoked().await;` 之前加入 `self.apply_choke_actions().await;`。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --test m2_upload`
Expected: PASS（1 个测试通过）。

Run: `cargo test`
Expected: PASS（M0/M1/M2 全部单元测试与集成测试通过，无警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/session tests/common tests/m2_upload.rs
git commit -m "feat: 上传服务、choking 接入与上传限速及双向传输验收"
```

---

## 后续计划

- 本计划覆盖 M2（可做种与恢复）全部内容。M3（磁力与去中心化：DHT、ut_metadata、PEX、扩展协议）在 M2 验收通过后另出实施计划；M4–M7 同理。
- M2 完成后的验收口径：`cargo test` 全绿；`tests/m2_upload.rs` 验证双向传完；`tests/m2_resume.rs` 验证下载限速（70 KB @ 32 KiB/s 耗时 ≥ 1.5 s）、暂停后无新增下载流量并可恢复完成、最大活跃下载数=1 时第二个任务排队、重启后按 resume 跳过已拥有分片、破坏文件后启动校验发现并重下；M0/M1 既有测试不回归。

