//! M6 Task 9：M6 高级功能综合验收测试。
//!
//! 用例 `m6_acceptance_flow_through_client` 按真实用户路径把 M6 的能力串成一条链，
//! 且**只通过 `SessionClient` 的命令 + 快照**驱动会话层（不调用任何会话内部私有 API）：
//!
//! 1. 添加任务并设置类别 / 标签；
//! 2. 自动管理规则对后续添加的任务生效，并可对现有任务重新应用；
//! 3. 本地 RSS 源按规则自动下载，重复刷新不重复下载（去重）；
//! 4. 本地搜索插件返回结果，并把结果加入会话；
//! 5. 带宽调度在窗口内生效、窗口外恢复常规限速，替代限速可即时切换；
//! 6. 制作 v1 / hybrid / v2 种子并加入会话，由本地 leecher 下载完成且内容一致；
//! 7. 日志与统计可查询，并导出为文本 / CSV；
//! 8. 切换语言后无头渲染正常；
//! 9. 删除任务并清理数据文件。
//!
//! 约束：
//! - 全部 HTTP / tracker / peer 都指向 `127.0.0.1` 的本地服务器，不访问外网；
//! - 带宽调度使用 `Session::set_schedule_time_for_tests` 注入的固定时间，不依赖真实时钟；
//! - 会话数据目录、下载目录、插件目录都来自 `tests/common/mod.rs` 的 `TempDir`。

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use eframe::egui;
use rust_torrent::metainfo::TorrentMeta;
use rust_torrent::metainfo::create::{CreateOptions, TorrentVersion};
use rust_torrent::session::store::Persistence;
use rust_torrent::session::stats::STATS_CSV_HEADER;
use rust_torrent::session::{
    AddTorrentOptions, AutoRule, BandwidthSchedule, LogLevel, RssFeedConfig, RssItemState, RssRule,
    ScheduleEntry, Session, SessionClient, SessionConfig, SessionSnapshot, SessionStats, TorrentId,
    TorrentState, TorrentStatus,
};
use rust_torrent::ui::i18n::{self, Language};
use rust_torrent::ui::state::SearchField;
use rust_torrent::ui::toolbar::{ToolbarSearch, ToolbarState, show_toolbar};
use tokio::sync::{oneshot, watch};

/// 命令回执最长等待时间。
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// 等待快照状态变化的最长时间。
const STATE_TIMEOUT: Duration = Duration::from_secs(30);
/// 等待 leecher 下载完成的最长时间。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// 2024-01-01 是周一：用于构造注入给调度器的固定时间。
fn monday(hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2024, 1, 1)
        .expect("2024-01-01 是合法日期")
        .and_hms_opt(hour, minute, 0)
        .expect("合法时间")
}

/// 等待命令回执并解包；超时与通道关闭都给出可读失败信息。
async fn reply<T>(rx: oneshot::Receiver<T>) -> T {
    tokio::time::timeout(REPLY_TIMEOUT, rx)
        .await
        .expect("命令回执超时（命令 actor 未在 30 s 内回复）")
        .expect("命令回执通道已关闭（会话已退出？）")
}

/// 取一个当前空闲的回环端口（仅用于测试，存在极小的重用竞态）。
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 临时端口");
    listener.local_addr().expect("读取临时端口").port()
}

/// 构造带合法 40 位 hex info hash 的磁力链接。
fn magnet_uri(seed: u8, name: &str) -> String {
    format!(
        "magnet:?xt=urn:btih:{}&dn={}",
        format!("{seed:02x}").repeat(20),
        name
    )
}

/// 以暂停状态添加任务的选项。
fn paused_options(save_path: &std::path::Path) -> AddTorrentOptions {
    AddTorrentOptions {
        save_path: save_path.to_path_buf(),
        start_paused: true,
        ..Default::default()
    }
}

/// 等待快照满足条件并返回当时的快照。
async fn wait_snapshot(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    what: &str,
    predicate: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    let wait = async {
        loop {
            {
                let snapshot = snapshots.borrow_and_update();
                if predicate(&snapshot) {
                    return Arc::clone(&snapshot).as_ref().clone();
                }
            }
            if snapshots.changed().await.is_err() {
                panic!("等待 {what} 期间快照通道已关闭");
            }
        }
    };
    tokio::time::timeout(STATE_TIMEOUT, wait)
        .await
        .unwrap_or_else(|_| panic!("等待 {what} 超时（{STATE_TIMEOUT:?}）"))
}

