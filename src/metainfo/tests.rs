use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::bencode::{Value, decode, encode};

use super::*;

#[test]
fn info_hash_hex_roundtrip() {
    let hex = "0123456789abcdef0123456789abcdef01234567";
    let hash = InfoHash::from_hex(hex).unwrap();
    assert_eq!(hash.to_hex(), hex);
    assert_eq!(hash.to_string(), hex);
    assert_eq!(
        InfoHash::from_hex("0123456789ABCDEF0123456789ABCDEF01234567").unwrap(),
        hash
    );
}

#[test]
fn info_hash_rejects_bad_hex() {
    assert!(InfoHash::from_hex("deadbeef").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456g").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456").is_none());
}

#[test]
fn accepts_normal_path_components() {
    for name in ["movie.mp4", "Season 1", "中文名.txt", "a.b.c", ".gitignore"] {
        assert!(
            validate_path_component(name).is_ok(),
            "{name:?} should be accepted"
        );
    }
}

#[test]
fn rejects_dangerous_path_components() {
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "bad:name",
        "bad?name",
        "bad*name",
        "ctrl\u{0007}",
        "trailing.",
        "trailing ",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "COM1",
        "LPT9.bin",
        "x<y",
    ] {
        assert!(
            validate_path_component(name).is_err(),
            "{name:?} should be rejected"
        );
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

fn base_info() -> BTreeMap<Vec<u8>, Value> {
    let mut map = BTreeMap::new();
    map.insert(b"length".to_vec(), Value::Int(10));
    map.insert(b"name".to_vec(), Value::Bytes(b"a.bin".to_vec()));
    map.insert(b"piece length".to_vec(), Value::Int(16));
    map.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 20]));
    map
}

fn torrent_from_info_map(info: BTreeMap<Vec<u8>, Value>) -> Vec<u8> {
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    encode(&Value::Dict(root))
}

fn assert_invalid_field(info: &BTreeMap<Vec<u8>, Value>, expected_field: &'static str) {
    let err = TorrentMeta::from_bytes(&torrent_from_info_map(info.clone())).unwrap_err();
    assert!(
        matches!(&err, MetainfoError::InvalidField { field, .. } if *field == expected_field),
        "unexpected error: {err:?}"
    );
}

#[test]
fn parses_single_file_torrent() {
    let data = b"hello world";
    let info = dict(&[
        (b"length", Value::Int(data.len() as i64)),
        (b"name", Value::Bytes(b"hello.txt".to_vec())),
        (b"piece length", Value::Int(16)),
        (b"pieces", Value::Bytes(sha1_of(data).to_vec())),
    ]);
    let torrent = encode(&dict(&[
        (
            b"announce",
            Value::Bytes(b"http://tracker.example/announce".to_vec()),
        ),
        (
            b"announce-list",
            Value::List(vec![
                Value::List(vec![Value::Bytes(
                    b"udp://tracker.example:80".to_vec(),
                )]),
                Value::List(vec![
                    Value::Bytes(b"http://tracker.example/announce".to_vec()),
                    Value::Bytes(b"http://tracker2.example/announce".to_vec()),
                ]),
            ]),
        ),
        (b"info", info.clone()),
        (b"comment", Value::Bytes(b"ignored".to_vec())),
    ]));

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.info_hash, InfoHash(sha1_of(&encode(&info))));
    assert_eq!(meta.name, "hello.txt");
    assert_eq!(meta.piece_length, 16);
    assert_eq!(meta.pieces, vec![sha1_of(data)]);
    assert_eq!(meta.total_length, 11);
    assert_eq!(
        meta.files,
        vec![FileEntry {
            path: vec!["hello.txt".to_string()],
            length: 11,
            offset: 0,
            padding: false,
            pieces_root: None,
        }]
    );
    assert_eq!(
        meta.trackers,
        vec![
            "http://tracker.example/announce".to_string(),
            "udp://tracker.example:80".to_string(),
            "http://tracker2.example/announce".to_string(),
        ]
    );
    assert!(!meta.private);
}

