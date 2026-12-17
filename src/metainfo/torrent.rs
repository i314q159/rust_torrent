use std::collections::{BTreeMap, BTreeSet};

use sha1::{Digest, Sha1};
use sha2::Sha256;

use super::{
    InfoHash, InfoHashV2, MAX_TORRENT_BYTES, MetainfoError, validate_path_component,
};
use crate::bencode::{Value, decode, raw_dict_value};

/// 分片长度上限（32 MiB）。
const MAX_PIECE_LENGTH: u32 = 32 * 1024 * 1024;

/// BEP 19/17：单条 web seed URL 字节上限（2048 字节）。
const MAX_WEB_SEED_URL_BYTES: usize = 2048;

/// BEP 19/17：web seed 条目数量上限（64 条）。
const MAX_WEB_SEEDS: usize = 64;
/// BEP 52：v2 Merkle 树叶子块大小固定为 16 KiB（2^14）。
/// 来源：BEP 52「pieces root ... constructed from 16KiB blocks of the file」
/// 与「All current implementations use 2^14 (16 kiB)」。
pub const V2_BLOCK_SIZE: usize = 16 * 1024;

/// `.torrent` 中的单个文件条目。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileEntry {
    /// 相对路径组件（已通过路径校验）。
    pub path: Vec<String>,
    /// 文件长度（字节）。
    pub length: u64,
    /// 在 torrent 字节流中的起始偏移（v1 全局流；padding 也计入）。
    pub offset: u64,
    /// BEP 47/52 padding 文件（`attr` 含 `p`，推荐路径 `.pad/<len>`）。
    /// 仅用于 v1 字节流对齐与偏移计数：不落盘、不参与 v2 分片与 Merkle 校验。
    pub padding: bool,
    /// v2 file tree 中该文件的 `pieces root`（SHA-256 Merkle 根）；v1 为 `None`。
    pub pieces_root: Option<[u8; 32]>,
}

impl FileEntry {
    /// 用于显示的相对路径（以 `/` 连接）。
    pub fn display_path(&self) -> String {
        self.path.join("/")
    }
}

/// 解析后的 `.torrent` 元信息（v1 / v2-only / hybrid，BEP 3 + BEP 52）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TorrentMeta {
    /// v1 info hash（info 字典原始字节的 SHA-1）。v2-only 时仍计算，便于统一标识。
    pub info_hash: InfoHash,
    pub name: String,
    /// 单文件种子（info 含 `length`）为 `true`；多文件 `files` 布局为 `false`。
    /// 由解析入口按 info 实际字段置位，供存储层决定是否拼接 `name` 目录。
    pub single_file: bool,
    pub piece_length: u32,
    /// v1 分片哈希（每片 20 字节 SHA-1）；v2-only 为空。
    pub pieces: Vec<[u8; 20]>,
    /// 文件条目（v1/hybrid 来自 `files`/`length`，含 padding；v2-only 来自 file tree，不含 padding）。
    pub files: Vec<FileEntry>,
    pub total_length: u64,
    pub trackers: Vec<String>,
    /// BEP 19 `url-list`：WebSeed（GetRight 风格静态镜像）URL 列表。
    /// 元数据中该键既可以是单个字符串，也可以是字符串列表，解析后统一为列表。
    pub web_seeds: Vec<String>,
    /// BEP 17 `httpseeds`：HTTP 种子脚本 URL 列表（`info_hash`/`piece` 查询参数协议）。
    pub http_seeds: Vec<String>,
    pub private: bool,
    /// 原始 `.torrent` 字节（持久化重载时保持 info hash 不变）。
    pub raw_bytes: Vec<u8>,
    /// 元数据版本：1 = BEP 3（缺省或显式 1），2 = BEP 52。
    pub meta_version: u8,
    /// v2 info hash（info 字典原始字节的 SHA-256，BEP 52）；v1 为 `None`。
    pub info_hash_v2: Option<InfoHashV2>,
    /// 顶层 `piece layers`：键为文件 `pieces root`，值为该文件分片层哈希
    /// （每个分片一个 32 字节哈希，顺序与文件内分片一致）。
    /// 来源：BEP 52「piece layers ... keys are the merkle roots while the values
    /// consist of concatenated hashes of one layer within that merkle tree」。
    pub piece_layers: BTreeMap<[u8; 32], Vec<[u8; 32]>>,
}

