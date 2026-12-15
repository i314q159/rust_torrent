//! 分片挑选（纯算法，无 I/O）。

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
mod tests;

/// 块请求大小上限（16 KiB）。
pub const BLOCK_SIZE: u32 = 16 * 1024;

/// 文件下载优先级；数值越大优先级越高，`Skip` 表示不下载。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum FilePriority {
    Skip = 0,
    Low = 1,
    Normal = 2,
    High = 3,
}

impl Default for FilePriority {
    fn default() -> Self {
        Self::Normal
    }
}

impl FilePriority {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Skip),
            1 => Some(Self::Low),
            2 => Some(Self::Normal),
            3 => Some(Self::High),
            _ => None,
        }
    }
}

/// 一次块下载请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId {
    pub piece: u32,
    pub begin: u32,
    pub length: u32,
}

/// 分片挑选状态：已拥有分片、peer 位图与在途请求。
pub struct Picker {
    piece_count: u32,
    piece_length: u32,
    total_length: u64,
    owned: Vec<bool>,
    availability: Vec<u32>,
    piece_priorities: Vec<FilePriority>,
    peers: HashMap<u64, Vec<bool>>,
    blocks: Vec<BlockId>,
    block_requests: Vec<Vec<u64>>,
    received_blocks: Vec<bool>,
    block_count_per_piece: Vec<u32>,
    owned_count: u32,
    rng_state: u64,
}

