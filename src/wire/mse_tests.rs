//! `wire::mse` 的单元测试（M5 Task 4 Step 1）。
//!
//! 覆盖计划要求的四组用例：
//! 1. `dh_shared_secret_matches_both_sides`
//! 2. `rc4_stream_roundtrip_and_resync`
//! 3. `handshake_b_roundtrip_and_bounds`（含 proptest 64 例随机字节不 panic）
//! 4. `detect_prefix_classifies_plain_and_encrypted`

use super::*;
use proptest::prelude::*;
use rc4::consts::U20;
use rc4::{KeyInit, Rc4, StreamCipher};
use sha1::{Digest, Sha1};

// ---------------------------------------------------------------------------
// 1. Diffie-Hellman
// ---------------------------------------------------------------------------

#[test]
fn dh_shared_secret_matches_both_sides() {
    let a = PrivateKey::generate().expect("生成 A 私钥");
    let b = PrivateKey::generate().expect("生成 B 私钥");

    let pa = a.public_key();
    let pb = b.public_key();

    // public_key 长度固定 96 字节，且不是全 0。
    assert_eq!(pa.len(), DH_KEY_LEN);
    assert_eq!(pb.len(), DH_KEY_LEN);
    assert!(pa.iter().any(|&x| x != 0));
    assert!(pb.iter().any(|&x| x != 0));
    // 两次生成的公钥应当不同（CSPRNG 随机性，碰撞概率可忽略）。
    assert_ne!(pa, pb);

    // 双方独立计算出相同的共享密钥。
    let sa = a.shared_secret(&pb).expect("A 计算共享密钥成功");
    let sb = b.shared_secret(&pa).expect("B 计算共享密钥成功");
    assert_eq!(sa, sb);
    assert_eq!(sa.len(), DH_KEY_LEN);
    assert!(sa.iter().any(|&x| x != 0));

    // 非法公钥：全 0（定长切片）。
    let zero = [0u8; DH_KEY_LEN];
    assert!(a.shared_secret(&zero).is_err());
    assert!(parse_public_key(&zero).is_err());

    // 非法公钥：长度不符（切片解析器与 shared_secret_from_slice）。
    assert!(parse_public_key(&[0u8; 10]).is_err());
    assert!(parse_public_key(&[0u8; 95]).is_err());
    assert!(parse_public_key(&[0u8; 97]).is_err());
    assert!(a.shared_secret_from_slice(&[1u8; 5]).is_err());

    // 非法公钥：退化值 1。
    let mut one = [0u8; DH_KEY_LEN];
    one[DH_KEY_LEN - 1] = 1;
    assert!(parse_public_key(&one).is_err());
    assert!(a.shared_secret(&one).is_err());

    // 非法公钥：等于素数 p（超出 [1, p) 范围）。
    assert!(parse_public_key(&DH_PRIME).is_err());

    // 合法公钥可通过校验。
    assert!(parse_public_key(&pa).is_ok());
    assert!(a.shared_secret_from_slice(&pb).is_ok());
}

// ---------------------------------------------------------------------------
// 2. RC4 流、密钥派生与 1024 字节丢弃
// ---------------------------------------------------------------------------

