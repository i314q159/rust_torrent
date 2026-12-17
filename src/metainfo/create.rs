//! 种子制作（BEP 3 v1 / BEP 52 v2 / hybrid）的模块侧实现。
//!
//! 本模块只提供**同步、阻塞式**的 `.torrent` 字节生成与参数校验，不依赖 tokio，
//! 也不触碰 session / UI；命令通道（`SessionClient::create_torrent`）与制作对话框
//! 由后续集成波在 `spawn_blocking` 中调用本模块。
//!
//! # Merkle / padding 语义（必须与 `crate::storage` 逐字节一致）
//!
//! 以下规则与 `src/storage/mod.rs` 的 `merkle_root` / `verify_file_root` /
//! `verify_v2_piece_bytes` 以及 `tests/m5_v2.rs` 中已验证的官方生成器对齐样例保持一致：
//!
//! - 块大小固定 16 KiB（[`V2_BLOCK_SIZE`]），叶子哈希 = `SHA-256(块)`（末块可短）。
//! - 内部节点 = `SHA-256(left || right)`，**无前缀域分离**；缺失叶子补 32 字节零哈希。
//! - 单分片文件（`ceil(length / piece_length) <= 1`）：叶子补到「实际块数的下一个 2 的幂」。
//! - 多分片文件：每片子树补到 `blocks_per_piece = piece_length / 16 KiB`。
//! - 文件根：多分片时把各分片根补到「分片数的下一个 2 的幂」，补的是**零分片根**
//!   `merkle_root([0; blocks_per_piece])`（即整棵全零块子树的根），而非裸零哈希。
//! - hybrid 的 v1 全局流在文件之间插入 BEP 47 padding 条目（路径 `.pad/<len>`、
//!   `attr = "p"`），使每个真实文件都从 v1 分片边界开始；v2 `file tree` 只放真实文件
//!   （与 `tests/m5_v2.rs` 的 hybrid 样例一致，解析器按路径匹配 v1/v2 文件）。
//!
//! 规范来源：BEP 3、BEP 12、BEP 19、BEP 47、BEP 52。本机无法联网复核规范原文，
//! 以上以仓库内既有解析/校验代码与已通过的 m5 测试样例作为事实来源。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use sha1::{Digest as Sha1Digest, Sha1};
use sha2::Sha256;

use crate::bencode::{Value, encode};
use crate::metainfo::{MetainfoError, V2_BLOCK_SIZE, validate_path_component};

/// 分片长度下限：16 KiB（BEP 52 块大小，v1 制作也采用同一下限）。
pub const MIN_PIECE_LENGTH: u32 = V2_BLOCK_SIZE as u32;
/// 分片长度上限：32 MiB（与解析器 `MAX_PIECE_LENGTH` 一致）。
pub const MAX_PIECE_LENGTH: u32 = 32 * 1024 * 1024;
/// 单条 tracker / web seed URL 的字节上限。
pub const MAX_URL_BYTES: usize = 2048;
/// tracker / web seed 条目数量上限。
pub const MAX_URL_COUNT: usize = 64;
/// [`suggest_piece_length`] 的目标分片数上限（2 的幂档位中取满足该上限的最小档）。
const TARGET_MAX_PIECES: u64 = 2000;
/// 读取文件时的块缓冲大小（16 KiB，与 v2 块大小对齐，保证块边界连续）。
const READ_BLOCK: usize = V2_BLOCK_SIZE;

/// 制作的种子版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentVersion {
    /// 仅 BEP 3 v1：`pieces` + `files`，无 `meta version`。
    V1,
    /// 仅 BEP 52 v2：`meta version = 2` + `file tree`，无 v1 `pieces`/`files`。
    V2,
    /// hybrid：同时写 v1 字段与 v2 `file tree` / `meta version` / `piece layers`。
    Hybrid,
}