impl Picker {
    pub fn new(total_length: u64, piece_length: u32) -> Self {
        assert!(total_length > 0, "total length must be positive");
        assert!(piece_length > 0, "piece length must be positive");
        let piece_count_u64 = total_length.div_ceil(u64::from(piece_length));
        assert!(piece_count_u64 <= u64::from(u32::MAX), "piece count overflow");
        let piece_count = piece_count_u64 as u32;

        let mut blocks = Vec::new();
        let mut block_count_per_piece = Vec::with_capacity(piece_count as usize);
        for piece in 0..piece_count {
            let piece_len = piece_length_for(piece, piece_count, piece_length, total_length);
            let mut begin = 0u32;
            let mut count = 0u32;
            while begin < piece_len {
                let length = (piece_len - begin).min(BLOCK_SIZE);
                blocks.push(BlockId {
                    piece,
                    begin,
                    length,
                });
                begin += length;
                count += 1;
            }
            block_count_per_piece.push(count);
        }
        let block_requests = vec![Vec::new(); blocks.len()];
        let received_blocks = vec![false; blocks.len()];
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        let rng_state = seed
            ^ (blocks.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            | 1;

        Self {
            piece_count,
            piece_length,
            total_length,
            owned: vec![false; piece_count as usize],
            availability: vec![0; piece_count as usize],
            piece_priorities: vec![FilePriority::Normal; piece_count as usize],
            peers: HashMap::new(),
            blocks,
            block_requests,
            received_blocks,
            block_count_per_piece,
            owned_count: 0,
            rng_state,
        }
    }

    pub fn piece_count(&self) -> u32 {
        self.piece_count
    }

    pub fn piece_length(&self, piece: u32) -> u32 {
        piece_length_for(piece, self.piece_count, self.piece_length, self.total_length)
    }

    pub fn blocks_per_piece(&self, piece: u32) -> u32 {
        self.block_count_per_piece
            .get(piece as usize)
            .copied()
            .unwrap_or(0)
    }

    pub fn is_piece_owned(&self, piece: u32) -> bool {
        self.owned.get(piece as usize).copied().unwrap_or(false)
    }

    /// 所有必需分片（优先级不是 `Skip`）均已拥有即视为完成；全跳过时也视为完成。
    pub fn is_complete(&self) -> bool {
        self.piece_count > 0 && self.missing_required_count() == 0
    }

    /// 设置每个分片的优先级；长度不足补 `Normal`，多余忽略。
    /// 变为 `Skip` 的分片会清除在途请求并重置已接收标记。
    pub fn set_piece_priorities(&mut self, priorities: &[FilePriority]) {
        for (index, slot) in self.piece_priorities.iter_mut().enumerate() {
            *slot = priorities.get(index).copied().unwrap_or_default();
        }
        // 单次遍历所有块，仅清理新优先级为 Skip 的分片的在途请求与已接收标记。
        for (index, block) in self.blocks.iter().enumerate() {
            if self.piece_priorities[block.piece as usize] == FilePriority::Skip {
                self.block_requests[index].clear();
                self.received_blocks[index] = false;
            }
        }
    }

    /// 返回分片优先级；越界视为 `Normal`。
    pub fn piece_priority(&self, piece: u32) -> FilePriority {
        self.piece_priorities
            .get(piece as usize)
            .copied()
            .unwrap_or_default()
    }

    /// 需要下载的分片数（优先级不是 `Skip` 的分片）。
    pub fn required_piece_count(&self) -> u32 {
        self.piece_priorities
            .iter()
            .filter(|&&priority| priority != FilePriority::Skip)
            .count() as u32
    }

    /// 尚未拥有的必需分片数。
    pub fn missing_required_count(&self) -> u32 {
        self.piece_priorities
            .iter()
            .enumerate()
            .filter(|&(index, &priority)| {
                priority != FilePriority::Skip
                    && !self.owned.get(index).copied().unwrap_or(false)
            })
            .count() as u32
    }

    /// 注册或更新一个 peer 拥有的分片位图（长度不足视为 false，超出忽略）。
    pub fn add_peer(&mut self, peer: u64, pieces: &[bool]) {
        if let Some(old) = self.peers.remove(&peer) {
            self.decrement_availability(&old);
        }
        let mut normalized = vec![false; self.piece_count as usize];
        for (index, &has) in pieces.iter().enumerate().take(self.piece_count as usize) {
            normalized[index] = has;
            if has {
                self.availability[index] += 1;
            }
        }
        self.peers.insert(peer, normalized);
    }

    /// 记录 peer 新得到一个分片；未知 peer 会被懒注册为全 false 位图。
    /// 返回该 peer 是否新获得此分片（越界或此前已拥有返回 false）。
    pub fn peer_has_piece(&mut self, peer: u64, piece: u32) -> bool {
        if piece >= self.piece_count {
            return false;
        }
        let index = piece as usize;
        let piece_count = self.piece_count as usize;
        let bitmap = self
            .peers
            .entry(peer)
            .or_insert_with(|| vec![false; piece_count]);
        if !bitmap[index] {
            bitmap[index] = true;
            self.availability[index] += 1;
            true
        } else {
            false
        }
    }

    /// 返回该 peer 当前在途的块请求数（跨所有块统计）。
    pub fn in_flight_for(&self, peer: u64) -> usize {
        self.block_requests
            .iter()
            .map(|requests| requests.iter().filter(|&&owner| owner == peer).count())
            .sum()
    }

    /// 移除 peer：扣减可用性并清除它的在途请求。
    pub fn remove_peer(&mut self, peer: u64) {
        if let Some(old) = self.peers.remove(&peer) {
            self.decrement_availability(&old);
        }
        self.cancel_peer(peer);
    }

    /// 清除 peer 的所有在途请求（例如被 choke）。
    pub fn cancel_peer(&mut self, peer: u64) {
        for requests in &mut self.block_requests {
            requests.retain(|&owner| owner != peer);
        }
    }

    /// 为该 peer 挑选下一个待请求块。
    ///
    /// 先取最高优先级层（`High > Normal > Low`），层内 rarest-first + 随机打破平局；
    /// 无未请求候选时进入 endgame：允许向其他 peer 重复请求未跳过的分片，
    /// 同样先取最高优先级层，再按 rarest-first + 随机。绝不返回 `Skip` 分片的请求。
    pub fn pick_for_peer(&mut self, peer: u64) -> Option<BlockId> {
        let bitmap = self.peers.get(&peer)?.clone();

        let mut best_priority = FilePriority::Skip;
        let mut min_avail = u32::MAX;
        let mut unrequested = Vec::new();
        for (index, block) in self.blocks.iter().enumerate() {
            let piece_index = block.piece as usize;
            if self.owned[piece_index]
                || self.received_blocks[index]
                || !bitmap[piece_index]
                || !self.block_requests[index].is_empty()
            {
                continue;
            }
            let priority = self.piece_priorities[piece_index];
            if priority == FilePriority::Skip {
                continue;
            }
            let avail = self.availability[piece_index];
            if priority > best_priority {
                best_priority = priority;
                min_avail = avail;
                unrequested.clear();
                unrequested.push(index);
            } else if priority == best_priority {
                if avail < min_avail {
                    min_avail = avail;
                    unrequested.clear();
                    unrequested.push(index);
                } else if avail == min_avail {
                    unrequested.push(index);
                }
            }
        }

        let chosen = if !unrequested.is_empty() {
            unrequested[(self.next_u64() as usize) % unrequested.len()]
        } else {
            // endgame：所有可用块都已被请求时，允许向其他 peer 重复请求未跳过分片。
            let mut best_priority = FilePriority::Skip;
            let mut candidates: Vec<(u32, usize)> = Vec::new();
            for (index, block) in self.blocks.iter().enumerate() {
                let piece_index = block.piece as usize;
                if self.owned[piece_index] || self.received_blocks[index] || !bitmap[piece_index] {
                    continue;
                }
                let priority = self.piece_priorities[piece_index];
                if priority == FilePriority::Skip {
                    continue;
                }
                if self.block_requests[index].is_empty()
                    || self.block_requests[index].contains(&peer)
                {
                    continue;
                }
                if priority > best_priority {
                    best_priority = priority;
                    candidates.clear();
                    candidates.push((self.availability[piece_index], index));
                } else if priority == best_priority {
                    candidates.push((self.availability[piece_index], index));
                }
            }
            if candidates.is_empty() {
                return None;
            }
            let rarest_avail = candidates
                .iter()
                .map(|(avail, _)| *avail)
                .min()
                .unwrap_or(0);
            let rarest: Vec<usize> = candidates
                .into_iter()
                .filter(|(avail, _)| *avail == rarest_avail)
                .map(|(_, index)| index)
                .collect();
            rarest[(self.next_u64() as usize) % rarest.len()]
        };

        self.block_requests[chosen].push(peer);
        Some(self.blocks[chosen])
    }

    /// 记录 peer 交付了一个已请求的块；返回是否确实是该 peer 的在途请求。
    pub fn take_block(&mut self, peer: u64, block: &BlockId) -> bool {
        let Some(index) = self.blocks.iter().position(|candidate| candidate == block) else {
            return false;
        };
        let requests = &mut self.block_requests[index];
        let Some(position) = requests.iter().position(|&owner| owner == peer) else {
            return false;
        };
        requests.remove(position);
        true
    }

    /// 标记块已接收但分片尚未校验完成，避免在分片完成前重复请求该块。
    pub fn mark_block_received(&mut self, block: &BlockId) {
        if let Some(index) = self.blocks.iter().position(|candidate| candidate == block) {
            self.received_blocks[index] = true;
        }
    }

    /// 标记分片已校验完成；返回是否为首次拥有。
    pub fn mark_piece_owned(&mut self, piece: u32) -> bool {
        if piece >= self.piece_count {
            return false;
        }
        let index = piece as usize;
        if self.owned[index] {
            return false;
        }
        self.owned[index] = true;
        self.owned_count += 1;
        for (block_index, block) in self.blocks.iter().enumerate() {
            if block.piece == piece {
                self.block_requests[block_index].clear();
                self.received_blocks[block_index] = false;
            }
        }
        true
    }

    /// 返回按分片索引的已拥有位图副本。
    pub fn owned_bits(&self) -> Vec<bool> {
        self.owned.clone()
    }

    /// 校验失败后丢弃分片的在途记录，使这些块可被重新挑选。
    pub fn discard_piece(&mut self, piece: u32) {
        for (block_index, block) in self.blocks.iter().enumerate() {
            if block.piece == piece {
                self.block_requests[block_index].clear();
                self.received_blocks[block_index] = false;
            }
        }
    }

    fn decrement_availability(&mut self, bitmap: &[bool]) {
        for (index, &has) in bitmap.iter().enumerate() {
            if has {
                self.availability[index] = self.availability[index].saturating_sub(1);
            }
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }
}

/// 将文件级优先级映射为分片级优先级。
///
/// `files` 为 `(offset, length)` 列表；对每个长度 > 0 的文件，其覆盖分片
/// `first = offset / piece_length` 到 `last = (offset + length - 1) / piece_length`
/// 的分片优先级取与所有相交文件优先级的最大值（`Skip` 作为初始值，仅被 `Skip`
/// 文件覆盖的分片保持 `Skip`；与任意非跳过文件相交的边界分片取非跳过最大值；
/// 未被任何文件覆盖的分片与缺失优先级的文件按 `Normal`）。
/// `total_length == 0`（或 `piece_length == 0`）时返回空向量。
pub fn piece_priority_map(
    total_length: u64,
    piece_length: u32,
    files: &[(u64, u64)],
    priorities: &[FilePriority],
) -> Vec<FilePriority> {
    if total_length == 0 || piece_length == 0 {
        return Vec::new();
    }
    let piece_len = u64::from(piece_length);
    let piece_count_u64 = total_length.div_ceil(piece_len);
    let Ok(piece_count) = usize::try_from(piece_count_u64) else {
        return Vec::new();
    };
    let mut slots: Vec<Option<FilePriority>> = Vec::new();
    if slots.try_reserve_exact(piece_count).is_err() {
        return Vec::new();
    }
    slots.resize(piece_count, None);

    let last_piece = piece_count_u64 - 1;
    for (index, &(offset, length)) in files.iter().enumerate() {
        if length == 0 || offset >= total_length {
            continue;
        }
        let priority = priorities.get(index).copied().unwrap_or_default();
        let first = offset / piece_len;
        let last = offset
            .saturating_add(length - 1)
            .min(total_length - 1)
            / piece_len;
        let last = last.min(last_piece);
        let mut piece = first;
        while piece <= last {
            let Ok(slot_index) = usize::try_from(piece) else {
                break;
            };
            if let Some(slot) = slots.get_mut(slot_index) {
                match slot {
                    Some(existing) if *existing >= priority => {}
                    _ => *slot = Some(priority),
                }
            }
            if piece == u64::MAX {
                break;
            }
            piece += 1;
        }
    }

    slots
        .into_iter()
        .map(|priority| priority.unwrap_or_default())
        .collect()
}

fn piece_length_for(
    piece: u32,
    piece_count: u32,
    piece_length: u32,
    total_length: u64,
) -> u32 {
    if piece + 1 == piece_count {
        let start = u64::from(piece) * u64::from(piece_length);
        (total_length - start) as u32
    } else {
        piece_length
    }
}
