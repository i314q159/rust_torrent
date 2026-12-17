//! M6 Task 4（搜索插件）集成测试。
//!
//! 全部插件与搜索结果均来自 `127.0.0.1` 的本地 HTTP 服务器；插件目录由测试
//! 临时目录提供，不访问外网。

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::net::TcpListener;

use rust_torrent::session::{
    AddTorrentOptions, LogLevel, PluginKind, SearchResult, Session, SessionError,
};

/// 写入一个插件文件（内容为插件 JSON 文本）。
fn write_plugin(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).expect("write plugin file");
}

/// 构造一个 JSON 插件描述。
fn json_plugin(name: &str, url: &str) -> String {
    format!(
        r#"{{
  "name": "{name}",
  "url": "{url}",
  "kind": "json",
  "categories": ["all", "movies"],
  "fields": {{
    "title": "$.title",
    "size": "$.size",
    "seeders": "$.seeders",
    "leechers": "$.leechers",
    "magnet": "$.magnet"
  }}
}}"#
    )
}

/// 构造一个 RSS 插件描述。
fn rss_plugin(name: &str, url: &str) -> String {
    format!(
        r#"{{
  "name": "{name}",
  "url": "{url}",
  "kind": "rss",
  "categories": ["all", "movies"]
}}"#
    )
}

/// 打开会话并把搜索插件目录指向测试目录。
fn open_session(data_dir: &Path, plugin_dir: &Path) -> Session {
    let session = Session::open(data_dir).expect("open session");
    let mut config = session.config();
    config.search_plugin_dir = Some(plugin_dir.to_path_buf());
    session.apply_config(config).expect("apply config");
    session
}

/// 构造不含 tracker 的单文件 .torrent 字节（加入会话后不会产生任何外网通告）。
fn trackerless_torrent_bytes(name: &str, data: &[u8], piece_length: u32) -> Vec<u8> {
    use rust_torrent::bencode::{Value, encode};
    let mut pieces = Vec::new();
    for chunk in data.chunks(piece_length as usize) {
        pieces.extend_from_slice(&common::sha1_of(chunk));
    }
    let mut info = std::collections::BTreeMap::new();
    info.insert(b"length".to_vec(), Value::Int(data.len() as i64));
    info.insert(b"name".to_vec(), Value::Bytes(name.as_bytes().to_vec()));
    info.insert(
        b"piece length".to_vec(),
        Value::Int(i64::from(piece_length)),
    );
    info.insert(b"pieces".to_vec(), Value::Bytes(pieces));
    let mut root = std::collections::BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    encode(&Value::Dict(root))
}

/// 接受连接后永不响应的本地服务器（用于触发搜索超时）。
async fn spawn_stalled_http() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            // 保持连接打开但不返回任何响应。
            held.push(socket);
        }
    });
    (addr, task)
}

