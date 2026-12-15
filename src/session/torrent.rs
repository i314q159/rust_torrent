use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;

use super::choke::{ChokeAction, ChokeAlgorithm};
use super::peer::{PeerCommand, PeerEvent, encode_bitfield, spawn_peer};
use super::{SessionInner, TorrentId, TorrentState, TorrentStatus};
use crate::metainfo::TorrentMeta;
use crate::picker::{BlockId, Picker};
use crate::storage::TorrentStorage;
use crate::tracker::{self, AnnounceEvent, AnnounceRequest};

const PER_PEER_PIPELINE: usize = 16;
const MAX_PEERS: usize = 50;
const MAX_UNCHOKED: usize = 4;
const EVENT_CHANNEL_CAPACITY: usize = 256;

struct PeerState {
    cmd_tx: mpsc::Sender<PeerCommand>,
    ctrl_tx: mpsc::UnboundedSender<PeerCommand>,
    task: JoinHandle<()>,
    choked: bool,
    am_choking: bool,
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
    let _ = run_torrent_inner(id, &meta, &storage, &shared, generation).await;
}

async fn run_torrent_inner(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    shared: &Arc<SessionInner>,
    generation: u64,
) -> Result<(), String> {
    let piece_count = storage.piece_count() as usize;
    let claimed = shared.load_resume_owned(meta, piece_count);
    let storage_clone = Arc::clone(storage);
    let (verified_owned, corrected) = match tokio::task::spawn_blocking(move || {
        let mut valid = claimed.clone();
        let mut corrected = false;
        for (index, claimed_bit) in claimed.iter().enumerate() {
            if *claimed_bit && !storage_clone.verify_piece(index as u32).unwrap_or(false) {
                valid[index] = false;
                corrected = true;
            }
        }
        (valid, corrected)
    })
    .await
    {
        Ok(result) => result,
        Err(err) => {
            let message = format!("storage verify task failed: {err}");
            let empty = Progress {
                downloaded: 0,
                uploaded: 0,
                completed_pieces: 0,
                connected_peers: 0,
            };
            publish_status(
                shared,
                id,
                meta,
                TorrentState::Failed,
                &empty,
                Some(message.clone()),
                generation,
            );
            return Err(message);
        }
    };
    if corrected {
        let shared = Arc::clone(shared);
        let meta = meta.clone();
        let storage = Arc::clone(storage);
        let owned = verified_owned.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = shared.save_progress(&meta, &storage, &owned);
        })
        .await;
    }

    let mut picker = Picker::new(meta.total_length, meta.piece_length);
    let mut progress = Progress {
        downloaded: 0,
        uploaded: 0,
        completed_pieces: 0,
        connected_peers: 0,
    };
    for (index, &owned) in verified_owned.iter().enumerate() {
        if owned && picker.mark_piece_owned(index as u32) {
            progress.completed_pieces += 1;
            progress.downloaded += storage.piece_length(index as u32) as u64;
        }
    }

    let (download_permit, seed_permit) = if picker.is_complete() {
        let slots = shared.seed_slots();
        let permit = match slots.acquire_owned().await {
            Ok(permit) => permit,
            Err(err) => {
                let message = format!("seed queue closed: {err}");
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Failed,
                    &progress,
                    Some(message.clone()),
                    generation,
                );
                return Err(message);
            }
        };
        (None, Some(permit))
    } else {
        let slots = shared.download_slots();
        let permit = match slots.acquire_owned().await {
            Ok(permit) => permit,
            Err(err) => {
                let message = format!("download queue closed: {err}");
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Failed,
                    &progress,
                    Some(message.clone()),
                    generation,
                );
                return Err(message);
            }
        };
        (Some(permit), None)
    };

    download(
        id,
        meta,
        storage,
        shared,
        generation,
        picker,
        progress,
        download_permit,
        seed_permit,
    )
    .await
}

