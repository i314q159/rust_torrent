//! LSD（BEP 14）单元测试：报文构造/解析往返、多 Infohash、超长/截断/随机字节
//! 不 panic、冷却去重，以及组播回环收发（环境不支持组播时跳过）。

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use proptest::prelude::*;

use super::*;
use crate::metainfo::InfoHash;

fn hash_byte(byte: u8) -> InfoHash {
    InfoHash([byte; 20])
}

fn hash_last(last: u8) -> InfoHash {
    let mut bytes = [0u8; 20];
    bytes[19] = last;
    InfoHash(bytes)
}

/// 取一个当前空闲的 UDP 端口（探测套接字随即释放，测试内存在极小竞争窗口）。
fn free_udp_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral probe");
    socket.local_addr().expect("local addr").port()
}

#[test]
fn default_config_matches_bep14_constants() {
    let config = LsdConfig::default();
    assert_eq!(config.group, Ipv4Addr::new(239, 192, 152, 143));
    assert_eq!(config.port, 6771);
    assert_eq!(config.interval, Duration::from_secs(300));
    assert_eq!(config.cookie.len(), 32);
}

#[test]
fn build_announce_matches_bep14_wire_format() {
    let hash = hash_byte(0x01);
    let bytes = build_announce("239.192.152.143:6771", 6881, &hash, "cookie123");
    let expected = b"BT-SEARCH * HTTP/1.1\r\nHost: 239.192.152.143:6771\r\nPort: 6881\r\nInfohash: 0101010101010101010101010101010101010101\r\ncookie: cookie123\r\n\r\n\r\n";
    assert_eq!(bytes, expected);
}

#[test]
fn announce_roundtrips_through_parse() {
    let hash = hash_byte(0xAB);
    let bytes = build_announce("239.192.152.143:6771", 6881, &hash, "ck");
    let parsed = parse_announce(&bytes).expect("parse roundtrip");
    assert_eq!(parsed.host.as_deref(), Some("239.192.152.143:6771"));
    assert_eq!(parsed.port, Some(6881));
    assert_eq!(parsed.info_hashes, vec![hash]);
    assert_eq!(parsed.cookie.as_deref(), Some("ck"));
}

#[test]
fn headers_are_case_insensitive() {
    let packet = b"bt-search * http/1.1\r\nhost: 239.192.152.143:6771\r\nport: 6881\r\ninfohash: 0101010101010101010101010101010101010101\r\ncookie: x\r\n\r\n";
    let parsed = parse_announce(packet).expect("case-insensitive parse");
    assert_eq!(parsed.port, Some(6881));
    assert_eq!(parsed.info_hashes, vec![hash_byte(0x01)]);
    assert_eq!(parsed.cookie.as_deref(), Some("x"));
}

#[test]
fn accepts_lf_only_line_endings() {
    let packet = b"BT-SEARCH * HTTP/1.1\nHost: g\nPort: 6881\nInfohash: 0101010101010101010101010101010101010101\n\n";
    let parsed = parse_announce(packet).expect("LF-only parse");
    assert_eq!(parsed.port, Some(6881));
    assert_eq!(parsed.info_hashes.len(), 1);
}

#[test]
fn multiple_infohash_headers_are_collected_in_order() {
    let packet = b"BT-SEARCH * HTTP/1.1\r\nHost: g\r\nPort: 1\r\nInfohash: 0000000000000000000000000000000000000001\r\nInfohash: 0000000000000000000000000000000000000002\r\nInfohash: 0000000000000000000000000000000000000003\r\ncookie: c\r\n\r\n";
    let parsed = parse_announce(packet).expect("multi-infohash parse");
    assert_eq!(
        parsed.info_hashes,
        vec![hash_last(1), hash_last(2), hash_last(3)]
    );
}

#[test]
fn build_multi_announce_emits_consecutive_headers() {
    let hashes = vec![hash_last(1), hash_last(2)];
    let bytes = build_announce_multi("g", 6881, &hashes, "c");
    let parsed = parse_announce(&bytes).expect("multi build parse");
    assert_eq!(parsed.info_hashes, hashes);
    assert_eq!(parsed.port, Some(6881));
}

#[test]
fn unknown_headers_are_ignored() {
    let packet = b"BT-SEARCH * HTTP/1.1\r\nX-Foo: bar\r\nPort: 6881\r\nInfohash: 0101010101010101010101010101010101010101\r\nX-Baz: qux\r\n\r\n";
    assert!(parse_announce(packet).is_ok());
}

#[test]
fn cookie_is_optional() {
    let packet = b"BT-SEARCH * HTTP/1.1\r\nPort: 6881\r\nInfohash: 0101010101010101010101010101010101010101\r\n\r\n";
    let parsed = parse_announce(packet).expect("optional cookie parse");
    assert_eq!(parsed.cookie, None);
}

