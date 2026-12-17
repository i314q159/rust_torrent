use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::bencode::{Value, encode};
use crate::metainfo::{FileEntry, TorrentMeta};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust_torrent_storage_test_{}_{}",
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

fn dict(entries: &[(&[u8], Value)]) -> Value {
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.to_vec(), value.clone());
    }
    Value::Dict(map)
}

fn single_file_meta(name: &str, data: &[u8], piece_length: u32) -> TorrentMeta {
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
    let torrent = encode(&dict(&[(b"info", info)]));
    TorrentMeta::from_bytes(&torrent).unwrap()
}

fn multi_file_meta(root_name: &str, files: &[(&str, &[u8])], piece_length: u32) -> TorrentMeta {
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
        (b"name", Value::Bytes(root_name.as_bytes().to_vec())),
        (b"piece length", Value::Int(i64::from(piece_length))),
        (b"pieces", Value::Bytes(pieces)),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    TorrentMeta::from_bytes(&torrent).unwrap()
}

#[test]
fn writes_and_reads_single_file_blocks() {
    let dir = TempDir::new();
    let data: Vec<u8> = (0..100u8).collect();
    let meta = single_file_meta("file.bin", &data, 32);
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    assert_eq!(storage.piece_count(), 4);
    assert_eq!(storage.piece_length(3), 4);

    storage.write_block(0, 0, &data[0..16]).unwrap();
    storage.write_block(0, 16, &data[16..32]).unwrap();
    assert_eq!(storage.read_block(0, 0, 32).unwrap(), &data[0..32]);
    assert!(storage.verify_piece(0).unwrap());
    assert!(!storage.verify_piece(1).unwrap());
    assert!(matches!(storage.verify_piece(4), Err(StorageError::InvalidPiece(4))));
    assert!(matches!(
        storage.read_block(0, 30, 4),
        Err(StorageError::OutOfBounds(_))
    ));
    assert_eq!(std::fs::read(dir.path.join("file.bin")).unwrap()[..32], data[..32]);
}

#[test]
fn writes_blocks_across_multiple_files() {
    let dir = TempDir::new();
    let part_a = b"AAAA";
    let part_b = b"BBBBBB";
    let mut data = Vec::new();
    data.extend_from_slice(part_a);
    data.extend_from_slice(part_b);
    let meta = multi_file_meta("bundle", &[("part1.bin", part_a), ("part2.bin", part_b)], 8);
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    assert_eq!(storage.piece_count(), 2);

    storage.write_block(0, 0, &data[0..8]).unwrap();
    assert!(storage.verify_piece(0).unwrap());
    assert_eq!(storage.read_block(0, 0, 8).unwrap(), &data[0..8]);
    assert_eq!(
        std::fs::read(dir.path.join("bundle").join("part1.bin")).unwrap(),
        part_a
    );
    let part2 = std::fs::read(dir.path.join("bundle").join("part2.bin")).unwrap();
    assert_eq!(part2.len(), 6);
    assert_eq!(&part2[..4], &part_b[..4]);

    storage.write_block(1, 0, &data[8..10]).unwrap();
    assert!(storage.verify_piece(1).unwrap());
    assert_eq!(
        std::fs::read(dir.path.join("bundle").join("part2.bin")).unwrap(),
        part_b
    );
}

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

