//! uTP 模块测试。
//!
//! 覆盖计划 Task 5 Step 1 的 5 个用例：
//! 1. `packet_roundtrip_including_selective_ack`
//! 2. `state_machine_handles_syn_state_data_fin_reset`
//! 3. `retransmit_after_three_duplicate_acks_and_after_sack`
//! 4. `congestion_window_grows_on_low_delay_and_halves_on_loss`
//! 5. `out_of_order_packets_are_delivered_in_order`
//! 另加两个 127.0.0.1 回环传输用例（含可注入丢包），全部带 15s 有界超时。

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::congestion::{Ledbat, CCONTROL_TARGET_US};
use super::packet::*;
use super::socket::{Connection, ConnState, ReadState, UtpSocket};

fn loopback_addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 127, 0, 1], port))
}

/// 构造一个注入状态机的入站报文（大端字段由 UtpPacket 负责）。
fn make_pkt(
    ty: PacketType,
    conn_id: u16,
    seq: u16,
    ack: u16,
    payload: &[u8],
) -> UtpPacket {
    let mut header = UtpHeader::new(ty, conn_id);
    header.timestamp_microseconds = 1_000_000;
    header.timestamp_difference_microseconds = 0;
    header.wnd_size = 256 * 1024;
    header.seq_nr = seq;
    header.ack_nr = ack;
    UtpPacket {
        header,
        extensions: Vec::new(),
        payload: payload.to_vec(),
    }
}

/// 驱动发起方完成 SYN->STATE 握手（对端初始发送序号为 `peer_seq`）。
fn handshake_initiator(conn: &mut Connection, peer_seq: u16, now: u64) {
    let synack = make_pkt(
        PacketType::State,
        conn.recv_id,
        peer_seq,
        conn.syn_seq_nr,
        &[],
    );
    conn.handle_packet(&synack, now);
}

fn delivered_vec(conn: &Connection) -> Vec<u8> {
    conn.delivered.iter().copied().collect()
}

// ---------------------------------------------------------------------------
// 用例 1：报文往返 + 选择性 ACK 位序 + 未知扩展跳过 + 超限报错
// ---------------------------------------------------------------------------

#[test]
fn packet_roundtrip_including_selective_ack() {
    let mut header = UtpHeader::new(PacketType::Data, 0x1234);
    header.timestamp_microseconds = 0xdead_beef;
    header.timestamp_difference_microseconds = 12_345;
    header.wnd_size = 65_536;
    header.seq_nr = 42;
    header.ack_nr = 10;

    let mut pkt = UtpPacket {
        header,
        extensions: Vec::new(),
        payload: b"payload".to_vec(),
    };
    // ack_nr=10：掩码首字节 bit0=seq12、bit1=seq13、bit3=seq15 -> 0x0B。
    pkt.extensions
        .push(Extension::SelectiveAck { mask: vec![0x0B, 0, 0, 0] });
    // 主头 extension 指向第一个扩展（encode 也会按扩展链覆写该字节）。
    pkt.header.extension = EXT_SELECTIVE_ACK;

    let bytes = pkt.encode().expect("encode");
    let decoded = UtpPacket::decode(&bytes).expect("decode");
    assert_eq!(decoded.header, pkt.header);
    assert_eq!(decoded.payload, b"payload");
    assert_eq!(decoded.extensions.len(), 1);
    match &decoded.extensions[0] {
        Extension::SelectiveAck { mask } => assert_eq!(mask, &[0x0B, 0, 0, 0]),
    }

    // 位序：首字节 LSB 对应 ack_nr+2，即 12；依次得到 12,13,15。
    let seqs: Vec<u16> = sack_acked_seq(10, &[0x0B, 0, 0, 0]).collect();
    assert_eq!(seqs, vec![12, 13, 15]);

    // build_sack_mask 与解析互逆。
    let mask = build_sack_mask(10, [12u16, 13, 15], 254);
    let seqs2: Vec<u16> = sack_acked_seq(10, &mask).collect();
    assert_eq!(seqs2, vec![12, 13, 15]);

    // 未知扩展（类型 9）按 len 跳过，不影响其后的 SACK 解析。
    let mut raw = UtpHeader::new(PacketType::State, 0x1122).encode().to_vec();
    raw[1] = 9; // 主头 extension 指向未知扩展 9
    // 未知扩展 TLV：next=1(SACK)，len=3，3 字节未知数据。
    raw.extend_from_slice(&[1, 3, 0xAA, 0xBB, 0xCC]);
    // SACK TLV：next=0（链结束），len=4，掩码 0x0B...
    raw.extend_from_slice(&[0, 4, 0x0B, 0x00, 0x00, 0x00]);
    raw.extend_from_slice(b"tail");
    let decoded = UtpPacket::decode(&raw).expect("decode with unknown ext");
    assert_eq!(decoded.extensions.len(), 1);
    assert!(matches!(
        decoded.extensions[0],
        Extension::SelectiveAck { .. }
    ));
    assert_eq!(decoded.payload, b"tail");

    // 单包 payload 超 1400。
    let big = UtpPacket {
        header: UtpHeader::new(PacketType::Data, 1),
        extensions: Vec::new(),
        payload: vec![0u8; MAX_PAYLOAD_LEN + 1],
    };
    match big.encode() {
        Err(UtpError::PayloadTooLarge(n)) => assert_eq!(n, MAX_PAYLOAD_LEN + 1),
        other => panic!("expected PayloadTooLarge, got {other:?}"),
    }

    // 扩展链总长超 256。
    let mut chain = UtpPacket::new(UtpHeader::new(PacketType::State, 1));
    for _ in 0..20 {
        chain
            .extensions
            .push(Extension::SelectiveAck { mask: vec![0u8; 16] });
    }
    assert!(matches!(
        chain.encode(),
        Err(UtpError::ExtensionsTooLarge(_))
    ));
}