/// 种子制作选项（字段顺序与计划 Interfaces 一致，命名不得偏离）。
#[derive(Debug, Clone)]
pub struct CreateOptions {
    /// 分片长度（字节）：必须是 2 的幂，且在 16 KiB..=32 MiB。
    pub piece_length: u32,
    /// 是否为私有种子（写入 `info.private = 1`）。
    pub private: bool,
    /// tracker URL 列表（仅允许 `udp`/`http`/`https`）；首个写入顶层 `announce`，
    /// 全部按「每个 tracker 一个 tier」写入 `announce-list`（与 session 既有写法一致）。
    pub trackers: Vec<String>,
    /// web seed URL 列表（BEP 19 `url-list`，仅允许 `http`/`https`）。
    pub web_seeds: Vec<String>,
    /// 可选注释（顶层 `comment`）。
    pub comment: Option<String>,
    /// 制作工具名（顶层 `created by`）。
    pub created_by: String,
    /// 可选来源标签（顶层 `source`）。
    pub source: Option<String>,
    /// 目标种子版本。
    pub version: TorrentVersion,
}

/// 一个待制作文件的内部计划：已校验的相对路径组件与声明长度。
#[derive(Debug, Clone)]
struct PlannedFile {
    components: Vec<String>,
    length: u64,
}