#[test]
fn parses_multi_file_torrent() {
    let content = b"abcdefgh";
    let info = dict(&[
        (
            b"files",
            Value::List(vec![
                dict(&[
                    (b"length", Value::Int(4)),
                    (
                        b"path",
                        Value::List(vec![
                            Value::Bytes(b"dir".to_vec()),
                            Value::Bytes(b"a.bin".to_vec()),
                        ]),
                    ),
                ]),
                dict(&[
                    (b"length", Value::Int(4)),
                    (
                        b"path",
                        Value::List(vec![Value::Bytes(b"b.bin".to_vec())]),
                    ),
                ]),
            ]),
        ),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(8)),
        (b"pieces", Value::Bytes(sha1_of(content).to_vec())),
        (b"private", Value::Int(1)),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.name, "bundle");
    assert!(meta.private);
    assert_eq!(meta.total_length, 8);
    assert_eq!(meta.files.len(), 2);
    assert_eq!(
        meta.files[0],
        FileEntry {
            path: vec!["dir".to_string(), "a.bin".to_string()],
            length: 4,
            offset: 0,
            padding: false,
            pieces_root: None,
        }
    );
    assert_eq!(
        meta.files[1],
        FileEntry {
            path: vec!["b.bin".to_string()],
            length: 4,
            offset: 4,
            padding: false,
            pieces_root: None,
        }
    );
    assert_eq!(meta.files[0].display_path(), "dir/a.bin");
    assert!(meta.trackers.is_empty());
}

#[test]
fn info_hash_uses_raw_info_bytes() {
    let info_raw: &[u8] =
        b"d4:name1:x6:lengthi1e12:piece lengthi16e6:pieces20:01234567890123456789e";
    let mut torrent = b"d4:info".to_vec();
    torrent.extend_from_slice(info_raw);
    torrent.push(b'e');

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.info_hash, InfoHash(sha1_of(info_raw)));
    assert_eq!(meta.name, "x");
    assert_eq!(meta.total_length, 1);
    assert_ne!(encode(&decode(info_raw).unwrap()), info_raw.to_vec());
}

#[test]
fn rejects_invalid_torrents() {
    assert!(matches!(
        TorrentMeta::from_bytes(b"i1e"),
        Err(MetainfoError::InvalidField { field: "root", .. })
    ));

    let root = encode(&dict(&[(
        b"announce",
        Value::Bytes(b"http://tracker.example/announce".to_vec()),
    )]));
    assert_eq!(
        TorrentMeta::from_bytes(&root),
        Err(MetainfoError::MissingField("info"))
    );

    let torrent = encode(&dict(&[(b"info", Value::Int(1))]));
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "info", .. })
    ));

    let mut bad = base_info();
    bad.insert(b"piece length".to_vec(), Value::Int(24));
    assert_invalid_field(&bad, "info.piece length");

    let mut bad = base_info();
    bad.insert(b"piece length".to_vec(), Value::Int(64 * 1024 * 1024));
    assert_invalid_field(&bad, "info.piece length");

    let mut bad = base_info();
    bad.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 19]));
    assert_invalid_field(&bad, "info.pieces");

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(100));
    assert_invalid_field(&bad, "info.pieces");

    let mut bad = base_info();
    bad.insert(b"files".to_vec(), Value::List(vec![]));
    assert_invalid_field(&bad, "info");

    let mut bad = base_info();
    bad.remove(b"length".as_slice());
    assert_eq!(
        TorrentMeta::from_bytes(&torrent_from_info_map(bad)),
        Err(MetainfoError::MissingField("info.length or info.files"))
    );

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(-1));
    assert_invalid_field(&bad, "info.length");

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(0));
    assert_invalid_field(&bad, "info");

    let mut bad = base_info();
    bad.remove(b"length".as_slice());
    bad.insert(
        b"files".to_vec(),
        Value::List(vec![dict(&[
            (b"length", Value::Int(10)),
            (
                b"path",
                Value::List(vec![
                    Value::Bytes(b"..".to_vec()),
                    Value::Bytes(b"evil".to_vec()),
                ]),
            ),
        ])]),
    );
    assert_invalid_field(&bad, "info.files[].path");

    let mut bad = base_info();
    bad.insert(b"name".to_vec(), Value::Bytes(b"CON".to_vec()));
    assert_invalid_field(&bad, "info.name");

    let mut bad = base_info();
    bad.insert(b"name".to_vec(), Value::Bytes(vec![0xff]));
    assert_invalid_field(&bad, "info.name");

    // BEP 52：v2-only 现在受支持，但空 file tree 仍必须被拒绝。
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"v2.bin".to_vec())),
        (b"piece length", Value::Int(16384)),
        (b"file tree", Value::Dict(BTreeMap::new())),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "info.file tree", .. })
    ));

    // 未知 meta version 必须报错（BEP 52：先检查版本）。
    let info = dict(&[
        (b"meta version", Value::Int(3)),
        (b"name", Value::Bytes(b"v3.bin".to_vec())),
        (b"piece length", Value::Int(16384)),
        (b"file tree", Value::Dict(BTreeMap::new())),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField {
            field: "info.meta version",
            ..
        })
    ));
}