impl TorrentMeta {
    /// 解析 `.torrent` 字节；支持 BitTorrent v1、v2-only 与 hybrid（BEP 52）。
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

        // BEP 52：实现必须先检查 meta version，再做其它校验。
        let meta_version = parse_meta_version(info_dict)?;

        let raw_info = raw_dict_value(data, b"info")?
            .ok_or(MetainfoError::MissingField("info"))?;
        let mut v1_digest = [0u8; 20];
        v1_digest.copy_from_slice(Sha1::digest(raw_info).as_slice());
        let info_hash = InfoHash(v1_digest);
        let info_hash_v2 = if meta_version == 2 {
            let mut v2_digest = [0u8; 32];
            v2_digest.copy_from_slice(<Sha256 as sha2::Digest>::digest(raw_info).as_slice());
            Some(InfoHashV2(v2_digest))
        } else {
            None
        };

        let name_value = info_dict
            .get(b"name".as_slice())
            .ok_or(MetainfoError::MissingField("info.name"))?;
        let name = string_value(name_value, "info.name")?;
        validate_path_component(name).map_err(|reason| invalid("info.name", reason))?;

        let piece_length_opt = parse_piece_length(info_dict)?;

        let trackers = parse_trackers(root_dict)?;
        let web_seeds = parse_web_seed_list(root_dict, b"url-list", "url-list")?;
        let http_seeds = parse_web_seed_list(root_dict, b"httpseeds", "httpseeds")?;
        let private = matches!(info_dict.get(b"private".as_slice()), Some(Value::Int(1)));

        let (piece_length, pieces, files, total_length, piece_layers) = if meta_version == 2 {
            parse_v2_layout(info_dict, root_dict, piece_length_opt, name)?
        } else {
            let piece_length = piece_length_opt.ok_or(MetainfoError::MissingField(
                "info.piece length",
            ))?;
            let (pieces, files, total_length) =
                parse_v1_layout(info_dict, piece_length, name)?;
            (piece_length, pieces, files, total_length, BTreeMap::new())
        };

        // single_file 由 info 实际使用的字段决定（BF-PS-03）：
        // - v1：`length` 单文件布局为 true，`files` 多文件布局为 false；
        // - hybrid：同样由 v1 布局字段（`length` / `files`）决定；
        // - v2-only：无 v1 布局字段，仅当 file tree 只有一个真实文件且其单分量
        //   路径等于 name 时视为单文件布局（BEP 52 单文件种子形态）。
        let single_file = if meta_version == 2
            && !info_dict.contains_key(b"length".as_slice())
            && !info_dict.contains_key(b"files".as_slice())
        {
            files.len() == 1 && files[0].path.len() == 1 && files[0].path[0] == name
        } else {
            info_dict.contains_key(b"length".as_slice())
        };

        Ok(TorrentMeta {
            info_hash,
            name: name.to_owned(),
            single_file,
            piece_length,
            pieces,
            files,
            total_length,
            trackers,
            web_seeds,
            http_seeds,
            private,
            raw_bytes: data.to_vec(),
            meta_version,
            info_hash_v2,
            piece_layers,
        })
    }

    /// 是否为 hybrid 种子（同时具备 v1 `pieces` 与 v2 `file tree`/`meta version`）。
    pub fn is_hybrid(&self) -> bool {
        self.meta_version == 2 && !self.pieces.is_empty()
    }

    /// 是否为 v2-only 种子（`meta version == 2` 且无 v1 `pieces`）。
    pub fn is_v2_only(&self) -> bool {
        self.meta_version == 2 && self.pieces.is_empty()
    }
}