/// 生成 `.torrent` 字节。
///
/// - `root`：内容根目录（必须是目录）；`info.name` 取其目录名（见 [`derive_name`]）。
/// - `files`：相对 `root` 的路径（使用 `/` 或 `\` 分隔均可）与声明长度；
///   长度必须与磁盘文件实际字节数一致，否则返回 [`MetainfoError`]。
/// - `options`：分片长度、版本、tracker/web seed 等。
/// - `progress`：进度回调 `progress(done, total)`，`done` 为已读取并哈希的真实文件
///   字节数（不含 hybrid 填充的零字节），`total` 为全部真实文件长度之和；
///   回调单调不减，最终 `done == total`。
///
/// 本函数为同步阻塞实现（大文件哈希会占用调用线程）；集成波应在 `spawn_blocking`
/// 中调用。任何非法输入都返回错误而不是 panic。
pub fn create_torrent(
    root: &Path,
    files: &[(PathBuf, u64)],
    options: &CreateOptions,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<u8>, MetainfoError> {
    validate_options(options)?;

    if files.is_empty() {
        return Err(invalid("files", "at least one file is required"));
    }

    // 1) 纯路径校验（不触碰磁盘），并构造内部计划。
    let mut planned = Vec::with_capacity(files.len());
    let mut total_length: u64 = 0;
    for (rel, length) in files {
        let components = validate_relative_path(rel)?;
        total_length = total_length.checked_add(*length).ok_or_else(|| {
            invalid("files", "total length overflow")
        })?;
        planned.push(PlannedFile {
            components,
            length: *length,
        });
    }
    if total_length == 0 {
        return Err(invalid("files", "torrent total length must be non-zero"));
    }
    validate_path_set(&planned)?;

    // 2) 名称与磁盘文件校验。
    let name = derive_name(root, &planned)?;
    validate_files_on_disk(root, &planned)?;

    let need_v1 = matches!(options.version, TorrentVersion::V1 | TorrentVersion::Hybrid);
    let need_v2 = matches!(options.version, TorrentVersion::V2 | TorrentVersion::Hybrid);
    let hybrid = options.version == TorrentVersion::Hybrid;
    let piece_length = options.piece_length;

    // 3) 哈希阶段：v1 全局分片流（hybrid 含 padding 零字节）与 v2 每文件 Merkle。
    let mut v1_hasher = if need_v1 {
        Some(V1PieceHasher::new(piece_length))
    } else {
        None
    };
    let mut file_roots: Vec<Option<[u8; 32]>> = vec![None; planned.len()];
    let mut layer_entries: Vec<([u8; 32], Vec<[u8; 32]>)> = Vec::new();
    // v1 files 列表（含 hybrid padding 条目），按 v1 全局流顺序交错追加。
    let mut v1_file_values: Vec<Value> = Vec::new();

    progress(0, total_length);
    let mut done: u64 = 0;
    let mut v1_offset: u64 = 0;

    for (index, file) in planned.iter().enumerate() {
        // hybrid：在每个真实文件（首个除外）之前插入对齐到分片边界的 padding。
        if hybrid && index > 0 {
            let remainder = v1_offset % u64::from(piece_length);
            let pad_len = if remainder == 0 {
                0
            } else {
                u64::from(piece_length) - remainder
            };
            if pad_len > 0 {
                if let Some(hasher) = v1_hasher.as_mut() {
                    feed_zeros(hasher, pad_len);
                }
                v1_offset = v1_offset.saturating_add(pad_len);
                v1_file_values.push(padding_file_value(pad_len));
            }
        }

        let mut relative = PathBuf::new();
        for component in &file.components {
            relative.push(component);
        }
        let full_path = root.join(&relative);
        let mut handle = File::open(&full_path).map_err(|e| {
            invalid(
                "files",
                format!("cannot open {}: {e}", file.components.join("/")),
            )
        })?;

        let mut v2_hasher = if need_v2 && file.length > 0 {
            Some(V2FileHasher::new(file.length, piece_length))
        } else {
            None
        };

        let mut block = vec![0u8; READ_BLOCK];
        let mut bytes_read: u64 = 0;
        loop {
            let n = read_block(&mut handle, &mut block)?;
            if n == 0 {
                break;
            }
            let data = &block[..n];
            if let Some(hasher) = v1_hasher.as_mut() {
                hasher.write(data);
            }
            if let Some(hasher) = v2_hasher.as_mut() {
                hasher.write_block(data);
            }
            bytes_read = bytes_read.saturating_add(n as u64);
            done = done.saturating_add(n as u64);
            progress(done, total_length);
        }

        if bytes_read != file.length {
            return Err(invalid(
                "files",
                format!(
                    "{}: read {bytes_read} bytes but declared length is {}",
                    file.components.join("/"),
                    file.length
                ),
            ));
        }
        v1_offset = v1_offset.saturating_add(file.length);

        if let Some(hasher) = v2_hasher.take() {
            if let Some((root, layers)) = hasher.finish() {
                file_roots[index] = Some(root);
                if !layers.is_empty() {
                    layer_entries.push((root, layers));
                }
            }
        }

        v1_file_values.push(real_file_value(file));
    }

    let v1_pieces = v1_hasher.map(V1PieceHasher::finish).unwrap_or_default();

    // 4) 组装 bencode。
    let mut info = BTreeMap::new();
    info.insert(b"name".to_vec(), Value::Bytes(name.into_bytes()));
    info.insert(
        b"piece length".to_vec(),
        Value::Int(i64::from(piece_length)),
    );
    if options.private {
        info.insert(b"private".to_vec(), Value::Int(1));
    }

    if need_v1 {
        info.insert(
            b"pieces".to_vec(),
            Value::Bytes(concat_piece_hashes(&v1_pieces)),
        );
        info.insert(b"files".to_vec(), Value::List(v1_file_values));
    }

    if need_v2 {
        info.insert(b"meta version".to_vec(), Value::Int(2));
        let mut tree = BTreeMap::new();
        for (index, file) in planned.iter().enumerate() {
            insert_tree_file(
                &mut tree,
                &file.components,
                file.length,
                file_roots[index],
            )?;
        }
        info.insert(b"file tree".to_vec(), Value::Dict(tree));
    }

    let mut root_dict = BTreeMap::new();
    if let Some(first) = options.trackers.first() {
        root_dict.insert(b"announce".to_vec(), Value::Bytes(first.as_bytes().to_vec()));
        // 与 session::torrent::build_torrent_bytes 一致：每个 tracker 一个 tier。
        let tiers: Vec<Value> = options
            .trackers
            .iter()
            .map(|tracker| {
                Value::List(vec![Value::Bytes(tracker.as_bytes().to_vec())])
            })
            .collect();
        root_dict.insert(b"announce-list".to_vec(), Value::List(tiers));
    }
    if let Some(comment) = &options.comment {
        root_dict.insert(
            b"comment".to_vec(),
            Value::Bytes(comment.as_bytes().to_vec()),
        );
    }
    root_dict.insert(
        b"created by".to_vec(),
        Value::Bytes(options.created_by.as_bytes().to_vec()),
    );
    root_dict.insert(
        b"creation date".to_vec(),
        Value::Int(now_unix_secs()),
    );
    if let Some(source) = &options.source {
        root_dict.insert(
            b"source".to_vec(),
            Value::Bytes(source.as_bytes().to_vec()),
        );
    }
    if !options.web_seeds.is_empty() {
        let url_list = if options.web_seeds.len() == 1 {
            Value::Bytes(options.web_seeds[0].as_bytes().to_vec())
        } else {
            Value::List(
                options
                    .web_seeds
                    .iter()
                    .map(|url| Value::Bytes(url.as_bytes().to_vec()))
                    .collect(),
            )
        };
        root_dict.insert(b"url-list".to_vec(), url_list);
    }
    if need_v2 && !layer_entries.is_empty() {
        let mut layers = BTreeMap::new();
        for (root, hashes) in &layer_entries {
            layers.insert(
                root.to_vec(),
                Value::Bytes(concat_hash32(hashes)),
            );
        }
        root_dict.insert(b"piece layers".to_vec(), Value::Dict(layers));
    }
    root_dict.insert(b"info".to_vec(), Value::Dict(info));

    Ok(encode(&Value::Dict(root_dict)))
}

/// 从已生成的 `.torrent` 字节导出 v1/v2 info hash（小写 hex），供
/// `SessionClient::create_torrent` 填充 `CreatedTorrent`。
///
/// - v1/hybrid（存在 v1 `pieces`）：`info_hash_v1 = Some(...)`；v2-only 为 `None`。
/// - v2/hybrid（`meta version == 2`）：`info_hash_v2 = Some(...)`；v1-only 为 `None`。
///
/// 字节非法或超过解析器大小上限时返回 `(None, None)`，不 panic。
pub fn created_info_hashes(bytes: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(meta) = crate::metainfo::TorrentMeta::from_bytes(bytes) else {
        return (None, None);
    };
    let v1 = if meta.pieces.is_empty() {
        None
    } else {
        Some(meta.info_hash.to_hex())
    };
    let v2 = meta.info_hash_v2.map(|hash| hash.to_hex());
    (v1, v2)
}

/// 依据总长度建议分片长度（2 的幂，落在 16 KiB..=32 MiB）。
///
/// 在 2 的幂档位中取满足 `ceil(total / piece_length) <= 2000` 的最小档；
/// 若总长度过大、即使 32 MiB 档仍超过 2000 片，则返回上限 32 MiB。
/// 总长度为 0 时返回下限 16 KiB。
pub fn suggest_piece_length(total_length: u64) -> u32 {
    if total_length == 0 {
        return MIN_PIECE_LENGTH;
    }
    for shift in 14..=25u32 {
        let piece_length = 1u64 << shift;
        if total_length.div_ceil(piece_length) <= TARGET_MAX_PIECES {
            return piece_length as u32;
        }
    }
    MAX_PIECE_LENGTH
}

// ---- 校验 -----------------------------------------------------------------

fn validate_options(options: &CreateOptions) -> Result<(), MetainfoError> {
    validate_piece_length(options.piece_length)?;
    validate_urls(&options.trackers, "options.trackers", &["udp", "http", "https"])?;
    validate_urls(&options.web_seeds, "options.web_seeds", &["http", "https"])?;
    Ok(())
}

fn validate_piece_length(piece_length: u32) -> Result<(), MetainfoError> {
    if !(MIN_PIECE_LENGTH..=MAX_PIECE_LENGTH).contains(&piece_length) {
        return Err(invalid(
            "options.piece_length",
            format!(
                "must be within {MIN_PIECE_LENGTH}..={MAX_PIECE_LENGTH} bytes, got {piece_length}"
            ),
        ));
    }
    if !piece_length.is_power_of_two() {
        return Err(invalid(
            "options.piece_length",
            format!("must be a power of two, got {piece_length}"),
        ));
    }
    Ok(())
}

fn validate_urls(
    urls: &[String],
    field: &'static str,
    allowed_schemes: &[&str],
) -> Result<(), MetainfoError> {
    if urls.len() > MAX_URL_COUNT {
        return Err(invalid(
            field,
            format!("at most {MAX_URL_COUNT} entries allowed, got {}", urls.len()),
        ));
    }
    for url in urls {
        if url.is_empty() {
            return Err(invalid(field, "URL must not be empty"));
        }
        if url.len() > MAX_URL_BYTES {
            return Err(invalid(
                field,
                format!("single URL must be at most {MAX_URL_BYTES} bytes"),
            ));
        }
        let Some((scheme, rest)) = url.split_once("://") else {
            return Err(invalid(field, format!("missing scheme:// in {url:?}")));
        };
        let scheme_lc = scheme.to_ascii_lowercase();
        if !allowed_schemes.contains(&scheme_lc.as_str()) {
            return Err(invalid(
                field,
                format!(
                    "unsupported scheme {scheme:?}; allowed: {}",
                    allowed_schemes.join("/")
                ),
            ));
        }
        if rest.is_empty()
            || rest.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid(
                field,
                "URL must have a non-empty authority and no whitespace/control characters",
            ));
        }
    }
    Ok(())
}