// ---------------------------------------------------------------------------
// 用例 2：状态机 SYN / STATE / DATA / FIN / RESET
// ---------------------------------------------------------------------------

#[test]
fn state_machine_handles_syn_state_data_fin_reset() {
    let addr = loopback_addr(5001);

    // 发起方：SYN -> STATE -> DATA -> FIN。
    let mut conn = Connection::new_initiator(addr, 100, 1000, 100_000.0);
    assert_eq!(conn.state, ConnState::SynSent);
    assert_eq!(conn.recv_id, 100);
    assert_eq!(conn.send_id, 101);
    assert_eq!(conn.remote, addr);

    // ack 不匹配的 SYN-ACK 不能建立连接。
    let bad = make_pkt(PacketType::State, 100, 500, 99, &[]);
    conn.handle_packet(&bad, 1100);
    assert_eq!(conn.state, ConnState::SynSent);

    // 正确 SYN-ACK：ack=1（确认 SYN 序号），seq=500（对端初始发送序号）。
    let synack = make_pkt(PacketType::State, 100, 500, 1, &[]);
    conn.handle_packet(&synack, 1200);
    assert_eq!(conn.state, ConnState::Connected);
    assert_eq!(conn.ack_nr, 499); // 500 - 1，首个 DATA 序号为 500

    // 握手后应回一个纯 ACK（ST_STATE）。
    let ack_pkts = conn.poll_transmit(1200);
    assert!(ack_pkts
        .iter()
        .any(|p| p.header.type_ == PacketType::State.as_u8()));

    // DATA seq=500 按序交付。
    let data = make_pkt(PacketType::Data, 100, 500, 499, b"hello");
    conn.handle_packet(&data, 1300);
    assert_eq!(conn.ack_nr, 500);
    assert_eq!(delivered_vec(&conn), b"hello");

    // FIN seq=501：记录 eof_pkt 并推进 ack_nr。
    let fin = make_pkt(PacketType::Fin, 100, 501, 500, &[]);
    conn.handle_packet(&fin, 1400);
    assert_eq!(conn.eof_pkt, Some(501));
    assert_eq!(conn.ack_nr, 501);

    // 同步到流接收缓冲并判定 EOF。
    let read = ReadState::new_arc();
    conn.read_state = Some(read.clone());
    conn.drain_to_reader();
    let guard = read.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(guard.buffered_bytes().as_slice(), b"hello".as_slice());
    assert!(guard.is_eof());

    // RESET 立即终止。
    let mut reset_conn = Connection::new_initiator(addr, 101, 1000, 100_000.0);
    let reset = make_pkt(PacketType::Reset, 101, 0, 0, &[]);
    reset_conn.handle_packet(&reset, 1100);
    assert_eq!(reset_conn.state, ConnState::Closed);
    assert_eq!(reset_conn.reset, Some(UtpError::Reset));

    // 响应方：SYN -> STATE（SYN-ACK），收到首个 DATA 后进入 Connected。
    let mut srv = Connection::new_responder(addr, 200, 7, 1000, 100_000.0);
    assert_eq!(srv.state, ConnState::SynRecv);
    assert_eq!(srv.recv_id, 201);
    assert_eq!(srv.send_id, 200);
    assert_eq!(srv.ack_nr, 7);

    let synack = srv.poll_transmit(1000);
    assert_eq!(synack.len(), 1);
    assert_eq!(synack[0].header.type_, PacketType::State.as_u8());
    assert_eq!(synack[0].header.connection_id, 200);
    assert_eq!(synack[0].header.ack_nr, 7);

    let data = make_pkt(PacketType::Data, 201, 8, 7, b"world");
    srv.handle_packet(&data, 1100);
    assert_eq!(srv.state, ConnState::Connected);
    assert_eq!(srv.ack_nr, 8);
    assert_eq!(delivered_vec(&srv), b"world");

    // 我方发送 DATA+FIN，对端累计 ACK 到 FIN 序号后 fin_acked 置位。
    let mut sender = Connection::new_initiator(addr, 500, 1000, 100_000.0);
    handshake_initiator(&mut sender, 1000, 1000);
    sender.remote_wnd = 1_000_000;
    sender.enqueue_write(b"bye");
    let data_pkts = sender.poll_transmit(1000);
    assert!(data_pkts
        .iter()
        .any(|p| p.header.type_ == PacketType::Data.as_u8()));
    sender.request_fin();
    let fin_pkts = sender.poll_transmit(1001);
    assert!(fin_pkts
        .iter()
        .any(|p| p.header.type_ == PacketType::Fin.as_u8()));
    assert!(!sender.is_fin_acked());
    // 首个 DATA seq=2，FIN seq=3；累计 ACK=3 一并确认两者。
    let ack_fin = make_pkt(PacketType::State, sender.recv_id, 0, 3, &[]);
    sender.handle_packet(&ack_fin, 1002);
    assert!(sender.is_fin_acked());
}

