//! M5 Task 8 本地校验：BitTorrent v2 / hybrid 元数据与存储（BEP 52，上）。
//!
//! 仅做本地临时目录校验，不访问网络。覆盖：
//! - `v2_storage_verifies_pieces_with_merkle_root`：真实 bencode 构造的 v2-only 种子，
//!   写片后用 SHA-256 Merkle 校验通过，篡改后失败。
//! - `hybrid_storage_keeps_both_bitmaps_consistent`：含 BEP 47 padding 的 hybrid 种子，
//!   v1 写片/校验后 owned_v1 与 owned_v2 双位图一致，并用 v2 Merkle 复核同一内容。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rust_torrent::bencode::{Value, encode};
use rust_torrent::metainfo::TorrentMeta;
use rust_torrent::storage::TorrentStorage;

const PIECE_LENGTH: usize = 16_384; // BEP 52：块大小固定 16 KiB，分片为 2^n 个块。

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust_torrent_m5_v2_{}_{}",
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

// ---- 最小 bencode / Merkle 辅助（与官方 bep_0052_torrent_creator.py 对齐） ----

fn dict(entries: &[(&[u8], Value)]) -> Value {
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.to_vec(), value.clone());
    }
    Value::Dict(map)
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(<sha1::Sha1 as sha1::Digest>::digest(data).as_slice());
    out
}

fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(<sha2::Sha256 as sha2::Digest>::digest(data).as_slice());
    out
}

fn merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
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
            next.push(sha256_digest(&combined));
        }
        level = next;
    }
    level[0]
}

/// 计算文件 `pieces root` 与 `piece layers`（多分片文件才有 layer）。
fn file_hashes(data: &[u8], piece_length: usize) -> ([u8; 32], Vec<[u8; 32]>) {
    let blocks_per_piece = piece_length / 16_384;
    let single_piece_file = data.len() <= piece_length;
    let mut piece_roots = Vec::new();
    for chunk in data.chunks(piece_length) {
        let mut leaves: Vec<[u8; 32]> = chunk.chunks(16_384).map(sha256_digest).collect();
        if single_piece_file {
            let target = leaves.len().next_power_of_two();
            leaves.resize(target, [0u8; 32]);
        } else {
            leaves.resize(blocks_per_piece, [0u8; 32]);
        }
        piece_roots.push(merkle_root(&leaves));
    }
    let root = if piece_roots.len() == 1 {
        piece_roots[0]
    } else {
        let zero_piece_root = merkle_root(&vec![[0u8; 32]; blocks_per_piece]);
        let target = piece_roots.len().next_power_of_two();
        let mut padded = piece_roots.clone();
        padded.resize(target, zero_piece_root);
        merkle_root(&padded)
    };
    let layers = if piece_roots.len() > 1 {
        piece_roots
    } else {
        Vec::new()
    };
    (root, layers)
}

fn concat_hashes(hashes: &[[u8; 32]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hashes.len() * 32);
    for hash in hashes {
        out.extend_from_slice(hash);
    }
    out
}

/// 构造嵌套 file tree 子树：`comps` 为路径组件。
///
/// BEP 52：文件节点为 `{ "": { length, pieces root? } }`，即末层组件映射到
/// 一个以空键包装叶子的字典；目录节点映射子名到子树。
fn nested_tree(comps: &[&str], leaf: Value) -> Value {
    let mut file_node = BTreeMap::new();
    file_node.insert(b"".to_vec(), leaf);
    let mut value = Value::Dict(file_node);
    for component in comps.iter().rev() {
        let mut map = BTreeMap::new();
        map.insert(component.as_bytes().to_vec(), value);
        value = Value::Dict(map);
    }
    value
}

fn merge_tree(dst: &mut BTreeMap<Vec<u8>, Value>, src: BTreeMap<Vec<u8>, Value>) {
    for (key, value) in src {
        match (dst.get_mut(&key), value) {
            (Some(Value::Dict(base)), Value::Dict(extra)) => merge_tree(base, extra),
            (None, value) => {
                dst.insert(key, value);
            }
            _ => panic!("file tree conflict at {key:?}"),
        }
    }
}

fn file_leaf(length: u64, root: Option<[u8; 32]>, padding: bool) -> Value {
    let mut map = BTreeMap::new();
    map.insert(b"length".to_vec(), Value::Int(length as i64));
    if let Some(root) = root {
        map.insert(b"pieces root".to_vec(), Value::Bytes(root.to_vec()));
    }
    if padding {
        map.insert(b"attr".to_vec(), Value::Bytes(b"p".to_vec()));
    }
    Value::Dict(map)
}

