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

#[tokio::test]
async fn http_announce_rejects_oversized_content_length_before_reading_body() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await.unwrap();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            1024 * 1024 + 1
        );
        stream.write_all(header.as_bytes()).await.unwrap();
        let mut tail = [0u8; 1];
        let _ = stream.read(&mut tail).await;
    });

    let url = format!("http://{addr}/announce");
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        super::http::announce(&url, &sample_request(AnnounceEvent::None)),
    )
    .await
    .expect("oversized Content-Length must be rejected without waiting for a body");
    assert!(matches!(result, Err(TrackerError::InvalidResponse(_))));
    server.await.unwrap();
}

#[tokio::test]
async fn http_announce_aborts_streamed_body_after_exceeding_one_mib() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await.unwrap();
        let header =
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        stream.write_all(header.as_bytes()).await.unwrap();
        let chunk = vec![b'x'; 64 * 1024];
        let frame = format!("{:x}\r\n", chunk.len());
        // 16 chunks of 64 KiB = exactly 1 MiB, then 2 more bytes exceed the cap.
        for _ in 0..16 {
            stream.write_all(frame.as_bytes()).await.unwrap();
            stream.write_all(&chunk).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
        }
        stream.write_all(b"2\r\nxx\r\n").await.unwrap();
        // Intentionally omit the terminating chunk: the client must abort
        // immediately and close the connection rather than wait for more data.
        let mut tail = [0u8; 1];
        let _ = stream.read(&mut tail).await;
    });

    let url = format!("http://{addr}/announce");
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        super::http::announce(&url, &sample_request(AnnounceEvent::None)),
    )
    .await
    .expect("streamed body must abort as soon as it exceeds 1 MiB");
    assert!(matches!(result, Err(TrackerError::InvalidResponse(_))));
    server.await.unwrap();
}
