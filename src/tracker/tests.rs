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

fn be_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[tokio::test]
async fn udp_announce_against_local_fake_tracker() {
    use tokio::net::UdpSocket;

    use super::udp::{ACTION_ANNOUNCE, ACTION_CONNECT, PROTOCOL_ID};

    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let server_addr = server.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let mut buf = [0u8; 1024];

        let (size, client) = server.recv_from(&mut buf).await.unwrap();
        assert_eq!(size, 16);
        assert_eq!(&buf[0..8], &PROTOCOL_ID.to_be_bytes());
        assert_eq!(be_u32(&buf[..size], 8), ACTION_CONNECT);
        let connect_tx = be_u32(&buf[..size], 12);
        let mut reply = [0u8; 16];
        reply[0..4].copy_from_slice(&ACTION_CONNECT.to_be_bytes());
        reply[4..8].copy_from_slice(&connect_tx.to_be_bytes());
        reply[8..16].copy_from_slice(&0x1122_3344_5566_7788u64.to_be_bytes());
        server.send_to(&reply, client).await.unwrap();

        let (size, client) = server.recv_from(&mut buf).await.unwrap();
        assert_eq!(size, 98);
        assert_eq!(
            u64::from_be_bytes(buf[0..8].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        assert_eq!(be_u32(&buf[..size], 8), ACTION_ANNOUNCE);
        let announce_tx = be_u32(&buf[..size], 12);
        assert_eq!(&buf[16..36], &[0xAB; 20]);

        let mut reply = Vec::new();
        reply.extend_from_slice(&ACTION_ANNOUNCE.to_be_bytes());
        reply.extend_from_slice(&announce_tx.to_be_bytes());
        reply.extend_from_slice(&1800u32.to_be_bytes());
        reply.extend_from_slice(&3u32.to_be_bytes());
        reply.extend_from_slice(&4u32.to_be_bytes());
        reply.extend_from_slice(&[127, 0, 0, 1, 0x1A, 0xE1]);
        server.send_to(&reply, client).await.unwrap();
    });

    let request = sample_request(AnnounceEvent::Started);
    let url = format!("udp://{server_addr}/announce");
    let response = announce(&url, &request).await.unwrap();
    assert_eq!(
        response.peers,
        vec!["127.0.0.1:6881".parse::<SocketAddr>().unwrap()]
    );
    assert_eq!(response.interval, Duration::from_secs(1800));
    assert_eq!(response.seeders, Some(4));
    assert_eq!(response.leechers, Some(3));
    server_task.await.unwrap();
}

#[tokio::test]
async fn udp_announce_rejects_mismatched_transaction_id() {
    use tokio::net::UdpSocket;

    use super::udp::ACTION_CONNECT;

    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let server_addr = server.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 128];
        let (size, client) = server.recv_from(&mut buf).await.unwrap();
        let tx = be_u32(&buf[..size], 12);
        let mut reply = [0u8; 16];
        reply[0..4].copy_from_slice(&ACTION_CONNECT.to_be_bytes());
        reply[4..8].copy_from_slice(&tx.wrapping_add(1).to_be_bytes());
        server.send_to(&reply, client).await.unwrap();
    });

    let request = sample_request(AnnounceEvent::Started);
    let url = format!("udp://{server_addr}/announce");
    let err = announce(&url, &request).await.unwrap_err();
    assert!(matches!(err, TrackerError::Udp(_)));
    task.await.unwrap();
}

fn sample_request_v2(event: AnnounceEvent) -> AnnounceRequestV2 {
    AnnounceRequestV2 {
        info_hash: [0xCD; 32],
        peer_id: *b"-RT0100-123456789012",
        port: 6881,
        uploaded: 1,
        downloaded: 2,
        left: 3,
        event,
    }
}

/// 仅用于测试：解码 percent-encoded 字节串（tracker URL 中 info_hash 全量转义）。
fn decode_percent_encoded(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 3);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""),
                16,
            ) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[test]