/// 由文件长度与 `piece_layers` 中该文件的分片层哈希数推导 v2 分片长度。
///
/// BEP 52：块大小固定 16 KiB（2^14），每个分片覆盖 2^n 个块，故分片长度为
/// `16 KiB * 2^n`。给定真实块数 `ceil(length / 16KiB)` 与分片数 `P`，
/// 寻找满足 `ceil(blocks / 2^n) == P` 的最小 2 的幂。
/// 单分片文件（`P <= 1`）无法唯一推导，返回 `None`。
pub fn derive_v2_piece_length(file_length: u64, layer_hash_count: usize) -> Option<u32> {
    if file_length == 0 || layer_hash_count < 2 {
        return None;
    }
    let blocks = file_length.div_ceil(V2_BLOCK_SIZE as u64);
    for n in 0..=31u32 {
        let blocks_per_piece = 1u64 << n;
        let piece_count = blocks.div_ceil(blocks_per_piece);
        if piece_count as usize == layer_hash_count {
            let piece_length = (V2_BLOCK_SIZE as u64) * blocks_per_piece;
            if piece_length <= u64::from(MAX_PIECE_LENGTH) {
                return Some(piece_length as u32);
            }
        }
    }
    None
}

fn parse_meta_version(info: &BTreeMap<Vec<u8>, Value>) -> Result<u8, MetainfoError> {
    match info.get(b"meta version".as_slice()) {
        None => Ok(1),
        Some(Value::Int(1)) => Ok(1),
        Some(Value::Int(2)) => Ok(2),
        Some(Value::Int(other)) => Err(invalid(
            "info.meta version",
            format!("unsupported meta version {other}"),
        )),
        Some(_) => Err(invalid("info.meta version", "must be an integer")),
    }
}

fn parse_piece_length(
    info: &BTreeMap<Vec<u8>, Value>,
) -> Result<Option<u32>, MetainfoError> {
    let Some(value) = info.get(b"piece length".as_slice()) else {
        return Ok(None);
    };
    let piece_length_int = value
        .as_int()
        .ok_or_else(|| invalid("info.piece length", "must be an integer"))?;
    if piece_length_int <= 0 || piece_length_int > i64::from(MAX_PIECE_LENGTH) {
        return Err(invalid("info.piece length", "out of range"));
    }
    let piece_length = u32::try_from(piece_length_int)
        .map_err(|_| invalid("info.piece length", "out of range"))?;
    if !piece_length.is_power_of_two() {
        return Err(invalid("info.piece length", "must be a power of two"));
    }
    Ok(Some(piece_length))
}

/// 解析 v1 布局：`pieces` + `length`/`files`，并校验分片数与总长度一致。
fn parse_v1_layout(
    info: &BTreeMap<Vec<u8>, Value>,
    piece_length: u32,
    name: &str,
) -> Result<(Vec<[u8; 20]>, Vec<FileEntry>, u64), MetainfoError> {
    let pieces_bytes = info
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

    let (files, total_length) = match (
        info.get(b"length".as_slice()),
        info.get(b"files".as_slice()),
    ) {
        (Some(length_value), None) => {
            let length = non_negative_u64(length_value, "info.length")?;
            let files = vec![FileEntry {
                path: vec![name.to_owned()],
                length,
                offset: 0,
                padding: false,
                pieces_root: None,
            }];
            (files, length)
        }
        (None, Some(files_value)) => parse_files(files_value)?,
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
    Ok((pieces, files, total_length))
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
        // BEP 47：attr 字符串中含 'p' 即 padding 文件（未知字符忽略）。
        let padding = dict
            .get(b"attr".as_slice())
            .and_then(Value::as_bytes)
            .map(|attr| attr.contains(&b'p'))
            .unwrap_or(false);
        files.push(FileEntry {
            path: components,
            length,
            offset,
            padding,
            pieces_root: None,
        });
        offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("info.files", "total length overflow"))?;
    }
    Ok((files, offset))
}