fn nested_multi_file_meta(
    root_name: &str,
    files: &[(&[&str], &[u8])],
    piece_length: u32,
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
        .map(|(path, data)| {
            let components = path
                .iter()
                .map(|component| Value::Bytes(component.as_bytes().to_vec()))
                .collect();
            dict(&[
                (b"length", Value::Int(data.len() as i64)),
                (b"path", Value::List(components)),
            ])
        })
        .collect();
    let info = dict(&[
        (b"files", Value::List(file_values)),
        (b"name", Value::Bytes(root_name.as_bytes().to_vec())),
        (b"piece length", Value::Int(i64::from(piece_length))),
        (b"pieces", Value::Bytes(pieces)),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    TorrentMeta::from_bytes(&torrent).unwrap()
}

fn two_file_eight_bytes_meta() -> TorrentMeta {
    multi_file_meta(
        "bundle",
        &[("a.bin", &[0u8, 1, 2, 3]), ("b.bin", &[4, 5, 6, 7])],
        8,
    )
}

#[test]
fn open_selected_does_not_create_skipped_files_and_reads_zeros() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, false]).unwrap();
    let first = dir.path.join("bundle").join("a.bin");
    let second = dir.path.join("bundle").join("b.bin");

    let first_metadata = std::fs::metadata(&first).unwrap();
    assert_eq!(first_metadata.len(), 4);
    assert!(!second.exists());

    assert_eq!(storage.read_block(0, 0, 8).unwrap(), vec![0u8; 8]);
    assert!(!storage.verify_piece(0).unwrap());

    let stats = storage.file_stats().unwrap();
    assert_eq!(stats.len(), 2);
    assert_eq!(PathBuf::from(&stats[0].0), first);
    assert_eq!(stats[0].1, 4);
    assert_eq!(PathBuf::from(&stats[1].0), second);
    assert_eq!(stats[1].1, 0);
    assert_eq!(stats[1].2, None);
}

#[test]
fn write_to_optional_file_creates_full_length_and_verifies() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, false]).unwrap();
    let first = dir.path.join("bundle").join("a.bin");
    let second = dir.path.join("bundle").join("b.bin");

    assert_eq!(
        storage.file_paths(),
        vec![first.clone(), second.clone()]
    );

    let data = [0u8, 1, 2, 3, 4, 5, 6, 7];
    storage.write_block(0, 0, &data).unwrap();

    assert_eq!(std::fs::read(&first).unwrap(), &data[..4]);
    assert!(second.exists());
    assert_eq!(std::fs::metadata(&second).unwrap().len(), 4);
    assert_eq!(std::fs::read(&second).unwrap(), &data[4..]);
    assert!(storage.verify_piece(0).unwrap());
    assert_eq!(storage.read_block(0, 0, 8).unwrap(), data);
}

#[test]
fn delete_files_removes_only_torrent_files_and_prunes_empty_dirs() {
    let dir = TempDir::new();
    let files: [(&[&str], &[u8]); 3] = [
        (&["docs", "readme.txt"], &[1, 2, 3, 4]),
        (&["media", "clip.bin"], &[5, 6, 7, 8, 9, 10]),
        (&["top.bin"], &[11, 12]),
    ];
    let meta = nested_multi_file_meta("bundle", &files, 8);
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    let root = dir.path.join("bundle");
    let unrelated = dir.path.join("unrelated.txt");
    std::fs::write(&unrelated, b"keep me").unwrap();

    let paths = storage.file_paths();
    assert_eq!(paths.len(), 3);
    for path in &paths {
        assert!(path.exists(), "{} should exist before delete", path.display());
    }
    assert!(root.join("docs").is_dir());
    assert!(root.join("media").is_dir());

    storage.delete_files().unwrap();
    for path in &paths {
        assert!(!path.exists(), "{} should be removed", path.display());
    }
    assert!(!root.join("docs").exists());
    assert!(!root.join("media").exists());
    assert!(!root.exists());
    assert!(unrelated.exists());
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"keep me");
    assert!(dir.path.is_dir());

    // Deleting again is idempotent.
    storage.delete_files().unwrap();
    assert!(unrelated.exists());

    // Selected length must match the file count.
    assert!(matches!(
        TorrentStorage::open_selected(&meta, &dir.path, &[true]),
        Err(StorageError::InvalidSelection(_))
    ));
    assert!(matches!(
        TorrentStorage::open_selected(&meta, &dir.path, &[true, true, true, true]),
        Err(StorageError::InvalidSelection(_))
    ));
}

