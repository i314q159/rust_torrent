//! `metainfo::create` 模块侧单元测试（由 `create.rs` 以 `#[path]` 挂载）。
//!
//! 仅使用临时目录与自造小文件，不访问网络。集成级 storage Merkle 校验见
//! `tests/m6_create.rs`。

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sha1::Sha1;
use sha2::Sha256;

use crate::metainfo::{MetainfoError, TorrentMeta, V2_BLOCK_SIZE};
use crate::metainfo::create::{
    CreateOptions, TorrentVersion, created_info_hashes, create_torrent, suggest_piece_length,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust_torrent_m6_create_unit_{}_{}",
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

fn options(version: TorrentVersion, piece_length: u32) -> CreateOptions {
    CreateOptions {
        piece_length,
        private: false,
        trackers: Vec::new(),
        web_seeds: Vec::new(),
        comment: None,
        created_by: "unit-test".to_owned(),
        source: None,
        version,
    }
}

fn sha1_hex(data: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(<Sha1 as sha1::Digest>::digest(data).as_slice());
    out
}

fn sha256_ref(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(<Sha256 as sha2::Digest>::digest(data).as_slice());
    out
}

/// 与 `src/storage` 校验语义一致的独立参考 Merkle 实现（测试内对照）。
fn merkle_ref(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            let mut combined = [0u8; 64];
            combined[..32].copy_from_slice(&pair[0]);
            combined[32..].copy_from_slice(&pair[1]);
            next.push(sha256_ref(&combined));
        }
        level = next;
    }
    level[0]
}

/// 参考实现：返回 `(pieces root, 分片层哈希)`。
fn reference_file_hashes(data: &[u8], piece_length: usize) -> ([u8; 32], Vec<[u8; 32]>) {
    let blocks_per_piece = piece_length / V2_BLOCK_SIZE;
    let single_piece_file = data.len() <= piece_length;
    let mut piece_roots = Vec::new();
    for chunk in data.chunks(piece_length) {
        let mut leaves: Vec<[u8; 32]> = chunk.chunks(V2_BLOCK_SIZE).map(sha256_ref).collect();
        if single_piece_file {
            let target = leaves.len().next_power_of_two();
            leaves.resize(target, [0u8; 32]);
        } else {
            leaves.resize(blocks_per_piece, [0u8; 32]);
        }
        piece_roots.push(merkle_ref(&leaves));
    }
    let root = if piece_roots.len() == 1 {
        piece_roots[0]
    } else {
        let zero_piece_root = merkle_ref(&vec![[0u8; 32]; blocks_per_piece]);
        let target = piece_roots.len().next_power_of_two();
        let mut padded = piece_roots.clone();
        padded.resize(target, zero_piece_root);
        merkle_ref(&padded)
    };
    let layers = if piece_roots.len() > 1 {
        piece_roots
    } else {
        Vec::new()
    };
    (root, layers)
}

#[test]
fn v1_created_torrent_parses_and_matches_info_hash() {
    let dir = TempDir::new();
    let a = vec![0x11u8; 100_000];
    let b = vec![0x22u8; 37_000];
    dir.write("a.bin", &a);
    dir.write("sub/b.bin", &b);

    let files = vec![
        (PathBuf::from("a.bin"), a.len() as u64),
        (PathBuf::from("sub/b.bin"), b.len() as u64),
    ];
    let opts = options(TorrentVersion::V1, 32_768);
    let bytes = create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).expect("create v1");

    let meta = TorrentMeta::from_bytes(&bytes).expect("parser reads created v1");
    assert_eq!(meta.meta_version, 1);
    assert!(meta.info_hash_v2.is_none());
    assert!(!meta.is_hybrid());
    assert!(!meta.is_v2_only());
    assert_eq!(meta.name, dir.path.file_name().unwrap().to_str().unwrap());
    assert_eq!(meta.piece_length, 32_768);
    assert_eq!(meta.files.len(), 2);
    assert_eq!(meta.total_length, 137_000);

    // 按文件顺序拼接后的 v1 分片 SHA-1 必须与种子一致。
    let mut stream = Vec::new();
    stream.extend_from_slice(&a);
    stream.extend_from_slice(&b);
    let expected_pieces: Vec<[u8; 20]> = stream.chunks(32_768).map(sha1_hex).collect();
    assert_eq!(meta.pieces.len(), expected_pieces.len());
    assert_eq!(meta.pieces, expected_pieces);

    // info hash 必须等于原始 info 字典字节的 SHA-1。
    let raw_info = crate::bencode::raw_dict_value(&bytes, b"info")
        .expect("raw info")
        .expect("info present");
    assert_eq!(meta.info_hash.0, sha1_hex(raw_info));

    // 导出辅助与解析结果一致：v1 有、v2 无。
    let (v1, v2) = created_info_hashes(&bytes);
    assert_eq!(v1.as_deref(), Some(meta.info_hash.to_hex().as_str()));
    assert!(v2.is_none());
}