#[test]
fn parses_magnet_with_trackers_and_display_name() {
    let uri = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=My%20File&tr=udp%3A%2F%2Ftracker.example%3A80&tr=http%3A%2F%2Ft2.example%2Fannounce&tr=udp%3A%2F%2Ftracker.example%3A80&ws=https%3A%2F%2Fseed.example%2Ffile";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(
        magnet.info_hash.to_hex(),
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(magnet.display_name.as_deref(), Some("My File"));
    assert_eq!(
        magnet.trackers,
        vec![
            "udp://tracker.example:80".to_string(),
            "http://t2.example/announce".to_string(),
        ]
    );
    assert_eq!(
        magnet.web_seeds,
        vec!["https://seed.example/file".to_string()]
    );
}

#[test]
fn parses_base32_info_hash_and_case_insensitive_scheme() {
    let uri = "MAGNET:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(magnet.info_hash, InfoHash([0u8; 20]));
}

#[test]
fn decodes_nonzero_base32_info_hash() {
    let expected = InfoHash([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f, 0x10, 0x11, 0x12, 0x13,
    ]);
    for uri in [
        "magnet:?xt=urn:btih:AAAQEAYEAUDAOCAJBIFQYDIOB4IBCEQT",
        "magnet:?xt=urn:btih:aaaqeayeaudaocajbifqydiob4ibceqt",
    ] {
        let magnet = MagnetLink::parse(uri).unwrap();
        assert_eq!(magnet.info_hash, expected, "uri: {uri}");
    }
}