#[test]
fn delete_files_rejects_paths_outside_save_path_without_deleting() {
    let dir = TempDir::new();
    let outside_dir = TempDir::new();
    let outside = outside_dir.path.join("secret.txt");
    std::fs::write(&outside, b"secret").unwrap();
    let inside = dir.path.join("inside.txt");
    std::fs::write(&inside, b"inside").unwrap();

    let storage = TorrentStorage {
        files: vec![
            StoredFile {
                path: inside.clone(),
                offset: 0,
                length: 6,
                optional: false,
                padding: false,
            },
            StoredFile {
                path: outside.clone(),
                offset: 6,
                length: 6,
                optional: false,
                padding: false,
            },
        ],
        piece_length: 16,
        piece_hashes: vec![[0u8; 20]],
        total_length: 12,
        save_path: dir.path.clone(),
        piece_map: PieceMap::V1 { piece_length: 16 },
        v2_files: Vec::new(),
        owned_v1: Mutex::new(vec![false; 1]),
        owned_v2: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        storage.delete_files(),
        Err(StorageError::OutOfBounds(_))
    ));
    assert!(inside.exists());
    assert!(outside.exists());

    // The save root itself is never a valid file deletion target either.
    let root_as_file = TorrentStorage {
        files: vec![
            StoredFile {
                path: dir.path.clone(),
                offset: 0,
                length: 6,
                optional: false,
                padding: false,
            },
            StoredFile {
                path: inside.clone(),
                offset: 6,
                length: 6,
                optional: false,
                padding: false,
            },
        ],
        piece_length: 16,
        piece_hashes: vec![[0u8; 20]],
        total_length: 12,
        save_path: dir.path.clone(),
        piece_map: PieceMap::V1 { piece_length: 16 },
        v2_files: Vec::new(),
        owned_v1: Mutex::new(vec![false; 1]),
        owned_v2: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        root_as_file.delete_files(),
        Err(StorageError::OutOfBounds(_))
    ));
    assert!(inside.exists());
    assert!(dir.path.is_dir());
}

#[test]
fn open_selected_skips_unselected_subdirectories() {
    let dir = TempDir::new();
    let files: [(&[&str], &[u8]); 2] = [
        (&["keep", "a.bin"], &[0, 1, 2, 3]),
        (&["skipped", "b.bin"], &[4, 5, 6, 7]),
    ];
    let meta = nested_multi_file_meta("bundle", &files, 8);
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, false]).unwrap();
    let root = dir.path.join("bundle");

    assert_eq!(
        std::fs::metadata(root.join("keep").join("a.bin"))
            .unwrap()
            .len(),
        4
    );
    // The unselected file's own subdirectory must not be created.
    assert!(!root.join("skipped").exists());
    assert!(!root.join("skipped").join("b.bin").exists());
    assert_eq!(storage.read_block(0, 0, 8).unwrap(), vec![0u8; 8]);
}

#[test]
fn open_selected_all_false_creates_nothing_until_optional_write() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let save_path = dir.path.join("fresh_save");
    let storage = TorrentStorage::open_selected(&meta, &save_path, &[false, false]).unwrap();

    // No save root, torrent directory, or files are created eagerly.
    assert!(!save_path.exists());
    assert!(!save_path.join("bundle").exists());
    for path in storage.file_paths() {
        assert!(!path.exists());
    }

    // Writing later lazily creates parent directories and full-length files.
    let data = [0u8, 1, 2, 3, 4, 5, 6, 7];
    storage.write_block(0, 0, &data).unwrap();
    let first = save_path.join("bundle").join("a.bin");
    let second = save_path.join("bundle").join("b.bin");
    assert_eq!(storage.file_paths(), vec![first.clone(), second.clone()]);
    assert_eq!(std::fs::metadata(&first).unwrap().len(), 4);
    assert_eq!(std::fs::metadata(&second).unwrap().len(), 4);
    assert_eq!(std::fs::read(&first).unwrap(), &data[..4]);
    assert_eq!(std::fs::read(&second).unwrap(), &data[4..]);
    assert!(storage.verify_piece(0).unwrap());
}

#[test]
fn invalid_selection_does_not_create_directories_or_files() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let save_path = dir.path.join("never_created");

    assert!(matches!(
        TorrentStorage::open_selected(&meta, &save_path, &[true]),
        Err(StorageError::InvalidSelection(_))
    ));
    assert!(!save_path.exists());
    assert!(matches!(
        TorrentStorage::open_selected(&meta, &save_path, &[true, true, true]),
        Err(StorageError::InvalidSelection(_))
    ));
    assert!(!save_path.exists());
    assert!(!save_path.join("bundle").exists());
}