/// v2 file tree 解析出的原始文件节点（含 padding 与 pieces root）。
#[derive(Debug, Clone)]
struct V2TreeFile {
    path: Vec<String>,
    length: u64,
    root: Option<[u8; 32]>,
    padding: bool,
}

/// 解析 `info.file tree` 嵌套字典。
///
/// 结构（BEP 52）：目录节点映射子名到子树；文件节点为 `{ "": { length, pieces root?, attr? } }`，
/// 且空键必须是唯一键（文件节点不能有兄弟条目）。
fn parse_file_tree(tree: &Value) -> Result<Vec<V2TreeFile>, MetainfoError> {
    let dict = tree
        .as_dict()
        .ok_or_else(|| invalid("info.file tree", "must be a dictionary"))?;
    if dict.contains_key(b"".as_slice()) {
        return Err(invalid(
            "info.file tree",
            "root dictionary must not describe a file",
        ));
    }
    let mut files = Vec::new();
    let mut prefix = Vec::new();
    parse_tree_node(dict, &mut prefix, &mut files)?;
    if files.is_empty() {
        return Err(invalid("info.file tree", "contains no files"));
    }
    Ok(files)
}

fn parse_tree_node(
    node: &BTreeMap<Vec<u8>, Value>,
    prefix: &mut Vec<String>,
    out: &mut Vec<V2TreeFile>,
) -> Result<(), MetainfoError> {
    if let Some(leaf_value) = node.get(b"".as_slice()) {
        // 文件节点：空键是唯一键。
        if node.len() != 1 {
            return Err(invalid(
                "info.file tree",
                "file node with empty key must not have sibling entries",
            ));
        }
        let leaf = leaf_value
            .as_dict()
            .ok_or_else(|| invalid("info.file tree", "file leaf must be a dictionary"))?;
        let length_value = leaf
            .get(b"length".as_slice())
            .ok_or(MetainfoError::MissingField("info.file tree[].length"))?;
        let length = non_negative_u64(length_value, "info.file tree[].length")?;
        let root = match leaf.get(b"pieces root".as_slice()) {
            None => None,
            Some(value) => {
                let bytes = value
                    .as_bytes()
                    .ok_or_else(|| invalid("info.file tree", "pieces root must be bytes"))?;
                if bytes.len() != 32 {
                    return Err(invalid("info.file tree", "pieces root must be 32 bytes"));
                }
                let mut root = [0u8; 32];
                root.copy_from_slice(bytes);
                Some(root)
            }
        };
        let padding = leaf
            .get(b"attr".as_slice())
            .and_then(Value::as_bytes)
            .map(|attr| attr.contains(&b'p'))
            .unwrap_or(false);
        // padding 文件（BEP 47）是合成的零字节填充，没有 pieces root。
        if length > 0 && root.is_none() && !padding {
            return Err(invalid(
                "info.file tree",
                "non-empty file is missing pieces root",
            ));
        }
        out.push(V2TreeFile {
            path: prefix.clone(),
            length,
            root,
            padding,
        });
        return Ok(());
    }

    // 目录节点：逐个子项递归。
    for (name, child) in node {
        if name.is_empty() {
            return Err(invalid(
                "info.file tree",
                "empty key without a length field is invalid",
            ));
        }
        let component = std::str::from_utf8(name)
            .map_err(|_| invalid("info.file tree", "path component is not valid UTF-8"))?;
        validate_path_component(component)
            .map_err(|reason| invalid("info.file tree", reason))?;
        prefix.push(component.to_owned());
        let child_dict = child
            .as_dict()
            .ok_or_else(|| invalid("info.file tree", "node must be a dictionary"))?;
        parse_tree_node(child_dict, prefix, out)?;
        prefix.pop();
    }
    Ok(())
}