// ---------------------------------------------------------------------------
// 用例 3：3 个重复 ACK 与 SACK 触发重传；重复包不重复交付
// ---------------------------------------------------------------------------

#[test]
fn retransmit_after_three_duplicate_acks_and_after_sack() {
    let addr = loopback_addr(5003);

    // ---- 3 个重复 ACK 触发快速重传 ----
    let mut conn = Connection::new_initiator(addr, 100, 1000, 100_000.0);
    handshake_initiator(&mut conn, 1000, 1000);
    conn.remote_wnd = 1_000_000;
    conn.enqueue_write(&vec![0u8; 4 * 1400]);
    let sent = conn.poll_transmit(1000);
    assert_eq!(sent.len(), 4);
    assert_eq!(conn.send_window.len(), 4);
    let cwnd_before = conn.cwnd.max_window();

    // 累计 ACK seq=2（确认第一个数据包）。
    let ack2 = make_pkt(PacketType::State, conn.recv_id, 0, 2, &[]);
    conn.handle_packet(&ack2, 1001);
    assert_eq!(conn.send_window.len(), 3);

    // 连续 3 个 ack_nr=2 的重复 ACK。
    let mut retx: Option<Vec<UtpPacket>> = None;
    for i in 0..3 {
        let dup = make_pkt(PacketType::State, conn.recv_id, 0, 2, &[]);
        let out = conn.handle_packet(&dup, 1002 + i);
        if !out.is_empty() {
            retx = Some(out);
        }
    }
    let retx = retx.expect("3 duplicate ACKs must trigger fast retransmit");
    assert_eq!(retx.len(), 1);
    assert_eq!(retx[0].header.seq_nr, 3);
    assert_eq!(conn.send_window[0].seq, 3);
    assert_eq!(conn.send_window[0].send_count, 2);
    assert!(conn.cwnd.max_window() < cwnd_before);

    // ---- SACK：最老未确认包之后有 ≥3 个包被 SACK ----
    let mut conn = Connection::new_initiator(addr, 200, 2000, 100_000.0);
    handshake_initiator(&mut conn, 2000, 2000);
    conn.remote_wnd = 1_000_000;
    conn.enqueue_write(&vec![0u8; 5 * 1400]);
    let sent = conn.poll_transmit(2000);
    assert_eq!(sent.len(), 5);
    let cwnd_before = conn.cwnd.max_window();

    // ack_nr=2 累计确认 seq2；SACK 从 ack_nr+2=4 起标记 4,5,6。
    let mask = build_sack_mask(2, [4u16, 5, 6], 254);
    let mut sack_pkt = make_pkt(PacketType::State, conn.recv_id, 0, 2, &[]);
    sack_pkt
        .extensions
        .push(Extension::SelectiveAck { mask });
    let out = conn.handle_packet(&sack_pkt, 2001);
    let retx_seqs: Vec<u16> = out.iter().map(|p| p.header.seq_nr).collect();
    assert!(
        retx_seqs.contains(&3),
        "SACK must retransmit oldest unacked seq3, got {retx_seqs:?}"
    );
    assert!(conn.cwnd.max_window() < cwnd_before);

    // ---- 重复数据包不重复交付 ----
    let mut rcv = Connection::new_initiator(addr, 300, 3000, 100_000.0);
    handshake_initiator(&mut rcv, 3000, 3000);
    rcv.ack_nr = 0; // 从 seq=1 开始接收
    let d1 = make_pkt(PacketType::Data, rcv.recv_id, 1, 0, b"x");
    rcv.handle_packet(&d1, 3001);
    let d1_dup = make_pkt(PacketType::Data, rcv.recv_id, 1, 0, b"x");
    rcv.handle_packet(&d1_dup, 3002);
    assert_eq!(delivered_vec(&rcv), b"x");
}

