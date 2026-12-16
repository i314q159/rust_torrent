use super::*;

#[test]
fn handshake_roundtrip() {
    let handshake = Handshake::new([0x11; 20], [0x22; 20]);
    let encoded = handshake.encode();
    assert_eq!(encoded.len(), HANDSHAKE_LEN);
    assert_eq!(encoded[0], 19);
    assert_eq!(&encoded[1..20], PROTOCOL_NAME);
    let decoded = Handshake::decode(&encoded).unwrap();
    assert_eq!(decoded, handshake);
}

#[test]
fn handshake_rejects_invalid_header() {
    let encoded = Handshake::new([1; 20], [2; 20]).encode();
    assert!(matches!(
        Handshake::decode(&encoded[..67]),
        Err(WireError::InvalidHandshake(_))
    ));

    let mut wrong_len = encoded;
    wrong_len[0] = 18;
    assert!(matches!(
        Handshake::decode(&wrong_len),
        Err(WireError::InvalidHandshake(_))
    ));

    let mut wrong_name = Handshake::new([1; 20], [2; 20]).encode();
    wrong_name[1] = b'X';
    assert!(matches!(
        Handshake::decode(&wrong_name),
        Err(WireError::InvalidHandshake(_))
    ));
}

#[test]
fn messages_roundtrip_through_length_prefixed_frames() {
    let messages = vec![
        Message::KeepAlive,
        Message::Choke,
        Message::Unchoke,
        Message::Interested,
        Message::NotInterested,
        Message::Have(7),
        Message::Bitfield(vec![0b1010_0000, 0x01]),
        Message::Request {
            index: 1,
            begin: 16_384,
            length: 16_384,
        },
        Message::Piece {
            index: 2,
            begin: 0,
            data: vec![1, 2, 3],
        },
        Message::Cancel {
            index: 1,
            begin: 0,
            length: 16_384,
        },
        Message::Port(6881),
        Message::Extended {
            id: 1,
            payload: vec![0xde, 0xad, 0xbe, 0xef],
        },
        Message::Unknown {
            id: 21,
            payload: vec![9, 8, 7],
        },
    ];
    for message in messages {
        let encoded = message.encode();
        let len = u32::from_be_bytes(encoded[..4].try_into().unwrap()) as usize;
        assert_eq!(len, encoded.len() - 4);
        let decoded = Message::decode(&encoded[4..]).unwrap();
        assert_eq!(decoded, message);
    }
}

#[test]
fn rejects_malformed_message_lengths() {
    assert!(matches!(
        Message::decode(&[0, 1]),
        Err(WireError::InvalidMessageLength { id: 0, len: 1 })
    ));
    assert!(matches!(
        Message::decode(&[4, 0, 0, 1]),
        Err(WireError::InvalidMessageLength { id: 4, len: 3 })
    ));
    assert!(matches!(
        Message::decode(&[6, 0, 0, 0, 0, 0]),
        Err(WireError::InvalidMessageLength { id: 6, len: 5 })
    ));
    assert!(matches!(
        Message::decode(&[7, 0, 0]),
        Err(WireError::InvalidMessageLength { id: 7, len: 2 })
    ));
    assert!(matches!(
        Message::decode(&[8, 0]),
        Err(WireError::InvalidMessageLength { id: 8, len: 1 })
    ));
    assert!(matches!(
        Message::decode(&[9, 1]),
        Err(WireError::InvalidMessageLength { id: 9, len: 1 })
    ));
    assert!(matches!(
        Message::decode(&[20]),
        Err(WireError::InvalidMessageLength { id: 20, len: 0 })
    ));
}

#[test]
fn rejects_oversized_message_body() {
    let mut body = vec![0u8; MAX_MESSAGE_LEN + 1];
    body[0] = 20;
    assert!(matches!(
        Message::decode(&body),
        Err(WireError::MessageTooLarge(_))
    ));
}