/// 校验单个相对路径：拒绝绝对/盘符/UNC 路径、`..`、`.`、空段与 Windows 保留设备名。
fn validate_relative_path(rel: &Path) -> Result<Vec<String>, MetainfoError> {
    let raw = rel
        .to_str()
        .ok_or_else(|| invalid("files", "path is not valid UTF-8"))?;

    // Path::components 会折叠重复分隔符与尾部斜杠，空段必须在原始字符串上检查。
    for segment in raw.split(|c| c == '/' || c == '\\') {
        if segment.is_empty() {
            return Err(invalid("files", "path contains an empty segment"));
        }
    }

    let mut components = Vec::new();
    for component in rel.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err(invalid(
                    "files",
                    "absolute, drive-prefixed or UNC paths are not allowed",
                ));
            }
            Component::CurDir => {
                return Err(invalid("files", "path component '.' is not allowed"));
            }
            Component::ParentDir => {
                return Err(invalid("files", "path component '..' is not allowed"));
            }
            Component::Normal(os_str) => {
                let text = os_str
                    .to_str()
                    .ok_or_else(|| invalid("files", "path component is not valid UTF-8"))?;
                validate_path_component(text)
                    .map_err(|reason| invalid("files", reason))?;
                components.push(text.to_owned());
            }
        }
    }

    if components.is_empty() {
        return Err(invalid("files", "path must contain at least one component"));
    }
    Ok(components)
}