// ---------------------------------------------------------------------------
// 用例 4：LEDBAT 低延迟增长、高延迟回落、丢包减半、下限 0
// ---------------------------------------------------------------------------

#[test]
fn congestion_window_grows_on_low_delay_and_halves_on_loss() {
    let mut c = Ledbat::with_initial_window(1000.0, 1400);

    // 低延迟样本：base=1000，our_delay=0，off_target=100ms，窗口增长。
    c.record_delay_sample(1000, 0, 1000);
    let g1 = c.max_window();
    c.record_delay_sample(1000, 1_000_000, 1000);
    assert!(c.max_window() > g1, "low delay must grow cwnd");

    // 高延迟样本（仍在 2 分钟滑动窗口内，base 保持 1000）：窗口回落。
    let g2 = c.max_window();
    c.record_delay_sample(500_000, 2_000_000, 1000);
    assert!(c.our_delay_us() > CCONTROL_TARGET_US as i64);
    assert!(c.max_window() < g2, "high delay must shrink cwnd");

    // 丢包减半。
    let before = c.max_window();
    c.on_packet_loss();
    assert!((c.max_window() - before / 2.0).abs() < 1e-6);

    // 连续丢包按 0.5 衰减，渐近 0 且永不为负（纯乘法不会精确到 0）。
    for _ in 0..60 {
        c.on_packet_loss();
    }
    assert!(c.max_window() >= 0.0);
    assert!(c.max_window() < 1e-9);
}

// ---------------------------------------------------------------------------
// 用例 5：乱序包按序交付
// ---------------------------------------------------------------------------

