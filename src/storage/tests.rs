use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::bencode::{Value, encode};
use crate::metainfo::TorrentMeta;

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
