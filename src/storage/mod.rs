//! 文件布局、按块读写与分片校验。
//!
//! - v1（BEP 3）：全局连续分片空间，SHA-1 校验，可跨文件边界。
//! - v2 / hybrid（BEP 52）：v2 分片空间按文件独立，块大小固定 16 KiB，
//!   用 SHA-256 Merkle 树校验；hybrid 同时维护 v1/v2 两套位图，下载可只用 v1 校验。
//!
//! BEP 52 常量与 Merkle 规则来源：
//! - 块大小 16 KiB（2^14）：BEP 52「pieces root ... constructed from 16KiB blocks」。
//! - 内部节点 = `SHA256(left || right)`，无前缀域分离；缺失叶子补 32 字节零哈希。
//! - 多分片文件的 `piece layers` 键为文件 `pieces root`，值为各分片层哈希拼接；
//!   单分片文件无 `piece layers` 条目，直接用 `pieces root` 校验。
//! - padding 文件（BEP 47，`attr` 含 `p`）全零、不落盘，但计入 v1 全局偏移。

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use sha1::Sha1;
use sha2::Sha256;

use crate::metainfo::{TorrentMeta, V2_BLOCK_SIZE};

#[cfg(test)]
mod tests;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("block out of bounds: {0}")]
    OutOfBounds(String),
    #[error("piece index out of range: {0}")]
    InvalidPiece(u32),
    #[error("invalid file selection: {0}")]
    InvalidSelection(String),
}

#[derive(Debug, Clone)]
struct StoredFile {
    path: PathBuf,
    offset: u64,
    length: u64,
    /// 未选中的文件：打开时不创建，写入时按需创建，读取缺失区域按全 0 处理。
    optional: bool,
    /// BEP 47 padding 文件：不落盘、读为全零、写时丢弃，但保留 v1 全局偏移映射。
    padding: bool,
}

/// 分片索引空间抽象（BEP 52）。
///
/// - [`PieceMap::V1`]：全局连续分片，可跨文件边界。
/// - [`PieceMap::V2`]：按文件独立的分片空间，展平为全局序号；
///   元组为 `(file_index, piece_count_in_file, piece_length)`。
#[derive(Debug, Clone)]
pub enum PieceMap {
    V1 { piece_length: u32 },
    V2 { files: Vec<(usize, u32, u32)> },
}

impl PieceMap {
    pub fn is_v2(&self) -> bool {
        matches!(self, PieceMap::V2 { .. })
    }

    /// 全局分片总数。V1 由总长度向上取整；V2 为各文件分片数之和。
    pub fn piece_count(&self, total_length: u64) -> u32 {
        match self {
            PieceMap::V1 { piece_length } => {
                if total_length == 0 {
                    0
                } else {
                    total_length.div_ceil(u64::from(*piece_length)) as u32
                }
            }
            PieceMap::V2 { files } => files.iter().map(|(_, count, _)| *count).sum(),
        }
    }

    /// 第 `piece` 片的字节长度（末片可短）。`file_lengths` 按 `file_index` 索引。
    pub fn piece_length(&self, piece: u32, total_length: u64, file_lengths: &[u64]) -> usize {
        match self {
            PieceMap::V1 { piece_length } => {
                let plen = u64::from(*piece_length);
                let start = u64::from(piece) * plen;
                if start + plen >= total_length {
                    (total_length - start) as usize
                } else {
                    plen as usize
                }
            }
            PieceMap::V2 { files } => {
                let mut cumulative = 0u32;
                for (index, count, plen) in files {
                    if piece < cumulative + count {
                        let local = piece - cumulative;
                        let start = u64::from(local) * u64::from(*plen);
                        let file_len = file_lengths.get(*index).copied().unwrap_or(0);
                        return u64::from(*plen).min(file_len.saturating_sub(start)) as usize;
                    }
                    cumulative += count;
                }
                0
            }
        }
    }

    /// 第 `piece` 片覆盖的 `(file_index, 文件内偏移, 长度)` 区间。
    ///
    /// V1 一片可跨多个真实文件（padding 区间被跳过）；V2 一片恒属于单个文件。
    /// `real_files` 为 `(file_index, 全局偏移, 长度)`，调用方需排除 padding 文件。
    pub fn piece_span(
        &self,
        piece: u32,
        total_length: u64,
        file_lengths: &[u64],
        real_files: &[(usize, u64, u64)],
    ) -> Vec<(usize, u64, usize)> {
        match self {
            PieceMap::V1 { piece_length } => {
                let plen = u64::from(*piece_length);
                let start = u64::from(piece) * plen;
                let end = (start + plen).min(total_length);
                let mut spans = Vec::new();
                for (index, offset, length) in real_files {
                    let file_end = offset + length;
                    let lo = start.max(*offset);
                    let hi = end.min(file_end);
                    if lo < hi {
                        spans.push((*index, lo - offset, (hi - lo) as usize));
                    }
                }
                spans
            }
            PieceMap::V2 { files } => {
                let mut cumulative = 0u32;
                for (index, count, plen) in files {
                    if piece < cumulative + count {
                        let local = piece - cumulative;
                        let start = u64::from(local) * u64::from(*plen);
                        let file_len = file_lengths.get(*index).copied().unwrap_or(0);
                        let len = u64::from(*plen).min(file_len.saturating_sub(start));
                        return vec![(*index, start, len as usize)];
                    }
                    cumulative += count;
                }
                Vec::new()
            }
        }
    }
}