#[test]
fn handshake_flags_set_expected_reserved_bits() {
    // 全能力标志：三个保留位都必须置位。
    let flags = HandshakeFlags {
        extended: true,
        fast: true,
        dht: true,
    };
    let handshake = Handshake::with_flags([0x11; 20], [0x22; 20], flags);
    let encoded = handshake.encode();
    // 保留位在完整握手中从 RESERVED_OFFSET(=20) 开始，需加上偏移再按保留位内索引取值。
    assert_ne!(
        encoded[RESERVED_OFFSET + RESERVED_EXTENDED_INDEX] & RESERVED_EXTENDED_BIT,
        0,
        "BEP 10 extended bit must be set at reserved[5] 0x10"
    );
    assert_ne!(
        encoded[RESERVED_OFFSET + RESERVED_FAST_INDEX] & RESERVED_FAST_BIT,
        0,
        "BEP 6 fast bit must be set at reserved[7] 0x04"
    );
    assert_ne!(
        encoded[RESERVED_OFFSET + RESERVED_DHT_INDEX] & RESERVED_DHT_BIT,
        0,
        "BEP 5 dht bit must be set at reserved[7] 0x01"
    );

    // Handshake::new 保持全 0 保留位（兼容既有测试）。
    let zero = Handshake::new([0x11; 20], [0x22; 20]);
    assert_eq!(zero.reserved, [0u8; 8]);
    assert_eq!(&zero.encode()[20..28], &[0u8; 8]);

    // 编码 -> 解码往返一致，supports_* 与标志一致。
    let decoded = Handshake::decode(&encoded).unwrap();
    assert_eq!(decoded, handshake);
    assert!(decoded.supports_extended());
    assert!(decoded.supports_fast());
    assert!(decoded.supports_dht());

    // Default 全 false；all() 全 true。
    let default_flags = HandshakeFlags::default();
    assert!(!default_flags.extended);
    assert!(!default_flags.fast);
    assert!(!default_flags.dht);
    let none = Handshake::with_flags([0; 20], [0; 20], default_flags);
    assert!(!none.supports_extended());
    assert!(!none.supports_fast());
    assert!(!none.supports_dht());

    let all = HandshakeFlags::all();
    assert!(all.extended && all.fast && all.dht);
    let all_handshake = Handshake::with_flags([0; 20], [0; 20], all);
    assert!(all_handshake.supports_extended());
    assert!(all_handshake.supports_fast());
    assert!(all_handshake.supports_dht());
}

#[test]
fn fast_extension_messages_roundtrip_and_reject_bad_length() {
    let messages = vec![
        Message::HaveAll,
        Message::HaveNone,
        Message::Suggest(7),
        Message::AllowedFast(9),
        Message::Reject {
            index: 1,
            begin: 2,
            length: 3,
        },
    ];
    for message in messages {
        let encoded = message.encode();
        let len = u32::from_be_bytes(encoded[..4].try_into().unwrap()) as usize;
        assert_eq!(len, encoded.len() - 4);
        let decoded = Message::decode(&encoded[4..]).unwrap();
        assert_eq!(decoded, message);
    }

    // Reject 必须是 13 字节 body（id + 12）：这里只有 id + 8 字节 payload。
    assert!(matches!(
        Message::decode(&[0x10, 0, 0, 0, 1, 0, 0, 0, 2]),
        Err(WireError::InvalidMessageLength { id: 0x10, len: 8 })
    ));
    // Suggest 必须是 5 字节 body（id + 4）：这里只有 id + 3 字节 payload。
    assert!(matches!(
        Message::decode(&[0x0D, 0, 0, 0]),
        Err(WireError::InvalidMessageLength { id: 0x0D, len: 3 })
    ));
    // AllowedFast 必须是 5 字节 body：这里 payload 多 1 字节。
    assert!(matches!(
        Message::decode(&[0x11, 0, 0, 0, 0, 0]),
        Err(WireError::InvalidMessageLength { id: 0x11, len: 5 })
    ));
    // HaveAll/HaveNone 不允许携带 payload。
    assert!(matches!(
        Message::decode(&[0x0E, 0x01]),
        Err(WireError::InvalidMessageLength { id: 0x0E, len: 1 })
    ));

    // 未知 op（如 0x1F）仍解码为 Unknown。
    let unknown = Message::decode(&[0x1F, 1, 2, 3]).unwrap();
    assert_eq!(
        unknown,
        Message::Unknown {
            id: 0x1F,
            payload: vec![1, 2, 3]
        }
    );
}

#[test]
fn handshake_v2_roundtrip_uses_80_byte_layout() {
    let v2_hash = [0xCCu8; 32];
    let peer_id = [0x33u8; 20];
    let handshake = Handshake::with_info_hash_v2(v2_hash, peer_id, HandshakeFlags::all())
        .with_v2_upgrade_bit();

    let encoded = handshake.encode_v2().expect("v2 handshake must encode");
    assert_eq!(encoded.len(), HANDSHAKE_LEN_V2);
    assert_eq!(encoded[0], 19);
    assert_eq!(&encoded[1..20], PROTOCOL_NAME);
    // reserved 位于 20..28，且 v2 升级位 reserved[7] 0x10 被置位。
    assert_eq!(&encoded[RESERVED_OFFSET..RESERVED_OFFSET + 8], &handshake.reserved);
    assert_ne!(
        encoded[RESERVED_OFFSET + RESERVED_V2_INDEX] & RESERVED_V2_BIT,
        0,
        "BEP 52 v2 upgrade bit must be set at reserved[7] 0x10"
    );
    // 32 字节 info hash 位于 28..60，20 字节 peer id 位于 60..80。
    assert_eq!(
        &encoded[V2_INFO_HASH_OFFSET..V2_INFO_HASH_OFFSET + INFO_HASH_LEN_V2],
        &v2_hash
    );
    assert_eq!(&encoded[V2_PEER_ID_OFFSET..HANDSHAKE_LEN_V2], &peer_id);

    let decoded = Handshake::decode(&encoded).unwrap();
    assert_eq!(decoded, handshake);
    assert_eq!(decoded.info_hash_v2, Some(v2_hash));
    assert_eq!(decoded.peer_id, peer_id);
    assert!(decoded.supports_v2());
    // 80 字节形态不携带 v1 SHA-1 哈希，info_hash 占位为全 0。
    assert_eq!(decoded.info_hash, [0u8; 20]);
}