fn v1_announce_url_uses_exactly_20_byte_info_hash() {
    // hybrid 任务走 v1 announce：20 字节 SHA-1 info hash（BEP 3）。
    let request = sample_request(AnnounceEvent::None);
    let url = super::http::build_announce_url("http://tracker.example/announce", &request);
    assert_eq!(url.matches("%AB").count(), 20);
    assert!(url.contains("&compact=1"));
}

#[test]
fn builds_http_announce_url_v2_with_32_byte_hash() {
    let request = sample_request_v2(AnnounceEvent::Started);
    let url = super::http::build_announce_url_v2("http://tracker.example/announce", &request);

    assert!(url.starts_with("http://tracker.example/announce?info_hash="));
    // 32 字节全部为非保留字节 0xCD，应产生 32 个 %CD 转义（共 96 字符）。
    assert_eq!(url.matches("%CD").count(), 32);
    assert!(url.contains("&peer_id=-RT0100-123456789012"));
    assert!(url.contains("&port=6881"));
    assert!(url.contains("&uploaded=1"));
    assert!(url.contains("&downloaded=2"));
    assert!(url.contains("&left=3"));
    assert!(url.contains("&compact=1"));
    assert!(url.ends_with("&event=started"));

    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let hash_value = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("info_hash="))
        .expect("info_hash parameter present");
    assert_eq!(hash_value.len(), 32 * 3);
    assert_eq!(decode_percent_encoded(hash_value), vec![0xCD; 32]);
}

#[tokio::test]
async fn v2_announce_skips_udp_tracker_with_clear_error() {
    let request = sample_request_v2(AnnounceEvent::Started);
    // 即使端口不可达，也必须在创建 UDP socket / 发起网络 I/O 之前返回跳过错误。
    let err = announce_v2("udp://127.0.0.1:1/announce", &request)
        .await
        .unwrap_err();
    match err {
        TrackerError::V2UdpUnsupported(url) => assert!(url.starts_with("udp://")),
        other => panic!("expected V2UdpUnsupported, got {other:?}"),
    }
}

#[tokio::test]
async fn v2_announce_rejects_unsupported_scheme() {
    let request = sample_request_v2(AnnounceEvent::None);
    let err = announce_v2("wss://tracker.example/announce", &request)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::UnsupportedScheme(_)));
}

#[tokio::test]
async fn v2_http_announce_sends_32_byte_info_hash_to_loopback_tracker() {
    use std::collections::BTreeMap;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::bencode::{Value, encode};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            request.extend_from_slice(&buf[..n]);
        }
        let request_text = String::from_utf8_lossy(&request);
        let request_line = request_text.lines().next().unwrap();
        let query = request_line
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or("");
        let hash_value = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("info_hash="))
            .expect("info_hash parameter present");
        assert_eq!(hash_value.len(), 32 * 3, "v2 info_hash must be 32 bytes encoded");
        assert_eq!(hash_value.matches("%CD").count(), 32);
        assert_eq!(decode_percent_encoded(hash_value), vec![0xCD; 32]);
        assert!(query.contains("&left=3"));
        assert!(query.contains("&downloaded=2"));

        let mut dict = BTreeMap::new();
        dict.insert(b"interval".to_vec(), Value::Int(1800));
        dict.insert(
            b"peers".to_vec(),
            Value::Bytes(vec![127, 0, 0, 1, 0x1A, 0xE1]),
        );
        let body = encode(&Value::Dict(dict));
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
    });

    let url = format!("http://{addr}/announce");
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        announce_v2(&url, &sample_request_v2(AnnounceEvent::None)),
    )
    .await
    .expect("v2 announce must finish within 15s")
    .expect("v2 announce should succeed against loopback tracker");
    assert_eq!(result.interval, Duration::from_secs(1800));
    assert_eq!(
        result.peers,
        vec!["127.0.0.1:6881".parse::<SocketAddr>().unwrap()]
    );
    server.await.unwrap();
}