#[test]
fn ignores_unrelated_xt_values_and_unknown_params() {
    let uri = "magnet:?xt=urn:btmh:1220abcd&xt=urn:btih:0123456789abcdef0123456789abcdef01234567&foo=bar";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(
        magnet.info_hash.to_hex(),
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert!(magnet.display_name.is_none());
}

#[test]
fn rejects_invalid_magnet_uris() {
    for uri in [
        "",
        "http://example.com",
        "magnet:",
        "magnet:?dn=name",
        "magnet:?xt=urn:btih:1234",
        "magnet:?xt=urn:btih:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ] {
        assert!(MagnetLink::parse(uri).is_err(), "should reject {uri:?}");
    }

    let bad_base32 = format!("magnet:?xt=urn:btih:{}", "a".repeat(31) + "1");
    assert!(MagnetLink::parse(&bad_base32).is_err());

    let bad_utf8 =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=%ff";
    assert!(MagnetLink::parse(bad_utf8).is_err());
}

#[test]
fn magnet_duplicate_xt_uses_documented_policy() {
    // BF-BMW-05：重复的可解析 btih xt 必须 fail-closed 拒绝整个 URI
    // （InvalidField），不得静默 last-wins；dn 采用同一策略。
    let hash_a = "0123456789abcdef0123456789abcdef01234567";
    let hash_b = "fedcba9876543210fedcba9876543210fedcba98";

    let duplicate_xt = format!("magnet:?xt=urn:btih:{hash_a}&xt=urn:btih:{hash_b}");
    let err = MagnetLink::parse(&duplicate_xt).unwrap_err();
    assert!(
        matches!(
            err,
            MetainfoError::InvalidField { field: "magnet", .. }
        ),
        "unexpected error: {err:?}"
    );

    // 两个相同的 btih xt 同样属于重复参数，拒绝。
    let identical_xt = format!("magnet:?xt=urn:btih:{hash_a}&xt=urn:btih:{hash_a}");
    assert!(MagnetLink::parse(&identical_xt).is_err());

    // 重复 dn 与 xt 策略统一：拒绝。
    let duplicate_dn = format!("magnet:?xt=urn:btih:{hash_a}&dn=First&dn=Second");
    assert!(matches!(
        MagnetLink::parse(&duplicate_dn),
        Err(MetainfoError::InvalidField { .. })
    ));

    // 策略固化：无重复时正常解析，tr 重复值仍按既有去重语义保留首值。
    let ok_uri = format!(
        "magnet:?xt=urn:btih:{hash_a}&dn=Only&tr=http%3A%2F%2Ft.example%2Fa&tr=http%3A%2F%2Ft.example%2Fa"
    );
    let magnet = MagnetLink::parse(&ok_uri).unwrap();
    assert_eq!(magnet.info_hash.to_hex(), hash_a);
    assert_eq!(magnet.display_name.as_deref(), Some("Only"));
    assert_eq!(magnet.trackers, vec!["http://t.example/a".to_string()]);
}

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

// ---------------------------------------------------------------------------
// BEP 52 v2 / hybrid 解析测试
// ---------------------------------------------------------------------------

fn sha256_of(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

/// 计算叶子哈希数组的 Merkle 根（调用方保证长度为 2 的幂）。
fn merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len() / 2);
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

/// 按 BEP 52 参考生成器计算单个文件的 `(pieces root, piece_layers 哈希列表)`。
///
/// 块大小 16 KiB；单分片文件叶子补齐到下一个 2 的幂；多分片文件每个分片补齐到
/// `piece_length / 16KiB` 个块；多分片时再用全零分片根补齐分片层到 2 的幂求文件根。
fn v2_file_hashes(data: &[u8], piece_length: usize) -> ([u8; 32], Vec<[u8; 32]>) {
    const BLOCK: usize = 16 * 1024;
    let blocks_per_piece = piece_length / BLOCK;
    let mut piece_hashes: Vec<[u8; 32]> = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + piece_length).min(data.len());
        let piece_bytes = &data[offset..end];
        let mut leaves: Vec<[u8; 32]> = piece_bytes
            .chunks(BLOCK)
            .map(sha256_of)
            .collect();
        let real_blocks = leaves.len();
        let target = if piece_hashes.is_empty() && data.len() <= piece_length {
            real_blocks.next_power_of_two()
        } else {
            blocks_per_piece
        };
        while leaves.len() < target {
            leaves.push([0u8; 32]);
        }
        piece_hashes.push(merkle_root(&leaves));
        offset = end;
    }
    let root = if piece_hashes.len() == 1 {
        piece_hashes[0]
    } else {
        let zero_piece_root = merkle_root(&vec![[0u8; 32]; blocks_per_piece]);
        let mut layer = piece_hashes.clone();
        let target = layer.len().next_power_of_two();
        while layer.len() < target {
            layer.push(zero_piece_root);
        }
        merkle_root(&layer)
    };
    let layers = if piece_hashes.len() > 1 {
        piece_hashes
    } else {
        Vec::new()
    };
    (root, layers)
}

fn v2_leaf(length: i64, root: Option<&[u8]>, attr: Option<&[u8]>) -> Value {
    let mut map = BTreeMap::new();
    map.insert(b"length".to_vec(), Value::Int(length));
    if let Some(root) = root {
        map.insert(b"pieces root".to_vec(), Value::Bytes(root.to_vec()));
    }
    if let Some(attr) = attr {
        map.insert(b"attr".to_vec(), Value::Bytes(attr.to_vec()));
    }
    Value::Dict(map)
}

fn v2_file_node(length: i64, root: Option<&[u8]>, attr: Option<&[u8]>) -> Value {
    dict(&[(b"", v2_leaf(length, root, attr))])
}

