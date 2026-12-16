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