// ---- v2-only 种子 ---------------------------------------------------------

fn build_v2_only_torrent() -> (TorrentMeta, Vec<(String, Vec<u8>)>) {
    let small = vec![0xABu8; 100];
    let big: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    let pad_len = PIECE_LENGTH - small.len();
    let pad_name = pad_len.to_string();

    // (路径组件, 数据, 是否 padding)
    let files: Vec<(Vec<&str>, Vec<u8>, bool)> = vec![
        (vec!["small.txt"], small.clone(), false),
        (vec!["big.bin"], big.clone(), false),
        (
            vec![".pad", pad_name.as_str()],
            vec![0u8; pad_len],
            true,
        ),
    ];

    let mut tree = BTreeMap::new();
    let mut piece_layers = BTreeMap::new();
    let mut sources = Vec::new();

    for (comps, data, padding) in &files {
        if *padding {
            let leaf = file_leaf(data.len() as u64, None, true);
            if let Value::Dict(subtree) = nested_tree(comps, leaf) {
                merge_tree(&mut tree, subtree);
            }
            continue;
        }
        let (root, layer) = file_hashes(data, PIECE_LENGTH);
        if !layer.is_empty() {
            piece_layers.insert(root.to_vec(), Value::Bytes(concat_hashes(&layer)));
        }
        let leaf = file_leaf(data.len() as u64, Some(root), false);
        if let Value::Dict(subtree) = nested_tree(comps, leaf) {
            merge_tree(&mut tree, subtree);
        }
        sources.push((comps.join("/"), data.clone()));
    }

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(PIECE_LENGTH as i64)),
        (b"file tree", Value::Dict(tree)),
    ]);
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), info);
    root.insert(b"piece layers".to_vec(), Value::Dict(piece_layers));

    let meta = TorrentMeta::from_bytes(&encode(&Value::Dict(root))).expect("v2-only torrent parses");
    (meta, sources)
}

#[test]
fn v2_storage_verifies_pieces_with_merkle_root() {
    let (meta, sources) = build_v2_only_torrent();
    assert!(meta.is_v2_only());
    assert_eq!(meta.meta_version, 2);
    // padding 被解析器跳过，只剩两个真实文件。
    assert_eq!(meta.files.len(), 2);

    let source_map: std::collections::HashMap<String, Vec<u8>> = sources.into_iter().collect();
    let dir = TempDir::new();
    let storage = TorrentStorage::open(&meta, &dir.path).expect("open v2 storage");

    // 全局 v2 分片 = 各文件分片顺序拼接：big 3 片 + small 1 片 = 4。
    let count = storage.piece_count();
    assert_eq!(count, 4);

    for piece in 0..count {
        let spans = storage.piece_span(piece);
        assert_eq!(spans.len(), 1, "v2 piece {piece} maps to one file");
        let (file_index, offset, len) = spans[0];
        let path = meta.files[file_index].path.join("/");
        let source = source_map.get(&path).expect("source file present");
        storage
            .write_block(
                piece,
                0,
                &source[offset as usize..offset as usize + len],
            )
            .expect("write v2 piece");
    }

    for piece in 0..count {
        assert!(
            storage.verify_piece(piece).expect("verify v2 piece"),
            "v2 piece {piece} should verify"
        );
        assert!(storage.verify_piece_v2(piece).expect("verify_piece_v2"));
    }
    for file_index in 0..meta.files.len() {
        assert!(
            storage.verify_file_root(file_index).expect("verify_file_root"),
            "file {file_index} root should match"
        );
    }

    // 篡改一个分片的首字节后，Merkle 校验必须失败。
    let tampered = 1u32;
    storage.write_block(tampered, 0, &[0xEE]).unwrap();
    assert!(!storage.verify_piece(tampered).unwrap());
    assert!(!storage.verify_piece_v2(tampered).unwrap());
}

// ---- hybrid 种子（含 BEP 47 padding） -------------------------------------

