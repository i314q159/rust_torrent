//! 文件布局、按块读写与分片 SHA-1 校验。

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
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
}

#[derive(Debug, Clone)]
struct StoredFile {
    path: PathBuf,
    offset: u64,
    length: u64,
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
        let root_path = save_path.as_ref().to_path_buf();
        std::fs::create_dir_all(&root_path)?;
        let single_file = meta.files.len() == 1
            && meta.files[0].path.len() == 1
            && meta.files[0].path[0] == meta.name;
        let mut files = Vec::with_capacity(meta.files.len());
        for entry in &meta.files {
            let mut relative = PathBuf::new();
            if !single_file {
                relative.push(&meta.name);
            }
            for component in &entry.path {
                relative.push(component);
            }
            let path = root_path.join(relative);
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
            files.push(StoredFile {
                path,
                offset: entry.offset,
                length: entry.length,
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
            let metadata = std::fs::metadata(&file.path)?;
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
            let mut handle = OpenOptions::new().write(true).open(&file.path)?;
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
            let mut handle = OpenOptions::new().read(true).open(&file.path)?;
            handle.seek(SeekFrom::Start(local_offset))?;
            handle.read_exact(&mut out[filled..filled + take])?;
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
        self.files
            .iter()
            .find(|file| offset >= file.offset && offset < file.offset + file.length)
            .ok_or_else(|| StorageError::OutOfBounds(format!("offset {offset} is outside all files")))
    }
}