#[test]
fn handshake_decode_distinguishes_68_and_80_forms() {
    // 68 字节 v1 形态：info_hash_v2 为 None，info_hash 为 20 字节。
    let v1 = Handshake::new([0x11; 20], [0x22; 20]);
    let v1_bytes = v1.encode();
    assert_eq!(v1_bytes.len(), HANDSHAKE_LEN);
    let decoded_v1 = Handshake::decode(&v1_bytes).unwrap();
    assert_eq!(decoded_v1.info_hash, [0x11; 20]);
    assert_eq!(decoded_v1.info_hash_v2, None);
    assert!(!decoded_v1.supports_v2());

    // 80 字节 v2 形态：info_hash_v2 为 Some，且不会被误判为 v1。
    let v2 = Handshake::with_info_hash_v2([0xDD; 32], [0xEE; 20], HandshakeFlags::default());
    let v2_bytes = v2.encode_v2().unwrap();
    assert_eq!(v2_bytes.len(), HANDSHAKE_LEN_V2);
    let decoded_v2 = Handshake::decode(&v2_bytes).unwrap();
    assert_eq!(decoded_v2.info_hash_v2, Some([0xDD; 32]));
    assert_eq!(decoded_v2.info_hash, [0u8; 20]);
    assert_eq!(decoded_v2.peer_id, [0xEE; 20]);

    // v1 握手不能用 encode_v2 编码（缺少 32 字节哈希）。
    assert!(Handshake::new([0; 20], [0; 20]).encode_v2().is_none());
}

#[test]
fn handshake_hybrid_v1_with_v2_bit_roundtrips() {
    // hybrid 发起方：68 字节 v1 哈希 + reserved[7] 0x10 升级位（BEP 52 Upgrade Path）。
    let handshake = Handshake::with_flags([0xAB; 20], [0xCD; 20], HandshakeFlags::all())
        .with_v2_upgrade_bit();
    let encoded = handshake.encode();
    assert_eq!(encoded.len(), HANDSHAKE_LEN);
    assert_ne!(
        encoded[RESERVED_OFFSET + RESERVED_V2_INDEX] & RESERVED_V2_BIT,
        0
    );
    let decoded = Handshake::decode(&encoded).unwrap();
    assert_eq!(decoded, handshake);
    assert_eq!(decoded.info_hash_v2, None);
    assert!(decoded.supports_v2());
}

#[test]
fn handshake_decode_rejects_length_mismatches_without_panic() {
    let v1 = Handshake::new([1; 20], [2; 20]).encode();
    let v2 = Handshake::with_info_hash_v2([3; 32], [4; 20], HandshakeFlags::default())
        .encode_v2()
        .unwrap();

    // 空输入。
    assert!(matches!(
        Handshake::decode(&[]),
        Err(WireError::InvalidHandshake(_))
    ));

    // 截断的 80 字节（79）与截断的 68 字节（67）。
    assert!(matches!(
        Handshake::decode(&v2[..HANDSHAKE_LEN_V2 - 1]),
        Err(WireError::InvalidHandshake(_))
    ));
    assert!(matches!(
        Handshake::decode(&v1[..HANDSHAKE_LEN - 1]),
        Err(WireError::InvalidHandshake(_))
    ));

    // 多余字节：69 / 81 均不是合法形态。
    let mut too_long_v1 = v1.to_vec();
    too_long_v1.push(0);
    assert!(matches!(
        Handshake::decode(&too_long_v1),
        Err(WireError::InvalidHandshake(_))
    ));
    let mut too_long_v2 = v2.to_vec();
    too_long_v2.push(0);
    assert!(matches!(
        Handshake::decode(&too_long_v2),
        Err(WireError::InvalidHandshake(_))
    ));

    // pstr_len 与总长度不一致：68 字节却声明 pstr_len=20（期望 69/81）。
    let mut bad_pstr_v1 = v1;
    bad_pstr_v1[0] = 20;
    assert!(matches!(
        Handshake::decode(&bad_pstr_v1),
        Err(WireError::InvalidHandshake(_))
    ));

    // 80 字节却声明 pstr_len=18（期望 67/79）。
    let mut bad_pstr_v2 = v2;
    bad_pstr_v2[0] = 18;
    assert!(matches!(
        Handshake::decode(&bad_pstr_v2),
        Err(WireError::InvalidHandshake(_))
    ));

    // 80 字节形态协议名损坏。
    let mut bad_name_v2 = v2;
    bad_name_v2[1] = b'X';
    assert!(matches!(
        Handshake::decode(&bad_name_v2),
        Err(WireError::InvalidHandshake(_))
    ));

    // 合法形态仍可解码（防止上面的变异影响正常路径）。
    assert!(Handshake::decode(&v1).is_ok());
    assert!(Handshake::decode(&v2).is_ok());
}