/// 等待会话中的任务数量达到期望值。
async fn wait_for_torrent_count(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    expected: usize,
) -> SessionSnapshot {
    wait_snapshot(snapshots, &format!("任务数量达到 {expected}"), |snapshot| {
        snapshot.torrents.len() == expected
    })
    .await
}

/// 等待指定任务进入目标状态，返回该时刻的状态副本。
async fn wait_for_state(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    id: TorrentId,
    state: TorrentState,
) -> TorrentStatus {
    let found = wait_snapshot(
        snapshots,
        &format!("任务 {id:?} 进入 {state:?}"),
        |snapshot| {
            snapshot
                .torrents
                .iter()
                .any(|status| status.id == id && status.state == state)
        },
    )
    .await;
    found
        .torrents
        .iter()
        .find(|status| status.id == id)
        .expect("等待结束后任务应仍在快照中")
        .clone()
}

/// 等待快照中的生效限速与替代限速标记达到期望值。
async fn wait_for_limits(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    download: Option<u64>,
    upload: Option<u64>,
    alt_active: bool,
) -> SessionSnapshot {
    wait_snapshot(
        snapshots,
        &format!("生效限速变为 {download:?}/{upload:?}（替代限速生效={alt_active}）"),
        |snapshot| {
            snapshot.effective_download_limit == download
                && snapshot.effective_upload_limit == upload
                && snapshot.alt_limits_active == alt_active
        },
    )
    .await
}

/// 轮询统计快照直到满足条件（统计由快照发布循环结算，存在滞后）。
async fn wait_for_stats(
    client: &SessionClient,
    what: &str,
    predicate: impl Fn(&SessionStats) -> bool,
) -> SessionStats {
    let deadline = tokio::time::Instant::now() + STATE_TIMEOUT;
    loop {
        let stats = reply(client.stats().expect("投递 stats")).await;
        if predicate(&stats) {
            return stats;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "等待 {what} 超时，实际统计: {stats:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 无头渲染一帧工具栏，返回该帧出现的全部文本。
fn render_toolbar_texts(language: Language) -> Vec<String> {
    i18n::set_language(language);
    let ctx = egui::Context::default();
    let mut query = String::new();
    let mut field = SearchField::Name;
    let mut locked = false;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 240.0),
        )),
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| {
        let mut search = ToolbarSearch {
            visible: true,
            query: &mut query,
            field: &mut field,
            locked: &mut locked,
        };
        let _ = show_toolbar(ui, ToolbarState::default(), &mut search);
    });
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_texts(&clipped.shape, &mut texts);
    }
    output.drop_without_applying_deltas();
    texts
}

/// 递归收集一帧内渲染出的全部文本。
fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_texts(shape, out);
            }
        }
        _ => {}
    }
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

/// 种子制作选项。
fn create_options(version: TorrentVersion, trackers: Vec<String>) -> CreateOptions {
    CreateOptions {
        piece_length: 32_768,
        private: false,
        trackers,
        web_seeds: Vec::new(),
        comment: Some("m6 acceptance".to_owned()),
        created_by: "m6-acceptance-test".to_owned(),
        source: None,
        version,
    }
}

/// 带宽调度条目（每天生效）。
fn daily_entry(start: &str, end: &str, download: u64, upload: u64) -> ScheduleEntry {
    ScheduleEntry {
        days: [true; 7],
        start: start.to_owned(),
        end: end.to_owned(),
        download_limit: Some(download),
        upload_limit: Some(upload),
        use_alt_limits: false,
    }
}