#[test]
fn v2_piece_layers_are_consistent() {
    let dir = TempDir::new();
    let small = vec![0xABu8; 100];
    // 150_000 字节、64 KiB 分片 => 3 片（末片短），文件根需把 3 个分片根补到 4。
    let big: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    dir.write("small.txt", &small);
    dir.write("big.bin", &big);

    let files = vec![
        (PathBuf::from("small.txt"), small.len() as u64),
        (PathBuf::from("big.bin"), big.len() as u64),
    ];
    let opts = options(TorrentVersion::V2, 65_536);
    let bytes = create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).expect("create v2");

    let meta = TorrentMeta::from_bytes(&bytes).expect("parser reads created v2");
    assert!(meta.is_v2_only());
    assert_eq!(meta.meta_version, 2);
    assert!(meta.pieces.is_empty());
    assert_eq!(meta.files.len(), 2);

    let (small_root, small_layers) = reference_file_hashes(&small, 65_536);
    let (big_root, big_layers) = reference_file_hashes(&big, 65_536);
    assert!(small_layers.is_empty(), "single-piece file has no layer");
    assert_eq!(big_layers.len(), 3);

    let small_entry = meta
        .files
        .iter()
        .find(|f| f.display_path() == "small.txt")
        .expect("small entry");
    let big_entry = meta
        .files
        .iter()
        .find(|f| f.display_path() == "big.bin")
        .expect("big entry");

    assert_eq!(small_entry.pieces_root, Some(small_root));
    assert_eq!(big_entry.pieces_root, Some(big_root));

    // 多分片文件的 piece layers 必须与参考实现逐哈希一致。
    let layer = meta
        .piece_layers
        .get(&big_root)
        .expect("big piece layer present");
    assert_eq!(layer, &big_layers);
    // 单分片文件不应有 layer 条目。
    assert!(!meta.piece_layers.contains_key(&small_root));

    // 导出辅助：v1 无、v2 有。
    let (v1, v2) = created_info_hashes(&bytes);
    assert!(v1.is_none());
    assert_eq!(v2.as_deref(), Some(meta.info_hash_v2.unwrap().to_hex().as_str()));
}

#[test]
fn hybrid_contains_both_v1_and_v2_fields() {
    let dir = TempDir::new();
    let a = vec![0x11u8; 100];
    let b: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    dir.write("a.bin", &a);
    dir.write("b.bin", &b);

    let files = vec![
        (PathBuf::from("a.bin"), a.len() as u64),
        (PathBuf::from("b.bin"), b.len() as u64),
    ];
    let opts = options(TorrentVersion::Hybrid, V2_BLOCK_SIZE as u32);
    let bytes = create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).expect("create hybrid");

    let meta = TorrentMeta::from_bytes(&bytes).expect("parser reads created hybrid");
    assert!(meta.is_hybrid());
    assert_eq!(meta.meta_version, 2);
    assert!(meta.info_hash_v2.is_some());
    assert!(!meta.pieces.is_empty());

    // v1 files 列表顺序：a、padding、b。
    assert_eq!(meta.files.len(), 3);
    let padding = meta
        .files
        .iter()
        .find(|f| f.padding)
        .expect("padding entry");
    assert_eq!(
        padding.path,
        vec![".pad".to_string(), (V2_BLOCK_SIZE - a.len()).to_string()]
    );
    assert_eq!(padding.length, (V2_BLOCK_SIZE - a.len()) as u64);

    // b 为 40_000 字节、16 KiB 分片 => 3 片，layer 含 3 个哈希。
    let b_entry = meta
        .files
        .iter()
        .find(|f| f.display_path() == "b.bin")
        .expect("b entry");
    let b_root = b_entry.pieces_root.expect("b pieces root");
    let layer = meta.piece_layers.get(&b_root).expect("b layer");
    assert_eq!(layer.len(), 3);

    // v1 分片必须覆盖「a + 全零 padding + b」的填充流。
    let mut padded_stream = a.clone();
    padded_stream.extend(vec![0u8; V2_BLOCK_SIZE - a.len()]);
    padded_stream.extend_from_slice(&b);
    let expected_piece_count = padded_stream.chunks(V2_BLOCK_SIZE).count();
    assert_eq!(meta.pieces.len(), expected_piece_count);

    // 原始 bencode 必须同时包含 v1/v2 关键字段。
    let text = String::from_utf8_lossy(&bytes);
    for key in [
        "meta version",
        "file tree",
        "pieces",
        "piece layers",
        "attr",
        ".pad",
    ] {
        assert!(text.contains(key), "hybrid bytes missing {key:?}");
    }

    let (v1, v2) = created_info_hashes(&bytes);
    assert!(v1.is_some());
    assert!(v2.is_some());
}