/// 拒绝重复路径与「一个路径是另一个路径前缀」的文件/目录冲突。
fn validate_path_set(files: &[PlannedFile]) -> Result<(), MetainfoError> {
    let mut seen: BTreeSet<Vec<String>> = BTreeSet::new();
    for file in files {
        if !seen.insert(file.components.clone()) {
            return Err(invalid(
                "files",
                format!("duplicate path {}", file.components.join("/")),
            ));
        }
    }
    for (i, a) in files.iter().enumerate() {
        for (j, b) in files.iter().enumerate() {
            if i != j && a.components.len() < b.components.len() && b.components.starts_with(&a.components)
            {
                return Err(invalid(
                    "files",
                    format!(
                        "path {} conflicts with prefix {}",
                        b.components.join("/"),
                        a.components.join("/")
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// 推导 `info.name`：优先取 `root` 的目录名；`root` 为 `.`/`..` 时 canonicalize 后取；
/// 再退化为首个文件的首段；最终兜底 `"torrent"`。结果同样经过组件校验。
fn derive_name(root: &Path, files: &[PlannedFile]) -> Result<String, MetainfoError> {
    let mut candidate: Option<String> = root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned);

    if candidate.is_none() {
        if let Ok(canonical) = std::fs::canonicalize(root) {
            candidate = canonical
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
        }
    }
    if candidate.is_none() {
        candidate = files.first().map(|file| file.components[0].clone());
    }
    let name = candidate.unwrap_or_else(|| "torrent".to_owned());
    validate_path_component(&name).map_err(|reason| invalid("info.name", reason))?;
    Ok(name)
}

/// 校验 root 是目录，且每个文件存在、是普通文件、声明长度与磁盘一致。
fn validate_files_on_disk(root: &Path, files: &[PlannedFile]) -> Result<(), MetainfoError> {
    let root_meta = std::fs::metadata(root).map_err(|e| {
        invalid("root", format!("cannot stat root {}: {e}", root.display()))
    })?;
    if !root_meta.is_dir() {
        return Err(invalid("root", "root must be a directory"));
    }
    for file in files {
        let mut relative = PathBuf::new();
        for component in &file.components {
            relative.push(component);
        }
        let full_path = root.join(&relative);
        let meta = std::fs::metadata(&full_path).map_err(|e| {
            invalid(
                "files",
                format!("cannot stat {}: {e}", file.components.join("/")),
            )
        })?;
        if !meta.is_file() {
            return Err(invalid(
                "files",
                format!("{} is not a regular file", file.components.join("/")),
            ));
        }
        if meta.len() != file.length {
            return Err(invalid(
                "files",
                format!(
                    "length mismatch for {}: declared {} but disk has {}",
                    file.components.join("/"),
                    file.length,
                    meta.len()
                ),
            ));
        }
    }
    Ok(())
}

// ---- 哈希与 Merkle --------------------------------------------------------

/// 读取至多 `buf.len()` 字节；返回读取字节数，EOF（含首次即 EOF）返回 0。
/// 常规文件的短读会循环补齐，保证调用方拿到完整块或最终短块。
fn read_block(file: &mut File, buf: &mut [u8]) -> Result<usize, MetainfoError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled = filled.saturating_add(n),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(invalid("files", format!("read failed: {error}"))),
        }
    }
    Ok(filled)
}

/// 向 v1 分片哈希器喂入 `len` 个零字节（hybrid padding）。
fn feed_zeros(hasher: &mut V1PieceHasher, mut len: u64) {
    let zeros = [0u8; READ_BLOCK];
    while len > 0 {
        let take = len.min(READ_BLOCK as u64) as usize;
        hasher.write(&zeros[..take]);
        len = len.saturating_sub(take as u64);
    }
}

/// v1 全局分片 SHA-1 哈希器：跨文件（及 padding）连续喂入，满片即产出 20 字节哈希。
struct V1PieceHasher {
    piece_length: usize,
    buffer: Vec<u8>,
    hasher: Sha1,
    pieces: Vec<[u8; 20]>,
}

impl V1PieceHasher {
    fn new(piece_length: u32) -> Self {
        Self {
            piece_length: piece_length as usize,
            buffer: Vec::new(),
            hasher: Sha1::new(),
            pieces: Vec::new(),
        }
    }

    fn write(&mut self, data: &[u8]) {
        let mut rest = data;
        while !rest.is_empty() {
            let need = self.piece_length - self.buffer.len();
            let take = need.min(rest.len());
            self.buffer.extend_from_slice(&rest[..take]);
            self.hasher.update(&rest[..take]);
            rest = &rest[take..];
            if self.buffer.len() == self.piece_length {
                let digest = self.hasher.finalize_reset();
                let mut hash = [0u8; 20];
                hash.copy_from_slice(digest.as_slice());
                self.pieces.push(hash);
                self.buffer.clear();
            }
        }
    }

    fn finish(mut self) -> Vec<[u8; 20]> {
        if !self.buffer.is_empty() {
            let digest = self.hasher.finalize_reset();
            let mut hash = [0u8; 20];
            hash.copy_from_slice(digest.as_slice());
            self.pieces.push(hash);
        }
        self.pieces
    }
}

/// v2 单文件 Merkle 哈希器：按 16 KiB 块喂入，产出文件 `pieces root` 与分片层哈希。
struct V2FileHasher {
    blocks_per_piece: usize,
    piece_count: u64,
    leaves: Vec<[u8; 32]>,
    piece_roots: Vec<[u8; 32]>,
}

impl V2FileHasher {
    fn new(file_length: u64, piece_length: u32) -> Self {
        let blocks_per_piece = piece_length as usize / V2_BLOCK_SIZE;
        let piece_count = file_length.div_ceil(u64::from(piece_length));
        Self {
            blocks_per_piece,
            piece_count,
            leaves: Vec::new(),
            piece_roots: Vec::new(),
        }
    }

    /// 喂入一个 16 KiB 块（末块可短）。
    fn write_block(&mut self, block: &[u8]) {
        self.leaves.push(sha256_digest(block));
        if self.leaves.len() == self.blocks_per_piece {
            self.finalize_piece();
        }
    }

    fn finalize_piece(&mut self) {
        if self.leaves.is_empty() {
            return;
        }
        let root = if self.piece_count <= 1 {
            // 单分片文件：叶子补到实际块数的下一个 2 的幂。
            let target = self.leaves.len().next_power_of_two();
            self.leaves.resize(target, [0u8; 32]);
            merkle_root(&self.leaves)
        } else {
            // 多分片文件：每片子树补到 blocks_per_piece。
            self.leaves.resize(self.blocks_per_piece, [0u8; 32]);
            merkle_root(&self.leaves)
        };
        self.piece_roots.push(root);
        self.leaves.clear();
    }

    /// 结束文件：返回 `(pieces root, 分片层哈希)`；多分片文件的 layer 非空。
    fn finish(mut self) -> Option<([u8; 32], Vec<[u8; 32]>)> {
        if self.piece_count == 0 {
            return None;
        }
        self.finalize_piece();
        let root = if self.piece_roots.len() == 1 {
            self.piece_roots[0]
        } else {
            // 文件根：分片根补到下一个 2 的幂，补「零分片根」。
            let zero_piece_root = merkle_root(&vec![[0u8; 32]; self.blocks_per_piece]);
            let target = self.piece_roots.len().next_power_of_two();
            let mut padded = self.piece_roots.clone();
            padded.resize(target, zero_piece_root);
            merkle_root(&padded)
        };
        let layers = if self.piece_roots.len() > 1 {
            self.piece_roots.clone()
        } else {
            Vec::new()
        };
        Some((root, layers))
    }
}

/// 与 `src/storage/mod.rs::merkle_root` 逐字节一致的二进制 Merkle 根。
fn merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            let mut combined = [0u8; 64];
            combined[..32].copy_from_slice(&pair[0]);
            combined[32..].copy_from_slice(&pair[1]);
            next.push(sha256_digest(&combined));
        }
        level = next;
    }
    level[0]
}

fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(<Sha256 as sha2::Digest>::digest(data).as_slice());
    out
}

// ---- bencode 组装辅助 ------------------------------------------------------

fn real_file_value(file: &PlannedFile) -> Value {
    let mut map = BTreeMap::new();
    map.insert(
        b"length".to_vec(),
        Value::Int(file.length as i64),
    );
    map.insert(
        b"path".to_vec(),
        Value::List(
            file.components
                .iter()
                .map(|component| Value::Bytes(component.as_bytes().to_vec()))
                .collect(),
        ),
    );
    Value::Dict(map)
}

fn padding_file_value(length: u64) -> Value {
    let mut map = BTreeMap::new();
    map.insert(b"length".to_vec(), Value::Int(length as i64));
    map.insert(b"attr".to_vec(), Value::Bytes(b"p".to_vec()));
    map.insert(
        b"path".to_vec(),
        Value::List(vec![
            Value::Bytes(b".pad".to_vec()),
            Value::Bytes(length.to_string().as_bytes().to_vec()),
        ]),
    );
    Value::Dict(map)
}

/// 把一个文件插入 v2 `file tree` 嵌套字典；文件节点为 `{ "": { length, pieces root? } }`。
fn insert_tree_file(
    tree: &mut BTreeMap<Vec<u8>, Value>,
    components: &[String],
    length: u64,
    root: Option<[u8; 32]>,
) -> Result<(), MetainfoError> {
    let mut node: &mut BTreeMap<Vec<u8>, Value> = tree;
    for component in components {
        let key = component.as_bytes().to_vec();
        let value = node
            .entry(key)
            .or_insert_with(|| Value::Dict(BTreeMap::new()));
        node = match value {
            Value::Dict(map) => map,
            _ => {
                return Err(invalid(
                    "info.file tree",
                    "path conflicts with an existing file leaf",
                ));
            }
        };
    }
    let mut leaf = BTreeMap::new();
    leaf.insert(b"length".to_vec(), Value::Int(length as i64));
    if let Some(root) = root {
        leaf.insert(b"pieces root".to_vec(), Value::Bytes(root.to_vec()));
    }
    node.insert(Vec::new(), Value::Dict(leaf));
    Ok(())
}

fn concat_piece_hashes(pieces: &[[u8; 20]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pieces.len() * 20);
    for piece in pieces {
        out.extend_from_slice(piece);
    }
    out
}

fn concat_hash32(hashes: &[[u8; 32]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hashes.len() * 32);
    for hash in hashes {
        out.extend_from_slice(hash);
    }
    out
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn invalid(field: &'static str, reason: impl Into<String>) -> MetainfoError {
    MetainfoError::InvalidField {
        field,
        reason: reason.into(),
    }
}

#[cfg(test)]
#[path = "create_tests.rs"]
mod create_tests;