#[tokio::test]
async fn plugins_are_loaded_and_validated() {
    let data_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();

    write_plugin(
        &plugin_dir.path,
        "good.json",
        &rss_plugin("good", "http://127.0.0.1:9/rss?q={query}"),
    );
    write_plugin(&plugin_dir.path, "broken.json", "{ this is not json ");
    write_plugin(&plugin_dir.path, "missing.json", r#"{"name": "missing"}"#);
    write_plugin(&plugin_dir.path, "ignored.txt", "not a plugin");

    let session = open_session(&data_dir.path, &plugin_dir.path);
    let plugins = session.search_plugins();
    assert_eq!(
        plugins.len(),
        1,
        "只有合法插件应被加载，实际: {plugins:?}"
    );
    assert_eq!(plugins[0].name, "good");
    assert_eq!(plugins[0].kind, PluginKind::Rss);
    assert!(plugins[0].categories.contains(&"all".to_owned()));

    // 被跳过的插件必须留下警告日志。
    let warnings: Vec<String> = session
        .logs(0, LogLevel::Warn)
        .into_iter()
        .map(|entry| entry.message)
        .collect();
    assert!(
        warnings.iter().any(|message| message.contains("broken.json")),
        "非法 JSON 插件应记录警告: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|message| message.contains("missing.json")),
        "缺字段插件应记录警告: {warnings:?}"
    );
}

#[tokio::test]
async fn rss_plugin_parses_results() {
    let data_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();

    let feed = common::rss_document(
        "Local Feed",
        &[
            ("guid-1", "First Movie", Some("http://127.0.0.1:9/first.torrent")),
            ("guid-2", "Second Movie", None),
        ],
    );
    let (base_url, requests, server) =
        common::spawn_http_response(200, "application/rss+xml", feed.into_bytes()).await;
    write_plugin(
        &plugin_dir.path,
        "local-rss.json",
        &rss_plugin("local-rss", &format!("{base_url}/rss?q={{query}}")),
    );

    let session = open_session(&data_dir.path, &plugin_dir.path);
    let results = session
        .search("local-rss", "movie", None)
        .await
        .expect("rss search should succeed");
    assert_eq!(results.len(), 2, "RSS 条目应全部解析: {results:?}");
    assert_eq!(results[0].title, "First Movie");
    assert_eq!(results[0].source, "local-rss");
    assert_eq!(
        results[0].torrent_url.as_deref(),
        Some("http://127.0.0.1:9/first.torrent")
    );
    assert_eq!(results[1].title, "Second Movie");
    // 没有 enclosure 时回退到条目自身的 link。
    assert_eq!(
        results[1].torrent_url.as_deref(),
        Some("http://127.0.0.1/item/1")
    );
    assert_eq!(requests.load(Ordering::Relaxed), 1);

    server.abort();
}

#[tokio::test]
async fn json_plugin_maps_fields() {
    let data_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();

    let document = common::json_search_document(&[(
        "Mapped Movie",
        4_096,
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
    )]);
    let (base_url, _requests, server) =
        common::spawn_http_response(200, "application/json", document.into_bytes()).await;
    write_plugin(
        &plugin_dir.path,
        "local-json.json",
        &json_plugin("local-json", &format!("{base_url}/search?q={{query}}")),
    );

    let session = open_session(&data_dir.path, &plugin_dir.path);
    let results = session
        .search("local-json", "mapped", None)
        .await
        .expect("json search should succeed");
    assert_eq!(results.len(), 1, "JSON 结果应被解析: {results:?}");
    let result = &results[0];
    assert_eq!(result.title, "Mapped Movie");
    assert_eq!(result.size, Some(4_096));
    assert_eq!(result.seeders, Some(3));
    assert_eq!(result.leechers, Some(1));
    assert_eq!(
        result.magnet.as_deref(),
        Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")
    );
    assert_eq!(result.source, "local-json");

    server.abort();
}

#[tokio::test]
async fn search_timeout_and_oversize_are_errors() {
    let data_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();

    // 超时：服务器接受连接后不返回任何响应。
    let (stalled_addr, stalled) = spawn_stalled_http().await;
    write_plugin(
        &plugin_dir.path,
        "stalled.json",
        &rss_plugin("stalled", &format!("http://{stalled_addr}/rss?q={{query}}")),
    );
    let session = open_session(&data_dir.path, &plugin_dir.path);
    session.set_search_limits_for_tests(
        Duration::from_millis(300),
        1024 * 1024,
        1000,
    );
    let error = session
        .search("stalled", "movie", None)
        .await
        .expect_err("stalled server should time out");
    match error {
        SessionError::Search(message) => {
            assert!(
                message.contains("timed out"),
                "超时错误应说明超时: {message}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // 超限：响应体超过引擎的响应上限。
    let (base_url, _requests, server) =
        common::spawn_http_response(200, "text/plain", vec![b'x'; 4096]).await;
    write_plugin(
        &plugin_dir.path,
        "oversize.json",
        &rss_plugin("oversize", &format!("{base_url}/rss?q={{query}}")),
    );
    let session = open_session(&data_dir.path, &plugin_dir.path);
    session.set_search_limits_for_tests(Duration::from_secs(5), 1024, 1000);
    let error = session
        .search("oversize", "movie", None)
        .await
        .expect_err("oversize response should be rejected");
    match error {
        SessionError::Search(message) => {
            assert!(
                message.contains("exceeds maximum size"),
                "超限错误应说明超出响应上限: {message}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    stalled.abort();
    server.abort();
}

#[tokio::test]
async fn search_result_can_be_added_to_session() {
    let data_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let torrent_bytes = trackerless_torrent_bytes("search-hit.bin", b"search payload", 16_384);
    let (file_url, _requests, server) = common::spawn_http_response(
        200,
        "application/x-bittorrent",
        torrent_bytes.clone(),
    )
    .await;

    let session = open_session(&data_dir.path, &plugin_dir.path);
    let mut config = session.config();
    config.download_dir = save_dir.path.clone();
    session.apply_config(config).expect("apply config");

    // URL 结果：先抓取 .torrent 再加入会话。
    let url_result = SearchResult {
        title: "search hit".to_owned(),
        size: Some(14),
        magnet: None,
        torrent_url: Some(format!("{file_url}/hit.torrent")),
        source: "local".to_owned(),
        ..Default::default()
    };
    let mut options = AddTorrentOptions::new(save_dir.path.clone());
    options.start_paused = true;
    let id = session
        .add_search_result(&url_result, options)
        .await
        .expect("url search result should be added");
    assert_eq!(session.status(id).expect("status").name, "search-hit.bin");

    // 磁力结果：走磁力登记路径（暂停启动，不产生任何网络访问）。
    let magnet_result = SearchResult {
        title: "magnet hit".to_owned(),
        magnet: Some(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=magnet-hit"
                .to_owned(),
        ),
        source: "local".to_owned(),
        ..Default::default()
    };
    let mut options = AddTorrentOptions::new(save_dir.path.clone());
    options.start_paused = true;
    let magnet_id = session
        .add_search_result(&magnet_result, options)
        .await
        .expect("magnet search result should be added");
    assert_ne!(magnet_id, id);
    assert_eq!(session.snapshot().torrents.len(), 2);

    // 两者都缺失时必须报错而不是静默失败。
    let error = session
        .add_search_result(
            &SearchResult {
                title: "empty".to_owned(),
                ..Default::default()
            },
            AddTorrentOptions::new(save_dir.path.clone()),
        )
        .await
        .expect_err("result without magnet or url should fail");
    assert!(matches!(error, SessionError::Search(_)), "{error:?}");

    server.abort();
}