#[test]
fn rc4_stream_roundtrip_and_resync() {
    let key = [0x42u8; 20];
    let plain = b"the quick brown fox jumps over the lazy dog";

    // 同密钥两路流：一路加密、一路解密，可完整还原（双方都丢弃前 1024 字节，
    // 因此密钥流保持同步）。
    let mut enc = Rc4Stream::new(&key);
    let mut buf = plain.to_vec();
    enc.apply(&mut buf);
    assert_ne!(&buf[..], plain);

    let mut dec = Rc4Stream::new(&key);
    dec.apply(&mut buf);
    assert_eq!(&buf[..], plain);

    // 相同密钥的两个独立流产生完全一致的密钥流。
    let mut ks1 = [0u8; 32];
    let mut ks2 = [0u8; 32];
    Rc4Stream::new(&key).apply(&mut ks1);
    Rc4Stream::new(&key).apply(&mut ks2);
    assert_eq!(ks1, ks2);

    // 不同密钥不互通：用 keyA 加密的数据无法用 keyB 正确解密。
    let other_key = [0x43u8; 20];
    let mut ciphertext = plain.to_vec();
    Rc4Stream::new(&key).apply(&mut ciphertext);
    let mut wrong = Rc4Stream::new(&other_key);
    wrong.apply(&mut ciphertext);
    assert_ne!(&ciphertext[..], plain);

    // 密钥派生标签与 SHA1 一次性计算一致。
    let secret = [0x11u8; DH_KEY_LEN];
    let ka = derive_key_a(&secret);
    let kb = derive_key_b(&secret);
    assert_ne!(ka, kb);
    assert_eq!(ka.len(), 20);
    assert_eq!(kb.len(), 20);

    let mut expected_a = [0u8; 20];
    let mut h = Sha1::new();
    h.update(b"keyA");
    h.update(&secret);
    expected_a.copy_from_slice(h.finalize().as_ref());
    assert_eq!(ka, expected_a);

    let mut expected_b = [0u8; 20];
    let mut h = Sha1::new();
    h.update(b"keyB");
    h.update(&secret);
    expected_b.copy_from_slice(h.finalize().as_ref());
    assert_eq!(kb, expected_b);

    // 丢弃前 1024 字节规则：用 rc4 crate 作为独立参考实现做预言机。
    // 参考流先丢弃 1024 字节，再取 32 字节密钥流，应与本模块一致。
    let mut oracle = Rc4::<U20>::new_from_slice(&key).unwrap();
    let mut dropped = [0u8; RC4_DISCARD_BYTES];
    oracle.apply_keystream(&mut dropped);
    let mut reference = [0u8; 32];
    oracle.apply_keystream(&mut reference);

    let mut mine = [0u8; 32];
    Rc4Stream::new(&key).apply(&mut mine);
    assert_eq!(mine, reference, "Rc4Stream 应与丢弃 1024 字节后的参考 RC4 一致");

    // 未丢弃的原始 RC4 前 32 字节应与丢弃后的不同，证明丢弃确实生效。
    let mut raw_oracle = Rc4::<U20>::new_from_slice(&key).unwrap();
    let mut raw = [0u8; 32];
    raw_oracle.apply_keystream(&mut raw);
    assert_ne!(mine, raw, "丢弃 1024 字节后密钥流不应等于原始前 32 字节");
}

// ---------------------------------------------------------------------------
// 3. 握手 B 往返与边界
// ---------------------------------------------------------------------------