fn build_v2_only_torrent() -> (Vec<u8>, [u8; 32], [u8; 32], Vec<[u8; 32]>) {
    let small = vec![0xABu8; 100];
    let big = vec![0xCDu8; 40_000];
    let (root_small, _) = v2_file_hashes(&small, 16_384);
    let (root_big, layer_big) = v2_file_hashes(&big, 16_384);

    let mut tree = BTreeMap::new();
    tree.insert(b"small.txt".to_vec(), v2_file_node(100, Some(&root_small), None));
    tree.insert(b"big.bin".to_vec(), v2_file_node(40_000, Some(&root_big), None));
    let mut pad_dir = BTreeMap::new();
    pad_dir.insert(
        b"1234".to_vec(),
        v2_file_node(1234, None, Some(b"p")),
    );
    tree.insert(b".pad".to_vec(), Value::Dict(pad_dir));

    let mut layers = BTreeMap::new();
    layers.insert(
        root_big.to_vec(),
        Value::Bytes(layer_big.iter().flat_map(|h| h.to_vec()).collect()),
    );

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"v2bundle".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", Value::Dict(tree)),
    ]);
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), info.clone());
    root.insert(b"piece layers".to_vec(), Value::Dict(layers));
    let torrent = encode(&Value::Dict(root));
    let expected_v2_hash = sha256_of(&encode(&info));
    (torrent, expected_v2_hash, root_big, layer_big)
}

#[test]
fn parses_v2_only_torrent_with_file_tree_padding_and_layers() {
    let (torrent, expected_v2_hash, root_big, layer_big) = build_v2_only_torrent();
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();

    assert_eq!(meta.meta_version, 2);
    assert!(meta.is_v2_only());
    assert!(!meta.is_hybrid());
    assert_eq!(meta.info_hash_v2, Some(InfoHashV2(expected_v2_hash)));
    assert!(meta.pieces.is_empty());

    // padding 文件被跳过，只剩两个真实文件（file tree 按字典序遍历）。
    assert_eq!(meta.files.len(), 2);
    let small = meta
        .files
        .iter()
        .find(|f| f.path == vec!["small.txt".to_string()])
        .expect("small.txt present");
    let big = meta
        .files
        .iter()
        .find(|f| f.path == vec!["big.bin".to_string()])
        .expect("big.bin present");
    assert_eq!(small.length, 100);
    assert!(!small.padding);
    assert_eq!(
        small.pieces_root,
        Some(v2_file_hashes(&vec![0xABu8; 100], 16_384).0)
    );
    assert_eq!(big.length, 40_000);
    assert_eq!(big.pieces_root, Some(root_big));
    assert_eq!(meta.total_length, 40_100);

    assert_eq!(meta.piece_layers.len(), 1);
    assert_eq!(meta.piece_layers[&root_big], layer_big);
}

#[test]
fn parses_hybrid_torrent_with_v1_and_v2() {
    let piece_length = 16_384usize;
    let file_a = vec![0x11u8; 100];
    let pad_len = piece_length - file_a.len(); // 16284，把 B 对齐到下一分片边界
    let file_b = vec![0x22u8; 40_000];
    let (root_a, _) = v2_file_hashes(&file_a, piece_length);
    let (root_b, layer_b) = v2_file_hashes(&file_b, piece_length);

    // v1 全局流：A + 全零 padding + B，按 16KiB 计算 SHA-1 分片。
    let mut stream = file_a.clone();
    stream.extend(std::iter::repeat_n(0u8, pad_len));
    stream.extend_from_slice(&file_b);
    let mut v1_pieces = Vec::new();
    for chunk in stream.chunks(piece_length) {
        v1_pieces.extend_from_slice(&sha1_of(chunk));
    }

    let v1_files = Value::List(vec![
        dict(&[
            (b"length", Value::Int(file_a.len() as i64)),
            (
                b"path",
                Value::List(vec![Value::Bytes(b"a.txt".to_vec())]),
            ),
        ]),
        dict(&[
            (b"length", Value::Int(pad_len as i64)),
            (b"attr", Value::Bytes(b"p".to_vec())),
            (
                b"path",
                Value::List(vec![
                    Value::Bytes(b".pad".to_vec()),
                    Value::Bytes(pad_len.to_string().into_bytes()),
                ]),
            ),
        ]),
        dict(&[
            (b"length", Value::Int(file_b.len() as i64)),
            (
                b"path",
                Value::List(vec![Value::Bytes(b"b.bin".to_vec())]),
            ),
        ]),
    ]);

    let mut tree = BTreeMap::new();
    tree.insert(
        b"a.txt".to_vec(),
        v2_file_node(file_a.len() as i64, Some(&root_a), None),
    );
    tree.insert(
        b"b.bin".to_vec(),
        v2_file_node(file_b.len() as i64, Some(&root_b), None),
    );
    // v2 tree 中也可能出现 padding 叶子，解析时应被识别并跳过匹配。
    let mut pad_dir = BTreeMap::new();
    pad_dir.insert(
        pad_len.to_string().into_bytes(),
        v2_file_node(pad_len as i64, None, Some(b"p")),
    );
    tree.insert(b".pad".to_vec(), Value::Dict(pad_dir));

    let mut layers = BTreeMap::new();
    layers.insert(
        root_b.to_vec(),
        Value::Bytes(layer_b.iter().flat_map(|h| h.to_vec()).collect()),
    );

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(piece_length as i64)),
        (b"pieces", Value::Bytes(v1_pieces)),
        (b"files", v1_files),
        (b"file tree", Value::Dict(tree)),
    ]);
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), info.clone());
    root.insert(b"piece layers".to_vec(), Value::Dict(layers));
    let torrent = encode(&Value::Dict(root));

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.meta_version, 2);
    assert!(meta.is_hybrid());
    assert!(!meta.is_v2_only());
    assert_eq!(meta.info_hash_v2, Some(InfoHashV2(sha256_of(&encode(&info)))));
    assert_eq!(meta.pieces.len(), 4);

    // v1 文件列表保留 padding 并计入偏移。
    assert_eq!(meta.files.len(), 3);
    assert_eq!(meta.files[0].path, vec!["a.txt".to_string()]);
    assert_eq!(meta.files[0].offset, 0);
    assert!(!meta.files[0].padding);
    assert_eq!(meta.files[0].pieces_root, Some(root_a));

    assert_eq!(meta.files[1].path, vec![".pad".to_string(), pad_len.to_string()]);
    assert_eq!(meta.files[1].offset, file_a.len() as u64);
    assert_eq!(meta.files[1].length, pad_len as u64);
    assert!(meta.files[1].padding);
    assert_eq!(meta.files[1].pieces_root, None);

    assert_eq!(meta.files[2].path, vec!["b.bin".to_string()]);
    assert_eq!(meta.files[2].offset, (file_a.len() + pad_len) as u64);
    assert_eq!(meta.files[2].pieces_root, Some(root_b));
    assert_eq!(meta.total_length, stream.len() as u64);
    assert_eq!(meta.piece_layers[&root_b], layer_b);
}