/// 解析顶层 `piece layers` 字典（BEP 52：该字段位于 metainfo 顶层，与 `info` 同级）。
fn parse_piece_layers(
    root: &BTreeMap<Vec<u8>, Value>,
) -> Result<BTreeMap<[u8; 32], Vec<[u8; 32]>>, MetainfoError> {
    let Some(value) = root.get(b"piece layers".as_slice()) else {
        return Ok(BTreeMap::new());
    };
    let dict = value
        .as_dict()
        .ok_or_else(|| invalid("piece layers", "must be a dictionary"))?;
    let mut layers = BTreeMap::new();
    for (key, value) in dict {
        if key.len() != 32 {
            return Err(invalid("piece layers", "key must be a 32-byte pieces root"));
        }
        let mut root_hash = [0u8; 32];
        root_hash.copy_from_slice(key);
        let bytes = value
            .as_bytes()
            .ok_or_else(|| invalid("piece layers", "value must be a byte string"))?;
        if bytes.is_empty() || bytes.len() % 32 != 0 {
            return Err(invalid(
                "piece layers",
                "value length must be a positive multiple of 32",
            ));
        }
        let mut hashes = Vec::with_capacity(bytes.len() / 32);
        for chunk in bytes.chunks_exact(32) {
            let mut hash = [0u8; 32];
            hash.copy_from_slice(chunk);
            hashes.push(hash);
        }
        layers.insert(root_hash, hashes);
    }
    Ok(layers)
}

/// 解析 v2/hybrid 布局，返回 (piece_length, v1 pieces, files, total_length, piece_layers)。
#[allow(clippy::type_complexity)]
fn parse_v2_layout(
    info: &BTreeMap<Vec<u8>, Value>,
    root: &BTreeMap<Vec<u8>, Value>,
    piece_length_opt: Option<u32>,
    name: &str,
) -> Result<
    (
        u32,
        Vec<[u8; 20]>,
        Vec<FileEntry>,
        u64,
        BTreeMap<[u8; 32], Vec<[u8; 32]>>,
    ),
    MetainfoError,
> {
    let tree_value = info
        .get(b"file tree".as_slice())
        .ok_or(MetainfoError::MissingField("info.file tree"))?;
    let tree_files = parse_file_tree(tree_value)?;
    let piece_layers = parse_piece_layers(root)?;

    let has_v1_pieces = info.contains_key(b"pieces".as_slice());
    let has_v1_layout =
        info.contains_key(b"files".as_slice()) || info.contains_key(b"length".as_slice());

    let piece_length = match piece_length_opt {
        Some(length) => {
            if length < V2_BLOCK_SIZE as u32 {
                return Err(invalid(
                    "info.piece length",
                    "v2 torrents require piece length >= 16 KiB (BEP 52)",
                ));
            }
            length
        }
        None => derive_piece_length(&tree_files, &piece_layers)?
            .ok_or_else(|| invalid("info.piece length", "missing and cannot derive from piece layers"))?,
    };

    if has_v1_pieces {
        // hybrid：必须同时具备 v1 布局（pieces + files/length）。
        if !has_v1_layout {
            return Err(invalid(
                "info",
                "hybrid torrent requires info.files or info.length alongside info.pieces",
            ));
        }
        let (pieces, mut v1_files, total_length) = parse_v1_layout(info, piece_length, name)?;
        attach_v2_roots(&mut v1_files, &tree_files)?;
        validate_v2_layers(&v1_files, &piece_layers, piece_length)?;
        Ok((piece_length, pieces, v1_files, total_length, piece_layers))
    } else {
        // v2-only：若出现 v1 files/length 却没有 pieces，属于畸形 hybrid。
        if has_v1_layout {
            return Err(invalid(
                "info",
                "v1 files/length present without info.pieces; hybrid requires both",
            ));
        }
        let mut files = Vec::with_capacity(tree_files.len());
        let mut total_length: u64 = 0;
        for tree_file in &tree_files {
            // padding 文件在 v2-only 中直接跳过（不进入文件布局）。
            if tree_file.padding {
                continue;
            }
            files.push(FileEntry {
                path: tree_file.path.clone(),
                length: tree_file.length,
                offset: total_length,
                padding: false,
                pieces_root: tree_file.root,
            });
            total_length = total_length
                .checked_add(tree_file.length)
                .ok_or_else(|| invalid("info.file tree", "total length overflow"))?;
        }
        if files.is_empty() {
            return Err(invalid("info.file tree", "no non-padding files"));
        }
        if total_length == 0 {
            return Err(invalid("info", "torrent has zero total length"));
        }
        validate_v2_layers(&files, &piece_layers, piece_length)?;
        Ok((piece_length, Vec::new(), files, total_length, piece_layers))
    }
}

