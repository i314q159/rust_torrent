use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::peer::{PeerCommand, PeerEvent, spawn_peer};
use super::{SessionInner, TorrentId, TorrentState, TorrentStatus};
use crate::metainfo::TorrentMeta;
use crate::picker::{BlockId, Picker};
use crate::storage::TorrentStorage;
use crate::tracker::{self, AnnounceEvent, AnnounceRequest};

const PER_PEER_PIPELINE: usize = 16;
const MAX_PEERS: usize = 50;

struct PeerState {
    cmd_tx: mpsc::Sender<PeerCommand>,
    task: JoinHandle<()>,
    choked: bool,
}

struct Progress {
    downloaded: u64,
    uploaded: u64,
    completed_pieces: u32,
    connected_peers: usize,
}

fn publish_status(
    shared: &SessionInner,
    id: TorrentId,
    meta: &TorrentMeta,
    state: TorrentState,
    progress: &Progress,
    error: Option<String>,
    generation: u64,
) {
    shared.set_status_for(generation, TorrentStatus {
        id,
        state,
        name: meta.name.clone(),
        total_length: meta.total_length,
        downloaded: progress.downloaded,
        uploaded: progress.uploaded,
        total_pieces: meta.pieces.len() as u32,
        completed_pieces: progress.completed_pieces,
        connected_peers: progress.connected_peers,
        error,
    });
}

pub(super) async fn run_torrent(
    id: TorrentId,
    meta: TorrentMeta,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
    generation: u64,
) {
    let slots = shared.download_slots();
    let Ok(permit) = slots.acquire_owned().await else {
        return;
    };
    let _ = download(id, &meta, &storage, &shared, generation).await;
    drop(permit);
}

async fn discover_peers(
    meta: &TorrentMeta,
    shared: &SessionInner,
) -> Result<Vec<std::net::SocketAddr>, String> {
    if meta.trackers.is_empty() {
        return Err("torrent has no trackers".to_owned());
    }
    let request = AnnounceRequest {
        info_hash: meta.info_hash.0,
        peer_id: shared.peer_id(),
        port: shared.config().listen_port,
        uploaded: 0,
        downloaded: 0,
        left: meta.total_length,
        event: AnnounceEvent::Started,
    };
    let mut last_error = None;
    for url in &meta.trackers {
        match tracker::announce(url, &request).await {
            Ok(response) => {
                if !response.peers.is_empty() {
                    return Ok(response.peers);
                }
                last_error = Some(format!("{url}: tracker returned no peers"));
            }
            Err(err) => {
                last_error = Some(format!("{url}: {err}"));
            }
        }
    }
    Err(match last_error {
        Some(message) => format!("tracker announce failed: {message}"),
        None => "tracker returned no peers".to_owned(),
    })
}

async fn download(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    shared: &Arc<SessionInner>,
    generation: u64,
) -> Result<(), String> {
    let zero_progress = Progress {
        downloaded: 0,
        uploaded: 0,
        completed_pieces: 0,
        connected_peers: 0,
    };
    let peer_addresses = match discover_peers(meta, shared).await {
        Ok(addresses) => addresses,
        Err(message) => {
            publish_status(
                shared,
                id,
                meta,
                TorrentState::Failed,
                &zero_progress,
                Some(message.clone()),
                generation,
            );
            return Err(message);
        }
    };

    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let mut peers: HashMap<u64, PeerState> = HashMap::new();
    let mut seen = HashSet::new();
    let mut next_peer = 1u64;
    for address in peer_addresses
        .into_iter()
        .filter(|address| seen.insert(*address))
        .take(MAX_PEERS)
    {
        let peer = next_peer;
        next_peer += 1;
        let handle = spawn_peer(
            peer,
            address,
            meta.info_hash.0,
            shared.peer_id(),
            storage.piece_count(),
            events_tx.clone(),
        );
        peers.insert(
            peer,
            PeerState {
                cmd_tx: handle.cmd_tx,
                task: handle.task,
                choked: true,
            },
        );
    }
    drop(events_tx);

    let downloader = Downloader {
        id,
        meta,
        storage: Arc::clone(storage),
        shared: Arc::clone(shared),
        generation,
        progress: Progress {
            downloaded: 0,
            uploaded: 0,
            completed_pieces: 0,
            connected_peers: peers.len(),
        },
        picker: Picker::new(meta.total_length, meta.piece_length),
        peers,
        received_blocks: (0..storage.piece_count()).map(|_| HashSet::new()).collect(),
        events_rx,
    };
    downloader.run().await
}

struct Downloader<'a> {
    id: TorrentId,
    meta: &'a TorrentMeta,
    storage: Arc<TorrentStorage>,
    shared: Arc<SessionInner>,
    generation: u64,
    progress: Progress,
    picker: Picker,
    peers: HashMap<u64, PeerState>,
    received_blocks: Vec<HashSet<u32>>,
    events_rx: mpsc::UnboundedReceiver<PeerEvent>,
}

