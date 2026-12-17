//! M6 Task 6（种子制作）模块侧集成测试。
//!
//! 仅覆盖 `metainfo::create` 与 `storage` 的本地闭环，不依赖 session、不访问网络：
//! - `created_v1_torrent_roundtrips_through_parser`：v1 种子经既有解析器读回，
//!   分片哈希 / info hash / tracker / 私有标志一致。
//! - `created_v2_torrent_passes_storage_merkle_verification`：v2-only 种子用
//!   `storage::TorrentStorage` 逐片 SHA-256 Merkle 校验并复核文件根。
//! - `created_hybrid_torrent_is_parsable_as_both`：hybrid 同时可按 v1/v2 解析，
//!   且 v1 填充流与 v2 Merkle 都能通过 storage 校验。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rust_torrent::metainfo::V2_BLOCK_SIZE;
use rust_torrent::metainfo::create::{
    CreateOptions, TorrentVersion, created_info_hashes, create_torrent,
};
use rust_torrent::metainfo::TorrentMeta;
use rust_torrent::storage::TorrentStorage;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn write(&self, relative: &str, data: &[u8]) {
        let full = self.path.join(relative);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(&full, data).expect("write temp file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn base_options(version: TorrentVersion, piece_length: u32) -> CreateOptions {
    CreateOptions {
        piece_length,
        private: false,
        trackers: Vec::new(),
        web_seeds: Vec::new(),
        comment: None,
        created_by: "m6-create-test".to_owned(),
        source: None,
        version,
    }
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(<sha1::Sha1 as sha1::Digest>::digest(data).as_slice());
    out
}

#[test]
fn created_v1_torrent_roundtrips_through_parser() {
    let source = TempDir::new("rust_torrent_m6_create_v1_src");
    let readme = b"hello rust torrent\n".to_vec();
    let bin: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
    source.write("readme.txt", &readme);
    source.write("data/bin.dat", &bin);

    let files = vec![
        (PathBuf::from("readme.txt"), readme.len() as u64),
        (PathBuf::from("data/bin.dat"), bin.len() as u64),
    ];
    let mut options = base_options(TorrentVersion::V1, 32_768);
    options.private = true;
    options.trackers = vec![
        "udp://tracker.example:8080/announce".to_owned(),
        "http://tracker2.example/announce".to_owned(),
    ];
    options.web_seeds = vec!["https://seed.example/files/".to_owned()];
    options.comment = Some("m6 v1 roundtrip".to_owned());
    options.source = Some("unit-test".to_owned());

    let mut progress_calls = 0u64;
    let bytes = create_torrent(&source.path, &files, &options, &mut |done, total| {
        assert!(done <= total);
        progress_calls += 1;
    })
    .expect("create v1 torrent");
    assert!(progress_calls > 0);

    // 落盘后重新读回，模拟真实 .torrent 文件。
    let torrent_file = TempDir::new("rust_torrent_m6_create_v1_file");
    let torrent_path = torrent_file.path.join("made.torrent");
    std::fs::write(&torrent_path, &bytes).expect("write .torrent");
    let reread = std::fs::read(&torrent_path).expect("read .torrent");

    let meta = TorrentMeta::from_bytes(&reread).expect("parser reads created v1");
    assert_eq!(meta.meta_version, 1);
    assert!(meta.info_hash_v2.is_none());
    assert!(!meta.is_hybrid());
    assert!(meta.private);
    assert_eq!(meta.piece_length, 32_768);
    assert_eq!(meta.files.len(), 2);
    assert_eq!(meta.total_length, readme.len() as u64 + bin.len() as u64);
    assert_eq!(
        meta.trackers,
        vec![
            "udp://tracker.example:8080/announce".to_owned(),
            "http://tracker2.example/announce".to_owned(),
        ]
    );

    // 独立重算 v1 分片哈希。
    let mut stream = Vec::new();
    stream.extend_from_slice(&readme);
    stream.extend_from_slice(&bin);
    let expected_pieces: Vec<[u8; 20]> = stream.chunks(32_768).map(sha1_digest).collect();
    assert_eq!(meta.pieces, expected_pieces);

    // info hash 与导出辅助一致。
    let raw_info = rust_torrent::bencode::raw_dict_value(&reread, b"info")
        .expect("raw info")
        .expect("info present");
    assert_eq!(meta.info_hash.0, sha1_digest(raw_info));
    let (v1, v2) = created_info_hashes(&reread);
    assert_eq!(v1.as_deref(), Some(meta.info_hash.to_hex().as_str()));
    assert!(v2.is_none());
}

#[test]
fn created_v2_torrent_passes_storage_merkle_verification() {
    let source = TempDir::new("rust_torrent_m6_create_v2_src");
    let small = vec![0xABu8; 100];
    // 150_000 字节、64 KiB 分片 => 3 片；每片 4 个 16 KiB 块，末片短块补零。
    let big: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    source.write("small.txt", &small);
    source.write("big.bin", &big);

    let files = vec![
        (PathBuf::from("small.txt"), small.len() as u64),
        (PathBuf::from("big.bin"), big.len() as u64),
    ];
    let options = base_options(TorrentVersion::V2, 65_536);
    let bytes = create_torrent(&source.path, &files, &options, &mut |_, _| {}).expect("create v2");

    let meta = TorrentMeta::from_bytes(&bytes).expect("parser reads created v2");
    assert!(meta.is_v2_only());
    assert_eq!(meta.meta_version, 2);
    assert!(meta.pieces.is_empty());
    assert_eq!(meta.files.len(), 2);

    let big_entry = meta
        .files
        .iter()
        .find(|f| f.display_path() == "big.bin")
        .expect("big entry");
    let big_root = big_entry.pieces_root.expect("big root");
    assert_eq!(meta.piece_layers[&big_root].len(), 3);

    // 用 storage 打开并按 v2 展平分片写入源内容，再做 Merkle 校验。
    let save = TempDir::new("rust_torrent_m6_create_v2_save");
    std::fs::create_dir_all(&save.path).expect("create save dir");
    let storage = TorrentStorage::open(&meta, &save.path).expect("open storage");

    let mut source_map: HashMap<String, Vec<u8>> = HashMap::new();
    source_map.insert("small.txt".to_owned(), small);
    source_map.insert("big.bin".to_owned(), big);

    let piece_count = storage.piece_count();
    assert_eq!(piece_count, 4); // small 1 片 + big 3 片
    for piece in 0..piece_count {
        let spans = storage.piece_span(piece);
        assert_eq!(spans.len(), 1, "v2 piece {piece} maps to one file");
        let (file_index, offset, len) = spans[0];
        let path = meta.files[file_index].display_path();
        let data = source_map.get(&path).expect("source bytes present");
        storage
            .write_block(piece, 0, &data[offset as usize..offset as usize + len])
            .expect("write v2 piece");
    }

    for piece in 0..piece_count {
        assert!(
            storage.verify_piece_v2(piece).expect("verify_piece_v2"),
            "v2 piece {piece} Merkle should verify"
        );
        assert!(
            storage.verify_piece(piece).expect("verify_piece"),
            "v2 piece {piece} verify_piece should verify"
        );
    }
    for file_index in 0..meta.files.len() {
        assert!(
            storage.verify_file_root(file_index).expect("verify_file_root"),
            "file {file_index} pieces root should match"
        );
    }

    let (v1, v2) = created_info_hashes(&bytes);
    assert!(v1.is_none(), "v2-only has no v1 info hash");
    assert_eq!(v2.as_deref(), Some(meta.info_hash_v2.unwrap().to_hex().as_str()));
}

#[test]
fn created_hybrid_torrent_is_parsable_as_both() {
    let source = TempDir::new("rust_torrent_m6_create_hybrid_src");
    let a = vec![0x11u8; 100];
    let b: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    source.write("a.bin", &a);
    source.write("b.bin", &b);

    let files = vec![
        (PathBuf::from("a.bin"), a.len() as u64),
        (PathBuf::from("b.bin"), b.len() as u64),
    ];
    let mut options = base_options(TorrentVersion::Hybrid, V2_BLOCK_SIZE as u32);
    options.trackers = vec!["http://tracker.example/announce".to_owned()];
    options.web_seeds = vec!["http://seed.example/".to_owned()];
    let bytes = create_torrent(&source.path, &files, &options, &mut |_, _| {}).expect("create hybrid");

    let meta = TorrentMeta::from_bytes(&bytes).expect("parser reads created hybrid");
    assert!(meta.is_hybrid());
    assert_eq!(meta.meta_version, 2);
    assert!(!meta.pieces.is_empty(), "hybrid must carry v1 pieces");
    assert!(meta.info_hash_v2.is_some(), "hybrid must carry v2 hash");
    assert!(meta.piece_layers.values().any(|layer| layer.len() == 3));
    assert!(meta.files.iter().any(|f| f.padding), "hybrid must include padding");

    // 用 storage 同时校验 v1 填充流与 v2 Merkle。
    let save = TempDir::new("rust_torrent_m6_create_hybrid_save");
    std::fs::create_dir_all(&save.path).expect("create save dir");
    let storage = TorrentStorage::open(&meta, &save.path).expect("open hybrid storage");

    let mut source_map: HashMap<String, Vec<u8>> = HashMap::new();
    source_map.insert("a.bin".to_owned(), a.clone());
    source_map.insert("b.bin".to_owned(), b.clone());

    // 按 meta.files 顺序重建 v1 全局流（padding 条目补零）。
    let mut stream = Vec::new();
    for entry in &meta.files {
        if entry.padding {
            stream.extend(std::iter::repeat_n(0u8, entry.length as usize));
        } else {
            let data = source_map
                .get(&entry.display_path())
                .expect("source file present");
            assert_eq!(data.len() as u64, entry.length);
            stream.extend_from_slice(data);
        }
    }

    let v1_piece_count = meta.pieces.len();
    assert_eq!(v1_piece_count, stream.chunks(V2_BLOCK_SIZE).count());
    for (piece, chunk) in stream.chunks(V2_BLOCK_SIZE).enumerate() {
        storage
            .write_block(piece as u32, 0, chunk)
            .expect("write v1 piece");
        assert!(
            storage.verify_piece(piece as u32).expect("verify v1 piece"),
            "v1 piece {piece} should verify"
        );
    }

    // v2 展平空间逐片校验 + 每个真实文件根校验。
    let v2_total: u32 = storage.v2_files().iter().map(|info| info.piece_count).sum();
    for piece in 0..v2_total {
        assert!(
            storage.verify_piece_v2(piece).expect("verify_piece_v2"),
            "hybrid v2 piece {piece} should verify"
        );
    }
    for info in storage.v2_files() {
        assert!(
            storage.verify_file_root(info.file_index).expect("verify_file_root"),
            "hybrid file {} root should match",
            info.file_index
        );
    }

    let (v1, v2) = created_info_hashes(&bytes);
    assert!(v1.is_some());
    assert!(v2.is_some());
    assert_eq!(v1.as_deref(), Some(meta.info_hash.to_hex().as_str()));
    assert_eq!(v2.as_deref(), Some(meta.info_hash_v2.unwrap().to_hex().as_str()));
}
