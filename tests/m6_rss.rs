//! M6 Task 3（RSS 订阅与自动下载）集成测试。
//!
//! 所有订阅与 .torrent 均来自 `127.0.0.1` 的本地 HTTP 服务器；测试显式开启
//! `rss_allow_private`（SSRF 防护默认拒绝环回地址），任务以
//! `start_paused = true` 添加，不产生任何外网访问。

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rust_torrent::bencode::{Value, encode};
use rust_torrent::session::{
    MAX_RSS_RETRIES, RssFeedConfig, RssItemState, RssRule, Session, SessionClient, SessionError,
    TorrentState,
};

fn bencode_dict(entries: &[(&[u8], Value)]) -> BTreeMap<Vec<u8>, Value> {
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.to_vec(), value.clone());
    }
    map
}

/// 构造单文件 .torrent 字节（无 tracker，不会产生任何外网通告）。
fn single_file_torrent_bytes(name: &str, data: &[u8], piece_length: u32) -> Vec<u8> {
    let mut pieces = Vec::new();
    for chunk in data.chunks(piece_length as usize) {
        pieces.extend_from_slice(&common::sha1_of(chunk));
    }
    let info = Value::Dict(bencode_dict(&[
        (b"length", Value::Int(data.len() as i64)),
        (b"name", Value::Bytes(name.as_bytes().to_vec())),
        (b"piece length", Value::Int(i64::from(piece_length))),
        (b"pieces", Value::Bytes(pieces)),
    ]));
    encode(&Value::Dict(bencode_dict(&[(b"info", info)])))
}

/// 打开会话并显式允许访问环回地址（测试要求）。
async fn open_session(data_dir: &Path, save_dir: &Path) -> Session {
    let session = Session::open(data_dir).expect("open session");
    let mut config = session.config();
    config.rss_allow_private = true;
    config.download_dir = save_dir.to_path_buf();
    session.apply_config(config).expect("apply config");
    session
}

/// 构造一条启用状态的自动下载规则（按标题关键字匹配，添加后暂停）。
fn movie_rule(save_dir: &Path, keyword: &str) -> RssRule {
    let mut rule = RssRule::new(1, "Movies").expect("rule");
    rule.must_contain = vec![keyword.to_owned()];
    rule.save_path = Some(save_dir.to_path_buf());
    rule.start_paused = true;
    rule
}

/// 等待快照中的任务数量达到期望值（快照每 250ms 发布一次）。
async fn wait_snapshot_torrents(client: &SessionClient, expected: usize) -> usize {
    let mut rx = client.snapshot_receiver();
    for _ in 0..50 {
        let count = rx.borrow_and_update().torrents.len();
        if count == expected {
            return count;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    rx.borrow_and_update().torrents.len()
}

#[tokio::test]
async fn matching_item_is_downloaded_once() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-movie.bin", b"rss movie payload", 16_384);
    let (file_url, _file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/movie.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-1", "Movie 1080p Bluray", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    let feed = RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed config");
    session.set_rss_feeds(vec![feed]).expect("set feeds");
    session
        .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
        .expect("set rules");

    // 命中规则：条目被发现并自动下载。
    let added = session.refresh_rss(None).await.expect("refresh");
    assert_eq!(added, 1);
    let items = session.rss_items(None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item.guid, "guid-1");
    assert_eq!(items[0].state, RssItemState::Downloaded);
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert!(session.rss_errors().is_empty());

    // 再次刷新：同一 GUID 不重复展示、不重复下载。
    let added_again = session.refresh_rss(None).await.expect("second refresh");
    assert_eq!(added_again, 0);
    assert_eq!(session.rss_items(None).len(), 1);
    assert_eq!(session.snapshot().torrents.len(), 1);
}

#[tokio::test]
async fn non_matching_item_is_ignored() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-doc.bin", b"rss doc payload", 16_384);
    let (file_url, file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/doc.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-1", "Documentary 720p", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    session
        .set_rss_feeds(vec![RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")])
        .expect("set feeds");
    session
        .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
        .expect("set rules");

    let added = session.refresh_rss(None).await.expect("refresh");
    assert_eq!(added, 1, "条目应被发现");
    let items = session.rss_items(None);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].state,
        RssItemState::Pending,
        "未命中规则的条目保持待处理"
    );
    assert_eq!(session.snapshot().torrents.len(), 0, "未命中规则不得下载");
    assert_eq!(file_requests.load(Ordering::SeqCst), 0, "不得请求 .torrent");
}

#[tokio::test]
async fn refresh_interval_is_respected() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let feed_doc = common::rss_document("Test Feed", &[]);
    let (feed_url, requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    let now_ms = 1_700_000_000_000_i64;
    session.set_rss_clock_for_tests(Some(now_ms));

    let mut feed = RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed");
    feed.refresh_interval = Duration::from_secs(300); // 5 分钟（允许的最小间隔）
    session.set_rss_feeds(vec![feed]).expect("set feeds");

    // 未到刷新时间：调度器不发起抓取。
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    // 距上次抓取 299 秒：仍未到期。
    session.set_rss_clock_for_tests(Some(now_ms + 299_000));
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    // 距上次抓取 301 秒：到期，调度器抓取一次。
    session.set_rss_clock_for_tests(Some(now_ms + 301_000));
    let mut count = 0usize;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        count = requests.load(Ordering::SeqCst);
        if count > 0 {
            break;
        }
    }
    assert_eq!(count, 1, "到期后应抓取一次");
}

