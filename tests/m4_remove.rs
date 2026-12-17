mod common;

use std::path::PathBuf;
use std::time::Duration;

use rust_torrent::session::{
    DEFAULT_LISTEN_PORT, Session, SessionClient, SessionConfig, SessionError,
};
use tokio::sync::oneshot;

async fn reply<T>(rx: oneshot::Receiver<Result<T, SessionError>>) -> Result<T, SessionError> {
    tokio::time::timeout(Duration::from_secs(15), rx)
        .await
        .expect("command reply timed out")
        .expect("command reply channel dropped")
}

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
async fn remove_torrent_deletes_files_and_persists() {
    let files_data = [
        ("part_a.bin", make_bytes(32_768, 251, 1)),
        ("part_b.bin", make_bytes(32_768, 241, 2)),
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
    let info_hash = meta.info_hash;

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let keep_path = save_dir.path.join("keep.txt");
    std::fs::write(&keep_path, b"keep me").unwrap();
    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .add_torrent(meta, save_dir.path.clone())
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    let first_path = save_dir.path.join("bundle").join("part_a.bin");
    let second_path = save_dir.path.join("bundle").join("part_b.bin");
    assert!(first_path.exists());
    assert!(second_path.exists());
    let torrent_path = data_dir
        .path
        .join("torrents")
        .join(format!("{}.torrent", info_hash.to_hex()));
    let resume_path = data_dir
        .path
        .join("torrents")
        .join(format!("{}.resume.json", info_hash.to_hex()));
    assert!(torrent_path.exists());
    assert!(resume_path.exists());

    session.remove_torrent(id, true).unwrap();
    assert!(session.status(id).is_none());
    assert!(!first_path.exists());
    assert!(!second_path.exists());
    assert!(!save_dir.path.join("bundle").exists());
    assert_eq!(std::fs::read(&keep_path).unwrap(), b"keep me".to_vec());
    assert!(!torrent_path.exists());
    assert!(!resume_path.exists());
    assert!(matches!(
        session.remove_torrent(id, true),
        Err(SessionError::UnknownTorrent(found)) if found == id
    ));
    assert!(session.snapshot().torrents.is_empty());

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn remove_torrent_without_deleting_keeps_files() {
    let content = make_bytes(40_000, 233, 7);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);
    let info_hash = meta.info_hash;

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .add_torrent(meta, save_dir.path.clone())
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    let data_path = save_dir.path.join("data.bin");
    assert_eq!(std::fs::read(&data_path).unwrap(), content);
    let torrent_path = data_dir
        .path
        .join("torrents")
        .join(format!("{}.torrent", info_hash.to_hex()));
    let resume_path = data_dir
        .path
        .join("torrents")
        .join(format!("{}.resume.json", info_hash.to_hex()));
    assert!(torrent_path.exists());
    assert!(resume_path.exists());

    session.remove_torrent(id, false).unwrap();
    assert!(session.status(id).is_none());
    assert_eq!(std::fs::read(&data_path).unwrap(), content);
    assert!(!torrent_path.exists());
    assert!(!resume_path.exists());
    assert!(matches!(
        session.remove_torrent(id, false),
        Err(SessionError::UnknownTorrent(_))
    ));

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn apply_config_clamps_and_persists() {
    let data_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).unwrap();
    let applied = session
        .apply_config(SessionConfig {
            listen_port: 0,
            download_limit: Some(0),
            upload_limit: Some(4096),
            max_active_downloads: 0,
            max_active_seeds: 5000,
            max_connections: 999,
            download_dir: PathBuf::from("C:/downloads"),
            dht_enabled: false,
            pex_enabled: false,
            minimize_to_tray: false,
            close_to_tray: true,
            start_minimized: true,
            ..SessionConfig::default()
        })
        .unwrap();
    assert_eq!(applied.listen_port, DEFAULT_LISTEN_PORT);
    assert_eq!(applied.download_limit, None);
    assert_eq!(applied.upload_limit, Some(4096));
    assert_eq!(applied.max_active_downloads, 1);
    assert_eq!(applied.max_active_seeds, 1024);
    assert_eq!(applied.max_connections, 200);
    assert_eq!(applied.download_dir, PathBuf::from("C:/downloads"));
    assert!(!applied.dht_enabled);
    assert!(!applied.pex_enabled);
    assert!(!applied.minimize_to_tray);
    assert!(applied.close_to_tray);
    assert!(applied.start_minimized);
    assert_eq!(session.config(), applied);
    assert_eq!(session.download_limit(), None);
    assert_eq!(session.upload_limit(), Some(4096));

    // 现有 API 更新限速时不能丢掉其它新字段。
    session.set_download_limit(Some(8192)).unwrap();
    session.set_upload_limit(Some(0)).unwrap();
    let updated = session.config();
    assert_eq!(updated.download_limit, Some(8192));
    assert_eq!(updated.upload_limit, None);
    assert_eq!(updated.max_connections, 200);
    assert_eq!(updated.download_dir, applied.download_dir);
    assert!(!updated.pex_enabled);
    assert!(!updated.dht_enabled);
    assert!(updated.close_to_tray);
    assert!(updated.start_minimized);

    // 下界钳制同样生效并持久化。
    let clamped_low = session
        .apply_config(SessionConfig {
            max_connections: 0,
            ..applied.clone()
        })
        .unwrap();
    assert_eq!(clamped_low.max_connections, 1);
    assert_eq!(clamped_low.download_limit, None);
    assert_eq!(session.config(), clamped_low);
    drop(session);

    let reopened = Session::open(&data_dir.path).unwrap();
    assert_eq!(reopened.config(), clamped_low);
    assert_eq!(reopened.download_limit(), None);
    assert_eq!(reopened.upload_limit(), Some(4096));
    drop(reopened);
}

/// BF-SC-04：在下载进行中（detached blocking 写块可能仍在飞行）remove，
/// abort+join+settled 删除后数据文件必须消失且不会被在途写复活；actor 仍可服务。
#[tokio::test]
async fn remove_during_active_block_writes() {
    for iteration in 0..6u32 {
        let content = make_bytes(6_000_000, 251, iteration as u8);
        let placeholder = common::single_file_torrent(
            "active.bin",
            &content,
            16_384,
            "http://127.0.0.1:1/announce",
        );
        let (seeder_addr, seeder_task) =
            common::spawn_seeder(placeholder, content.clone()).await;
        let (tracker_addr, _tracker_requests, tracker_task) =
            common::spawn_http_tracker(vec![seeder_addr]).await;
        let tracker_url = format!("http://{tracker_addr}/announce");
        let meta = common::single_file_torrent("active.bin", &content, 16_384, &tracker_url);

        let data_dir = common::TempDir::new();
        let save_dir = common::TempDir::new();
        let session = Session::open(&data_dir.path).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        let client = SessionClient::spawn(session);

        // 等到至少一个分片完成（说明写块已发生），制造 remove 与在途写的竞态窗口。
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let poll = tokio::time::timeout(
                Duration::from_secs(2),
                client.details(id).unwrap(),
            )
            .await;
            if let Ok(Ok(Some(details))) = poll {
                if details.pieces_owned.iter().any(|owned| *owned) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // 通过 client 走 BF-CMD-01 的异步 Remove（abort+join+settled delete）。
        let remove_rx = client.remove(id, true).unwrap();
        reply(remove_rx)
            .await
            .unwrap_or_else(|error| panic!("iteration {iteration}: remove failed: {error:?}"));

        let data_path = save_dir.path.join("active.bin");
        assert!(
            !data_path.exists(),
            "iteration {iteration}: data file must be deleted after remove"
        );

        // 等待 detached blocking 写收尾，确认文件不会被复活。
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !data_path.exists(),
            "iteration {iteration}: data file resurrected by a detached blocking write"
        );

        // actor 未被删除流程拖死：后续 Details 命令正常回复（id 已移除 → None）。
        let details = tokio::time::timeout(
            Duration::from_secs(5),
            client.details(id).unwrap(),
        )
        .await
        .expect("actor must remain responsive after remove")
        .expect("details channel dropped");
        assert!(details.is_none());

        drop(client);
        seeder_task.abort();
        tracker_task.abort();
    }
}
