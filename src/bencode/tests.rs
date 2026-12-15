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