#[test]
fn rejects_v2_only_multi_piece_file_without_piece_layers() {
    let big = vec![0xCDu8; 40_000];
    let (root_big, _) = v2_file_hashes(&big, 16_384);
    let tree = dict(&[(
        b"big.bin",
        v2_file_node(40_000, Some(&root_big), None),
    )]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"v2.bin".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", tree),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    let err = TorrentMeta::from_bytes(&torrent).unwrap_err();
    assert!(
        matches!(err, MetainfoError::InvalidField { field: "piece layers", .. }),
        "unexpected error: {err:?}"
    );
}

#[test]
fn rejects_hybrid_without_v1_pieces() {
    let tree = dict(&[(
        b"a.txt",
        v2_file_node(10, Some(&sha256_of(b"aaaaaaaaaa")), None),
    )]);
    // 有 v1 files 但没有 pieces：既不是合法 v1 也不是合法 v2-only。
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", tree),
        (
            b"files",
            Value::List(vec![dict(&[
                (b"length", Value::Int(10)),
                (
                    b"path",
                    Value::List(vec![Value::Bytes(b"a.txt".to_vec())]),
                ),
            ])]),
        ),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "info", .. })
    ));
}

#[test]
fn malformed_file_tree_is_rejected_without_panic() {
    // 根字典自身是文件（含空键）。
    let root_as_file = dict(&[(b"", v2_leaf(10, None, None))]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"x".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", root_as_file),
    ]);
    assert!(TorrentMeta::from_bytes(&encode(&dict(&[(b"info", info)]))).is_err());

    // 文件节点空键之外还有兄弟键。
    let bad_file_node = dict(&[
        (b"", v2_leaf(10, None, None)),
        (b"extra", Value::Int(1)),
    ]);
    let tree = dict(&[(b"a.txt", bad_file_node)]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"x".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", tree),
    ]);
    assert!(TorrentMeta::from_bytes(&encode(&dict(&[(b"info", info)]))).is_err());

    // pieces root 长度错误。
    let bad_root = dict(&[(
        b"a.txt",
        v2_file_node(10, Some(&[0u8; 16]), None),
    )]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"x".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", bad_root),
    ]);
    assert!(TorrentMeta::from_bytes(&encode(&dict(&[(b"info", info)]))).is_err());

    // 目录节点不是字典。
    let bad_node = dict(&[(b"dir", Value::List(vec![]))]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"x".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", bad_node),
    ]);
    assert!(TorrentMeta::from_bytes(&encode(&dict(&[(b"info", info)]))).is_err());

    // 路径组件穿越。
    let traversal = dict(&[(
        b"..",
        v2_file_node(10, Some(&sha256_of(b"aaaaaaaaaa")), None),
    )]);
    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"x".to_vec())),
        (b"piece length", Value::Int(16_384)),
        (b"file tree", traversal),
    ]);
    assert!(TorrentMeta::from_bytes(&encode(&dict(&[(b"info", info)]))).is_err());
}

