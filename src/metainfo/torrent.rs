use std::collections::{BTreeMap, BTreeSet};

use sha1::{Digest, Sha1};

use super::{InfoHash, MAX_TORRENT_BYTES, MetainfoError, validate_path_component};
use crate::bencode::{Value, decode, raw_dict_value};

/// 分片长度上限（32 MiB）。
const MAX_PIECE_LENGTH: u32 = 32 * 1024 * 1024;

/// `.torrent` 中的单个文件条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// 相对路径组件（已通过路径校验）。
    pub path: Vec<String>,
    /// 文件长度（字节）。
    pub length: u64,
    /// 在 torrent 字节流中的起始偏移。
    pub offset: u64,
}

impl FileEntry {
    /// 用于显示的相对路径（以 `/` 连接）。
    pub fn display_path(&self) -> String {
        self.path.join("/")
    }
}

/// 解析后的 `.torrent` 元信息（BitTorrent v1；hybrid 种子按 v1 解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentMeta {
    pub info_hash: InfoHash,
    pub name: String,
    /// 单文件种子（info 含 `length`）为 `true`；多文件 `files` 布局为 `false`。
    /// 由解析入口按 info 实际字段置位，供存储层决定是否拼接 `name` 目录。
    pub single_file: bool,
    pub piece_length: u32,
    pub pieces: Vec<[u8; 20]>,
    pub files: Vec<FileEntry>,
    pub total_length: u64,
    pub trackers: Vec<String>,
    pub private: bool,
    /// 原始 `.torrent` 字节（持久化重载时保持 info hash 不变）。
    pub raw_bytes: Vec<u8>,
}

impl TorrentMeta {
    /// 解析 `.torrent` 字节；当前只支持 BitTorrent v1。
    pub fn from_bytes(data: &[u8]) -> Result<Self, MetainfoError> {
        // 入口先做长度硬上限校验：超大输入不得进入 bencode 解码，避免广度无界
        // 解码造成内存放大。本地文件、持久化重载与远端下载共用此上限
        // （见 `metainfo::MAX_TORRENT_BYTES`）。
        if data.len() > MAX_TORRENT_BYTES {
            return Err(invalid(
                "torrent",
                format!(
                    "torrent size {} exceeds maximum of {MAX_TORRENT_BYTES} bytes",
                    data.len()
                ),
            ));
        }
        let root = decode(data)?;
        let root_dict = root
            .as_dict()
            .ok_or_else(|| invalid("root", "top-level value must be a dictionary"))?;

        let info = root_dict
            .get(b"info".as_slice())
            .ok_or(MetainfoError::MissingField("info"))?;
        let info_dict = info
            .as_dict()
            .ok_or_else(|| invalid("info", "must be a dictionary"))?;

        if !info_dict.contains_key(b"pieces".as_slice())
            && info_dict.contains_key(b"meta version".as_slice())
        {
            return Err(MetainfoError::Unsupported("BitTorrent v2-only torrents"));
        }

        let raw_info = raw_dict_value(data, b"info")?
            .ok_or(MetainfoError::MissingField("info"))?;
        let digest = Sha1::digest(raw_info);
        let mut hash = [0u8; 20];
        hash.copy_from_slice(digest.as_slice());
        let info_hash = InfoHash(hash);

        let name_value = info_dict
            .get(b"name".as_slice())
            .ok_or(MetainfoError::MissingField("info.name"))?;
        let name = string_value(name_value, "info.name")?;
        validate_path_component(name).map_err(|reason| invalid("info.name", reason))?;

        let piece_length_int = info_dict
            .get(b"piece length".as_slice())
            .and_then(Value::as_int)
            .ok_or(MetainfoError::MissingField("info.piece length"))?;
        if piece_length_int <= 0 || piece_length_int > i64::from(MAX_PIECE_LENGTH) {
            return Err(invalid("info.piece length", "out of range"));
        }
        let piece_length = u32::try_from(piece_length_int)
            .map_err(|_| invalid("info.piece length", "out of range"))?;
        if !piece_length.is_power_of_two() {
            return Err(invalid("info.piece length", "must be a power of two"));
        }

        let pieces_bytes = info_dict
            .get(b"pieces".as_slice())
            .and_then(Value::as_bytes)
            .ok_or(MetainfoError::MissingField("info.pieces"))?;
        if pieces_bytes.is_empty() || pieces_bytes.len() % 20 != 0 {
            return Err(invalid(
                "info.pieces",
                "length must be a positive multiple of 20",
            ));
        }
        let mut pieces = Vec::with_capacity(pieces_bytes.len() / 20);
        for chunk in pieces_bytes.chunks_exact(20) {
            let mut piece_hash = [0u8; 20];
            piece_hash.copy_from_slice(chunk);
            pieces.push(piece_hash);
        }

        // single_file 由 info 实际使用的字段决定：`length` 单文件布局，`files` 多文件布局。
        // 不能用“文件数为 1 且路径分量等于 name”启发式判断——合法多文件种子可能只有
        // 一个文件且其单分量路径与根目录同名（此时仍需保留 name 目录层）。
        let (files, total_length, single_file) = match (
            info_dict.get(b"length".as_slice()),
            info_dict.get(b"files".as_slice()),
        ) {
            (Some(length_value), None) => {
                let length = non_negative_u64(length_value, "info.length")?;
                let files = vec![FileEntry {
                    path: vec![name.to_owned()],
                    length,
                    offset: 0,
                }];
                (files, length, true)
            }
            (None, Some(files_value)) => {
                let (files, total_length) = parse_files(files_value)?;
                (files, total_length, false)
            }
            (Some(_), Some(_)) => {
                return Err(invalid("info", "both length and files present"));
            }
            (None, None) => {
                return Err(MetainfoError::MissingField("info.length or info.files"));
            }
        };

        if total_length == 0 {
            return Err(invalid("info", "torrent has zero total length"));
        }
        let expected_pieces = total_length.div_ceil(u64::from(piece_length));
        if expected_pieces != pieces.len() as u64 {
            return Err(invalid(
                "info.pieces",
                "piece count does not match total length",
            ));
        }

        let trackers = parse_trackers(root_dict)?;
        let private = matches!(info_dict.get(b"private".as_slice()), Some(Value::Int(1)));

        Ok(TorrentMeta {
            info_hash,
            name: name.to_owned(),
            single_file,
            piece_length,
            pieces,
            files,
            total_length,
            trackers,
            private,
            raw_bytes: data.to_vec(),
        })
    }
}

