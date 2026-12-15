use std::net::SocketAddr;

use super::*;

fn sample_request(event: AnnounceEvent) -> AnnounceRequest {
    AnnounceRequest {
        info_hash: [0xAB; 20],
        peer_id: *b"-RT0100-123456789012",
        port: 6881,
        uploaded: 0,
        downloaded: 10,
        left: 100,
        event,
    }
}

#[test]
fn builds_http_announce_url() {
    let request = sample_request(AnnounceEvent::Started);
    let url = super::http::build_announce_url("http://tracker.example/announce?passkey=abc", &request);
    assert!(url.starts_with("http://tracker.example/announce?passkey=abc&info_hash=%AB%AB"));
    assert!(url.contains("&peer_id=-RT0100-123456789012"));
    assert!(url.contains("&port=6881"));
    assert!(url.contains("&uploaded=0"));
    assert!(url.contains("&downloaded=10"));
    assert!(url.contains("&left=100"));
    assert!(url.contains("&compact=1"));
    assert!(url.ends_with("&event=started"));
}

#[test]
fn omits_event_when_none_and_uses_question_mark_for_fresh_url() {
    let request = sample_request(AnnounceEvent::None);
    let url = super::http::build_announce_url("http://tracker.example/announce", &request);
    assert!(url.starts_with("http://tracker.example/announce?info_hash="));
    assert!(!url.contains("&event="));
}

#[test]
fn percent_encode_keeps_unreserved_bytes() {
    assert_eq!(super::percent_encode(&[0xAB, b'-', b'0', 0x00]), "%AB-0%00");
}

#[test]
fn parses_announce_response_with_compact_peers() {
    use std::collections::BTreeMap;

    use crate::bencode::{Value, encode};

    let mut dict = BTreeMap::new();
    dict.insert(b"interval".to_vec(), Value::Int(1800));
    dict.insert(b"min interval".to_vec(), Value::Int(900));
    dict.insert(b"complete".to_vec(), Value::Int(5));
    dict.insert(b"incomplete".to_vec(), Value::Int(7));
    dict.insert(b"warning message".to_vec(), Value::Bytes(b"careful".to_vec()));
    dict.insert(
        b"peers".to_vec(),
        Value::Bytes(vec![127, 0, 0, 1, 0x1A, 0xE1, 10, 0, 0, 2, 0x00, 0x50]),
    );
    let data = encode(&Value::Dict(dict));
    let response = super::parse_announce_response(&data).unwrap();
    assert_eq!(
        response.peers,
        vec![
            "127.0.0.1:6881".parse::<SocketAddr>().unwrap(),
            "10.0.0.2:80".parse::<SocketAddr>().unwrap(),
        ]
    );
    assert_eq!(response.interval, Duration::from_secs(1800));
    assert_eq!(response.min_interval, Some(Duration::from_secs(900)));
    assert_eq!(response.seeders, Some(5));
    assert_eq!(response.leechers, Some(7));
    assert_eq!(response.warning.as_deref(), Some("careful"));
}

#[test]
fn parses_ipv6_compact_peers() {
    let mut bytes = vec![0u8; 16];
    bytes[15] = 1;
    bytes.extend_from_slice(&[0x1A, 0xE1]);
    let peers = super::parse_compact_peers_v6(&bytes).unwrap();
    assert_eq!(peers, vec!["[::1]:6881".parse::<SocketAddr>().unwrap()]);
}

#[test]
fn reports_tracker_failure_and_invalid_responses() {
    use std::collections::BTreeMap;

    use crate::bencode::{Value, encode};

    let mut dict = BTreeMap::new();
    dict.insert(
        b"failure reason".to_vec(),
        Value::Bytes(b"torrent not registered".to_vec()),
    );
    let err = super::parse_announce_response(&encode(&Value::Dict(dict))).unwrap_err();
    assert!(matches!(err, TrackerError::Failure(message) if message == "torrent not registered"));
    assert!(matches!(
        super::parse_announce_response(b"not bencode"),
        Err(TrackerError::Bencode(_))
    ));
    assert!(matches!(
        super::parse_compact_peers_v4(&[0u8; 5]),
        Err(TrackerError::InvalidResponse(_))
    ));
    assert!(matches!(
        super::parse_compact_peers_v6(&[0u8; 17]),
        Err(TrackerError::InvalidResponse(_))
    ));
}

#[tokio::test]
async fn announce_rejects_unsupported_scheme() {
    let err = announce("wss://tracker.example/announce", &sample_request(AnnounceEvent::None))
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::UnsupportedScheme(_)));
}