#[tokio::test]
async fn m6_acceptance_flow_through_client() {
    // ---------- 0. 本地夹具：全部 127.0.0.1，不访问外网 ----------
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let plugin_dir = common::TempDir::new();
    let content_root = common::TempDir::new();
    let leecher_dir = common::TempDir::new();

    // 种子制作的源内容：content_root/bundle/payload.bin。
    let payload: Vec<u8> = (0..90_000u32).map(|index| (index % 251) as u8).collect();
    let bundle_dir = content_root.path.join("bundle");
    std::fs::create_dir_all(&bundle_dir).expect("创建种子制作源目录");
    std::fs::write(bundle_dir.join("payload.bin"), &payload).expect("写入种子制作源文件");
    let created_files = vec![(PathBuf::from("payload.bin"), payload.len() as u64)];

    // 搜索结果服务器：本地 JSON 插件接口。
    let search_magnet =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=acceptance-search";
    let search_document =
        common::json_search_document(&[("Acceptance Result", 4_096, search_magnet)]);
    let (search_base, _search_requests, search_task) =
        common::spawn_http_response(200, "application/json", search_document.into_bytes()).await;

    // RSS 订阅源与 .torrent 文件服务器（均为本地回环 HTTP）。
    let rss_torrent_bytes =
        trackerless_torrent_bytes("rss-acceptance.bin", b"rss acceptance payload", 16_384);
    let (torrent_base, _torrent_requests, torrent_task) = common::spawn_http_response(
        200,
        "application/x-bittorrent",
        rss_torrent_bytes,
    )
    .await;
    let enclosure = format!("{torrent_base}/rss-acceptance.torrent");
    let feed_document = common::rss_document(
        "Acceptance Feed",
        &[(
            "guid-acceptance",
            "Acceptance Movie 1080p",
            Some(enclosure.as_str()),
        )],
    );
    let (feed_base, _feed_requests, feed_task) =
        common::spawn_http_response(200, "application/rss+xml", feed_document.into_bytes()).await;

    // 搜索插件文件必须先落盘，随后 update_config 才会重新加载插件目录。
    let plugin_json = format!(
        r#"{{
  "name": "acceptance-json",
  "url": "{search_base}/search?q={{query}}&c={{category}}",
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
    );
    std::fs::write(plugin_dir.path.join("acceptance-json.json"), plugin_json)
        .expect("写入搜索插件文件");

    // ---------- 1. 打开会话并启动面向 UI 的客户端 ----------
    // 先写入只含监听端口的引导配置，避免占用默认 6881 端口。
    let listen_port = free_port();
    let persistence = Persistence::new(&data_dir.path).expect("创建持久化目录");
    let mut bootstrap = SessionConfig::default();
    bootstrap.listen_port = listen_port;
    persistence.save_config(&bootstrap).expect("写入引导配置");

    let session = Session::open(&data_dir.path).expect("打开会话");
    assert!(
        session.load_errors().is_empty(),
        "打开会话不应有加载错误，实际: {:?}",
        session.load_errors()
    );
    // 注入固定调度时间（周一 12:00），使带宽调度结果不依赖真实时钟。
    session.set_schedule_time_for_tests(Some(monday(12, 0)));
    // 实际监听端口可能因端口占用而回退，必须以会话报告的端口为准。
    let bound_port = session
        .listen_port()
        .expect("会话应成功绑定入站监听端口");

    let client = SessionClient::spawn(session);
    let mut snapshots = client.snapshot_receiver();
    assert!(
        client.load_errors().is_empty(),
        "启动客户端不应有加载错误，实际: {:?}",
        client.load_errors()
    );

    // 通过命令更新全局配置：下载目录、RSS 私网放行、插件目录与常规限速。
    let mut config = client.initial_config();
    config.download_dir = save_dir.path.clone();
    config.rss_allow_private = true;
    config.search_plugin_dir = Some(plugin_dir.path.clone());
    config.dht_enabled = false;
    config.lsd_enabled = false;
    config.pex_enabled = false;
    config.download_limit = Some(100_000);
    config.upload_limit = Some(50_000);
    let applied = reply(client.update_config(config).expect("投递 update_config"))
        .await
        .expect("update_config 失败");
    assert!(applied.rss_allow_private, "RSS 私网放行应生效");
    assert_eq!(
        applied.search_plugin_dir.as_deref(),
        Some(plugin_dir.path.as_path()),
        "插件目录应生效"
    );
    assert_eq!(applied.download_limit, Some(100_000));

    // 本地 tracker 只通告本会话的入站地址，供后面的 leecher 连接并从本会话下载。
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![SocketAddr::from(([127, 0, 0, 1], bound_port))]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");

    // ---------- 2. 类别与标签 ----------
    reply(
        client
            .set_categories(vec![
                " Movies ".to_owned(),
                "TV".to_owned(),
                "Movies".to_owned(),
            ])
            .expect("投递 set_categories"),
    )
    .await
    .expect("set_categories 失败");

    let manual_id = reply(
        client
            .add_magnet(
                rust_torrent::metainfo::MagnetLink::parse(&magnet_uri(0x11, "acceptance-manual"))
                    .expect("合法磁力链接"),
                paused_options(&save_dir.path),
            )
            .expect("投递 add_magnet"),
    )
    .await
    .expect("添加手动任务失败");

    reply(
        client
            .set_category(manual_id, Some("Movies".to_owned()))
            .expect("投递 set_category"),
    )
    .await
    .expect("设置类别失败");
    reply(
        client
            .add_tags(manual_id, vec!["hd".to_owned(), "beta".to_owned()])
            .expect("投递 add_tags"),
    )
    .await
    .expect("添加标签失败");
    reply(
        client
            .add_tags(manual_id, vec!["alpha".to_owned(), "beta".to_owned()])
            .expect("投递 add_tags（重复标签）"),
    )
    .await
    .expect("添加重复标签失败");

    let manual_details = reply(client.details(manual_id).expect("投递 details"))
        .await
        .expect("手动任务应有详情");
    assert_eq!(manual_details.category.as_deref(), Some("Movies"));
    assert_eq!(
        manual_details.tags,
        vec!["alpha", "beta", "hd"],
        "标签应排序去重"
    );
    let snapshot = wait_for_torrent_count(&mut snapshots, 1).await;
    assert_eq!(snapshot.categories, vec!["Movies", "TV"]);
    assert_eq!(snapshot.tags, vec!["alpha", "beta", "hd"]);

    // ---------- 3. 自动管理规则对后续任务生效，并可对现有任务重应用 ----------
    let mut add_rule = AutoRule {
        id: 10,
        name: "acceptance add rule".to_owned(),
        enabled: true,
        ..Default::default()
    };
    add_rule.match_name = Some("auto-".to_owned());
    add_rule.category = Some("TV".to_owned());
    add_rule.add_tags = vec!["auto".to_owned()];
    add_rule.save_path = Some(save_dir.path.clone());
    add_rule.start_paused = Some(true);

    let mut reapply_rule = AutoRule {
        id: 20,
        name: "acceptance reapply rule".to_owned(),
        enabled: true,
        ..Default::default()
    };
    reapply_rule.match_name = Some("acceptance-manual".to_owned());
    reapply_rule.category = Some("TV".to_owned());
    reapply_rule.add_tags = vec!["reapplied".to_owned()];
    reapply_rule.apply_to_existing = true;

    reply(
        client
            .set_auto_rules(vec![add_rule.clone(), reapply_rule.clone()])
            .expect("投递 set_auto_rules"),
    )
    .await
    .expect("设置自动管理规则失败");

    // 规则命中：名称含 "auto-" 的任务被改写类别、标签与暂停状态。
    let ruled_id = reply(
        client
            .add_magnet(
                rust_torrent::metainfo::MagnetLink::parse(&magnet_uri(0x12, "auto-movie"))
                    .expect("合法磁力链接"),
                paused_options(&save_dir.path),
            )
            .expect("投递 add_magnet"),
    )
    .await
    .expect("添加命中规则的任务失败");
    let ruled_details = reply(client.details(ruled_id).expect("投递 details"))
        .await
        .expect("命中规则的任务应有详情");
    assert_eq!(ruled_details.category.as_deref(), Some("TV"));
    assert_eq!(ruled_details.tags, vec!["auto"]);
    let snapshot = wait_for_torrent_count(&mut snapshots, 2).await;
    let ruled_status = snapshot
        .torrents
        .iter()
        .find(|status| status.id == ruled_id)
        .expect("命中规则的任务应出现在快照中");
    assert_eq!(
        ruled_status.state,
        TorrentState::Paused,
        "规则要求以暂停状态开始"
    );

    // 重新应用：只有 apply_to_existing 的规则参与，手动任务被改写为 TV。
    let changed = reply(client.apply_auto_rules().expect("投递 apply_auto_rules"))
        .await
        .expect("重新应用规则失败");
    assert_eq!(changed, 1, "只有手动任务应被重新应用");
    let reapplied_details = reply(client.details(manual_id).expect("投递 details"))
        .await
        .expect("手动任务应有详情");
    assert_eq!(reapplied_details.category.as_deref(), Some("TV"));
    assert!(
        reapplied_details.tags.contains(&"reapplied".to_owned()),
        "重新应用应追加标签，实际: {:?}",
        reapplied_details.tags
    );

    // ---------- 4. RSS 本地源按规则自动下载并去重 ----------
    let feed = RssFeedConfig::new(1, format!("{feed_base}/feed"), "Acceptance Feed")
        .expect("构造 RSS 订阅配置");
    reply(
        client
            .set_rss_feeds(vec![feed])
            .expect("投递 set_rss_feeds"),
    )
    .await
    .expect("设置 RSS 订阅失败");

    let mut rss_rule = RssRule::new(1, "Acceptance RSS").expect("构造 RSS 规则");
    rss_rule.must_contain = vec!["1080p".to_owned()];
    rss_rule.must_not_contain = vec!["trailer".to_owned()];
    rss_rule.category = Some("Movies".to_owned());
    rss_rule.add_tags = vec!["rss".to_owned()];
    rss_rule.save_path = Some(save_dir.path.clone());
    rss_rule.start_paused = true;
    reply(
        client
            .set_rss_rules(vec![rss_rule])
            .expect("投递 set_rss_rules"),
    )
    .await
    .expect("设置 RSS 规则失败");

    let added = reply(client.refresh_rss(None).expect("投递 refresh_rss"))
        .await
        .expect("刷新 RSS 失败");
    assert_eq!(added, 1, "命中规则的条目应被自动下载");
    let items = reply(client.rss_items(None).expect("投递 rss_items")).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item.guid, "guid-acceptance");
    assert_eq!(items[0].state, RssItemState::Downloaded);

    // 去重：再次刷新既不新增条目也不重复下载。
    let added_again = reply(client.refresh_rss(None).expect("投递 refresh_rss"))
        .await
        .expect("二次刷新 RSS 失败");
    assert_eq!(added_again, 0, "同一 GUID 不应重复下载");
    assert_eq!(
        reply(client.rss_items(None).expect("投递 rss_items")).await.len(),
        1,
        "条目列表不应重复"
    );
    assert!(
        reply(client.rss_errors().expect("投递 rss_errors")).await.is_empty(),
        "RSS 抓取不应产生错误"
    );

    let snapshot = wait_for_torrent_count(&mut snapshots, 3).await;
    let rss_status = snapshot
        .torrents
        .iter()
        .find(|status| status.name == "rss-acceptance.bin")
        .expect("RSS 自动下载的任务应出现在快照中");
    assert_eq!(rss_status.category.as_deref(), Some("Movies"));
    assert_eq!(rss_status.tags, vec!["rss"]);

    // ---------- 5. 搜索插件（本地）返回结果并加入会话 ----------
    let plugins = reply(client.search_plugins().expect("投递 search_plugins")).await;
    assert!(
        plugins.iter().any(|plugin| plugin.name == "acceptance-json"),
        "本地搜索插件应被加载，实际: {plugins:?}"
    );
    let results = reply(
        client
            .search(
                "acceptance-json".to_owned(),
                "acceptance".to_owned(),
                Some("all".to_owned()),
            )
            .expect("投递 search"),
    )
    .await
    .expect("执行搜索失败");
    assert_eq!(results.len(), 1, "本地搜索应返回 1 条结果");
    assert_eq!(results[0].title, "Acceptance Result");
    assert_eq!(results[0].size, Some(4_096));
    assert_eq!(results[0].seeders, Some(3));
    assert_eq!(results[0].leechers, Some(1));
    assert_eq!(results[0].source, "acceptance-json");
    assert_eq!(
        results[0].magnet.as_deref(),
        Some(search_magnet),
        "JSON 字段映射应带出 magnet"
    );

    let search_id = reply(
        client
            .add_search_result(
                results[0].clone(),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: true,
                    ..Default::default()
                },
            )
            .expect("投递 add_search_result"),
    )
    .await
    .expect("把搜索结果加入会话失败");
    let snapshot = wait_for_torrent_count(&mut snapshots, 4).await;
    assert!(
        snapshot
            .torrents
            .iter()
            .any(|status| status.id == search_id && status.name == "acceptance-search"),
        "搜索结果任务应进入会话，实际: {snapshot:?}"
    );

    // ---------- 6. 带宽调度：窗口内生效、窗口外恢复、替代限速切换 ----------
    // 注入时间固定为周一 12:00，因此用不同的时段表分别命中与不命中。
    reply(
        client
            .set_schedule(BandwidthSchedule {
                enabled: true,
                entries: vec![daily_entry("09:00", "17:00", 1_000, 500)],
            })
            .expect("投递 set_schedule（窗口内）"),
    )
    .await
    .expect("设置调度失败");
    let decision = reply(client.schedule_decision().expect("投递 schedule_decision")).await;
    assert!(decision.is_matched(), "12:00 应命中 09:00-17:00 窗口");
    assert_eq!(decision.download_limit, Some(1_000));
    assert_eq!(decision.upload_limit, Some(500));
    let snapshot = wait_for_limits(&mut snapshots, Some(1_000), Some(500), false).await;
    assert_eq!(snapshot.effective_download_limit, Some(1_000));
    assert_eq!(snapshot.effective_upload_limit, Some(500));
    assert!(
        !snapshot.alt_limits_active,
        "调度条目未启用替代限速时不应标记替代限速生效"
    );

    // 窗口外：同一注入时间下 20:00-22:00 不命中，常规限速恢复。
    reply(
        client
            .set_schedule(BandwidthSchedule {
                enabled: true,
                entries: vec![daily_entry("20:00", "22:00", 1_000, 500)],
            })
            .expect("投递 set_schedule（窗口外）"),
    )
    .await
    .expect("设置调度失败");
    let decision = reply(client.schedule_decision().expect("投递 schedule_decision")).await;
    assert!(!decision.is_matched(), "12:00 不应命中 20:00-22:00 窗口");
    let snapshot = wait_for_limits(&mut snapshots, Some(100_000), Some(50_000), false).await;
    assert_eq!(snapshot.effective_download_limit, Some(100_000));
    assert_eq!(snapshot.effective_upload_limit, Some(50_000));

    // 替代限速：开启立即切换，toggle 立即切回常规限速。
    reply(
        client
            .set_alt_limits_values(Some(4_000), Some(2_000))
            .expect("投递 set_alt_limits_values"),
    )
    .await
    .expect("设置替代限速值失败");
    reply(
        client
            .set_alt_limits(true)
            .expect("投递 set_alt_limits"),
    )
    .await
    .expect("启用替代限速失败");
    let snapshot = wait_for_limits(&mut snapshots, Some(4_000), Some(2_000), true).await;
    assert!(snapshot.alt_limits_active, "替代限速应标记为生效");

    let toggled = reply(client.toggle_alt_limits().expect("投递 toggle_alt_limits"))
        .await
        .expect("切换替代限速失败");
    assert!(!toggled, "toggle 后替代限速应关闭");
    let snapshot = wait_for_limits(&mut snapshots, Some(100_000), Some(50_000), false).await;
    assert!(!snapshot.alt_limits_active, "替代限速关闭后应恢复常规限速");

    // ---------- 7. 种子制作 v1 / hybrid / v2 并加入会话 ----------
    // v1 走完整链路：制作 → 本会话从本地假 peer 真正下载 → 本会话做种 → 本地 leecher 下载。
    // 先制作一份不带 tracker 的 v1 种子，据其 info hash 拉起本地假 peer。
    let created_v1 = reply(
        client
            .create_torrent(
                bundle_dir.clone(),
                created_files.clone(),
                create_options(TorrentVersion::V1, Vec::new()),
            )
            .expect("投递 create_torrent"),
    )
    .await
    .expect("制作 v1 种子失败");
    assert_eq!(created_v1.suggested_name, "bundle");
    assert!(created_v1.info_hash_v1.is_some(), "v1 种子应有 v1 info hash");
    assert!(created_v1.info_hash_v2.is_none(), "v1 种子不应有 v2 info hash");

    let v1_meta = TorrentMeta::from_bytes(&created_v1.bytes).expect("解析 v1 种子");
    let (fake_peer_addr, fake_peer_task) = common::spawn_seeder(v1_meta, payload.clone()).await;
    let (fake_tracker_addr, _fake_tracker_requests, fake_tracker_task) =
        common::spawn_http_tracker(vec![fake_peer_addr]).await;
    let fake_tracker_url = format!("http://{fake_tracker_addr}/announce");

    // 本会话使用的副本：携带假 peer 的 tracker，本会话会真正下载它。
    let main_v1 = reply(
        client
            .create_torrent(
                bundle_dir.clone(),
                created_files.clone(),
                create_options(TorrentVersion::V1, vec![fake_tracker_url]),
            )
            .expect("投递 create_torrent"),
    )
    .await
    .expect("制作本会话用 v1 种子失败");
    assert_eq!(
        main_v1.info_hash_v1, created_v1.info_hash_v1,
        "tracker 不参与 info 字典，两份种子应指向同一 info hash"
    );

    // leecher 使用的副本：携带指向本会话的 tracker，由本会话向其做种。
    let leecher_v1 = reply(
        client
            .create_torrent(
                bundle_dir.clone(),
                created_files.clone(),
                create_options(TorrentVersion::V1, vec![tracker_url.clone()]),
            )
            .expect("投递 create_torrent"),
    )
    .await
    .expect("制作 leecher 版 v1 种子失败");
    assert_eq!(leecher_v1.info_hash_v1, created_v1.info_hash_v1);

    // 加入会话：数据尚未落盘，本会话经本地 tracker 从假 peer 下载到完成。
    let v1_id = reply(
        client
            .add_torrent_bytes(
                main_v1.bytes.clone(),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: false,
                    ..Default::default()
                },
            )
            .expect("投递 add_torrent_bytes"),
    )
    .await
    .expect("把 v1 种子加入会话失败");
    let v1_status = wait_for_state(&mut snapshots, v1_id, TorrentState::Completed).await;
    assert_eq!(v1_status.total_length, payload.len() as u64);
    assert_eq!(
        v1_status.downloaded,
        payload.len() as u64,
        "本会话应真正下载到全部内容"
    );
    assert_eq!(v1_status.completed_pieces, v1_status.total_pieces);
    assert!(
        v1_status.completed_pieces > 0,
        "v1 种子应有分片被校验通过"
    );
    assert_eq!(
        std::fs::read(save_dir.path.join("bundle").join("payload.bin"))
            .expect("读取本会话下载结果"),
        payload,
        "本会话下载的内容应与源内容完全一致"
    );

    // 本地 leecher 通过本地 tracker 从本会话下载，内容必须完全一致。
    let leecher = Session::new(SessionConfig {
        listen_port: free_port(),
        ..Default::default()
    });
    let leecher_meta = TorrentMeta::from_bytes(&leecher_v1.bytes).expect("解析 leecher 版种子");
    let leecher_id = leecher
        .add_torrent(leecher_meta, leecher_dir.path.clone())
        .expect("leecher 添加任务失败");
    leecher
        .wait_for_completion(leecher_id, DOWNLOAD_TIMEOUT)
        .await
        .expect("leecher 下载未在超时内完成");
    let downloaded = std::fs::read(leecher_dir.path.join("bundle").join("payload.bin"))
        .expect("读取 leecher 下载结果");
    assert_eq!(
        downloaded, payload,
        "leecher 下载内容应与源内容完全一致"
    );

    // hybrid：同时具备 v1 与 v2 字段。数据预先就位，会话校验后进入做种状态；
    // hybrid 的分片级校验（v1 填充流 + v2 Merkle 根）由 tests/m6_create.rs 在存储层覆盖。
    let created_hybrid = reply(
        client
            .create_torrent(
                bundle_dir.clone(),
                created_files.clone(),
                create_options(TorrentVersion::Hybrid, Vec::new()),
            )
            .expect("投递 create_torrent"),
    )
    .await
    .expect("制作 hybrid 种子失败");
    assert!(
        created_hybrid.info_hash_v1.is_some(),
        "hybrid 种子应有 v1 info hash"
    );
    assert!(
        created_hybrid.info_hash_v2.is_some(),
        "hybrid 种子应有 v2 info hash"
    );
    let hybrid_id = reply(
        client
            .add_torrent_bytes(
                created_hybrid.bytes.clone(),
                AddTorrentOptions {
                    save_path: content_root.path.clone(),
                    start_paused: false,
                    ..Default::default()
                },
            )
            .expect("投递 add_torrent_bytes"),
    )
    .await
    .expect("把 hybrid 种子加入会话失败");
    let hybrid_status = wait_for_state(&mut snapshots, hybrid_id, TorrentState::Completed).await;
    assert_eq!(hybrid_status.total_length, payload.len() as u64);
    assert_eq!(
        hybrid_status.completed_pieces, hybrid_status.total_pieces,
        "hybrid 种子应完成校验"
    );

    // v2-only：会话层尚未接入 BEP 52 的 v2 握手与分片传输，因此只验证制作与入册。
    let created_v2 = reply(
        client
            .create_torrent(
                bundle_dir.clone(),
                created_files.clone(),
                create_options(TorrentVersion::V2, Vec::new()),
            )
            .expect("投递 create_torrent"),
    )
    .await
    .expect("制作 v2 种子失败");
    assert!(created_v2.info_hash_v1.is_none(), "v2 种子不应有 v1 info hash");
    assert!(created_v2.info_hash_v2.is_some(), "v2 种子应有 v2 info hash");
    let v2_id = reply(
        client
            .add_torrent_bytes(
                created_v2.bytes.clone(),
                AddTorrentOptions {
                    save_path: content_root.path.clone(),
                    start_paused: true,
                    ..Default::default()
                },
            )
            .expect("投递 add_torrent_bytes"),
    )
    .await
    .expect("把 v2 种子加入会话失败");
    let snapshot = wait_for_torrent_count(&mut snapshots, 7).await;
    assert!(
        snapshot.torrents.iter().any(|status| status.id == v2_id),
        "v2 种子应进入会话"
    );

    // ---------- 8. 日志与统计可查询并导出 ----------
    let logs = reply(client.logs(0, LogLevel::Info).expect("投递 logs")).await;
    assert!(!logs.is_empty(), "会话应记录至少一条日志");
    assert!(
        logs.windows(2).all(|pair| pair[0].id < pair[1].id),
        "日志 id 应单调递增"
    );

    // 统计由快照发布循环（250 ms）结算，完成事件的记账稍晚，因此轮询等待。
    let stats = wait_for_stats(&client, "统计累计到本会话的一次下载完成", |stats| {
        stats.global.torrents_completed >= 1 && stats.global.session_downloaded > 0
    })
    .await;
    assert!(
        stats.global.torrents_added >= 7,
        "累计添加任务数应覆盖本次加入的全部任务，实际: {:?}",
        stats.global.torrents_added
    );
    assert_eq!(
        stats.global.torrents_completed, 1,
        "本会话应恰好完成一次下载（v1 种子），实际: {:?}",
        stats.global.torrents_completed
    );
    // 统计口径：downloaded 统计"已拥有字节"，校验通过的既有数据同样计入
    // （与选择性下载口径一致），因此全局值至少覆盖 v1 种子真正下载的内容长度。
    assert!(
        stats.global.session_downloaded >= payload.len() as u64,
        "全局累计下载字节应至少覆盖内容长度，实际: {:?}",
        stats.global.session_downloaded
    );
    let bundle_row = stats
        .tasks
        .iter()
        .find(|row| row.id == v1_id)
        .expect("每任务统计应包含制作加入的 v1 种子");
    assert_eq!(
        bundle_row.stats.completed_count, 1,
        "v1 下载完成后应记录一次完成，实际: {:?}",
        bundle_row.stats
    );
    assert_eq!(
        bundle_row.stats.downloaded,
        payload.len() as u64,
        "每任务累计下载字节应等于内容长度，实际: {:?}",
        bundle_row.stats
    );

    let stats_text = reply(client.export_stats_text().expect("投递 export_stats_text")).await;
    assert!(
        stats_text.contains(&format!(
            "session_downloaded: {}",
            stats.global.session_downloaded
        )),
        "文本导出应包含全局累计: {stats_text}"
    );
    let stats_csv = reply(client.export_stats_csv().expect("投递 export_stats_csv")).await;
    assert_eq!(
        stats_csv.lines().next(),
        Some(STATS_CSV_HEADER),
        "CSV 首行应为表头"
    );
    assert!(
        stats_csv.lines().any(|line| line.starts_with("task,")),
        "CSV 应包含每任务行: {stats_csv}"
    );

    // ---------- 9. 语言切换后无头渲染正常 ----------
    let zh_texts = render_toolbar_texts(Language::ZhCn);
    assert!(
        zh_texts.iter().any(|text| text == "过滤 Torrent..."),
        "中文界面应渲染出中文提示，实际: {zh_texts:?}"
    );
    let en_texts = render_toolbar_texts(Language::EnUs);
    assert!(
        en_texts.iter().any(|text| text == "Filter Torrent..."),
        "英文界面应渲染出英文提示，实际: {en_texts:?}"
    );
    assert_ne!(zh_texts, en_texts, "两种语言的渲染结果应不同");
    i18n::set_language(Language::ZhCn);

    // ---------- 10. 删除任务并清理 ----------
    let mut removed = Vec::new();
    for id in [
        manual_id,
        ruled_id,
        search_id,
        v1_id,
        hybrid_id,
        v2_id,
    ] {
        reply(client.remove(id, true).expect("投递 remove"))
            .await
            .expect("删除任务失败");
        removed.push(id);
    }
    // RSS 自动下载的任务同样被清理。
    let rss_status_id = snapshot
        .torrents
        .iter()
        .find(|status| status.name == "rss-acceptance.bin")
        .map(|status| status.id)
        .expect("RSS 任务应仍在快照中");
    reply(
        client
            .remove(rss_status_id, true)
            .expect("投递 remove（RSS 任务）"),
    )
    .await
    .expect("删除 RSS 任务失败");
    removed.push(rss_status_id);

    wait_for_torrent_count(&mut snapshots, 0).await;
    for id in removed {
        assert_eq!(
            reply(client.details(id).expect("投递详情命令")).await,
            None,
            "已删除任务 {id:?} 不应再暴露详情"
        );
    }
    assert!(
        !bundle_dir.join("payload.bin").exists(),
        "删除任务应同时清理数据文件"
    );

    // 类别、规则与 RSS 配置已落盘。
    assert_eq!(
        persistence.load_categories(),
        vec!["Movies", "TV"],
        "类别应持久化到 categories.json"
    );
    assert!(
        persistence.rules_path().exists(),
        "自动管理规则应持久化到 rules.json"
    );

    search_task.abort();
    torrent_task.abort();
    feed_task.abort();
    tracker_task.abort();
    fake_peer_task.abort();
    fake_tracker_task.abort();
}