impl Drop for Downloader<'_> {
    fn drop(&mut self) {
        for state in self.peers.values() {
            state.task.abort();
        }
    }
}

impl Downloader<'_> {
    fn publish_state(&self, state: TorrentState, error: Option<String>) {
        publish_status(
            &self.shared,
            self.id,
            self.meta,
            state,
            &self.progress,
            error,
            self.generation,
        );
    }

    async fn run(mut self) -> Result<(), String> {
        self.publish_state(TorrentState::Downloading, None);
        let result = self.run_loop().await;
        match &result {
            Ok(()) => self.publish_state(TorrentState::Completed, None),
            Err(message) => self.publish_state(TorrentState::Failed, Some(message.clone())),
        }
        result
    }

    async fn run_loop(&mut self) -> Result<(), String> {
        loop {
            let Some(event) = self.events_rx.recv().await else {
                return Err("all peers disconnected before completion".to_owned());
            };
            match event {
                PeerEvent::Bitfield { peer, pieces } => {
                    if self.peers.contains_key(&peer) {
                        self.picker.add_peer(peer, &pieces);
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Have { peer, piece } => {
                    if self.peers.contains_key(&peer) {
                        self.picker.peer_has_piece(peer, piece);
                        self.fill_pipeline(peer).await;
                    }
                }
                PeerEvent::Unchoked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = false;
                    }
                    self.fill_pipeline(peer).await;
                }
                PeerEvent::Choked { peer } => {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.choked = true;
                    }
                    self.picker.cancel_peer(peer);
                }
                PeerEvent::Interested { .. }
                | PeerEvent::NotInterested { .. }
                | PeerEvent::Request { .. } => {}
                PeerEvent::Disconnected { peer, reason } => {
                    if let Some(state) = self.peers.remove(&peer) {
                        state.task.abort();
                    }
                    self.picker.remove_peer(peer);
                    self.progress.connected_peers = self.peers.len();
                    self.publish_state(TorrentState::Downloading, None);
                    if self.peers.is_empty() {
                        return Err(format!(
                            "all peers disconnected before completion: {reason}"
                        ));
                    }
                }
                PeerEvent::Block { peer, block, data } => {
                    if self.handle_block(peer, block, data).await? {
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn fill_pipeline(&mut self, peer: u64) {
        let Some(state) = self.peers.get_mut(&peer) else {
            return;
        };
        if state.choked {
            return;
        }
        while self.picker.in_flight_for(peer) < PER_PEER_PIPELINE {
            let Some(block) = self.picker.pick_for_peer(peer) else {
                break;
            };
            if state.cmd_tx.try_send(PeerCommand::Request(block)).is_err() {
                self.picker.take_block(peer, &block);
                break;
            }
        }
    }

    async fn fill_unchoked(&mut self) {
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, state)| !state.choked)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in ids {
            self.fill_pipeline(peer).await;
        }
    }

    async fn handle_block(
        &mut self,
        peer: u64,
        block: BlockId,
        data: Vec<u8>,
    ) -> Result<bool, String> {
        let piece = block.piece;
        let was_requested = self.picker.take_block(peer, &block);
        if was_requested {
            let piece_index = piece as usize;
            if piece_index < self.received_blocks.len() && !self.picker.is_piece_owned(piece) {
                let expected_len = self.storage.piece_length(piece);
                let valid = block.length as usize == data.len()
                    && (block.begin as usize)
                        .checked_add(data.len())
                        .is_some_and(|end| end <= expected_len);
                let mut piece_ready = false;
                if valid && self.received_blocks[piece_index].insert(block.begin) {
                    let storage = Arc::clone(&self.storage);
                    let begin = block.begin;
                    let write_result = tokio::task::spawn_blocking(move || {
                        storage.write_block(piece, begin, &data)
                    })
                    .await;
                    match write_result {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => return Err(format!("storage write failed: {err}")),
                        Err(err) => return Err(format!("storage task failed: {err}")),
                    }
                    if self.received_blocks[piece_index].len()
                        == self.picker.blocks_per_piece(piece) as usize
                    {
                        piece_ready = true;
                    }
                }
                if piece_ready {
                    let storage = Arc::clone(&self.storage);
                    let verified = match tokio::task::spawn_blocking(move || {
                        storage.verify_piece(piece)
                    })
                    .await
                    {
                        Ok(Ok(verified)) => verified,
                        Ok(Err(err)) => return Err(format!("storage verify failed: {err}")),
                        Err(err) => return Err(format!("storage task failed: {err}")),
                    };
                    if verified {
                        if self.picker.mark_piece_owned(piece) {
                            self.progress.completed_pieces += 1;
                            self.progress.downloaded += self.storage.piece_length(piece) as u64;
                            self.publish_state(TorrentState::Downloading, None);
                            if self.picker.is_complete() {
                                return Ok(true);
                            }
                        }
                    } else {
                        self.picker.discard_piece(piece);
                        self.received_blocks[piece_index].clear();
                    }
                }
            }
        }
        self.fill_unchoked().await;
        Ok(false)
    }
}