fn parse_files(value: &Value) -> Result<(Vec<FileEntry>, u64), MetainfoError> {
    let list = value
        .as_list()
        .ok_or_else(|| invalid("info.files", "must be a list"))?;
    if list.is_empty() {
        return Err(invalid("info.files", "must not be empty"));
    }
    let mut files = Vec::with_capacity(list.len());
    let mut offset: u64 = 0;
    for entry in list {
        let dict = entry
            .as_dict()
            .ok_or_else(|| invalid("info.files", "file entry must be a dictionary"))?;
        let length_value = dict
            .get(b"length".as_slice())
            .ok_or(MetainfoError::MissingField("info.files[].length"))?;
        let length = non_negative_u64(length_value, "info.files[].length")?;
        let path_value = dict
            .get(b"path".as_slice())
            .ok_or(MetainfoError::MissingField("info.files[].path"))?;
        let path_list = path_value
            .as_list()
            .ok_or_else(|| invalid("info.files[].path", "must be a list"))?;
        if path_list.is_empty() {
            return Err(invalid("info.files[].path", "must not be empty"));
        }
        let mut components = Vec::with_capacity(path_list.len());
        for component_value in path_list {
            let component = component_value
                .as_bytes()
                .ok_or_else(|| invalid("info.files[].path", "component must be a string"))?;
            let component_str = std::str::from_utf8(component)
                .map_err(|_| invalid("info.files[].path", "component is not valid UTF-8"))?;
            validate_path_component(component_str)
                .map_err(|reason| invalid("info.files[].path", reason))?;
            components.push(component_str.to_owned());
        }
        files.push(FileEntry {
            path: components,
            length,
            offset,
        });
        offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("info.files", "total length overflow"))?;
    }
    Ok((files, offset))
}

fn parse_trackers(root: &BTreeMap<Vec<u8>, Value>) -> Result<Vec<String>, MetainfoError> {
    let mut trackers = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(announce) = root.get(b"announce".as_slice()) {
        let bytes = announce
            .as_bytes()
            .ok_or_else(|| invalid("announce", "must be a string"))?;
        push_tracker(bytes, &mut trackers, &mut seen)?;
    }
    if let Some(list) = root.get(b"announce-list".as_slice()) {
        let tiers = list
            .as_list()
            .ok_or_else(|| invalid("announce-list", "must be a list"))?;
        for tier in tiers {
            let tier_list = tier
                .as_list()
                .ok_or_else(|| invalid("announce-list", "tier must be a list"))?;
            for url in tier_list {
                let bytes = url
                    .as_bytes()
                    .ok_or_else(|| invalid("announce-list", "tracker must be a string"))?;
                push_tracker(bytes, &mut trackers, &mut seen)?;
            }
        }
    }
    Ok(trackers)
}

fn push_tracker(
    raw: &[u8],
    trackers: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), MetainfoError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| invalid("announce", "tracker URL is not valid UTF-8"))?
        .trim();
    if !text.is_empty() && seen.insert(text.to_owned()) {
        trackers.push(text.to_owned());
    }
    Ok(())
}

fn string_value<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, MetainfoError> {
    let bytes = value
        .as_bytes()
        .ok_or_else(|| invalid(field, "must be a string"))?;
    std::str::from_utf8(bytes).map_err(|_| invalid(field, "not valid UTF-8"))
}

fn non_negative_u64(value: &Value, field: &'static str) -> Result<u64, MetainfoError> {
    let number = value
        .as_int()
        .ok_or_else(|| invalid(field, "must be an integer"))?;
    if number < 0 {
        return Err(invalid(field, "must be non-negative"));
    }
    Ok(number as u64)
}

fn invalid(field: &'static str, reason: impl Into<String>) -> MetainfoError {
    MetainfoError::InvalidField {
        field,
        reason: reason.into(),
    }
}