async fn discover_peers(
    meta: &TorrentMeta,
    shared: &SessionInner,
    progress: &Progress,
) -> Result<Vec<SocketAddr>, String> {
    if meta.trackers.is_empty() {
        return Err("torrent has no trackers".to_owned());
    }
    let request = AnnounceRequest {
        info_hash: meta.info_hash.0,
        peer_id: shared.peer_id(),
        port: shared.config().listen_port,
        uploaded: progress.uploaded,
        downloaded: progress.downloaded,
        left: meta.total_length.saturating_sub(progress.downloaded),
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

#[allow(clippy::too_many_arguments)]
async fn download(
    id: TorrentId,
    meta: &TorrentMeta,
    storage: &Arc<TorrentStorage>,
    shared: &Arc<SessionInner>,
    generation: u64,
    picker: Picker,
    mut progress: Progress,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
) -> Result<(), String> {
    let seeding_only = picker.is_complete();
    let peer_addresses = match discover_peers(meta, shared, &progress).await {
        Ok(addresses) => addresses,
        Err(message) => {
            if seeding_only {
                publish_status(
                    shared,
                    id,
                    meta,
                    TorrentState::Completed,
                    &progress,
                    None,
                    generation,
                );
                return Ok(());
            }
            publish_status(
                shared,
                id,
                meta,
                TorrentState::Failed,
                &progress,
                Some(message.clone()),
                generation,
            );
            return Err(message);
        }
    };

    let (events_tx, events_rx) = mpsc::channel::<PeerEvent>(EVENT_CHANNEL_CAPACITY);
    let mut choke = ChokeAlgorithm::new(MAX_UNCHOKED);
    let initial_bitfield = encode_bitfield(&picker.owned_bits());
    let mut peers = HashMap::new();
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
        choke.add_peer(peer);
        let _ = handle.ctrl_tx.send(PeerCommand::Bitfield(initial_bitfield.clone()));
        peers.insert(
            peer,
            PeerState {
                cmd_tx: handle.cmd_tx,
                ctrl_tx: handle.ctrl_tx,
                task: handle.task,
                choked: true,
                am_choking: true,
            },
        );
    }
    drop(events_tx);
    progress.connected_peers = peers.len();

    let downloader = Downloader {
        id,
        meta,
        storage: Arc::clone(storage),
        shared: Arc::clone(shared),
        generation,
        progress,
        picker,
        peers,
        received_blocks: (0..storage.piece_count())
            .map(|_| HashSet::new())
            .collect(),
        events_rx,
        download_permit,
        seed_permit,
        seed_slots: shared.seed_slots(),
        seeding: seeding_only,
        choke,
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
    events_rx: mpsc::Receiver<PeerEvent>,
    download_permit: Option<OwnedSemaphorePermit>,
    seed_permit: Option<OwnedSemaphorePermit>,
    seed_slots: Arc<Semaphore>,
    seeding: bool,
    choke: ChokeAlgorithm,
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
        if self.seeding {
            self.publish_state(TorrentState::Completed, None);
        } else {
            self.publish_state(TorrentState::Downloading, None);
        }
        let result = self.run_loop().await;
        match &result {
            Ok(()) => self.publish_state(TorrentState::Completed, None),
            Err(message) => {
                if self.picker.is_complete() {
                    self.publish_state(TorrentState::Completed, None);
                } else {
                    self.publish_state(TorrentState::Failed, Some(message.clone()));
                }
            }
        }
        result
    }

    async fn run_loop(&mut self) -> Result<(), String> {
        loop {
            let Some(event) = self.events_rx.recv().await else {
                if self.picker.is_complete() {
                    return Ok(());
                }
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
                PeerEvent::Interested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, true);
                        self.apply_choke_actions();
                    }
                }
                PeerEvent::NotInterested { peer } => {
                    if self.peers.contains_key(&peer) {
                        self.choke.set_interested(peer, false);
                        self.apply_choke_actions();
                    }
                }
                PeerEvent::Request {
                    peer,
                    index,
                    begin,
                    length,
                } => {
                    self.handle_request(peer, index, begin, length).await?;
                }
                PeerEvent::Disconnected { peer, reason } => {
                    if let Some(state) = self.peers.remove(&peer) {
                        state.task.abort();
                    }
                    self.picker.remove_peer(peer);
                    let choke_actions = self.choke.remove_peer(peer);
                    self.apply_choke_action_list(choke_actions);
                    self.progress.connected_peers = self.peers.len();
                    self.publish_state(
                        if self.picker.is_complete() {
                            TorrentState::Completed
                        } else {
                            TorrentState::Downloading
                        },
                        None,
                    );
                    if self.peers.is_empty() {
                        if self.picker.is_complete() {
                            return Ok(());
                        }
                        return Err(format!("all peers disconnected before completion: {reason}"));
                    }
                }
                PeerEvent::Block { peer, block, data } => {
                    self.handle_block(peer, block, data).await?;
                }
                // wired in M3 Tasks 5-6: extended handshake/ut_metadata/ut_pex
                PeerEvent::Extended { .. } => {}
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
            match state.cmd_tx.try_send(PeerCommand::Request(block)) {
                Ok(()) => {}
                Err(_) => {
                    self.picker.take_block(peer, &block);
                    break;
                }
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

    async fn save_resume(&self) {
        let shared = Arc::clone(&self.shared);
        let meta = self.meta.clone();
        let storage = Arc::clone(&self.storage);
        let owned = self.picker.owned_bits();
        let _ = tokio::task::spawn_blocking(move || {
            shared.save_progress(&meta, &storage, &owned)
        })
        .await;
    }

    async fn enter_seeding(&mut self) -> Result<(), String> {
        self.seeding = true;
        self.download_permit = None;
        self.publish_state(TorrentState::Completed, None);
        let slots = Arc::clone(&self.seed_slots);
        let permit = slots
            .acquire_owned()
            .await
            .map_err(|err| format!("seed queue closed: {err}"))?;
        self.seed_permit = Some(permit);
        Ok(())
    }

    async fn handle_block(&mut self, peer: u64, block: BlockId, data: Vec<u8>) -> Result<(), String> {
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
                if valid {
                    self.choke.record_download(peer, u64::from(block.length));
                }
                let mut piece_ready = false;
                if valid && self.received_blocks[piece_index].insert(block.begin) {
                    self.picker.mark_block_received(&block);
                    self.shared.download_limiter().acquire(data.len()).await;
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
                            let have = PeerCommand::Have(piece);
                            for state in self.peers.values() {
                                let _ = state.ctrl_tx.send(have.clone());
                            }
                            self.save_resume().await;
                            if self.picker.is_complete() {
                                self.enter_seeding().await?;
                            } else {
                                self.publish_state(TorrentState::Downloading, None);
                            }
                        }
                    } else {
                        self.picker.discard_piece(piece);
                        self.received_blocks[piece_index].clear();
                    }
                }
            }
        }
        self.apply_choke_actions();
        self.fill_unchoked().await;
        Ok(())
    }

    fn apply_choke_actions(&mut self) {
        let actions = self.choke.recompute();
        self.apply_choke_action_list(actions);
    }

    fn apply_choke_action_list(&mut self, actions: Vec<(u64, ChokeAction)>) {
        for (peer, action) in actions {
            let Some(state) = self.peers.get_mut(&peer) else {
                continue;
            };
            match action {
                ChokeAction::Unchoke => {
                    if state.am_choking && state.ctrl_tx.send(PeerCommand::Unchoke).is_ok() {
                        state.am_choking = false;
                    }
                }
                ChokeAction::Choke => {
                    if !state.am_choking && state.ctrl_tx.send(PeerCommand::Choke).is_ok() {
                        state.am_choking = true;
                    }
                }
            }
        }
    }

    async fn handle_request(
        &mut self,
        peer: u64,
        index: u32,
        begin: u32,
        length: u32,
    ) -> Result<(), String> {
        let Some(state) = self.peers.get(&peer) else {
            return Ok(());
        };
        if state.am_choking || length == 0 || length > crate::picker::BLOCK_SIZE {
            return Ok(());
        }
        if state.cmd_tx.capacity() == 0 {
            return Ok(());
        }
        if index >= self.storage.piece_count() || !self.picker.is_piece_owned(index) {
            return Ok(());
        }
        let piece_len = self.storage.piece_length(index) as u64;
        if u64::from(begin) + u64::from(length) > piece_len {
            return Ok(());
        }
        self.shared.upload_limiter().acquire(length as usize).await;
        let storage = Arc::clone(&self.storage);
        let data = match tokio::task::spawn_blocking(move || {
            storage.read_block(index, begin, length)
        })
        .await
        {
            Ok(Ok(data)) => data,
            Ok(Err(err)) => return Err(format!("storage read failed: {err}")),
            Err(err) => return Err(format!("storage task failed: {err}")),
        };
        let sent = match self.peers.get(&peer) {
            Some(state) => state
                .cmd_tx
                .try_send(PeerCommand::Piece { index, begin, data })
                .is_ok(),
            None => false,
        };
        if sent {
            self.progress.uploaded += u64::from(length);
            self.publish_state(
                if self.picker.is_complete() {
                    TorrentState::Completed
                } else {
                    TorrentState::Downloading
                },
                None,
            );
        }
        Ok(())
    }
}
