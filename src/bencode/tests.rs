use std::collections::BTreeMap;

use super::*;

#[test]
fn encodes_ints_and_bytes() {
    assert_eq!(encode(&Value::Int(42)), b"i42e");
    assert_eq!(encode(&Value::Int(-7)), b"i-7e");
    assert_eq!(encode(&Value::Bytes(b"spam".to_vec())), b"4:spam");
    assert_eq!(encode(&Value::Bytes(Vec::new())), b"0:");
}

#[test]
fn encodes_lists() {
    let list = Value::List(vec![
        Value::Int(1),
        Value::Bytes(b"a".to_vec()),
        Value::List(vec![]),
    ]);
    assert_eq!(encode(&list), b"li1e1:alee");
}

#[test]
fn encodes_dict_with_sorted_keys() {
    let mut map = BTreeMap::new();
    map.insert(b"foo".to_vec(), Value::Int(1));
    map.insert(b"bar".to_vec(), Value::Bytes(b"x".to_vec()));
    assert_eq!(encode(&Value::Dict(map)), b"d3:bar1:x3:fooi1ee");
}

#[test]
fn value_accessors_return_expected_types() {
    let mut map = BTreeMap::new();
    map.insert(b"k".to_vec(), Value::Int(5));
    let dict = Value::Dict(map);
    assert_eq!(
        dict.as_dict()
            .and_then(|m| m.get(b"k".as_slice()))
            .and_then(Value::as_int),
        Some(5)
    );
    assert_eq!(Value::Bytes(b"xy".to_vec()).as_bytes(), Some(&b"xy"[..]));
    assert!(Value::List(vec![]).as_list().unwrap().is_empty());
    assert_eq!(Value::Int(1).as_bytes(), None);
}

#[test]
fn decodes_ints() {
    assert_eq!(decode(b"i0e").unwrap(), Value::Int(0));
    assert_eq!(decode(b"i42e").unwrap(), Value::Int(42));
    assert_eq!(decode(b"i-7e").unwrap(), Value::Int(-7));
    assert_eq!(
        decode(b"i-9223372036854775808e").unwrap(),
        Value::Int(i64::MIN)
    );
    assert_eq!(
        decode(b"i9223372036854775807e").unwrap(),
        Value::Int(i64::MAX)
    );
}