#[test]
fn delete_files_attempts_all_files_and_skips_pruning_on_error() {
    let dir = TempDir::new();
    let sub = dir.path.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let first = sub.join("first.bin");
    let blocked = sub.join("blocked_dir");
    let second = sub.join("second.bin");
    std::fs::write(&first, b"first").unwrap();
    std::fs::write(&second, b"second").unwrap();
    // remove_file on a directory fails with a non-NotFound error.
    std::fs::create_dir(&blocked).unwrap();

    let storage = TorrentStorage {
        files: vec![
            StoredFile {
                path: first.clone(),
                offset: 0,
                length: 5,
                optional: false,
                padding: false,
            },
            StoredFile {
                path: blocked.clone(),
                offset: 5,
                length: 1,
                optional: false,
                padding: false,
            },
            StoredFile {
                path: second.clone(),
                offset: 6,
                length: 6,
                optional: false,
                padding: false,
            },
        ],
        piece_length: 16,
        piece_hashes: vec![[0u8; 20]],
        total_length: 12,
        save_path: dir.path.clone(),
        piece_map: PieceMap::V1 { piece_length: 16 },
        v2_files: Vec::new(),
        owned_v1: Mutex::new(vec![false; 1]),
        owned_v2: Mutex::new(Vec::new()),
    };

    assert!(matches!(storage.delete_files(), Err(StorageError::Io(_))));
    // Every file is attempted even after the failure.
    assert!(!first.exists());
    assert!(!second.exists());
    assert!(blocked.is_dir());
    // Pruning is skipped because an error occurred.
    assert!(sub.is_dir());
}

// ---- BEP 52 v2 / hybrid 测试 ---------------------------------------------

const V2_PIECE_LENGTH: u32 = 16_384;

fn v2_block_hash(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut out = [0u8; 32];
    out.copy_from_slice(&Sha256::digest(data).as_slice());
    out
}

fn v2_merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            let mut hasher = Sha256::new();
            hasher.update(pair[0]);
            hasher.update(pair[1]);
            let mut out = [0u8; 32];
            out.copy_from_slice(&hasher.finalize());
            next.push(out);
        }
        level = next;
    }
    level[0]
}

/// 按官方参考生成器（bep_0052_torrent_creator.py）的规则计算文件 root 与分片层哈希。
fn v2_file_hashes(data: &[u8], piece_length: usize) -> ([u8; 32], Vec<[u8; 32]>) {
    let blocks_per_piece = piece_length / 16_384;
    let single_piece_file = data.len() <= piece_length;
    let mut piece_roots = Vec::new();
    for chunk in data.chunks(piece_length) {
        let mut leaves: Vec<[u8; 32]> = chunk.chunks(16_384).map(v2_block_hash).collect();
        if single_piece_file {
            let target = leaves.len().next_power_of_two();
            leaves.resize(target, [0u8; 32]);
        } else {
            leaves.resize(blocks_per_piece, [0u8; 32]);
        }
        piece_roots.push(v2_merkle_root(&leaves));
    }
    let root = if piece_roots.len() == 1 {
        piece_roots[0]
    } else {
        let zero_piece_root = v2_merkle_root(&vec![[0u8; 32]; blocks_per_piece]);
        let target = piece_roots.len().next_power_of_two();
        let mut padded = piece_roots.clone();
        padded.resize(target, zero_piece_root);
        v2_merkle_root(&padded)
    };
    let layers = if piece_roots.len() > 1 {
        piece_roots
    } else {
        Vec::new()
    };
    (root, layers)
}