/// v2 单文件 Merkle 校验信息（BEP 52）。
#[derive(Debug, Clone)]
pub struct V2FileInfo {
    /// 该文件在 `TorrentMeta.files` / `TorrentStorage.files` 中的下标。
    pub file_index: usize,
    /// 该文件的分片长度（与 info `piece length` 一致）。
    pub piece_length: u32,
    /// 该文件的分片数（`ceil(length / piece_length)`）。
    pub piece_count: u32,
    /// info file tree 中的 `pieces root`（SHA-256 Merkle 根）。
    pub root: [u8; 32],
    /// 顶层 `piece layers` 中该文件的分片层哈希；单分片文件为空。
    pub layer_hashes: Vec<[u8; 32]>,
}

/// 一个 torrent 的全部文件布局，支持按 torrent 字节偏移跨文件读写。
pub struct TorrentStorage {
    files: Vec<StoredFile>,
    piece_length: u32,
    piece_hashes: Vec<[u8; 20]>,
    total_length: u64,
    save_path: PathBuf,
    /// 主分片索引空间：v1-only/hybrid 为 V1，v2-only 为 V2。
    piece_map: PieceMap,
    /// v2 文件 Merkle 信息；v1-only 为空，hybrid/v2-only 非空。
    v2_files: Vec<V2FileInfo>,
    /// v1 分片完成位图（长度 = `piece_hashes.len()`）。
    owned_v1: Mutex<Vec<bool>>,
    /// v2 展平分片完成位图（长度 = 各 v2 文件分片数之和）。
    owned_v2: Mutex<Vec<bool>>,
    /// 懒创建模式（[`TorrentStorage::open_lazy`]）：打开时不创建任何目录/文件，
    /// 首次写入才按需创建；缺失文件的读/校验/统计一律按全 0 处理。
    /// `open`/`open_selected` 为 `false`，保持立即创建的原语义。
    lazy: bool,
}

impl TorrentStorage {
    /// 创建目录与空文件（按目标长度 set_len），返回可并发使用的布局对象。
    pub fn open(meta: &TorrentMeta, save_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let selected = vec![true; meta.files.len()];
        Self::open_selected(meta, save_path, &selected)
    }

    /// 按文件选择打开存储：选中文件立即创建目录、文件并 set_len；
    /// 未选中文件记为可选（不创建文件/目录），缺失区域读取为全 0，写入时按需创建。
    /// 仅当至少选中一个文件时才创建保存目录及其父目录。
    pub fn open_selected(
        meta: &TorrentMeta,
        save_path: impl AsRef<Path>,
        selected: &[bool],
    ) -> Result<Self, StorageError> {
        Self::open_inner(meta, save_path, selected, false)
    }

    /// 懒创建打开：打开时**不创建任何目录或文件**，只记录布局与文件选择；
    /// 首次 [`TorrentStorage::write_block`] 触及某文件时才创建该文件（含父目录）
    /// 并按声明长度 `set_len`。
    ///
    /// 未创建文件的行为：
    /// - [`TorrentStorage::read_block`] 与 [`TorrentStorage::verify_piece`]
    ///   （含 [`TorrentStorage::verify_piece_v2`]）按全 0 字节处理；
    /// - [`TorrentStorage::verify_file_root`] 按声明长度的全零文件计算 Merkle 根；
    /// - [`TorrentStorage::file_stats`] 返回 `(path, 0, None)`。
    ///
    /// `selected` 语义与 [`TorrentStorage::open_selected`] 完全一致（长度必须等于
    /// `meta.files.len()`，否则返回 [`StorageError::InvalidSelection`] 且不触碰文件系统）。
    /// 已存在于磁盘上的文件不受影响：写入时以不截断方式打开并在长度不符时 `set_len`。
    pub fn open_lazy(
        meta: &TorrentMeta,
        save_path: impl AsRef<Path>,
        selected: &[bool],
    ) -> Result<Self, StorageError> {
        Self::open_inner(meta, save_path, selected, true)
    }

    fn open_inner(
        meta: &TorrentMeta,
        save_path: impl AsRef<Path>,
        selected: &[bool],
        lazy: bool,
    ) -> Result<Self, StorageError> {
        if selected.len() != meta.files.len() {
            return Err(StorageError::InvalidSelection(format!(
                "selected length {} does not match file count {}",
                selected.len(),
                meta.files.len()
            )));
        }
        let root_path = save_path.as_ref().to_path_buf();
        // 单文件/多文件布局以解析期按 info 字段置位的 `single_file` 为准（BF-PS-03），
        // 不再用“仅一个文件且其单分量路径等于 name”的启发式：合法多文件种子可能
        // 只有一个文件且分量与根目录同名，此时仍须保留 name 目录层。
        let single_file = meta.single_file;
        let mut files = Vec::with_capacity(meta.files.len());
        for (index, entry) in meta.files.iter().enumerate() {
            let mut relative = PathBuf::new();
            if !single_file {
                relative.push(&meta.name);
            }
            for component in &entry.path {
                relative.push(component);
            }
            let path = root_path.join(relative);
            let mut optional = !selected.get(index).copied().unwrap_or(false);
            // BEP 47：padding 文件永不落盘，无论是否“选中”。
            if entry.padding {
                optional = true;
            }
            // 懒创建模式下所有文件都推迟到首次写入时创建，打开阶段不触碰文件系统。
            if !optional && !lazy {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .open(&path)?;
                if file.metadata()?.len() != entry.length {
                    file.set_len(entry.length)?;
                }
            }
            files.push(StoredFile {
                path,
                offset: entry.offset,
                length: entry.length,
                optional,
                padding: entry.padding,
            });
        }

        let v2_files = build_v2_files(meta);
        let piece_map = if meta.is_v2_only() {
            PieceMap::V2 {
                files: v2_files
                    .iter()
                    .map(|v| (v.file_index, v.piece_count, v.piece_length))
                    .collect(),
            }
        } else {
            PieceMap::V1 {
                piece_length: meta.piece_length,
            }
        };
        let owned_v1 = Mutex::new(vec![false; meta.pieces.len()]);
        let v2_total = v2_files.iter().map(|v| v.piece_count as usize).sum();
        let owned_v2 = Mutex::new(vec![false; v2_total]);

        Ok(Self {
            files,
            piece_length: meta.piece_length,
            piece_hashes: meta.pieces.clone(),
            total_length: meta.total_length,
            save_path: root_path,
            piece_map,
            v2_files,
            owned_v1,
            owned_v2,
            lazy,
        })
    }