#[test]
fn handshake_b_roundtrip_and_bounds() {
    let pk = [0xABu8; DH_KEY_LEN];

    // ---- 合法 B 消息往返 ----
    let pad_b = vec![0x11u8; 10];
    let pad_d = vec![0x22u8; 20];
    let bytes = encode_b(
        &pk,
        &pad_b,
        &VC_RC4,
        CryptoProvide::RC4,
        &pad_d,
    );
    let expected_len = DH_KEY_LEN + 10 + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN + 20;
    assert_eq!(bytes.len(), expected_len);

    let parsed = decode_b(&bytes).expect("合法 B 消息应解析成功");
    assert_eq!(parsed.pad_b, pad_b);
    assert_eq!(parsed.vc, VC_RC4);
    assert_eq!(parsed.crypto_select, CryptoMethod::Rc4 as u32);
    assert_eq!(parsed.pad_c, pad_d);

    // ---- 合法 A 消息经流式解析器逐字节喂入 ----
    let pad_a = vec![0x33u8; 40];
    let pad_c = vec![0x99u8; 12];
    let a_msg = encode_a(
        &pk,
        &pad_a,
        &VC_PLAINTEXT,
        CryptoProvide::ALL,
        &pad_c,
    );
    let a_len = DH_KEY_LEN + 40 + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN + 12;
    assert_eq!(a_msg.len(), a_len);

    let mut reader = HandshakeReader::new();
    let mut completed = None;
    for (i, &byte) in a_msg.iter().enumerate() {
        match reader.feed(std::slice::from_ref(&byte)).expect("feed 不应报错") {
            Some(p) => {
                assert_eq!(i + 1, a_msg.len(), "应在最后一个字节完成");
                completed = Some(p);
                break;
            }
            None => {}
        }
    }
    let a_parsed = completed.expect("逐字节喂入后应完成解析");
    assert_eq!(a_parsed.public_key, pk);
    assert_eq!(a_parsed.pad, pad_a);
    assert_eq!(a_parsed.vc, VC_PLAINTEXT);
    assert_eq!(a_parsed.crypto, CryptoProvide::ALL.bits());
    assert_eq!(a_parsed.payload, pad_c);
    assert_eq!(a_parsed.consumed, a_msg.len());

    // ---- 解析器保留握手之后的 leftover（加密 payload）----
    let mut with_tail = a_msg.clone();
    let tail = vec![0x55u8; 50];
    with_tail.extend_from_slice(&tail);
    let mut reader2 = HandshakeReader::new();
    let p2 = reader2
        .feed(&with_tail)
        .expect("feed 不应报错")
        .expect("应一次完成");
    assert_eq!(p2.consumed, a_msg.len());
    assert_eq!(reader2.leftover(), tail.as_slice());

    // ---- 边界：len 声明超限（600 > 512）----
    let mut over_len = Vec::new();
    over_len.extend_from_slice(&pk);
    over_len.extend_from_slice(&VC_RC4);
    over_len.extend_from_slice(&(CryptoMethod::Rc4 as u32).to_be_bytes());
    over_len.extend_from_slice(&600u16.to_be_bytes());
    assert!(decode_b(&over_len).is_err(), "len 声明超过 512 应报错");

    // ---- 边界：VC 缺失（整个窗口都是 0xAA，无任何已知 VC）----
    let no_vc = vec![0xAAu8; DH_KEY_LEN + MAX_PAD + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN];
    assert!(decode_b(&no_vc).is_err(), "VC 缺失应报错");

    // ---- 边界：填充 > 512（VC 位于 600 字节填充之后，超出扫描窗口）----
    let mut big_pad = Vec::new();
    big_pad.extend_from_slice(&pk);
    big_pad.extend(vec![0x55u8; 600]);
    big_pad.extend_from_slice(&VC_RC4);
    big_pad.extend_from_slice(&(CryptoMethod::Rc4 as u32).to_be_bytes());
    big_pad.extend_from_slice(&0u16.to_be_bytes());
    assert!(decode_b(&big_pad).is_err(), "填充超过 512 应报错");

    // ---- 边界：总长超限（超过 MAX_HANDSHAKE_LEN）----
    let too_long = vec![0u8; MAX_HANDSHAKE_LEN + 1];
    assert!(decode_b(&too_long).is_err(), "总长超过上限应报错");

    // ---- 边界：过短 / 空输入 ----
    assert!(decode_b(&[]).is_err());
    assert!(decode_b(&[0u8; 50]).is_err());
    assert!(decode_b(&[0u8; MIN_HANDSHAKE_LEN - 1]).is_err());

    // ---- 边界：非法 crypto 掩码（未知位 0x04）----
    let mut bad_crypto = Vec::new();
    bad_crypto.extend_from_slice(&pk);
    bad_crypto.extend_from_slice(&VC_RC4);
    bad_crypto.extend_from_slice(&0x04u32.to_be_bytes());
    bad_crypto.extend_from_slice(&0u16.to_be_bytes());
    assert!(decode_b(&bad_crypto).is_err(), "非法 crypto 掩码应报错");

    // ---- 边界：声明 len 超过剩余可读字节（半包）----
    let mut half = Vec::new();
    half.extend_from_slice(&pk);
    half.extend_from_slice(&VC_RC4);
    half.extend_from_slice(&(CryptoMethod::Rc4 as u32).to_be_bytes());
    half.extend_from_slice(&100u16.to_be_bytes());
    // 只给 10 字节填充，而声明 100。
    half.extend_from_slice(&[0u8; 10]);
    assert!(decode_b(&half).is_err(), "len 超过剩余可读字节应报错");

    // ---- 流式解析器对超长垃圾输入不 panic 且报错 ----
    let mut reader3 = HandshakeReader::new();
    let garbage = vec![0xABu8; MAX_HANDSHAKE_LEN + 100];
    let result = reader3.feed(&garbage);
    assert!(result.is_err(), "超长无 VC 垃圾应返回错误");
}

#[test]
fn handshake_reader_incremental_chunks() {
    // 分块（每块 7 字节）喂入，验证增量状态机在任意切分下都能完成。
    let pk = [0x77u8; DH_KEY_LEN];
    let msg = encode_a(
        &pk,
        &vec![0x33u8; 25],
        &VC_PLAINTEXT,
        CryptoProvide::PLAINTEXT,
        &vec![0x99u8; 7],
    );

    for chunk_size in [1usize, 3, 7, 16, 64] {
        let mut reader = HandshakeReader::new();
        let mut got = None;
        for chunk in msg.chunks(chunk_size) {
            if let Some(p) = reader.feed(chunk).expect("feed 不应报错") {
                got = Some(p);
                break;
            }
        }
        let p = got.expect("分块喂入后应完成");
        assert_eq!(p.public_key, pk);
        assert_eq!(p.pad.len(), 25);
        assert_eq!(p.payload.len(), 7);
        assert_eq!(p.consumed, msg.len());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_random_bytes_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..=2000)
    ) {
        // decode_b 对任意随机字节都不得 panic。
        let _ = decode_b(&bytes);

        // HandshakeReader 一次性喂入。
        let mut r1 = HandshakeReader::new();
        let _ = r1.feed(&bytes);

        // HandshakeReader 分块喂入（固定 13 字节块）。
        let mut r2 = HandshakeReader::new();
        for chunk in bytes.chunks(13) {
            let _ = r2.feed(chunk);
        }

        // detect_prefix 对任意 20 字节都不得 panic。
        if bytes.len() >= 20 {
            let mut prefix = [0u8; 20];
            prefix.copy_from_slice(&bytes[..20]);
            let _ = detect_prefix(&prefix);
        }
    }
}