#[test]
fn out_of_order_packets_are_delivered_in_order() {
    let addr = loopback_addr(5004);
    let mut conn = Connection::new_initiator(addr, 400, 1000, 100_000.0);

    // 对端初始 seq=1 -> 本端 ack_nr=0，期望首个 DATA 为 seq=1。
    let synack = make_pkt(PacketType::State, 400, 1, 1, &[]);
    conn.handle_packet(&synack, 1000);
    assert_eq!(conn.state, ConnState::Connected);
    assert_eq!(conn.ack_nr, 0);

    // seq=2 先到：乱序缓存，不交付。
    let p2 = make_pkt(PacketType::Data, 400, 2, 0, b"BB");
    conn.handle_packet(&p2, 1001);
    assert!(conn.delivered.is_empty());
    assert_eq!(conn.ack_nr, 0);
    assert!(conn.recv_buffer.contains_key(&2));

    // seq=1 到达：交付 AA 并排空缓存中的 BB。
    let p1 = make_pkt(PacketType::Data, 400, 1, 0, b"AA");
    conn.handle_packet(&p1, 1002);
    assert_eq!(conn.ack_nr, 2);
    assert_eq!(delivered_vec(&conn), b"AABB");

    // seq=3 按序到达。
    let p3 = make_pkt(PacketType::Data, 400, 3, 0, b"CC");
    conn.handle_packet(&p3, 1003);
    assert_eq!(conn.ack_nr, 3);
    assert_eq!(delivered_vec(&conn), b"AABBCC");

    // 重复 seq=2 不重复交付。
    let dup = make_pkt(PacketType::Data, 400, 2, 0, b"BB");
    conn.handle_packet(&dup, 1004);
    assert_eq!(delivered_vec(&conn), b"AABBCC");
}

// ---------------------------------------------------------------------------
// 回环传输：两个 UtpSocket 绑定 127.0.0.1:0，echo 数据一致
// ---------------------------------------------------------------------------

async fn echo_server(server: Arc<UtpSocket>) -> io::Result<()> {
    let mut stream = server.accept().await?;
    let mut data = Vec::new();
    stream.read_to_end(&mut data).await?;
    stream.write_all(&data).await?;
    stream.shutdown().await?;
    // 读完对端 FIN 后的剩余字节（通常为空）。
    let mut tail = Vec::new();
    let _ = stream.read_to_end(&mut tail).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_echo_transfer() {
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let server = UtpSocket::bind("127.0.0.1:0").await?;
        let server_addr = server.local_addr();
        let server_task = tokio::spawn(echo_server(server.clone()));

        let client = UtpSocket::bind("127.0.0.1:0").await?;
        let mut stream = client.connect(server_addr).await?;

        let payload: Vec<u8> = (0..64_000u32).map(|i| (i % 251) as u8).collect();
        stream.write_all(&payload).await?;
        stream.shutdown().await?;

        let mut got = Vec::new();
        stream.read_to_end(&mut got).await?;
        assert_eq!(got, payload);

        server_task
            .await
            .map_err(|e| io::Error::other(e))??;
        Ok::<_, io::Error>(())
    })
    .await;

    result
        .expect("loopback echo test timed out after 15s")
        .expect("loopback echo test failed");
}

// ---------------------------------------------------------------------------
// 回环传输 + 注入 10% 丢包：重传/SACK 后数据仍一致
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_transfer_with_loss() {
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let server = UtpSocket::bind("127.0.0.1:0").await?;
        server.set_initial_cwnd_bytes(32 * 1400);
        server.set_drop_permille(100); // 10% 出站丢弃
        let server_addr = server.local_addr();
        let server_task = tokio::spawn(echo_server(server.clone()));

        let client = UtpSocket::bind("127.0.0.1:0").await?;
        client.set_initial_cwnd_bytes(32 * 1400);
        client.set_drop_permille(100);

        let mut stream = client.connect(server_addr).await?;
        let payload: Vec<u8> = (0..8_000u32).map(|i| (i % 251) as u8).collect();
        stream.write_all(&payload).await?;
        stream.shutdown().await?;

        let mut got = Vec::new();
        stream.read_to_end(&mut got).await?;
        assert_eq!(got, payload);

        server_task
            .await
            .map_err(|e| io::Error::other(e))??;
        Ok::<_, io::Error>(())
    })
    .await;

    result
        .expect("lossy loopback test timed out after 15s")
        .expect("lossy loopback test failed");
}
