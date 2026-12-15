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