#[tokio::test]
async fn manual_refresh_and_download_work() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-manual.bin", b"rss manual payload", 16_384);
    let (file_url, file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/manual.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-manual", "Manual Movie 1080p", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    let client = SessionClient::spawn(session);

    let feeds_rx = client
        .set_rss_feeds(vec![RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")])
        .expect("send feeds");
    feeds_rx.await.expect("recv feeds").expect("set feeds");

    // 尚无规则：手动刷新只发现条目，不自动下载。
    let refresh_rx = client.refresh_rss(Some(1)).expect("send refresh");
    let added = refresh_rx.await.expect("recv refresh").expect("refresh");
    assert_eq!(added, 1);
    let items_rx = client.rss_items(None).expect("send items");
    let items = items_rx.await.expect("recv items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, RssItemState::Pending);
    assert_eq!(wait_snapshot_torrents(&client, 0).await, 0);
    assert_eq!(file_requests.load(Ordering::SeqCst), 0);

    // 手动下载：沿用匹配规则的保存路径与暂停设置。
    let rules_rx = client
        .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
        .expect("send rules");
    rules_rx.await.expect("recv rules").expect("set rules");
    let download_rx = client.rss_download(1, "guid-manual").expect("send download");
    let id = download_rx
        .await
        .expect("recv download")
        .expect("manual download");
    assert_eq!(wait_snapshot_torrents(&client, 1).await, 1);
    assert_eq!(file_requests.load(Ordering::SeqCst), 1);

    let details_rx = client.details(id).expect("send details");
    let details = details_rx.await.expect("recv details").expect("details");
    assert_eq!(details.name, "rss-manual.bin");
    assert_eq!(details.save_path, save_dir.path);

    // 条目状态变为已下载，错误列表为空。
    let items_rx = client.rss_items(None).expect("send items");
    let items = items_rx.await.expect("recv items");
    assert_eq!(items[0].state, RssItemState::Downloaded);
    let errors_rx = client.rss_errors().expect("send errors");
    let errors = errors_rx.await.expect("recv errors");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[tokio::test]
async fn duplicate_item_is_not_redownloaded_after_restart() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-restart.bin", b"rss restart payload", 16_384);
    let (file_url, file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/restart.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-restart", "Restart Movie 1080p", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    {
        let session = open_session(&data_dir.path, &save_dir.path).await;
        session
            .set_rss_feeds(vec![
                RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")
            ])
            .expect("set feeds");
        session
            .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
            .expect("set rules");
        let added = session.refresh_rss(None).await.expect("refresh");
        assert_eq!(added, 1);
        assert_eq!(session.snapshot().torrents.len(), 1);
    }

    // 历史已落盘（rss_history.json），重启后不再自动下载。
    assert!(
        data_dir.path.join("rss_history.json").exists(),
        "RSS 去重历史应落盘"
    );
    let session = open_session(&data_dir.path, &save_dir.path).await;
    let added = session.refresh_rss(None).await.expect("refresh after restart");
    assert_eq!(added, 0, "已下载条目不应再次计为新增");
    assert_eq!(
        session.snapshot().torrents.len(),
        1,
        "重启后只应恢复既有任务，不新增下载"
    );
    assert_eq!(file_requests.load(Ordering::SeqCst), 1, "不得重复请求 .torrent");
    let items = session.rss_items(None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, RssItemState::Downloaded);
}

#[tokio::test]
async fn feed_error_is_reported_and_retried_later() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-retry.bin", b"rss retry payload", 16_384);
    let (file_url, _file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/retry.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-retry", "Retry Movie 1080p", Some(enclosure.as_str()))],
    );
    let (feed_url, requests, _feed_task) = common::spawn_http_scripted(vec![
        (500, "text/plain", b"server error".to_vec()),
        (200, "application/rss+xml", feed_doc.into_bytes()),
    ])
    .await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    session
        .set_rss_feeds(vec![RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")])
        .expect("set feeds");
    session
        .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
        .expect("set rules");

    // 首次抓取失败：错误被记录，条目保持为空。
    let err = session
        .refresh_rss(Some(1))
        .await
        .expect_err("first refresh must fail");
    assert!(matches!(err, SessionError::Rss(_)), "unexpected error: {err}");
    let errors = session.rss_errors();
    assert!(!errors.is_empty(), "抓取失败应记录错误");
    assert!(
        errors.iter().any(|message| message.contains("refresh failed")),
        "unexpected errors: {errors:?}"
    );
    assert!(session.rss_items(None).is_empty());
    assert_eq!(session.snapshot().torrents.len(), 0);

    // 稍后重试：抓取成功并自动下载。
    let added = session.refresh_rss(Some(1)).await.expect("second refresh");
    assert_eq!(added, 1);
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failed_download_is_retried_up_to_the_limit() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    // .torrent 地址始终返回 500：自动下载必然失败。
    let (file_url, file_requests, _file_task) =
        common::spawn_http_response(500, "text/plain", b"broken".to_vec()).await;
    let enclosure = format!("{file_url}/broken.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-broken", "Broken Movie 1080p", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    session.set_rss_retry_base_for_tests(Duration::ZERO);
    session
        .set_rss_feeds(vec![RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")])
        .expect("set feeds");
    session
        .set_rss_rules(vec![movie_rule(&save_dir.path, "1080p")])
        .expect("set rules");

    for _ in 0..MAX_RSS_RETRIES {
        let _ = session.refresh_rss(Some(1)).await;
    }
    assert_eq!(
        file_requests.load(Ordering::SeqCst),
        MAX_RSS_RETRIES as usize,
        "自动下载最多尝试 MAX_RSS_RETRIES 次"
    );
    let items = session.rss_items(None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, RssItemState::Failed);
    assert_eq!(items[0].retries, MAX_RSS_RETRIES);
    assert!(items[0].error.is_some(), "失败条目应记录错误文本");
    assert!(!session.rss_errors().is_empty());

    // 达到重试上限后不再尝试。
    let _ = session.refresh_rss(Some(1)).await;
    assert_eq!(file_requests.load(Ordering::SeqCst), MAX_RSS_RETRIES as usize);
}

#[tokio::test]
async fn invalid_configuration_is_rejected() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = open_session(&data_dir.path, &save_dir.path).await;

    // 非法 URL（仅 http/https）。
    let invalid = RssFeedConfig {
        id: 1,
        url: "ftp://example.org/rss".to_owned(),
        name: "Bad".to_owned(),
        enabled: true,
        refresh_interval: Duration::from_secs(1800),
    };
    let err = session
        .set_rss_feeds(vec![invalid])
        .expect_err("invalid URL must be rejected");
    assert!(matches!(err, SessionError::Rss(_)), "unexpected error: {err}");

    // 重复订阅 id。
    let feed = RssFeedConfig::new(1, "http://127.0.0.1:1/rss", "Feed").expect("feed");
    let err = session
        .set_rss_feeds(vec![feed.clone(), feed.clone()])
        .expect_err("duplicate id must be rejected");
    assert!(matches!(err, SessionError::Rss(_)), "unexpected error: {err}");

    // 空规则名。
    let err = session
        .set_rss_rules(vec![RssRule {
            id: 1,
            name: "  ".to_owned(),
            ..RssRule::default()
        }])
        .expect_err("empty rule name must be rejected");
    assert!(matches!(err, SessionError::Rss(_)), "unexpected error: {err}");

    // 未知订阅 id。
    let err = session
        .refresh_rss(Some(999))
        .await
        .expect_err("unknown feed id must be rejected");
    assert!(
        matches!(err, SessionError::UnknownRssFeed(999)),
        "unexpected error: {err}"
    );

    // 未知条目 guid 的手动下载。
    let err = session
        .rss_download(1, "missing-guid")
        .await
        .expect_err("unknown guid must be rejected");
    assert!(matches!(err, SessionError::Rss(_)), "unexpected error: {err}");
}

#[tokio::test]
async fn rss_feeds_and_rules_are_persisted() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let feed = RssFeedConfig::new(7, "http://127.0.0.1:1/rss", "Persisted").expect("feed");
    let rule = movie_rule(&save_dir.path, "1080p");
    {
        let session = open_session(&data_dir.path, &save_dir.path).await;
        session.set_rss_feeds(vec![feed.clone()]).expect("set feeds");
        session
            .set_rss_rules(vec![rule.clone()])
            .expect("set rules");
    }

    let session = open_session(&data_dir.path, &save_dir.path).await;
    let feeds = session.rss_feeds();
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0].id, 7);
    assert_eq!(feeds[0].url, feed.url);
    let rules = session.rss_rules();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name, rule.name);
    assert_eq!(rules[0].must_contain, rule.must_contain);
    assert_eq!(rules[0].save_path, rule.save_path);
    assert!(rules[0].start_paused);
}

/// 规则命中后添加的任务应带上规则的类别与标签。
#[tokio::test]
async fn matched_rule_applies_category_and_tags() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = single_file_torrent_bytes("rss-meta.bin", b"rss meta payload", 16_384);
    let (file_url, _file_requests, _file_task) =
        common::spawn_http_response(200, "application/x-bittorrent", torrent_bytes).await;
    let enclosure = format!("{file_url}/meta.torrent");
    let feed_doc = common::rss_document(
        "Test Feed",
        &[("guid-meta", "Meta Movie 1080p", Some(enclosure.as_str()))],
    );
    let (feed_url, _feed_requests, _feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_doc.into_bytes()).await;

    let session = open_session(&data_dir.path, &save_dir.path).await;
    session
        .set_rss_feeds(vec![RssFeedConfig::new(1, feed_url.as_str(), "Test Feed").expect("feed")])
        .expect("set feeds");
    let mut rule = movie_rule(&save_dir.path, "1080p");
    rule.category = Some("Movies".to_owned());
    rule.add_tags = vec!["rss".to_owned()];
    session.set_rss_rules(vec![rule]).expect("set rules");

    let added = session.refresh_rss(None).await.expect("refresh");
    assert_eq!(added, 1);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    assert_eq!(snapshot.torrents[0].category.as_deref(), Some("Movies"));
    assert_eq!(snapshot.torrents[0].tags, vec!["rss"]);
    // 规则要求暂停：任务不会自动开始。
    assert_eq!(snapshot.torrents[0].state, TorrentState::Paused);
}