#[test]
fn packet_over_4kib_is_rejected() {
    let big = vec![b'a'; MAX_PACKET_LEN + 1];
    assert!(matches!(
        parse_announce(&big),
        Err(LsdError::PacketTooLarge { .. })
    ));
}

#[test]
fn packet_at_exactly_4kib_boundary_is_accepted() {
    let mut packet = Vec::new();
    packet.extend_from_slice(b"BT-SEARCH * HTTP/1.1\r\nPort: 6881\r\nInfohash: ");
    packet.extend_from_slice(hash_byte(1).to_hex().as_bytes());
    packet.extend_from_slice(b"\r\nX-Pad: ");
    let suffix = b"\r\n\r\n";
    let pad = MAX_PACKET_LEN - packet.len() - suffix.len();
    packet.extend(std::iter::repeat(b'x').take(pad));
    packet.extend_from_slice(suffix);
    assert_eq!(packet.len(), MAX_PACKET_LEN);

    let parsed = parse_announce(&packet).expect("boundary packet should parse");
    assert_eq!(parsed.info_hashes, vec![hash_byte(1)]);
}

#[test]
fn truncated_packets_never_panic() {
    let full = build_announce("239.192.152.143:6771", 6881, &hash_byte(1), "cookie");
    for len in 0..full.len() {
        let _ = parse_announce(&full[..len]);
    }
}

#[test]
fn truncated_infohash_is_rejected() {
    let full = build_announce("g", 6881, &hash_byte(1), "c");
    let marker = b"Infohash: ";
    let pos = full
        .windows(marker.len())
        .position(|w| w == marker)
        .expect("Infohash marker");
    let cut = pos + marker.len() + 10;
    assert!(parse_announce(&full[..cut]).is_err());
}

#[test]
fn garbage_bytes_are_rejected() {
    assert!(parse_announce(b"").is_err());
    assert!(parse_announce(b"not an lsd packet at all").is_err());
    assert!(parse_announce(b"BT-SEARCH * HTTP/1.1\r\nPort: notanumber\r\n").is_err());
    assert!(parse_announce(b"BT-SEARCH * HTTP/1.1\r\nInfohash: zzz\r\n").is_err());
    assert!(parse_announce(b"BT-SEARCH * HTTP/1.1\r\nInfohash: 0101\r\n").is_err());
}

proptest! {
    #[test]
    fn parse_never_panics_on_random_bytes(
        bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..5000)
    ) {
        let _ = parse_announce(&bytes);
    }

    #[test]
    fn build_parse_roundtrip_for_arbitrary_hash(
        bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 20..=20)
    ) {
        let mut array = [0u8; 20];
        array.copy_from_slice(&bytes);
        let hash = InfoHash(array);
        let packet = build_announce("g", 6881, &hash, "c");
        let parsed = parse_announce(&packet).expect("roundtrip");
        prop_assert_eq!(parsed.info_hashes, vec![hash]);
    }
}

#[test]
fn jittered_interval_stays_within_bounds() {
    let base = Duration::from_secs(300);
    assert_eq!(jittered_interval(base, 0), base);
    assert_eq!(jittered_interval(base, 100), Duration::from_secs(330));
    assert_eq!(jittered_interval(base, -100), Duration::from_secs(270));
    for permille in -100..=100 {
        let delayed = jittered_interval(base, permille);
        assert!(delayed >= Duration::from_secs(270));
        assert!(delayed <= Duration::from_secs(330));
    }
    // 极小基础周期下不会下溢到 0。
    assert!(jittered_interval(Duration::from_millis(1), -100).as_millis() >= 1);
}

#[test]
fn dedup_table_cooldown_and_expiry() {
    let mut table = DedupTable::new(Duration::from_secs(60));
    let addr: SocketAddr = "127.0.0.1:6771".parse().expect("addr");
    let key = (addr, hash_byte(1));
    let t0 = Instant::now();

    assert!(table.check(key, t0));
    assert!(!table.check(key, t0 + Duration::from_secs(30)));
    assert!(!table.check(key, t0 + Duration::from_secs(59)));
    // 冷却结束后再次视为新通告。
    assert!(table.check(key, t0 + Duration::from_secs(60)));

    // 不同 info hash 不互相去重。
    let other = (addr, hash_byte(2));
    assert!(table.check(other, t0 + Duration::from_secs(1)));

    // 过期清理。
    table.prune(t0 + Duration::from_secs(120));
    assert!(table.check(key, t0 + Duration::from_secs(120)));
}