#[test]
fn info_hash_v2_hex_roundtrip() {
    let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let hash = InfoHashV2::from_hex(hex).unwrap();
    assert_eq!(hash.to_hex(), hex);
    assert_eq!(hash.to_string(), hex);
    assert_eq!(
        InfoHashV2::from_hex(&hex.to_uppercase()).unwrap(),
        hash
    );
    assert!(InfoHashV2::from_hex("deadbeef").is_none());
    assert!(InfoHashV2::from_hex(
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdeg"
    )
    .is_none());
}

#[test]
fn derives_v2_piece_length_from_layer_count() {
    // 40000 字节 / 16KiB = 3 块，3 个分片 → 16KiB。
    assert_eq!(derive_v2_piece_length(40_000, 3), Some(16_384));
    // 100000 字节 = 7 块；64KiB 分片 = 4 块/片 → 2 片 → 64KiB。
    assert_eq!(derive_v2_piece_length(100_000, 2), Some(65_536));
    // 单分片无法唯一推导。
    assert_eq!(derive_v2_piece_length(100, 1), None);
    assert_eq!(derive_v2_piece_length(0, 0), None);
}

proptest::proptest! {
    #[test]
    fn v2_parser_never_panics_on_arbitrary_bytes(
        bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..4096)
    ) {
        let _ = TorrentMeta::from_bytes(&bytes);
    }
}
#[test]
fn from_bytes_rejects_oversized_torrent() {
    // BF-BMW-02：超过 10 MiB 硬上限 1 字节的输入必须在 bencode 解码前被拒绝，
    // 返回 Err 且不得 panic（全零内容同样不得进入解码器）。
    let oversized = vec![0u8; MAX_TORRENT_BYTES + 1];
    let err = TorrentMeta::from_bytes(&oversized).unwrap_err();
    assert!(
        matches!(
            err,
            MetainfoError::InvalidField { field: "torrent", .. }
        ),
        "unexpected error: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// BEP 19 url-list / BEP 17 httpseeds 解析测试
// ---------------------------------------------------------------------------

/// 在合法 v1 info 之上追加顶层根键，构造 torrent 字节。
fn torrent_with_root_entries(entries: &[(&[u8], Value)]) -> Vec<u8> {
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(base_info()));
    for (key, value) in entries {
        root.insert(key.to_vec(), value.clone());
    }
    encode(&Value::Dict(root))
}

#[test]
fn parses_url_list_string_and_list_forms() {
    // 单个字符串形态（BEP 19 允许 url-list 为字符串）。
    let torrent = torrent_with_root_entries(&[(
        b"url-list",
        Value::Bytes(b"https://mirror.example/a.bin".to_vec()),
    )]);
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(
        meta.web_seeds,
        vec!["https://mirror.example/a.bin".to_string()]
    );
    assert!(meta.http_seeds.is_empty());

    // 字符串列表形态。
    let torrent = torrent_with_root_entries(&[(
        b"url-list",
        Value::List(vec![
            Value::Bytes(b"http://a.example/".to_vec()),
            Value::Bytes(b"https://b.example/x".to_vec()),
        ]),
    )]);
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(
        meta.web_seeds,
        vec![
            "http://a.example/".to_string(),
            "https://b.example/x".to_string()
        ]
    );
}

#[test]
fn parses_httpseeds_list() {
    let torrent = torrent_with_root_entries(&[(
        b"httpseeds",
        Value::List(vec![
            Value::Bytes(b"http://seed.example/seed.php".to_vec()),
            Value::Bytes(b"https://seed2.example/s".to_vec()),
        ]),
    )]);
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(
        meta.http_seeds,
        vec![
            "http://seed.example/seed.php".to_string(),
            "https://seed2.example/s".to_string()
        ]
    );
    assert!(meta.web_seeds.is_empty());
}

#[test]
fn rejects_non_http_web_seed_schemes() {
    for bad in [
        "ftp://mirror.example/a.bin",
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "file:///etc/passwd",
        "udp://tracker.example:80",
        "http//missing-slashes.example/",
        "",
        "   ",
    ] {
        let torrent = torrent_with_root_entries(&[(
            b"url-list",
            Value::Bytes(bad.as_bytes().to_vec()),
        )]);
        let err = TorrentMeta::from_bytes(&torrent).unwrap_err();
        assert!(
            matches!(err, MetainfoError::InvalidField { field: "url-list", .. }),
            "url-list {bad:?} should be rejected, got {err:?}"
        );
    }

    // httpseeds 走同一套协议校验。
    let torrent = torrent_with_root_entries(&[(
        b"httpseeds",
        Value::List(vec![Value::Bytes(b"ftp://x/y".to_vec())]),
    )]);
    let err = TorrentMeta::from_bytes(&torrent).unwrap_err();
    assert!(
        matches!(err, MetainfoError::InvalidField { field: "httpseeds", .. }),
        "httpseeds ftp should be rejected, got {err:?}"
    );
}

#[test]
fn rejects_overlong_web_seed_url() {
    let mut long = "http://example.com/".to_string();
    while long.len() <= 2048 {
        long.push('a');
    }
    assert!(long.len() > 2048);
    let torrent = torrent_with_root_entries(&[(
        b"url-list",
        Value::Bytes(long.into_bytes()),
    )]);
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "url-list", .. })
    ));

    // 恰好 2048 字节的合法 URL 必须通过（边界值）。
    let mut exact = "http://e.com/".to_string();
    while exact.len() < 2048 {
        exact.push('a');
    }
    assert_eq!(exact.len(), 2048);
    let torrent = torrent_with_root_entries(&[(
        b"url-list",
        Value::Bytes(exact.as_bytes().to_vec()),
    )]);
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.web_seeds[0].len(), 2048);
}