    /// 全局分片总数（v1 为 SHA-1 分片数；v2-only 为展平后的 v2 分片数）。
    pub fn piece_count(&self) -> u32 {
        match &self.piece_map {
            PieceMap::V1 { .. } => self.piece_hashes.len() as u32,
            PieceMap::V2 { .. } => self.piece_map.piece_count(self.total_length),
        }
    }

    /// 第 `piece` 片长度（越界返回 0，保持历史行为）。
    pub fn piece_length(&self, piece: u32) -> usize {
        match &self.piece_map {
            PieceMap::V1 { .. } => self.v1_piece_length(piece),
            PieceMap::V2 { .. } => {
                let file_lengths: Vec<u64> = self.files.iter().map(|f| f.length).collect();
                self.piece_map
                    .piece_length(piece, self.total_length, &file_lengths)
            }
        }
    }

    /// 第 `piece` 片覆盖的 `(file_index, 文件内偏移, 长度)` 区间（公开映射，供 Task 9）。
    pub fn piece_span(&self, piece: u32) -> Vec<(usize, u64, usize)> {
        let file_lengths: Vec<u64> = self.files.iter().map(|f| f.length).collect();
        let real_files: Vec<(usize, u64, u64)> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| !file.padding)
            .map(|(index, file)| (index, file.offset, file.length))
            .collect();
        self.piece_map
            .piece_span(piece, self.total_length, &file_lengths, &real_files)
    }

    /// 第 `piece` 片覆盖的所有真实文件当前是否都未在磁盘上创建（路径不存在）。
    ///
    /// - 越界分片返回 `false`（调用方应先用 [`TorrentStorage::piece_count`] 过滤）；
    /// - 纯 padding 分片不覆盖任何真实文件（BEP 47，恒为全零、不落盘），返回 `true`；
    /// - 只要有一个被覆盖文件已存在（含目录或非 `NotFound` 的元数据错误）即返回 `false`，
    ///   保守地让调用方走读盘校验，避免跳过可能含数据的分片。
    pub fn piece_files_uncreated(&self, piece: u32) -> bool {
        if piece as usize >= self.piece_count() as usize {
            return false;
        }
        let spans = self.piece_span(piece);
        if spans.is_empty() {
            // 纯 padding 分片：无真实文件可创建，按“未创建”处理。
            return true;
        }
        for (file_index, _, _) in spans {
            let Some(file) = self.files.get(file_index) else {
                return false;
            };
            if !is_file_absent(&file.path) {
                return false;
            }
        }
        true
    }

    /// 启动校验 / 重新校验的跳过判定：分片覆盖的文件全部未创建，**且** resume 位图中
    /// 该分片未拥有（`resume_owned == false`）时返回 `true`，表示无需读盘哈希、可直接跳过。
    ///
    /// `resume_owned` 必须与调用方遍历的分片空间同序：
    /// - v1-only / hybrid：v1 全局分片位（session 侧 `load_resume_owned` 得到的 `Vec<bool>`，
    ///   长度等于 [`TorrentStorage::piece_count`]）；
    /// - v2-only：v2 展平分片位（与 [`TorrentStorage::owned_v2_bitmap`] 同序）。
    ///
    /// 注意：storage 自身的 `owned_v1`/`owned_v2` 位图在启动时为空、且会在 `verify_piece`
    /// 成功后被置位，不能代表 resume 持久化状态，因此 resume 拥有位必须由调用方显式传入。
    /// 越界分片返回 `false`（不跳过，交由校验路径返回 `InvalidPiece`）。
    pub fn piece_is_uncreated_and_unowned(&self, piece: u32, resume_owned: bool) -> bool {
        !resume_owned && self.piece_files_uncreated(piece)
    }

    /// 批量版本：按 [`TorrentStorage::piece_count`] 顺序对每个分片返回是否应跳过；
    /// `resume_owned` 长度不足时缺失位按 `false`（视为 resume 未拥有）处理。
    pub fn uncreated_unowned_skip_bitmap(&self, resume_owned: &[bool]) -> Vec<bool> {
        let count = self.piece_count() as usize;
        let mut skip = Vec::with_capacity(count);
        for piece in 0..count as u32 {
            let owned = resume_owned.get(piece as usize).copied().unwrap_or(false);
            skip.push(self.piece_is_uncreated_and_unowned(piece, owned));
        }
        skip
    }

    /// v2 文件 Merkle 信息（按 file_index 顺序）；v1-only 为空。
    pub fn v2_files(&self) -> &[V2FileInfo] {
        &self.v2_files
    }

    pub fn total_length(&self) -> u64 {
        self.total_length
    }

    pub fn save_path(&self) -> &Path {
        &self.save_path
    }

    /// 返回 (完整路径, 长度, 修改时间 unix 秒) 列表，用于续传数据。
    pub fn file_stats(&self) -> Result<Vec<(String, u64, Option<u64>)>, StorageError> {
        let mut stats = Vec::with_capacity(self.files.len());
        for file in &self.files {
            let metadata = match std::fs::metadata(&file.path) {
                Ok(metadata) => metadata,
                // 任何文件（含选中文件）缺失都统一返回零长度/无 mtime，把“文件是否
                // 存在”与“resume 能否落盘”解耦（BF-PS-06）；其他 I/O 错误仍上报。
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    stats.push((file.path.to_string_lossy().into_owned(), 0, None));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs());
            stats.push((
                file.path.to_string_lossy().into_owned(),
                metadata.len(),
                modified,
            ));
        }
        Ok(stats)
    }

    /// 返回按文件顺序排列的完整路径列表。
    pub fn file_paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }

    /// 删除本任务的全部文件，并自内向外清理位于保存目录内的空父目录。
    ///
    /// 删除前先校验所有路径都位于保存目录内且不等于保存目录本身；
    /// 任一不满足即返回 `OutOfBounds` 且不删除任何文件。校验通过后逐个尝试删除
    /// 所有文件（`NotFound` 忽略），记录第一个非 `NotFound` 错误；仅当全部文件
    /// 删除成功时才清理空父目录，最后返回记录的第一个错误（若有）。
    pub fn delete_files(&self) -> Result<(), StorageError> {
        for file in &self.files {
            if !file.path.starts_with(&self.save_path) || file.path == self.save_path {
                return Err(StorageError::OutOfBounds(format!(
                    "refusing to delete path outside save path: {}",
                    file.path.display()
                )));
            }
        }
        let mut first_error: Option<std::io::Error> = None;
        for file in &self.files {
            match std::fs::remove_file(&file.path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error.into());
        }
        for file in &self.files {
            self.prune_empty_parents(&file.path);
        }
        Ok(())
    }

    fn prune_empty_parents(&self, path: &Path) {
        let mut current = path.parent();
        while let Some(dir) = current {
            if dir == self.save_path.as_path() || !dir.starts_with(&self.save_path) {
                break;
            }
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
            current = dir.parent();
        }
    }

    /// 写入某个分片内偏移处的块数据。v1 可跨文件；v2 限定在单文件分片内。
    pub fn write_block(&self, piece: u32, begin: u32, data: &[u8]) -> Result<(), StorageError> {
        if self.piece_map.is_v2() {
            self.write_block_v2(piece, begin, data)
        } else {
            self.write_block_v1(piece, begin, data)
        }
    }

    /// 读取某个分片内偏移处的块数据。v1 可跨文件；v2 限定在单文件分片内。
    pub fn read_block(&self, piece: u32, begin: u32, len: u32) -> Result<Vec<u8>, StorageError> {
        if self.piece_map.is_v2() {
            self.read_block_v2(piece, begin, len)
        } else {
            self.read_block_v1(piece, begin, len)
        }
    }

    /// 读取整个分片并校验：v1/hybrid 用 SHA-1（hybrid 校验成功后同步 v2 位图）；
    /// v2-only 用 SHA-256 Merkle 校验。
    pub fn verify_piece(&self, piece: u32) -> Result<bool, StorageError> {
        match &self.piece_map {
            PieceMap::V2 { .. } => self.verify_piece_v2(piece),
            PieceMap::V1 { .. } => {
                let ok = self.verify_piece_v1(piece)?;
                if ok {
                    self.mark_v1_owned(piece)?;
                    // hybrid：v1 校验通过后，按字节区间把对应 v2 分片标记为已拥有。
                    if !self.v2_files.is_empty() {
                        let _ = self.sync_v2_from_v1(piece)?;
                    }
                }
                Ok(ok)
            }
        }
    }

    // ---- v1 路径（保持 BEP 3 原有行为） ------------------------------------

    fn v1_piece_length(&self, piece: u32) -> usize {
        if piece as usize >= self.piece_hashes.len() {
            return 0;
        }
        if piece + 1 == self.piece_hashes.len() as u32 {
            let start = u64::from(piece) * u64::from(self.piece_length);
            (self.total_length - start) as usize
        } else {
            self.piece_length as usize
        }
    }

    fn checked_v1_piece_len(&self, piece: u32) -> Result<usize, StorageError> {
        if piece as usize >= self.piece_hashes.len() {
            return Err(StorageError::InvalidPiece(piece));
        }
        Ok(self.v1_piece_length(piece))
    }

    fn write_block_v1(
        &self,
        piece: u32,
        begin: u32,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let piece_len = self.checked_v1_piece_len(piece)?;
        if u64::from(begin) + data.len() as u64 > piece_len as u64 {
            return Err(StorageError::OutOfBounds(format!(
                "block at piece {piece} begin {begin} len {} exceeds piece length {piece_len}",
                data.len()
            )));
        }
        let mut torrent_offset =
            u64::from(piece) * u64::from(self.piece_length) + u64::from(begin);
        let mut remaining = data;
        while !remaining.is_empty() {
            let file = self.file_for_offset(torrent_offset)?;
            let local_offset = torrent_offset - file.offset;
            let available = (file.length - local_offset) as usize;
            let take = remaining.len().min(available);
            if file.padding {
                // BEP 47 padding：全零填充，丢弃写入，仅推进偏移。
                remaining = &remaining[take..];
                torrent_offset += take as u64;
                continue;
            }
            let mut handle = open_file_for_write(file)?;
            handle.seek(SeekFrom::Start(local_offset))?;
            handle.write_all(&remaining[..take])?;
            remaining = &remaining[take..];
            torrent_offset += take as u64;
        }
        Ok(())
    }

    fn read_block_v1(
        &self,
        piece: u32,
        begin: u32,
        len: u32,
    ) -> Result<Vec<u8>, StorageError> {
        let piece_len = self.checked_v1_piece_len(piece)?;
        let len_usize = len as usize;
        if u64::from(begin) + u64::from(len) > piece_len as u64 {
            return Err(StorageError::OutOfBounds(format!(
                "read at piece {piece} begin {begin} len {len} exceeds piece length {piece_len}"
            )));
        }
        let mut out = vec![0u8; len_usize];
        let mut filled = 0usize;
        let mut torrent_offset =
            u64::from(piece) * u64::from(self.piece_length) + u64::from(begin);
        while filled < len_usize {
            let file = self.file_for_offset(torrent_offset)?;
            let local_offset = torrent_offset - file.offset;
            let available = (file.length - local_offset) as usize;
            let take = (len_usize - filled).min(available);
            if file.padding {
                // BEP 47 padding：读取为全 0（out 已初始化为 0），不落盘。
                filled += take;
                torrent_offset += take as u64;
                continue;
            }
            match OpenOptions::new().read(true).open(&file.path) {
                Ok(mut handle) => {
                    handle.seek(SeekFrom::Start(local_offset))?;
                    if file.optional {
                        // 可选文件可能已创建但被外部截断：只读取实际可用字节，
                        // 不足部分保持 out 的零初始化（尾部补零），不抛 UnexpectedEof。
                        let file_len = handle.metadata()?.len();
                        let readable = file_len
                            .saturating_sub(local_offset)
                            .min(take as u64) as usize;
                        if readable > 0 {
                            if let Err(error) =
                                handle.read_exact(&mut out[filled..filled + readable])
                            {
                                if error.kind() != ErrorKind::UnexpectedEof {
                                    return Err(error.into());
                                }
                                // 读取期间文件再次被截断：已读字节保留，未读尾部补零。
                            }
                        }
                    } else {
                        handle.read_exact(&mut out[filled..filled + take])?;
                    }
                }
                Err(error)
                    if error.kind() == ErrorKind::NotFound && (file.optional || self.lazy) =>
                {
                    // 尚未创建的可选/懒创建文件按全 0 处理；out 已初始化为 0。
                }
                Err(error) => return Err(error.into()),
            }
            filled += take;
            torrent_offset += take as u64;
        }
        Ok(out)
    }

    fn verify_piece_v1(&self, piece: u32) -> Result<bool, StorageError> {
        let piece_len = self.checked_v1_piece_len(piece)?;
        let data = self.read_block_v1(piece, 0, piece_len as u32)?;
        let digest = <Sha1 as sha1::Digest>::digest(&data);
        let mut hash = [0u8; 20];
        hash.copy_from_slice(digest.as_slice());
        Ok(hash == self.piece_hashes[piece as usize])
    }

    fn file_for_offset(&self, offset: u64) -> Result<&StoredFile, StorageError> {
        // files 按 offset 升序且连续（解析期顺序分配），用二分定位最后一个
        // `file.offset <= offset` 的文件；跨文件边界时调用方按块顺序推进到相邻文件。
        let index = self.files.partition_point(|file| file.offset <= offset);
        let Some(candidate_index) = index.checked_sub(1) else {
            return Err(StorageError::OutOfBounds(format!(
                "offset {offset} is outside all files"
            )));
        };
        let file = &self.files[candidate_index];
        if offset >= file.offset && offset < file.offset.saturating_add(file.length) {
            Ok(file)
        } else {
            Err(StorageError::OutOfBounds(format!(
                "offset {offset} is outside all files"
            )))
        }
    }

    // ---- v2 路径（BEP 52 Merkle） ------------------------------------------

    fn write_block_v2(
        &self,
        piece: u32,
        begin: u32,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let spans = self.piece_span(piece);
        let Some((file_index, piece_start, piece_len)) = spans.first().copied() else {
            return Err(StorageError::InvalidPiece(piece));
        };
        if spans.len() != 1 {
            return Err(StorageError::OutOfBounds(format!(
                "v2 piece {piece} must map to exactly one file, got {} spans",
                spans.len()
            )));
        }
        if u64::from(begin) + data.len() as u64 > piece_len as u64 {
            return Err(StorageError::OutOfBounds(format!(
                "block at v2 piece {piece} begin {begin} len {} exceeds piece length {piece_len}",
                data.len()
            )));
        }
        let file = self
            .files
            .get(file_index)
            .ok_or_else(|| StorageError::OutOfBounds(format!("file index {file_index} missing")))?;
        let local_offset = piece_start + u64::from(begin);
        let mut handle = open_file_for_write(file)?;
        handle.seek(SeekFrom::Start(local_offset))?;
        handle.write_all(data)?;
        Ok(())
    }

    fn read_block_v2(
        &self,
        piece: u32,
        begin: u32,
        len: u32,
    ) -> Result<Vec<u8>, StorageError> {
        let spans = self.piece_span(piece);
        let Some((file_index, piece_start, piece_len)) = spans.first().copied() else {
            return Err(StorageError::InvalidPiece(piece));
        };
        if spans.len() != 1 {
            return Err(StorageError::OutOfBounds(format!(
                "v2 piece {piece} must map to exactly one file, got {} spans",
                spans.len()
            )));
        }
        let len_usize = len as usize;
        if u64::from(begin) + u64::from(len) > piece_len as u64 {
            return Err(StorageError::OutOfBounds(format!(
                "read at v2 piece {piece} begin {begin} len {len} exceeds piece length {piece_len}"
            )));
        }
        let file = self
            .files
            .get(file_index)
            .ok_or_else(|| StorageError::OutOfBounds(format!("file index {file_index} missing")))?;
        let local_offset = piece_start + u64::from(begin);
        let mut out = vec![0u8; len_usize];
        match OpenOptions::new().read(true).open(&file.path) {
            Ok(mut handle) => {
                handle.seek(SeekFrom::Start(local_offset))?;
                handle.read_exact(&mut out)?;
            }
            Err(error)
                if error.kind() == ErrorKind::NotFound && (file.optional || self.lazy) =>
            {
                // 尚未创建的可选/懒创建文件按全 0 处理。
            }
            Err(error) => return Err(error.into()),
        }
        Ok(out)
    }

    /// 校验 v2 展平空间中的第 `piece` 片（SHA-256 Merkle）。
    ///
    /// 对 hybrid 同样可用：v2 全局序号为各文件分片顺序拼接，与主分片空间无关。
    pub fn verify_piece_v2(&self, piece: u32) -> Result<bool, StorageError> {
        let (file_index, local_piece, piece_start, piece_len) = self.v2_locate(piece)?;
        let data = self.read_v2_piece_bytes(file_index, piece_start, piece_len)?;
        let info = self
            .v2_files
            .iter()
            .find(|v| v.file_index == file_index)
            .ok_or_else(|| {
                StorageError::InvalidSelection(format!("missing v2 info for file {file_index}"))
            })?;
        Ok(verify_v2_piece_bytes(&data, info, local_piece))
    }

    /// 校验整个文件的 `pieces root`（按 BEP 52 重新计算文件 Merkle 根）。
    pub fn verify_file_root(&self, file_index: usize) -> Result<bool, StorageError> {
        let info = self
            .v2_files
            .iter()
            .find(|v| v.file_index == file_index)
            .ok_or_else(|| {
                StorageError::InvalidSelection(format!("no v2 file at index {file_index}"))
            })?;
        let file = self
            .files
            .get(file_index)
            .ok_or_else(|| StorageError::OutOfBounds(format!("file index {file_index} missing")))?;
        let root = match std::fs::read(&file.path) {
            Ok(bytes) => compute_file_root(&bytes, info),
            Err(error) if error.kind() == ErrorKind::NotFound && self.lazy => {
                // 懒创建：未创建文件按声明长度的全零文件计算 Merkle 根（不分配整文件）。
                compute_zero_file_root(file.length, info)
            }
            Err(error) if error.kind() == ErrorKind::NotFound && file.optional => {
                // 既有语义：非懒模式下未选中的可选文件缺失时直接判失败。
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        };
        // 空文件（无分片）与既有行为一致：校验不通过。
        let Some(root) = root else {
            return Ok(false);
        };
        Ok(root == info.root)
    }

    /// 定位 v2 展平全局分片：返回 `(file_index, 文件内分片号, 片内起始偏移, 片长)`。
    fn v2_locate(
        &self,
        piece: u32,
    ) -> Result<(usize, u32, u64, usize), StorageError> {
        let mut cumulative = 0u32;
        for info in &self.v2_files {
            let count = info.piece_count;
            if piece < cumulative + count {
                let local_piece = piece - cumulative;
                let start = u64::from(local_piece) * u64::from(info.piece_length);
                let file_len = self
                    .files
                    .get(info.file_index)
                    .map(|f| f.length)
                    .unwrap_or(0);
                let len = u64::from(info.piece_length).min(file_len.saturating_sub(start)) as usize;
                return Ok((info.file_index, local_piece, start, len));
            }
            cumulative += count;
        }
        Err(StorageError::InvalidPiece(piece))
    }

    fn read_v2_piece_bytes(
        &self,
        file_index: usize,
        start: u64,
        len: usize,
    ) -> Result<Vec<u8>, StorageError> {
        let file = self
            .files
            .get(file_index)
            .ok_or_else(|| StorageError::OutOfBounds(format!("file index {file_index} missing")))?;
        let mut out = vec![0u8; len];
        match OpenOptions::new().read(true).open(&file.path) {
            Ok(mut handle) => {
                handle.seek(SeekFrom::Start(start))?;
                handle.read_exact(&mut out)?;
            }
            Err(error)
                if error.kind() == ErrorKind::NotFound && (file.optional || self.lazy) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(out)
    }

    // ---- 位图与 hybrid 同步 -------------------------------------------------

    /// v1 分片完成位图快照。
    pub fn owned_v1_bitmap(&self) -> Vec<bool> {
        lock_bool(&self.owned_v1).clone()
    }

    /// v2 展平分片完成位图快照。
    pub fn owned_v2_bitmap(&self) -> Vec<bool> {
        lock_bool(&self.owned_v2).clone()
    }

    /// 标记 v1 分片已拥有；越界返回 `InvalidPiece`。
    pub fn mark_v1_owned(&self, piece: u32) -> Result<(), StorageError> {
        let mut bitmap = lock_bool(&self.owned_v1);
        let index = piece as usize;
        if index >= bitmap.len() {
            return Err(StorageError::InvalidPiece(piece));
        }
        bitmap[index] = true;
        Ok(())
    }

    /// 标记 v2 展平分片已拥有；越界返回 `InvalidPiece`。
    pub fn mark_v2_owned(&self, piece: u32) -> Result<(), StorageError> {
        let mut bitmap = lock_bool(&self.owned_v2);
        let index = piece as usize;
        if index >= bitmap.len() {
            return Err(StorageError::InvalidPiece(piece));
        }
        bitmap[index] = true;
        Ok(())
    }

    /// 由一个已完成的 v1 分片，按字节区间映射并置位对应的 v2 分片。
    ///
    /// 返回本次新置位的 v2 全局分片序号；纯 padding 分片（不与任何真实文件重叠）
    /// 返回空列表。同时置位该 v1 分片。
    pub fn sync_v2_from_v1(&self, v1_piece: u32) -> Result<Vec<u32>, StorageError> {
        if v1_piece as usize >= self.piece_hashes.len() {
            return Err(StorageError::InvalidPiece(v1_piece));
        }
        let piece_len = self.v1_piece_length(v1_piece);
        let start = u64::from(v1_piece) * u64::from(self.piece_length);
        let end = start + piece_len as u64;
        let mut marked = Vec::new();
        for (file_index, file) in self.files.iter().enumerate() {
            if file.padding {
                continue;
            }
            let file_start = file.offset;
            let file_end = file_start + file.length;
            let lo = start.max(file_start);
            let hi = end.min(file_end);
            if lo >= hi {
                continue;
            }
            let local_start = lo - file_start;
            let local_end = hi - file_start;
            let Some(piece_length) = self.v2_piece_length_for(file_index) else {
                continue;
            };
            let first = (local_start / piece_length) as u32;
            let last = ((local_end - 1) / piece_length) as u32;
            for local_piece in first..=last {
                let Some(global) = self.v2_global_index(file_index, local_piece) else {
                    continue;
                };
                let mut bitmap = lock_bool(&self.owned_v2);
                let index = global as usize;
                if index < bitmap.len() && !bitmap[index] {
                    bitmap[index] = true;
                    marked.push(global);
                }
            }
        }
        self.mark_v1_owned(v1_piece)?;
        Ok(marked)
    }

    fn v2_piece_length_for(&self, file_index: usize) -> Option<u64> {
        self.v2_files
            .iter()
            .find(|v| v.file_index == file_index)
            .map(|v| u64::from(v.piece_length))
    }

    fn v2_global_index(&self, file_index: usize, local_piece: u32) -> Option<u32> {
        let mut cumulative = 0u32;
        for info in &self.v2_files {
            if info.file_index == file_index {
                return if local_piece < info.piece_count {
                    Some(cumulative + local_piece)
                } else {
                    None
                };
            }
            cumulative += info.piece_count;
        }
        None
    }
}

/// 打开文件用于写入：缺失（含选中文件被外部删除）时创建其父目录与文件；
/// 已存在（或刚创建）的文件保证长度为声明的文件长度。
fn open_file_for_write(file: &StoredFile) -> Result<std::fs::File, StorageError> {
    // 选中文件同样允许 create(true) 重建（BF-PS-08）：truncate(false) 不破坏既有
    // 内容，随后 set_len 把长度补齐到声明长度；父目录一并幂等创建。
    if let Some(parent) = file.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let handle = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&file.path)?;
    if handle.metadata()?.len() != file.length {
        handle.set_len(file.length)?;
    }
    Ok(handle)
}