// ---------------------------------------------------------------------------
// 4. 前缀检测
// ---------------------------------------------------------------------------

#[test]
fn detect_prefix_classifies_plain_and_encrypted() {
    // 明文 BitTorrent 握手前缀（用既有 wire::Handshake 编码生成，保证一致）。
    let hs = crate::wire::Handshake::new([1u8; 20], [2u8; 20]);
    let encoded = hs.encode();
    let mut plain_prefix = [0u8; 20];
    plain_prefix.copy_from_slice(&encoded[..20]);
    assert_eq!(detect_prefix(&plain_prefix), HandshakeKind::BitTorrent);

    // 直接构造的标准前缀同样识别为明文。
    let mut expected = [0u8; 20];
    expected[0] = 19;
    expected[1..20].copy_from_slice(crate::wire::PROTOCOL_NAME);
    assert_eq!(detect_prefix(&expected), HandshakeKind::BitTorrent);

    // 首字节不是 19 → 加密（MSE 公钥首字节随机，绝大多数情况落入此类）。
    let mut encrypted_prefix = [0u8; 20];
    encrypted_prefix[0] = 0xAB;
    for (i, byte) in encrypted_prefix.iter_mut().enumerate().skip(1) {
        *byte = (i as u8).wrapping_mul(7).wrapping_add(3);
    }
    assert_eq!(detect_prefix(&encrypted_prefix), HandshakeKind::Encrypted);

    // 真实生成的 MSE 公钥前缀绝不能被误判为明文。
    let pk = PrivateKey::generate().expect("生成私钥").public_key();
    let mut pk_prefix = [0u8; 20];
    pk_prefix.copy_from_slice(&pk[..20]);
    let kind = detect_prefix(&pk_prefix);
    assert!(
        matches!(kind, HandshakeKind::Encrypted | HandshakeKind::Unknown),
        "真实公钥前缀不应判为 BitTorrent，实际 {kind:?}"
    );

    // 歧义：首字节为 19 但协议名不匹配 → Unknown。
    let mut ambiguous = [0u8; 20];
    ambiguous[0] = 19;
    assert_eq!(detect_prefix(&ambiguous), HandshakeKind::Unknown);

    // 首字节为 19 且协议名正确（即使其余字节不同）仍判明文（前 20 字节已完整匹配）。
    let mut exact = [0u8; 20];
    exact[0] = 19;
    exact[1..20].copy_from_slice(crate::wire::PROTOCOL_NAME);
    assert_eq!(detect_prefix(&exact), HandshakeKind::BitTorrent);
}

// ---------------------------------------------------------------------------
// crypto 位掩码辅助测试
// ---------------------------------------------------------------------------

#[test]
fn crypto_provide_mask_contains_methods() {
    assert!(CryptoProvide::PLAINTEXT.contains(CryptoMethod::Plaintext));
    assert!(!CryptoProvide::PLAINTEXT.contains(CryptoMethod::Rc4));
    assert!(CryptoProvide::RC4.contains(CryptoMethod::Rc4));
    assert!(!CryptoProvide::RC4.contains(CryptoMethod::Plaintext));
    assert!(CryptoProvide::ALL.contains(CryptoMethod::Plaintext));
    assert!(CryptoProvide::ALL.contains(CryptoMethod::Rc4));
    assert!(!CryptoProvide::NONE.contains(CryptoMethod::Plaintext));
    assert!(CryptoProvide::ALL.is_valid_mask());
    assert!(!CryptoProvide::new(0x04).is_valid_mask());
    assert_eq!(CryptoMethod::from_bits(0x01), Some(CryptoMethod::Plaintext));
    assert_eq!(CryptoMethod::from_bits(0x02), Some(CryptoMethod::Rc4));
    assert_eq!(CryptoMethod::from_bits(0x00), None);
    assert_eq!(CryptoMethod::from_bits(0x04), None);

    let mut mask = CryptoProvide::NONE;
    mask.insert(CryptoMethod::Rc4);
    assert_eq!(mask.bits(), 0x02);
}
