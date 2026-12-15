//! Bencode 编解码。
//!
//! 本模块不依赖 tokio，可直接同步调用。

mod decode;
mod encode;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

pub use decode::{decode, decode_prefix, raw_dict_value};
pub use encode::encode;

/// bencode 解析的嵌套深度上限。
pub const MAX_DEPTH: usize = 64;

/// 任意 bencode 值。字典使用 `BTreeMap`，编码时键按字节序排序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Dict(BTreeMap<Vec<u8>, Value>),
}

impl Value {
    /// 若为整数则返回值。
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// 若为字节串则返回切片。
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// 若为列表则返回元素切片。
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// 若为字典则返回映射引用。
    pub fn as_dict(&self) -> Option<&BTreeMap<Vec<u8>, Value>> {
        match self {
            Value::Dict(map) => Some(map),
            _ => None,
        }
    }
}

/// bencode 编解码错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BencodeError {
    #[error("unexpected end of input at offset {0}")]
    UnexpectedEof(usize),
    #[error("invalid bencode at offset {0}: {1}")]
    Invalid(usize, &'static str),
    #[error("nesting depth exceeds {limit} at offset {offset}")]
    DepthLimit { offset: usize, limit: usize },
    #[error("duplicate dictionary key at offset {0}")]
    DuplicateKey(usize),
    #[error("trailing data after value at offset {0}")]
    TrailingData(usize),
}
