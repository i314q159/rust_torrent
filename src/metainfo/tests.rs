use std::collections::BTreeMap;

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
        }
    );
    assert_eq!(
        meta.files[1],
        FileEntry {
            path: vec!["b.bin".to_string()],
            length: 4,
            offset: 4,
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

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"v2.bin".to_vec())),
        (b"piece length", Value::Int(16384)),
        (b"file tree", Value::Dict(BTreeMap::new())),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    assert_eq!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::Unsupported("BitTorrent v2-only torrents"))
    );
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