/// 从 file tree 与 piece_layers 推导分片长度（info 未显式给出时的回退路径）。
fn derive_piece_length(
    tree_files: &[V2TreeFile],
    piece_layers: &BTreeMap<[u8; 32], Vec<[u8; 32]>>,
) -> Result<Option<u32>, MetainfoError> {
    for file in tree_files {
        if file.padding || file.length == 0 {
            continue;
        }
        let Some(root) = file.root else { continue };
        let Some(layer) = piece_layers.get(&root) else { continue };
        if let Some(length) = derive_v2_piece_length(file.length, layer.len()) {
            return Ok(Some(length));
        }
    }
    Ok(None)
}

/// 将 v2 file tree 的 pieces root 按路径匹配到 v1 文件条目（hybrid）。
///
/// v1 `files` 列表可能包含 BEP 47 padding 条目（`.pad/<len>`），而 v2 file tree
/// 通常只含真实文件（官方生成器即如此），因此按路径匹配而非下标对齐；
/// 同时校验真实文件的顺序与长度一致。
fn attach_v2_roots(
    v1_files: &mut [FileEntry],
    tree_files: &[V2TreeFile],
) -> Result<(), MetainfoError> {
    let real_tree: Vec<&V2TreeFile> = tree_files.iter().filter(|f| !f.padding).collect();
    let mut matched = 0usize;
    for v1_file in v1_files.iter_mut() {
        if v1_file.padding {
            continue;
        }
        let tree_file = real_tree
            .iter()
            .find(|tf| tf.path == v1_file.path)
            .ok_or_else(|| {
                invalid(
                    "info.file tree",
                    format!(
                        "v1 file {} not found in v2 file tree",
                        v1_file.display_path()
                    ),
                )
            })?;
        if tree_file.length != v1_file.length {
            return Err(invalid(
                "info.file tree",
                format!(
                    "length mismatch for {}: v1={} v2={}",
                    v1_file.display_path(),
                    v1_file.length,
                    tree_file.length
                ),
            ));
        }
        v1_file.pieces_root = tree_file.root;
        matched += 1;
    }
    if matched != real_tree.len() {
        return Err(invalid(
            "info.file tree",
            "v2 file tree contains files absent from v1 files list",
        ));
    }
    Ok(())
}