#[test]
fn piece_map_spans_v2_boundaries_and_v1_padding() {
    // V2 展平：两个文件的分片在文件边界处衔接，全局序号连续。
    let v2_meta = TorrentMeta {
        meta_version: 2,
        name: "bundle".to_string(),
        piece_length: V2_PIECE_LENGTH,
        files: vec![
            FileEntry {
                path: vec!["a.bin".to_string()],
                length: 20_000,
                offset: 0,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
            FileEntry {
                path: vec!["b.bin".to_string()],
                length: 30_000,
                offset: 20_000,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
        ],
        total_length: 50_000,
        ..TorrentMeta::default()
    };
    let dir = TempDir::new();
    let storage = TorrentStorage::open(&v2_meta, &dir.path).unwrap();
    assert_eq!(storage.piece_count(), 4);
    assert_eq!(storage.piece_length(0), 16_384);
    assert_eq!(storage.piece_length(1), 3_616);
    assert_eq!(storage.piece_length(2), 16_384);
    assert_eq!(storage.piece_length(3), 13_616);
    assert_eq!(storage.piece_span(0), vec![(0, 0, 16_384)]);
    assert_eq!(storage.piece_span(1), vec![(0, 16_384, 3_616)]);
    assert_eq!(storage.piece_span(2), vec![(1, 0, 16_384)]);
    assert_eq!(storage.piece_span(3), vec![(1, 16_384, 13_616)]);
    assert!(storage.piece_span(4).is_empty());
    assert_eq!(storage.piece_length(4), 0);

    // V1 含 padding：piece0 只覆盖真实文件 A，padding 区间不出现在 span 中。
    let v1_meta = TorrentMeta {
        meta_version: 2,
        name: "bundle".to_string(),
        piece_length: V2_PIECE_LENGTH,
        pieces: vec![[0u8; 20]; 4],
        files: vec![
            FileEntry {
                path: vec!["a.bin".to_string()],
                length: 100,
                offset: 0,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
            FileEntry {
                path: vec![".pad".to_string(), "16284".to_string()],
                length: 16_284,
                offset: 100,
                padding: true,
                pieces_root: None,
            },
            FileEntry {
                path: vec!["b.bin".to_string()],
                length: 40_000,
                offset: 16_384,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
        ],
        total_length: 56_384,
        ..TorrentMeta::default()
    };
    let dir2 = TempDir::new();
    let hybrid = TorrentStorage::open(&v1_meta, &dir2.path).unwrap();
    assert_eq!(hybrid.piece_count(), 4);
    assert_eq!(hybrid.piece_span(0), vec![(0, 0, 100)]);
    assert_eq!(hybrid.piece_span(1), vec![(2, 0, 16_384)]);
    assert_eq!(hybrid.piece_span(3), vec![(2, 32_768, 7_232)]);
}

#[test]
fn v2_storage_verifies_pieces_with_merkle_root() {
    let small = vec![0xABu8; 100];
    let big: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    let (root_small, layer_small) = v2_file_hashes(&small, V2_PIECE_LENGTH as usize);
    let (root_big, layer_big) = v2_file_hashes(&big, V2_PIECE_LENGTH as usize);
    assert!(layer_small.is_empty());
    assert_eq!(layer_big.len(), 3);

    let mut piece_layers = BTreeMap::new();
    piece_layers.insert(root_big, layer_big);
    let meta = TorrentMeta {
        meta_version: 2,
        name: "bundle".to_string(),
        piece_length: V2_PIECE_LENGTH,
        files: vec![
            FileEntry {
                path: vec!["small.txt".to_string()],
                length: small.len() as u64,
                offset: 0,
                padding: false,
                pieces_root: Some(root_small),
            },
            FileEntry {
                path: vec!["big.bin".to_string()],
                length: big.len() as u64,
                offset: small.len() as u64,
                padding: false,
                pieces_root: Some(root_big),
            },
        ],
        total_length: (small.len() + big.len()) as u64,
        piece_layers,
        ..TorrentMeta::default()
    };

    let dir = TempDir::new();
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    assert_eq!(storage.piece_count(), 4);

    // 全局 v2 序号：0=small，1..=3=big 的三个分片。
    storage.write_block(0, 0, &small).unwrap();
    for (index, chunk) in big.chunks(V2_PIECE_LENGTH as usize).enumerate() {
        storage
            .write_block(1 + index as u32, 0, chunk)
            .unwrap();
    }
    for piece in 0..4u32 {
        assert!(
            storage.verify_piece(piece).unwrap(),
            "v2 piece {piece} should verify"
        );
        assert!(storage.verify_piece_v2(piece).unwrap());
    }
    assert!(storage.verify_file_root(0).unwrap());
    assert!(storage.verify_file_root(1).unwrap());

    // 篡改 big 的第二个分片（全局 2）后校验失败。
    storage.write_block(2, 0, &[0xFF]).unwrap();
    assert!(!storage.verify_piece(2).unwrap());
    assert!(!storage.verify_piece_v2(2).unwrap());
    assert!(!storage.verify_file_root(1).unwrap());
    assert!(matches!(
        storage.verify_piece_v2(99),
        Err(StorageError::InvalidPiece(99))
    ));
}

#[test]
fn hybrid_storage_keeps_both_bitmaps_consistent() {
    let file_a = vec![0x11u8; 100];
    let pad_len = V2_PIECE_LENGTH as usize - file_a.len();
    let file_b: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();

    // v1 全局流 = A + 全零 padding + B（padding 计入 v1 偏移与 SHA-1 分片）。
    let mut stream = Vec::with_capacity(V2_PIECE_LENGTH as usize + file_b.len());
    stream.extend_from_slice(&file_a);
    stream.extend(vec![0u8; pad_len]);
    stream.extend_from_slice(&file_b);
    let pieces: Vec<[u8; 20]> = stream
        .chunks(V2_PIECE_LENGTH as usize)
        .map(sha1_of)
        .collect();
    assert_eq!(pieces.len(), 4);

    let meta = TorrentMeta {
        meta_version: 2,
        name: "bundle".to_string(),
        piece_length: V2_PIECE_LENGTH,
        pieces,
        files: vec![
            FileEntry {
                path: vec!["a.bin".to_string()],
                length: file_a.len() as u64,
                offset: 0,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
            FileEntry {
                path: vec![".pad".to_string(), pad_len.to_string()],
                length: pad_len as u64,
                offset: file_a.len() as u64,
                padding: true,
                pieces_root: None,
            },
            FileEntry {
                path: vec!["b.bin".to_string()],
                length: file_b.len() as u64,
                offset: V2_PIECE_LENGTH as u64,
                padding: false,
                pieces_root: Some([0u8; 32]),
            },
        ],
        total_length: stream.len() as u64,
        ..TorrentMeta::default()
    };

    let dir = TempDir::new();
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();
    assert_eq!(storage.piece_count(), 4);
    assert_eq!(storage.owned_v1_bitmap(), vec![false; 4]);
    // v2 展平：A 1 片 + B 3 片 = 4。
    assert_eq!(storage.owned_v2_bitmap(), vec![false; 4]);

    for (piece, chunk) in stream.chunks(V2_PIECE_LENGTH as usize).enumerate() {
        storage.write_block(piece as u32, 0, chunk).unwrap();
        assert!(
            storage.verify_piece(piece as u32).unwrap(),
            "v1 piece {piece} should verify"
        );
    }

    assert_eq!(storage.owned_v1_bitmap(), vec![true; 4]);
    assert_eq!(storage.owned_v2_bitmap(), vec![true; 4]);

    // padding 永不落盘，真实文件落盘。
    assert!(dir.path.join("bundle").join("a.bin").exists());
    assert!(dir.path.join("bundle").join("b.bin").exists());
    assert!(!dir.path.join("bundle").join(".pad").exists());

    // 越界标记报错。
    assert!(matches!(
        storage.mark_v1_owned(4),
        Err(StorageError::InvalidPiece(4))
    ));
    assert!(matches!(
        storage.mark_v2_owned(4),
        Err(StorageError::InvalidPiece(4))
    ));
}

#[test]
fn truncated_existing_optional_file_reads_zero_padded() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, false]).unwrap();
    let first = dir.path.join("bundle").join("a.bin");
    let second = dir.path.join("bundle").join("b.bin");

    let data = [0u8, 1, 2, 3, 4, 5, 6, 7];
    storage.write_block(0, 0, &data).unwrap();
    assert_eq!(std::fs::read(&second).unwrap(), &data[4..]);

    // 可选文件已创建但被外部截断为 2 字节：read_block 不得报 UnexpectedEof，
    // 仅读取实际可用字节，尾部补零。
    std::fs::write(&second, [40u8, 41]).unwrap();
    let read = storage.read_block(0, 0, 8).unwrap();
    assert_eq!(read.as_slice(), &[0u8, 1, 2, 3, 40, 41, 0, 0]);

    // 进一步截断为空文件：该文件区间全部按零处理。
    std::fs::write(&second, b"").unwrap();
    let read = storage.read_block(0, 0, 8).unwrap();
    assert_eq!(read.as_slice(), &[0u8, 1, 2, 3, 0, 0, 0, 0]);

    // 选中文件（非 optional）内容不受影响。
    assert_eq!(std::fs::read(&first).unwrap(), [0, 1, 2, 3]);
}

#[test]
fn multi_file_single_component_named_like_root_uses_name_directory() {
    let dir = TempDir::new();
    // 合法多文件种子：files 只有一个单分量文件 "foo"，且根 name 也叫 "foo"。
    let meta = multi_file_meta("foo", &[("foo", &[1u8, 2, 3, 4])], 8);
    assert!(!meta.single_file);
    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();

    let root = dir.path.join("foo");
    let expected_file = root.join("foo");
    assert_eq!(storage.file_paths(), vec![expected_file.clone()]);
    assert!(expected_file.is_file(), "file should land under name directory");
    // open 仅按声明长度补零建文件；写入分片后内容必须落在 root/foo/foo。
    storage.write_block(0, 0, &[1u8, 2, 3, 4]).unwrap();
    assert_eq!(std::fs::read(&expected_file).unwrap(), [1, 2, 3, 4]);
    assert_eq!(
        storage.read_block(0, 0, 4).unwrap().as_slice(),
        &[1u8, 2, 3, 4]
    );
    // root/foo 必须是目录而不是被当成单文件落盘的文件。
    assert!(root.is_dir());
    assert!(!root.is_file());

    // 对照：真正的单文件种子 single_file=true，直接落在 save_path/name。
    let single = single_file_meta("single.bin", &[9u8, 8, 7], 8);
    assert!(single.single_file);
    let single_dir = TempDir::new();
    let single_storage = TorrentStorage::open(&single, &single_dir.path).unwrap();
    let single_path = single_dir.path.join("single.bin");
    assert_eq!(single_storage.file_paths(), vec![single_path.clone()]);
    assert!(single_path.is_file());
}

#[test]
fn missing_selected_file_stats_returns_zero_not_error() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, true]).unwrap();
    let first = dir.path.join("bundle").join("a.bin");
    let second = dir.path.join("bundle").join("b.bin");
    assert!(first.exists());
    assert!(second.exists());

    // 选中文件被外部删除：file_stats 仍返回 Ok，缺失项为 (path, 0, None)。
    std::fs::remove_file(&first).unwrap();
    let stats = storage.file_stats().unwrap();
    assert_eq!(stats.len(), 2);
    assert_eq!(PathBuf::from(&stats[0].0), first);
    assert_eq!(stats[0].1, 0);
    assert_eq!(stats[0].2, None);
    // 仍存在的文件保留真实长度与 mtime。
    assert_eq!(PathBuf::from(&stats[1].0), second);
    assert_eq!(stats[1].1, 4);
    assert!(stats[1].2.is_some());
}

