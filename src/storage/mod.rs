//! 文件布局、按块读写与分片 SHA-1 校验。

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use crate::metainfo::TorrentMeta;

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
}

/// 一个 torrent 的全部文件布局，支持按 torrent 字节偏移跨文件读写。
pub struct TorrentStorage {
    files: Vec<StoredFile>,
    piece_length: u32,
    piece_hashes: Vec<[u8; 20]>,
    total_length: u64,
    save_path: PathBuf,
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
            let optional = !selected.get(index).copied().unwrap_or(false);
            if !optional {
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
            });
        }
        Ok(Self {
            files,
            piece_length: meta.piece_length,
            piece_hashes: meta.pieces.clone(),
            total_length: meta.total_length,
            save_path: root_path,
        })
    }

    pub fn piece_count(&self) -> u32 {
        self.piece_hashes.len() as u32
    }

    pub fn piece_length(&self, piece: u32) -> usize {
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

    /// 写入某个分片内偏移处的块数据，可跨越多个文件。
    pub fn write_block(&self, piece: u32, begin: u32, data: &[u8]) -> Result<(), StorageError> {
        let piece_len = self.checked_piece_len(piece)?;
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
            let mut handle = open_file_for_write(file)?;
            handle.seek(SeekFrom::Start(local_offset))?;
            handle.write_all(&remaining[..take])?;
            remaining = &remaining[take..];
            torrent_offset += take as u64;
        }
        Ok(())
    }

    /// 读取某个分片内偏移处的块数据，可跨越多个文件。
    pub fn read_block(&self, piece: u32, begin: u32, len: u32) -> Result<Vec<u8>, StorageError> {
        let piece_len = self.checked_piece_len(piece)?;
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
                Err(error) if error.kind() == ErrorKind::NotFound && file.optional => {
                    // 尚未创建的可选文件按全 0 处理；out 已初始化为 0。
                }
                Err(error) => return Err(error.into()),
            }
            filled += take;
            torrent_offset += take as u64;
        }
        Ok(out)
    }

    /// 读取整个分片并校验 SHA-1。
    pub fn verify_piece(&self, piece: u32) -> Result<bool, StorageError> {
        let piece_len = self.checked_piece_len(piece)?;
        let data = self.read_block(piece, 0, piece_len as u32)?;
        let digest = Sha1::digest(&data);
        let mut hash = [0u8; 20];
        hash.copy_from_slice(digest.as_slice());
        Ok(hash == self.piece_hashes[piece as usize])
    }

    fn checked_piece_len(&self, piece: u32) -> Result<usize, StorageError> {
        if piece as usize >= self.piece_hashes.len() {
            return Err(StorageError::InvalidPiece(piece));
        }
        Ok(self.piece_length(piece))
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