#[test]
fn ingest_filters_own_cookie_and_dedups() {
    let mut dedup = DedupTable::new(Duration::from_secs(60));
    let source: SocketAddr = "127.0.0.1:5000".parse().expect("addr");
    let now = Instant::now();

    // 自己的 cookie 被过滤（组播回环）。
    let own = build_announce("g", 6881, &hash_byte(1), "my-cookie");
    assert!(ingest_datagram(&mut dedup, "my-cookie", source, &own, now).is_empty());

    // 对端 cookie 首次出现上报。
    let peer = build_announce("g", 6881, &hash_byte(1), "peer-cookie");
    let fresh = ingest_datagram(&mut dedup, "my-cookie", source, &peer, now);
    assert_eq!(fresh, vec![(source, hash_byte(1))]);

    // 冷却期内重复通告被去重。
    let repeated = ingest_datagram(
        &mut dedup,
        "my-cookie",
        source,
        &peer,
        now + Duration::from_secs(10),
    );
    assert!(repeated.is_empty());

    // 超过 60 s 后再次上报。
    let later = ingest_datagram(
        &mut dedup,
        "my-cookie",
        source,
        &peer,
        now + Duration::from_secs(61),
    );
    assert_eq!(later, vec![(source, hash_byte(1))]);

    // 非法报文不产生条目。
    let garbage = b"not a valid lsd packet";
    assert!(ingest_datagram(&mut dedup, "my-cookie", source, garbage, now).is_empty());
}

/// 在回环接口 `127.0.0.1` 上绑定一对同组同端口的服务；
/// 环境不支持回环组播时返回 `None`（调用方据此跳过，绝不回退到物理网卡）。
fn bind_loopback_pair(
    group: Ipv4Addr,
    port: u16,
    interval: Duration,
) -> Option<(LsdService, LsdService)> {
    let cfg_a = LsdConfig {
        group,
        port,
        interval,
        cookie: "cookie-a".to_string(),
    };
    let cfg_b = LsdConfig {
        group,
        port,
        interval,
        cookie: "cookie-b".to_string(),
    };
    let a = LsdService::bind_on(&cfg_a, Ipv4Addr::LOCALHOST).ok()?;
    let b = LsdService::bind_on(&cfg_b, Ipv4Addr::LOCALHOST).ok()?;
    Some((a, b))
}

#[test]
fn loopback_announce_is_received_by_peer() {
    let group = Ipv4Addr::new(239, 255, 123, 45);
    let port = free_udp_port();
    let Some((sender, mut receiver)) =
        bind_loopback_pair(group, port, Duration::from_secs(300))
    else {
        eprintln!("SKIP: multicast unavailable in this environment");
        return;
    };

    let info_hash = hash_byte(0x33);
    sender
        .announce(6881, &info_hash)
        .expect("send loopback announce");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received_source = None;
    while Instant::now() < deadline {
        if let Ok(peers) = receiver.poll_recv() {
            if let Some((source, _)) = peers.into_iter().find(|(_, h)| *h == info_hash) {
                received_source = Some(source);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let source = received_source.expect("receiver did not get loopback announce within 5 s");
    assert_eq!(source.port(), port);
}

#[test]
fn run_periodically_announces_and_shuts_down() {
    let group = Ipv4Addr::new(239, 255, 123, 46);
    let port = free_udp_port();

    let cfg_sender = LsdConfig {
        group,
        port,
        interval: Duration::from_millis(100),
        cookie: "run-sender".to_string(),
    };
    let cfg_receiver = LsdConfig {
        group,
        port,
        interval: Duration::from_secs(300),
        cookie: "run-receiver".to_string(),
    };

    // 仅绑定回环接口，保证测试不向物理网卡/外网发送任何组播。
    let mut sender = match LsdService::bind_on(&cfg_sender, Ipv4Addr::LOCALHOST) {
        Ok(service) => service,
        Err(_) => {
            eprintln!("SKIP: loopback multicast unavailable in this environment");
            return;
        }
    };
    let mut receiver = match LsdService::bind_on(&cfg_receiver, Ipv4Addr::LOCALHOST) {
        Ok(service) => service,
        Err(_) => {
            eprintln!("SKIP: loopback multicast unavailable in this environment");
            return;
        }
    };

    let info_hash = hash_byte(0x44);
    let shutdown_flag = sender.shutdown_flag();
    let handle = std::thread::spawn(move || {
        sender.run(
            || vec![LsdTarget::new(6881, info_hash)],
            |_source, _hash| {},
        )
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = false;
    while Instant::now() < deadline {
        if let Ok(peers) = receiver.poll_recv() {
            if peers.iter().any(|(_, hash)| *hash == info_hash) {
                got = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(got, "run() did not announce within 5 s");

    shutdown_flag.store(true, Ordering::Relaxed);
    let join_deadline = Instant::now() + Duration::from_secs(5);
    while !handle.is_finished() && Instant::now() < join_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(handle.is_finished(), "run() did not exit after shutdown");
    let _ = handle.join();
}