#[test]
fn deleted_selected_file_is_recreated_on_write() {
    let dir = TempDir::new();
    let meta = two_file_eight_bytes_meta();
    let storage = TorrentStorage::open_selected(&meta, &dir.path, &[true, true]).unwrap();
    let first = dir.path.join("bundle").join("a.bin");
    let second = dir.path.join("bundle").join("b.bin");

    // 选中文件被外部删除后，写路径应重建它（create(true) + set_len）。
    std::fs::remove_file(&first).unwrap();
    assert!(!first.exists());
    let data = [0u8, 1, 2, 3, 4, 5, 6, 7];
    storage.write_block(0, 0, &data).unwrap();

    assert!(first.exists());
    assert_eq!(std::fs::metadata(&first).unwrap().len(), 4);
    assert_eq!(std::fs::read(&first).unwrap(), [0, 1, 2, 3]);
    assert_eq!(std::fs::read(&second).unwrap(), [4, 5, 6, 7]);
    assert!(storage.verify_piece(0).unwrap());
}

#[test]
fn thousand_files_cross_boundary_blocks_match_linear_mapping() {
    let dir = TempDir::new();
    const FILE_COUNT: usize = 1000;
    let mut paths: Vec<Vec<String>> = Vec::with_capacity(FILE_COUNT);
    let mut contents: Vec<Vec<u8>> = Vec::with_capacity(FILE_COUNT);
    for index in 0..FILE_COUNT {
        paths.push(vec![format!("f{index:04}.bin")]);
        // 7 字节/文件：与 16 字节分片不对齐，每个分片都跨越多个文件边界。
        contents.push(vec![(index % 251) as u8; 7]);
    }
    let path_strs: Vec<Vec<&str>> = paths
        .iter()
        .map(|path| path.iter().map(String::as_str).collect())
        .collect();
    let entries: Vec<(&[&str], &[u8])> = path_strs
        .iter()
        .zip(contents.iter())
        .map(|(path, content)| (path.as_slice(), content.as_slice()))
        .collect();
    let meta = nested_multi_file_meta("bundle", &entries, 16);
    let total_length = meta.total_length;
    assert_eq!(total_length, (FILE_COUNT as u64) * 7);

    let storage = TorrentStorage::open(&meta, &dir.path).unwrap();

    // 线性参考实现：逐文件扫描定位 offset 所属文件。
    let linear_index = |offset: u64| -> Option<usize> {
        storage
            .files
            .iter()
            .position(|file| offset >= file.offset && offset < file.offset + file.length)
    };

    // 二分实现与线性实现对每个字节偏移的定位一致（含全部文件边界）。
    for offset in 0..total_length {
        let binary_file = storage.file_for_offset(offset).unwrap();
        let linear = linear_index(offset).expect("linear mapping covers offset");
        let linear_file = &storage.files[linear];
        assert_eq!(binary_file.offset, linear_file.offset, "offset {offset}");
        assert_eq!(binary_file.length, linear_file.length, "offset {offset}");
    }
    // 越界偏移两种实现都报错。
    assert!(storage.file_for_offset(total_length).is_err());
    assert!(storage.file_for_offset(total_length + 1).is_err());

    // 拼接完整内容并按分片写入，再逐片读回、校验，跨文件边界结果一致。
    let mut expected = Vec::with_capacity(total_length as usize);
    for content in &contents {
        expected.extend_from_slice(content);
    }
    let piece_count = storage.piece_count();
    for piece in 0..piece_count {
        let piece_len = storage.piece_length(piece) as usize;
        let start = piece as usize * 16;
        let end = start + piece_len;
        storage
            .write_block(piece, 0, &expected[start..end])
            .unwrap();
    }
    for piece in 0..piece_count {
        let piece_len = storage.piece_length(piece) as usize;
        let start = piece as usize * 16;
        let end = start + piece_len;
        let read = storage.read_block(piece, 0, piece_len as u32).unwrap();
        assert_eq!(read.as_slice(), &expected[start..end], "piece {piece} mismatch");
        assert!(storage.verify_piece(piece).unwrap(), "piece {piece} hash");
    }

    // 直接读取若干跨越文件边界的小块（begin/length 跨相邻文件）。
    for offset in (0..total_length).step_by(7) {
        let piece = (offset / 16) as u32;
        let begin = (offset % 16) as u32;
        let piece_len = storage.piece_length(piece) as u32;
        let len = 4u32.min(piece_len - begin);
        if len == 0 {
            continue;
        }
        let read = storage.read_block(piece, begin, len).unwrap();
        let start = offset as usize;
        assert_eq!(read.as_slice(), &expected[start..start + len as usize]);
    }
}