#[test]
fn rejects_invalid_ints() {
    for input in [
        &b"ie"[..],
        &b"i03e"[..],
        &b"i-0e"[..],
        &b"i-03e"[..],
        &b"i+1e"[..],
        &b"i 1e"[..],
        &b"i1xe"[..],
        &b"i9223372036854775808e"[..],
        &b"i"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}

#[test]
fn decodes_byte_strings() {
    assert_eq!(decode(b"4:spam").unwrap(), Value::Bytes(b"spam".to_vec()));
    assert_eq!(decode(b"0:").unwrap(), Value::Bytes(Vec::new()));
    assert_eq!(
        decode(b"3:\x00\xff\x01").unwrap(),
        Value::Bytes(vec![0, 0xff, 1])
    );
}

#[test]
fn rejects_bad_byte_strings() {
    for input in [
        &b"4:spa"[..],
        &b"-1:a"[..],
        &b"01:a"[..],
        &b"00:a"[..],
        &b":a"[..],
        &b"3a"[..],
        &b"18446744073709551616:a"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}

#[test]
fn decodes_containers_and_dicts() {
    let input = b"d3:bar4:spam3:foo1:z4:listli1ei-2e1:xee";
    let mut expected = BTreeMap::new();
    expected.insert(b"bar".to_vec(), Value::Bytes(b"spam".to_vec()));
    expected.insert(b"foo".to_vec(), Value::Bytes(b"z".to_vec()));
    expected.insert(
        b"list".to_vec(),
        Value::List(vec![
            Value::Int(1),
            Value::Int(-2),
            Value::Bytes(b"x".to_vec()),
        ]),
    );
    assert_eq!(decode(input).unwrap(), Value::Dict(expected));
}

#[test]
fn decodes_unsorted_dict_keys() {
    assert_eq!(
        decode(b"d1:bi1e1:ai2ee").unwrap(),
        decode(b"d1:ai2e1:bi1ee").unwrap()
    );
}

#[test]
fn rejects_duplicate_dict_key() {
    assert_eq!(
        decode(b"d1:ai1e1:ai2ee"),
        Err(BencodeError::DuplicateKey(7))
    );
}

#[test]
fn rejects_trailing_data() {
    assert_eq!(decode(b"i1ei2e"), Err(BencodeError::TrailingData(3)));
}

#[test]
fn enforces_depth_limit() {
    let mut ok = vec![b'l'; MAX_DEPTH];
    ok.extend_from_slice(b"i1e");
    ok.extend(std::iter::repeat_n(b'e', MAX_DEPTH));
    assert!(decode(&ok).is_ok());

    let mut too_deep = vec![b'l'; MAX_DEPTH + 1];
    too_deep.extend_from_slice(b"i1e");
    too_deep.extend(std::iter::repeat_n(b'e', MAX_DEPTH + 1));
    assert!(matches!(
        decode(&too_deep),
        Err(BencodeError::DepthLimit {
            limit: MAX_DEPTH,
            ..
        })
    ));
}

#[test]
fn rejects_malformed_structure() {
    for input in [
        &b""[..],
        &b"l"[..],
        &b"d"[..],
        &b"d1:ae"[..],
        &b"d1:ai1e"[..],
        &b"x"[..],
        &b"l1:a"[..],
        &b"d1:a"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}

use proptest::prelude::*;

#[test]
fn raw_dict_value_returns_exact_slice() {
    let input = b"d4:infod1:ai1eee";
    assert_eq!(
        raw_dict_value(input, b"info").unwrap(),
        Some(&b"d1:ai1ee"[..])
    );
    assert_eq!(raw_dict_value(input, b"missing").unwrap(), None);
}

#[test]
fn raw_dict_value_rejects_bad_input() {
    assert!(matches!(
        raw_dict_value(b"li1ee", b"info"),
        Err(BencodeError::Invalid(0, _))
    ));
    assert!(matches!(
        raw_dict_value(b"d3:fooi1e", b"info"),
        Err(BencodeError::UnexpectedEof(_))
    ));
    assert!(matches!(
        raw_dict_value(b"d1:ai1e1:ai2ee", b"a"),
        Err(BencodeError::DuplicateKey(_))
    ));
    assert!(matches!(
        raw_dict_value(b"d3:fooi1ee!", b"info"),
        Err(BencodeError::TrailingData(_))
    ));
}

fn value_strategy() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        proptest::arbitrary::any::<i64>().prop_map(Value::Int),
        proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..16)
            .prop_map(Value::Bytes),
    ];
    leaf.prop_recursive(4, 64, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::List),
            proptest::collection::btree_map(
                proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..8),
                inner,
                0..6,
            )
            .prop_map(Value::Dict),
        ]
    })
}

proptest! {
    #[test]
    fn roundtrips_arbitrary_values(value in value_strategy()) {
        let encoded = encode(&value);
        prop_assert_eq!(decode(&encoded).unwrap(), value);
    }

    #[test]
    fn decode_never_panics(
        bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..64)
    ) {
        let _ = decode(&bytes);
        let _ = raw_dict_value(&bytes, b"info");
    }
}

#[test]
fn decode_prefix_stops_before_trailing_data() {
    let (value, consumed) = super::decode_prefix(b"d1:ai1eetrailing").unwrap();
    let mut map = BTreeMap::new();
    map.insert(b"a".to_vec(), Value::Int(1));
    assert_eq!(value, Value::Dict(map));
    assert_eq!(consumed, 8);
    assert!(super::decode_prefix(b"i1").is_err());
}