#[test]
fn piece_length_must_be_power_of_two() {
    let dir = TempDir::new();
    dir.write("f.bin", &[1u8; 10]);
    let files = vec![(PathBuf::from("f.bin"), 10u64)];

    let mut opts = options(TorrentVersion::V1, 20_000); // 在范围内但非 2 的幂
    let err = create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).unwrap_err();
    assert!(
        matches!(
            err,
            MetainfoError::InvalidField {
                field: "options.piece_length",
                ..
            }
        ),
        "got {err:?}"
    );

    opts.piece_length = 8_192; // 低于 16 KiB 下限
    assert!(create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).is_err());

    opts.piece_length = 64 * 1024 * 1024; // 高于 32 MiB 上限
    assert!(create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).is_err());

    opts.piece_length = 16_384;
    assert!(create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).is_ok());

    opts.piece_length = 32 * 1024 * 1024;
    assert!(create_torrent(&dir.path, &files, &opts, &mut |_, _| {}).is_ok());
}

#[test]
fn path_validation_rejects_traversal() {
    let dir = TempDir::new();
    let bad_paths = [
        "../evil.txt",
        "a/../../b.txt",
        "a//b.txt",
        "a/",
        "CON",
        "con.txt",
        "COM1",
        "LPT9.bin",
        "C:\\Windows\\system32\\x",
        "/etc/passwd",
        "a/./b.txt",
        "",
    ];
    for raw in bad_paths {
        let files = vec![(PathBuf::from(raw), 0u64)];
        let opts = options(TorrentVersion::V1, 16_384);
        let result = create_torrent(&dir.path, &files, &opts, &mut |_, _| {});
        assert!(result.is_err(), "path {raw:?} should be rejected");
    }

    // 合法嵌套路径应通过路径校验并成功制作。
    dir.write("sub/dir/file.txt", b"x");
    let good = vec![(PathBuf::from("sub/dir/file.txt"), 1u64)];
    let opts = options(TorrentVersion::V1, 16_384);
    let bytes = create_torrent(&dir.path, &good, &opts, &mut |_, _| {}).expect("valid path");
    assert!(TorrentMeta::from_bytes(&bytes).is_ok());
}

#[test]
fn progress_is_monotonic() {
    let dir = TempDir::new();
    let sizes = [100_000u64, 200_000, 50_000];
    let mut files = Vec::new();
    for (index, size) in sizes.iter().enumerate() {
        let data: Vec<u8> = (0..*size).map(|byte| (byte % 251) as u8).collect();
        let name = format!("f{index}.bin");
        dir.write(&name, &data);
        files.push((PathBuf::from(name), *size));
    }
    let total: u64 = sizes.iter().sum();

    let events = RefCell::new(Vec::new());
    let opts = options(TorrentVersion::V1, 16_384);
    let bytes = create_torrent(&dir.path, &files, &opts, &mut |done, total| {
        events.borrow_mut().push((done, total));
    })
    .expect("create with progress");
    assert!(!bytes.is_empty());

    let events = events.borrow();
    assert!(!events.is_empty(), "progress should fire at least once");
    assert_eq!(events[0], (0, total));
    let mut previous = 0u64;
    for (done, reported_total) in events.iter() {
        assert_eq!(*reported_total, total);
        assert!(*done <= total);
        assert!(*done >= previous, "progress must be non-decreasing");
        previous = *done;
    }
    assert_eq!(events.last().copied(), Some((total, total)));
}

#[test]
fn suggest_piece_length_picks_power_of_two_within_bounds() {
    assert_eq!(suggest_piece_length(0), 16_384);
    assert_eq!(suggest_piece_length(100), 16_384);
    assert_eq!(suggest_piece_length(16_384), 16_384);
    // 1 GiB：16 KiB 档会产生 65536 片，应升到 1 MiB（1024 片）。
    assert_eq!(suggest_piece_length(1024 * 1024 * 1024), 1024 * 1024);
    // 超大总长度也不超过 32 MiB 上限。
    assert_eq!(suggest_piece_length(u64::MAX), 32 * 1024 * 1024);

    for total in [1u64, 16_384, 1_000_000, 1024 * 1024 * 1024, 100 * 1024 * 1024 * 1024] {
        let piece = suggest_piece_length(total);
        assert!((16_384..=32 * 1024 * 1024).contains(&piece));
        assert!(piece.is_power_of_two());
        assert!(total.div_ceil(u64::from(piece)) <= 2000 || piece == 32 * 1024 * 1024);
    }
}