#[test]
fn rejects_too_many_web_seeds() {
    let too_many: Vec<Value> = (0..65)
        .map(|i| Value::Bytes(format!("http://e.com/{i}").into_bytes()))
        .collect();
    let torrent = torrent_with_root_entries(&[(b"url-list", Value::List(too_many))]);
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "url-list", .. })
    ));

    // 恰好 64 条通过。
    let exactly_64: Vec<Value> = (0..64)
        .map(|i| Value::Bytes(format!("http://e.com/{i}").into_bytes()))
        .collect();
    let torrent = torrent_with_root_entries(&[(b"httpseeds", Value::List(exactly_64))]);
    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.http_seeds.len(), 64);
}

#[test]
fn rejects_malformed_web_seed_value_types() {
    // 标量整数：既不是字符串也不是列表。
    let torrent = torrent_with_root_entries(&[(b"url-list", Value::Int(7))]);
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "url-list", .. })
    ));

    // 列表中混入非字符串条目。
    let torrent = torrent_with_root_entries(&[(
        b"httpseeds",
        Value::List(vec![
            Value::Bytes(b"http://a.example/".to_vec()),
            Value::Int(3),
        ]),
    )]);
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "httpseeds", .. })
    ));
}

proptest::proptest! {
    #[test]
    fn web_seed_fields_never_panic_on_random_values(
        url_bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..300),
        entries in proptest::collection::vec(
            proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..120),
            0..10
        )
    ) {
        // 单字符串形态：任意字节都只能 Ok 或 Err，不得 panic。
        let single = torrent_with_root_entries(&[(
            b"url-list",
            Value::Bytes(url_bytes),
        )]);
        let _ = TorrentMeta::from_bytes(&single);

        // 列表形态：任意字节串列表。
        let list: Vec<Value> = entries.into_iter().map(Value::Bytes).collect();
        let listed = torrent_with_root_entries(&[(b"httpseeds", Value::List(list))]);
        let _ = TorrentMeta::from_bytes(&listed);
    }
}
