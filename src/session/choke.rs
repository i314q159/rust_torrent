//! 简化 tit-for-tat choking 选择器（纯同步逻辑）。

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChokeAction {
    Choke,
    Unchoke,
}

/// 在 interested 的 peer 中按已下载字节数降序（平局按 peer id 升序）选出最多 max_unchoked 个 unchoke。
pub(super) struct ChokeAlgorithm {
    max_unchoked: usize,
    interested: HashSet<u64>,
    choking: HashMap<u64, bool>,
    downloaded: HashMap<u64, u64>,
}

impl ChokeAlgorithm {
    pub(super) fn new(max_unchoked: usize) -> Self {
        Self {
            max_unchoked: max_unchoked.max(1),
            interested: HashSet::new(),
            choking: HashMap::new(),
            downloaded: HashMap::new(),
        }
    }

    pub(super) fn add_peer(&mut self, peer: u64) {
        self.choking.entry(peer).or_insert(true);
        self.downloaded.entry(peer).or_insert(0);
    }

    pub(super) fn remove_peer(&mut self, peer: u64) -> Vec<(u64, ChokeAction)> {
        self.interested.remove(&peer);
        self.choking.remove(&peer);
        self.downloaded.remove(&peer);
        self.recompute()
    }

    pub(super) fn set_interested(&mut self, peer: u64, interested: bool) {
        if interested {
            self.interested.insert(peer);
        } else {
            self.interested.remove(&peer);
        }
    }

    pub(super) fn record_download(&mut self, peer: u64, bytes: u64) {
        *self.downloaded.entry(peer).or_insert(0) += bytes;
    }

    // 运行时通过 recompute 返回的动作驱动；该查询仅在单元测试中断言内部状态。
    #[allow(dead_code)]
    pub(super) fn is_choking(&self, peer: u64) -> bool {
        self.choking.get(&peer).copied().unwrap_or(true)
    }

    /// 重新计算 choking 关系，只返回发生变化的动作。
    pub(super) fn recompute(&mut self) -> Vec<(u64, ChokeAction)> {
        let mut candidates: Vec<(u64, u64)> = self
            .interested
            .iter()
            .map(|peer| (*peer, self.downloaded.get(peer).copied().unwrap_or(0)))
            .collect();
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let unchoked: HashSet<u64> = candidates
            .into_iter()
            .take(self.max_unchoked)
            .map(|(peer, _)| peer)
            .collect();

        let mut peers: Vec<u64> = self.choking.keys().copied().collect();
        peers.sort_unstable();
        let mut actions = Vec::new();
        for peer in peers {
            let currently_choking = self.choking.get(&peer).copied().unwrap_or(true);
            let should_choke = !unchoked.contains(&peer);
            if currently_choking != should_choke {
                self.choking.insert(peer, should_choke);
                actions.push((
                    peer,
                    if should_choke {
                        ChokeAction::Choke
                    } else {
                        ChokeAction::Unchoke
                    },
                ));
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchokes_top_downloaded_interested_peers() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Unchoke)));
        assert!(actions.contains(&(3, ChokeAction::Unchoke)));
        assert!(!actions.iter().any(|(peer, _)| *peer == 1));
        assert!(!choke.is_choking(2));
        assert!(!choke.is_choking(3));
        assert!(choke.is_choking(1));
        assert!(choke.recompute().is_empty());
    }

    #[test]
    fn chokes_on_not_interested_and_promotes_next_peer() {
        let mut choke = ChokeAlgorithm::new(2);
        for peer in [1, 2, 3] {
            choke.add_peer(peer);
            choke.set_interested(peer, true);
        }
        choke.record_download(1, 100);
        choke.record_download(2, 500);
        choke.record_download(3, 300);
        let _ = choke.recompute();
        choke.set_interested(2, false);
        let actions = choke.recompute();
        assert!(actions.contains(&(2, ChokeAction::Choke)));
        assert!(actions.contains(&(1, ChokeAction::Unchoke)));
        assert!(choke.is_choking(2));
        assert!(!choke.is_choking(1));
    }

    #[test]
    fn ties_break_by_peer_id_and_remove_peer_promotes_waiting_peer() {
        let mut choke = ChokeAlgorithm::new(1);
        choke.add_peer(5);
        choke.add_peer(4);
        choke.set_interested(5, true);
        choke.set_interested(4, true);
        let actions = choke.recompute();
        assert_eq!(actions, vec![(4, ChokeAction::Unchoke)]);
        let actions = choke.remove_peer(4);
        assert_eq!(actions, vec![(5, ChokeAction::Unchoke)]);
        assert!(!choke.is_choking(5));
        assert!(choke.is_choking(4));
    }
}
