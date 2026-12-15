use std::collections::BTreeMap;

use rust_torrent::bencode::{Value, decode, encode, raw_dict_value};
use rust_torrent::metainfo::{InfoHash, MagnetLink, TorrentMeta};

fn sha1_of(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};

    let digest = Sha1::digest(data);
    let mut out = [0u8; 20];
    out.copy_from_slice(digest.as_slice());
    out
}

#[test]
fn m0_acceptance_torrent_and_magnet() {
    let content = b"hello rust_torrent";
    let mut info_map = BTreeMap::new();
    info_map.insert(b"length".to_vec(), Value::Int(content.len() as i64));
    info_map.insert(b"name".to_vec(), Value::Bytes(b"hello.txt".to_vec()));
    info_map.insert(b"piece length".to_vec(), Value::Int(16384));
    info_map.insert(b"pieces".to_vec(), Value::Bytes(sha1_of(content).to_vec()));
    let info = Value::Dict(info_map);

    let mut root = BTreeMap::new();
    root.insert(
        b"announce".to_vec(),
        Value::Bytes(b"udp://tracker.example:80".to_vec()),
    );
    root.insert(b"info".to_vec(), info.clone());
    let torrent_bytes = encode(&Value::Dict(root));

    let raw_info = raw_dict_value(&torrent_bytes, b"info").unwrap().unwrap();
    assert_eq!(encode(&decode(raw_info).unwrap()).as_slice(), raw_info);

    let meta = TorrentMeta::from_bytes(&torrent_bytes).unwrap();
    let expected_hash = InfoHash(sha1_of(&encode(&info)));
    assert_eq!(meta.info_hash, expected_hash);
    assert_eq!(meta.name, "hello.txt");
    assert_eq!(meta.total_length, content.len() as u64);
    assert_eq!(
        meta.trackers,
        vec!["udp://tracker.example:80".to_string()]
    );

    let magnet_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=hello.txt",
        expected_hash.to_hex()
    );
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();
    assert_eq!(magnet.info_hash, expected_hash);
    assert_eq!(magnet.display_name.as_deref(), Some("hello.txt"));
}