fn build_hybrid_torrent() -> TorrentMeta {
    let a = vec![0x11u8; 100];
    let pad_len = PIECE_LENGTH - a.len();
    let b: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();

    // v1 全局字节流：A + 全零 padding + B（padding 计入 v1 偏移与 SHA-1 分片）。
    let mut stream = Vec::with_capacity(PIECE_LENGTH + b.len());
    stream.extend_from_slice(&a);
    stream.extend(vec![0u8; pad_len]);
    stream.extend_from_slice(&b);
    let piece_hashes: Vec<[u8; 20]> = stream.chunks(PIECE_LENGTH).map(sha1_digest).collect();
    let mut piece_bytes = Vec::new();
    for hash in &piece_hashes {
        piece_bytes.extend_from_slice(hash);
    }

    let (root_a, layer_a) = file_hashes(&a, PIECE_LENGTH);
    let (root_b, layer_b) = file_hashes(&b, PIECE_LENGTH);
    assert!(layer_a.is_empty());
    assert_eq!(layer_b.len(), 3);

    // v1 files 列表（含 padding 条目，顺序即 v1 全局偏移顺序）。
    let v1_files = vec![
        dict(&[
            (b"length", Value::Int(a.len() as i64)),
            (
                b"path",
                Value::List(vec![Value::Bytes(b"a.bin".to_vec())]),
            ),
        ]),
        dict(&[
            (b"length", Value::Int(pad_len as i64)),
            (b"attr", Value::Bytes(b"p".to_vec())),
            (
                b"path",
                Value::List(vec![
                    Value::Bytes(b".pad".to_vec()),
                    Value::Bytes(pad_len.to_string().as_bytes().to_vec()),
                ]),
            ),
        ]),
        dict(&[
            (b"length", Value::Int(b.len() as i64)),
            (
                b"path",
                Value::List(vec![Value::Bytes(b"b.bin".to_vec())]),
            ),
        ]),
    ];

    // v2 file tree 通常只含真实文件（官方生成器即如此），按路径与 v1 匹配。
    let mut tree = BTreeMap::new();
    for (name, data, root) in [("a.bin", &a, root_a), ("b.bin", &b, root_b)] {
        let leaf = file_leaf(data.len() as u64, Some(root), false);
        if let Value::Dict(subtree) = nested_tree(&[name], leaf) {
            merge_tree(&mut tree, subtree);
        }
    }

    let mut piece_layers = BTreeMap::new();
    piece_layers.insert(root_b.to_vec(), Value::Bytes(concat_hashes(&layer_b)));

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(PIECE_LENGTH as i64)),
        (b"pieces", Value::Bytes(piece_bytes)),
        (b"files", Value::List(v1_files)),
        (b"file tree", Value::Dict(tree)),
    ]);
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), info);
    root.insert(b"piece layers".to_vec(), Value::Dict(piece_layers));

    TorrentMeta::from_bytes(&encode(&Value::Dict(root))).expect("hybrid torrent parses")
}

#[test]
fn hybrid_storage_keeps_both_bitmaps_consistent() {
    let meta = build_hybrid_torrent();
    assert!(meta.is_hybrid());
    // a、padding、b 三个 v1 条目。
    assert_eq!(meta.files.len(), 3);

    let dir = TempDir::new();
    let storage = TorrentStorage::open(&meta, &dir.path).expect("open hybrid storage");

    // v1 4 片；v2 展平 a 1 片 + b 3 片 = 4 片。
    assert_eq!(storage.piece_count(), 4);
    assert_eq!(storage.owned_v1_bitmap(), vec![false; 4]);
    assert_eq!(storage.owned_v2_bitmap(), vec![false; 4]);

    // 重建 v1 全局流并逐片写入、SHA-1 校验；成功后应自动同步 v2 位图。
    let a = vec![0x11u8; 100];
    let pad_len = PIECE_LENGTH - a.len();
    let b: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    let mut stream = Vec::with_capacity(PIECE_LENGTH + b.len());
    stream.extend_from_slice(&a);
    stream.extend(vec![0u8; pad_len]);
    stream.extend_from_slice(&b);

    for (piece, chunk) in stream.chunks(PIECE_LENGTH).enumerate() {
        storage
            .write_block(piece as u32, 0, chunk)
            .expect("write v1 piece");
        assert!(
            storage.verify_piece(piece as u32).expect("verify v1 piece"),
            "v1 piece {piece} should verify"
        );
    }

    assert_eq!(storage.owned_v1_bitmap(), vec![true; 4]);
    assert_eq!(storage.owned_v2_bitmap(), vec![true; 4]);

    // 用同一批落盘内容做 v2 Merkle 复核（v2 全局序号 0=a，1..=3=b）。
    for piece in 0..4u32 {
        assert!(
            storage.verify_piece_v2(piece).expect("verify v2 piece"),
            "v2 piece {piece} should verify"
        );
    }
    // meta.files 下标：a=0、padding=1、b=2。
    assert!(storage.verify_file_root(0).unwrap());
    assert!(storage.verify_file_root(2).unwrap());

    // padding 不落盘，真实文件落盘。
    assert!(dir.path.join("bundle").join("a.bin").exists());
    assert!(dir.path.join("bundle").join("b.bin").exists());
    assert!(!dir.path.join("bundle").join(".pad").exists());
}