/// 路径是否不存在（仅 `NotFound` 视为未创建；权限等其他错误返回 `false`，
/// 让调用方保守地走正常读盘/报错路径）。
fn is_file_absent(path: &Path) -> bool {
    matches!(std::fs::metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

/// 由完整文件字节计算 BEP 52 文件 Merkle 根；空文件（无分片）返回 `None`。
/// 逻辑与历史 `verify_file_root` 内联实现保持一致，供已创建文件与全零文件共用。
fn compute_file_root(bytes: &[u8], info: &V2FileInfo) -> Option<[u8; 32]> {
    let blocks_per_piece = (info.piece_length as usize) / V2_BLOCK_SIZE;
    let mut piece_roots = Vec::new();
    for chunk in bytes.chunks(info.piece_length as usize) {
        piece_roots.push(piece_root_for_chunk(chunk, info, blocks_per_piece));
    }
    combine_piece_roots(piece_roots, blocks_per_piece)
}

/// 未创建文件按声明长度的全零内容计算 Merkle 根。
///
/// 不分配整个文件（可能达数十 GiB）：复用一块分片大小的零缓冲逐片喂入同一套
/// 分片根计算；`length == 0` 或分片长度非法时返回 `None`（与空文件校验一致）。
fn compute_zero_file_root(length: u64, info: &V2FileInfo) -> Option<[u8; 32]> {
    let piece_len = info.piece_length as usize;
    if length == 0 || piece_len == 0 {
        return None;
    }
    let blocks_per_piece = piece_len / V2_BLOCK_SIZE;
    let zero_chunk = vec![0u8; piece_len];
    let mut piece_roots = Vec::new();
    let mut start = 0u64;
    while start < length {
        let chunk_len = (length - start).min(piece_len as u64) as usize;
        piece_roots.push(piece_root_for_chunk(
            &zero_chunk[..chunk_len],
            info,
            blocks_per_piece,
        ));
        start += chunk_len as u64;
    }
    combine_piece_roots(piece_roots, blocks_per_piece)
}

/// 计算单个文件分片（`piece_length` 内的一段字节）的 Merkle 根。
fn piece_root_for_chunk(
    chunk: &[u8],
    info: &V2FileInfo,
    blocks_per_piece: usize,
) -> [u8; 32] {
    let mut leaves: Vec<[u8; 32]> = chunk
        .chunks(V2_BLOCK_SIZE)
        .map(v2_block_hash)
        .collect();
    if info.piece_count <= 1 {
        // 单分片文件：叶子补到实际块数的下一个 2 的幂（参考生成器行为）。
        let target = leaves.len().next_power_of_two();
        leaves.resize(target, [0u8; 32]);
    } else {
        // 多分片文件：每片子树补到 blocks_per_piece。
        leaves.resize(blocks_per_piece, [0u8; 32]);
    }
    merkle_root(&leaves)
}

/// 由各分片根组合出文件根；无分片（空文件）返回 `None`。
fn combine_piece_roots(
    mut piece_roots: Vec<[u8; 32]>,
    blocks_per_piece: usize,
) -> Option<[u8; 32]> {
    if piece_roots.is_empty() {
        return None;
    }
    if piece_roots.len() == 1 {
        return Some(piece_roots[0]);
    }
    // 多分片文件根：分片层补零到下一个 2 的幂，补的是“零分片根”。
    let zero_piece_root = merkle_root(&vec![[0u8; 32]; blocks_per_piece]);
    let target = piece_roots.len().next_power_of_two();
    piece_roots.resize(target, zero_piece_root);
    Some(merkle_root(&piece_roots))
}

/// 构造 v2 文件 Merkle 信息（hybrid 与 v2-only 共用）。
fn build_v2_files(meta: &TorrentMeta) -> Vec<V2FileInfo> {
    if meta.meta_version != 2 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (file_index, entry) in meta.files.iter().enumerate() {
        if entry.padding {
            continue;
        }
        let piece_count = entry
            .length
            .div_ceil(u64::from(meta.piece_length)) as u32;
        let root = entry.pieces_root.unwrap_or([0u8; 32]);
        let layer_hashes = meta
            .piece_layers
            .get(&root)
            .cloned()
            .unwrap_or_default();
        out.push(V2FileInfo {
            file_index,
            piece_length: meta.piece_length,
            piece_count,
            root,
            layer_hashes,
        });
    }
    out
}

/// 一次性 SHA-256（全限定 trait 路径，避免导入别名触发 unused 警告）。
fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(<Sha256 as sha2::Digest>::digest(data).as_slice());
    out
}

/// BEP 52：单个 16 KiB 块（末块可短）的 SHA-256 叶子哈希。
fn v2_block_hash(block: &[u8]) -> [u8; 32] {
    sha256_digest(block)
}

/// 二进制 Merkle 根：内部节点 = `SHA256(left || right)`。
/// 调用方需保证 `leaves` 长度为 2 的幂（缺失叶子已补 32 字节零哈希）。
fn merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level: Vec<[u8; 32]> = leaves.to_vec();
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

/// 校验单个 v2 分片的字节：
/// - 单分片文件（`piece_count == 1`）：叶子补到实际块数的下一个 2 的幂，与文件 root 比；
/// - 多分片文件：每片叶子补到 `blocks_per_piece`，与 `layer_hashes[local_piece]` 比。
fn verify_v2_piece_bytes(piece_bytes: &[u8], info: &V2FileInfo, local_piece: u32) -> bool {
    let blocks_per_piece = (info.piece_length as usize) / V2_BLOCK_SIZE;
    let mut leaves: Vec<[u8; 32]> = piece_bytes
        .chunks(V2_BLOCK_SIZE)
        .map(v2_block_hash)
        .collect();
    if leaves.is_empty() {
        return false;
    }
    if info.piece_count <= 1 {
        let target = leaves.len().next_power_of_two();
        leaves.resize(target, [0u8; 32]);
        merkle_root(&leaves) == info.root
    } else {
        leaves.resize(blocks_per_piece, [0u8; 32]);
        let root = merkle_root(&leaves);
        match info.layer_hashes.get(local_piece as usize) {
            Some(expected) => root == *expected,
            None => false,
        }
    }
}

/// 加锁并从中毒的锁中恢复（非测试代码不使用 unwrap/expect）。
fn lock_bool(mutex: &Mutex<Vec<bool>>) -> MutexGuard<'_, Vec<bool>> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
