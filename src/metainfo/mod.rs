//! `.torrent` 元信息、magnet URI 与 info hash 解析。
//!
//! 本模块不依赖 tokio，可直接同步调用。

mod magnet;
mod path;
mod torrent;

pub mod create;

#[cfg(test)]
mod tests;

pub use create::{
    CreateOptions, TorrentVersion, created_info_hashes, create_torrent, suggest_piece_length,
};
pub use magnet::MagnetLink;
pub use path::validate_path_component;
pub use torrent::{V2_BLOCK_SIZE, derive_v2_piece_length, FileEntry, TorrentMeta};

use std::fmt;

use crate::bencode::BencodeError;

/// `.torrent` 字节数硬上限（10 MiB）。
///
/// 该上限在 `TorrentMeta::from_bytes` 解析入口统一强制，覆盖本地文件读取、
/// 持久化重载与远端下载等所有解析调用方；`session::client` 的文件读取与
/// HTTP 抓取复用同一常量，避免两份上限拷贝漂移。
pub const MAX_TORRENT_BYTES: usize = 10 * 1024 * 1024;

/// BitTorrent v1 info hash（20 字节 SHA-1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InfoHash(pub [u8; 20]);

impl InfoHash {
    /// 从 40 位十六进制字符串解析（大小写不敏感）。
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 40 || !s.is_ascii() {
            return None;
        }
        let bytes = hex::decode(s).ok()?;
        let arr: [u8; 20] = bytes.try_into().ok()?;
        Some(InfoHash(arr))
    }

    /// 小写十六进制表示。
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Display for InfoHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// BitTorrent v2 info hash（32 字节 SHA-256，BEP 52）。
///
/// 与 v1 [`InfoHash`] 分开定义以控制破坏面：v1 类型保持 20 字节不变。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InfoHashV2(pub [u8; 32]);

impl InfoHashV2 {
    /// 从 64 位十六进制字符串解析（大小写不敏感）。
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 64 || !s.is_ascii() {
            return None;
        }
        let bytes = hex::decode(s).ok()?;
        let arr: [u8; 32] = bytes.try_into().ok()?;
        Some(InfoHashV2(arr))
    }

    /// 小写十六进制表示。
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Display for InfoHashV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// metainfo 解析错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetainfoError {
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("missing field: {0}")]
    MissingField(&'static str),
    #[error("invalid field {field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}