/// 校验 v2 分片层完整性：
/// - 多块文件（length > piece_length）必须在顶层 `piece layers` 中拥有对应 root 与分片哈希；
/// - 层哈希数量必须等于 `ceil(length / piece_length)`。
/// 单块（单分片）文件可缺省 layer，校验时直接用 `pieces root`。
fn validate_v2_layers(
    files: &[FileEntry],
    piece_layers: &BTreeMap<[u8; 32], Vec<[u8; 32]>>,
    piece_length: u32,
) -> Result<(), MetainfoError> {
    for file in files {
        if file.padding || file.length == 0 {
            continue;
        }
        let expected_pieces = file.length.div_ceil(u64::from(piece_length));
        let Some(root) = file.pieces_root else {
            return Err(invalid(
                "info.file tree",
                format!("file {} is missing pieces root", file.display_path()),
            ));
        };
        if expected_pieces <= 1 {
            // 单分片文件：layer 可缺省；若提供则仅做长度一致性检查。
            if let Some(layer) = piece_layers.get(&root) {
                if layer.len() != 1 {
                    return Err(invalid(
                        "piece layers",
                        format!(
                            "single-piece file {} layer must contain 1 hash",
                            file.display_path()
                        ),
                    ));
                }
            }
            continue;
        }
        let layer = piece_layers.get(&root).ok_or_else(|| {
            invalid(
                "piece layers",
                format!(
                    "multi-piece file {} is missing piece_layers entry",
                    file.display_path()
                ),
            )
        })?;
        if layer.len() as u64 != expected_pieces {
            return Err(invalid(
                "piece layers",
                format!(
                    "file {} has {} layer hashes but expected {expected_pieces}",
                    file.display_path(),
                    layer.len()
                ),
            ));
        }
    }
    Ok(())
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

/// 解析顶层 web seed 列表（BEP 19 `url-list` / BEP 17 `httpseeds`）。
///
/// 两种形态都接受：单个字符串（`Value::Bytes`）或字符串列表（`Value::List`）。
/// 校验规则：数量 ≤ [`MAX_WEB_SEEDS`]；单条 UTF-8 字节长度 ≤ [`MAX_WEB_SEED_URL_BYTES`]；
/// 仅允许 `http`/`https` 协议（其它协议整条拒绝）。任何非法输入都返回
/// [`MetainfoError::InvalidField`]，不 panic。
fn parse_web_seed_list(
    root: &BTreeMap<Vec<u8>, Value>,
    key: &[u8],
    field: &'static str,
) -> Result<Vec<String>, MetainfoError> {
    let Some(value) = root.get(key) else {
        return Ok(Vec::new());
    };

    let raw_entries: Vec<&[u8]> = match value {
        Value::Bytes(bytes) => vec![bytes.as_slice()],
        Value::List(list) => {
            let mut entries = Vec::with_capacity(list.len());
            for item in list {
                let bytes = item
                    .as_bytes()
                    .ok_or_else(|| invalid(field, "each entry must be a string"))?;
                entries.push(bytes);
            }
            entries
        }
        _ => {
            return Err(invalid(
                field,
                "must be a string or a list of strings",
            ));
        }
    };

    if raw_entries.len() > MAX_WEB_SEEDS {
        return Err(invalid(
            field,
            format!(
                "too many entries: {} exceeds the limit of {MAX_WEB_SEEDS}",
                raw_entries.len()
            ),
        ));
    }

    let mut urls = Vec::with_capacity(raw_entries.len());
    for raw in raw_entries {
        if raw.len() > MAX_WEB_SEED_URL_BYTES {
            return Err(invalid(
                field,
                format!(
                    "URL length {} exceeds the limit of {MAX_WEB_SEED_URL_BYTES} bytes",
                    raw.len()
                ),
            ));
        }
        let text = std::str::from_utf8(raw)
            .map_err(|_| invalid(field, "URL is not valid UTF-8"))?
            .trim();
        if text.is_empty() {
            return Err(invalid(field, "URL must not be empty"));
        }
        validate_web_seed_scheme(text, field)?;
        urls.push(text.to_owned());
    }
    Ok(urls)
}

/// 仅允许 `http://` / `https://`（大小写不敏感），且 scheme 后必须有 host。
fn validate_web_seed_scheme(url: &str, field: &'static str) -> Result<(), MetainfoError> {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .ok_or_else(|| invalid(field, "only http:// and https:// URLs are allowed"))?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.starts_with(':') {
        return Err(invalid(field, "URL is missing a host"));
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
