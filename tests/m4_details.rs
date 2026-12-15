mod common;

use std::sync::Arc;
use std::time::Duration;

use rust_torrent::picker::FilePriority::{Normal, Skip};
use rust_torrent::session::{
    AddTorrentOptions, Session, SessionConfig, SessionEvent, TorrentState,
};
use tokio::sync::broadcast;

fn make_bytes(len: usize, modulo: u32, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|index| ((index as u32 % modulo) as u8).wrapping_add(salt))
        .collect()
}

fn concat_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut content = Vec::new();
    for (_, data) in files {
        content.extend_from_slice(data);
    }
    content
}

#[tokio::test]
async fn snapshot_watch_details_and_events_track_download() {
    let data = make_bytes(70 * 1024, 251, 7);
    let total_length = data.len() as u64;
    let piece_length = 32_768u32;
    let total_pieces = total_length.div_ceil(u64::from(piece_length)) as u32;
    let placeholder = common::single_file_torrent(
        "payload.bin",
        &data,
        piece_length,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, data.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("payload.bin", &data, piece_length, &tracker_url);
    let info_hash_hex = meta.info_hash.to_hex();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    });
    let mut snapshots = session.subscribe_snapshot();
    let mut events = session.subscribe_events();
    let id = session
        .add_torrent(meta, dir.path.clone())
        .unwrap();

    let mut saw_rate = false;
    let mut saw_seed = false;
    let mut completed_status = None;
    let collected = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), snapshots.changed()).await {
                Ok(Ok(())) => {}
                _ => break,
            }
            let snapshot = Arc::clone(&snapshots.borrow_and_update());
            let Some(status) = snapshot.torrents.iter().find(|status| status.id == id) else {
                continue;
            };
            if status.download_rate > 0 {
                saw_rate = true;
            }
            if status.connected_seeds == 1 {
                saw_seed = true;
            }
            if status.state == TorrentState::Completed {
                completed_status = Some(status.clone());
                break;
            }
        }
    })
    .await;
    assert!(
        collected.is_ok(),
        "download did not complete within timeout: {completed_status:?}"
    );
    let final_status = completed_status.expect("expected a Completed snapshot");
    assert!(
        saw_rate,
        "expected at least one snapshot with download_rate > 0"
    );
    assert_eq!(final_status.total_length, total_length);
    assert_eq!(final_status.selected_length, total_length);
    assert_eq!(final_status.selected_downloaded, total_length);
    assert_eq!(final_status.completed_pieces, total_pieces);
    assert_eq!(final_status.total_pieces, total_pieces);
    assert_eq!(final_status.save_path, dir.path);
    assert_eq!(final_status.downloaded, total_length);
    assert!(
        saw_seed || final_status.connected_seeds == 1,
        "expected connected_seeds == 1 in at least one snapshot"
    );

    let mut received_events = Vec::new();
    let got_completed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let done = matches!(
                        &event,
                        SessionEvent::Completed { id: event_id, .. } if *event_id == id
                    );
                    received_events.push(event);
                    if done {
                        return true;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await;
    assert_eq!(
        got_completed.ok(),
        Some(true),
        "events: {received_events:?}"
    );
    assert!(
        received_events.iter().any(|event| matches!(
            event,
            SessionEvent::TorrentAdded { id: event_id, name }
                if *event_id == id && name == "payload.bin"
        )),
        "missing TorrentAdded in {received_events:?}"
    );
    assert!(
        received_events.iter().any(|event| matches!(
            event,
            SessionEvent::Completed { id: event_id, name }
                if *event_id == id && name == "payload.bin"
        )),
        "missing Completed in {received_events:?}"
    );

    let details = session.torrent_details(id).expect("details should exist");
    assert_eq!(details.id, id);
    assert_eq!(details.name, "payload.bin");
    assert_eq!(details.info_hash.as_deref(), Some(info_hash_hex.as_str()));
    assert_eq!(details.save_path, dir.path);
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].index, 0);
    assert_eq!(details.files[0].path, "payload.bin");
    assert_eq!(details.files[0].length, total_length);
    assert_eq!(details.files[0].downloaded, total_length);
    assert_eq!(details.files[0].priority, Normal);
    assert_eq!(details.pieces_owned, vec![true; total_pieces as usize]);
    assert!(
        details
            .trackers
            .iter()
            .any(|tracker| tracker.url == tracker_url && !tracker.message.is_empty()),
        "trackers: {:?}",
        details.trackers
    );

    let peer_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut peers = details.peers.clone();
    while peers.is_empty() && tokio::time::Instant::now() < peer_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Some(latest) = session.torrent_details(id) {
            peers = latest.peers;
        }
    }
    for peer in &peers {
        assert_eq!(peer.total_pieces, total_pieces);
    }
    if !peers.is_empty() {
        assert!(
            peers
                .iter()
                .any(|peer| peer.is_seed && peer.pieces_have == total_pieces),
            "expected a full seed peer in {peers:?}"
        );
    }

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn details_reflect_skipped_file_with_selected_metrics() {
    let files_data = [
        ("part_a.bin", make_bytes(16_384, 251, 1)),
        ("part_b.bin", make_bytes(16_384, 241, 2)),
        ("part_c.bin", make_bytes(16_384, 239, 3)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: dir.path.clone(),
                file_priorities: vec![Normal, Skip, Normal],
                start_paused: false,
            },
        )
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.total_length, 49_152);
    assert_eq!(status.selected_length, 32_768);
    assert_eq!(status.selected_downloaded, 32_768);
    assert_eq!(status.completed_pieces, 2);
    assert_eq!(status.total_pieces, 3);

    let details = session.torrent_details(id).expect("details should exist");
    assert_eq!(details.files.len(), 3);
    assert_eq!(details.files[0].path, "part_a.bin");
    assert_eq!(details.files[0].downloaded, 16_384);
    assert_eq!(details.files[0].priority, Normal);
    assert_eq!(details.files[1].path, "part_b.bin");
    assert_eq!(details.files[1].priority, Skip);
    assert_eq!(details.files[1].downloaded, 0);
    assert_eq!(details.files[2].path, "part_c.bin");
    assert_eq!(details.files[2].downloaded, 16_384);
    assert_eq!(details.files[2].priority, Normal);
    assert_eq!(details.pieces_owned, vec![true, false, true]);

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn failed_torrent_emits_error_event() {
    let data = make_bytes(16_384, 251, 5);
    let mut meta = common::single_file_torrent(
        "orphan.bin",
        &data,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    meta.trackers.clear();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let mut events = session.subscribe_events();
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut failed_status = None;
    while tokio::time::Instant::now() < deadline {
        if let Some(status) = session.status(id) {
            if status.state == TorrentState::Failed && status.error.is_some() {
                failed_status = Some(status);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let failed_status = failed_status.expect("torrent without trackers should fail");
    assert!(
        failed_status
            .error
            .as_deref()
            .is_some_and(|message| !message.is_empty())
    );

    let mut received = Vec::new();
    let outcome = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let is_error = matches!(
                        &event,
                        SessionEvent::Error { id: event_id, .. } if *event_id == id
                    );
                    received.push(event);
                    if is_error {
                        return true;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await;
    assert_eq!(outcome.ok(), Some(true), "events: {received:?}");
    let error_message = received
        .iter()
        .find_map(|event| match event {
            SessionEvent::Error {
                id: event_id,
                message,
                ..
            } if *event_id == id => Some(message.clone()),
            _ => None,
        })
        .expect("Error event should be present");
    assert!(!error_message.is_empty());

    // 任务失败后不应再重复产生 Error 事件。
    let settle = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if matches!(
                        &event,
                        SessionEvent::Error { id: event_id, .. } if *event_id == id
                    ) {
                        return true;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await;
    assert!(
        settle.is_err(),
        "duplicate Error event after failure: {settle:?}"
    );

    drop(session);
}
