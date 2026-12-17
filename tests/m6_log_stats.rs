//! M6 Task 7（日志与统计）集成测试。
//!
//! 下载场景只使用 `127.0.0.1` 上的本地 seeder / tracker，不访问外网。

mod common;

use std::time::Duration;

use rust_torrent::session::log::{
    LogBuffer, LogFileSink, LogLevel, LogService, MAX_MESSAGE_BYTES, TRUNCATION_SUFFIX,
    truncate_message,
};
use rust_torrent::session::{
    AddTorrentOptions, Session, SessionConfig, TorrentId, TorrentState, stats::STATS_CSV_HEADER,
};

/// 下载一份内容并返回会话与任务 id。
async fn download_once(
    session: &Session,
    save_dir: &std::path::Path,
    name: &str,
    content: &[u8],
) -> (TorrentId, tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    let placeholder =
        common::single_file_torrent(name, content, 32_768, "http://127.0.0.1:1/announce");
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.to_vec()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent(name, content, 32_768, &tracker_url);
    let id = session
        .add_torrent(meta, save_dir.to_path_buf())
        .expect("add torrent");
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .expect("download should complete");
    (id, seeder_task, tracker_task)
}

#[test]
fn log_ring_buffer_evicts_oldest_and_supports_since_id() {
    let mut buffer = LogBuffer::new(3);
    for index in 0..5u64 {
        buffer.push(LogLevel::Info, "test", None, format!("entry {index}"));
    }
    assert_eq!(buffer.len(), 3, "缓冲应保持容量上限");
    let kept: Vec<u64> = buffer.iter().map(|entry| entry.id).collect();
    assert_eq!(kept, vec![3, 4, 5], "最旧的条目应被淘汰: {kept:?}");

    let since = buffer.since_id(3);
    assert_eq!(since.len(), 2);
    assert!(since.iter().all(|entry| entry.id > 3));

    // 级别过滤：Warn 及以上。
    buffer.push(LogLevel::Debug, "test", None, "debug entry");
    buffer.push(LogLevel::Error, "test", None, "error entry");
    let errors = buffer.query(0, LogLevel::Error);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].message, "error entry");

    // 会话层同样提供按 id 与级别查询。
    let session = Session::new(SessionConfig::default());
    session.set_log_level(LogLevel::Debug).expect("set level");
    let entries = session.logs(0, LogLevel::Debug);
    assert!(
        entries.windows(2).all(|pair| pair[0].id < pair[1].id),
        "日志 id 应单调递增"
    );
}

#[test]
fn log_message_is_truncated() {
    let long = "x".repeat(MAX_MESSAGE_BYTES * 2);
    let truncated = truncate_message(&long);
    assert!(
        truncated.len() <= MAX_MESSAGE_BYTES,
        "截断后的长度应不超过上限: {}",
        truncated.len()
    );
    assert!(truncated.ends_with(TRUNCATION_SUFFIX));

    // 多字节字符不得被截断成非法 UTF-8。
    let unicode = "中".repeat(MAX_MESSAGE_BYTES);
    let truncated = truncate_message(&unicode);
    assert!(truncated.len() <= MAX_MESSAGE_BYTES);
    assert!(truncated.ends_with(TRUNCATION_SUFFIX));

    // 短消息原样保留。
    assert_eq!(truncate_message("hello"), "hello");

    // 会话写入的长消息同样被截断。
    let mut service = LogService::new(4);
    service.push(LogLevel::Info, "test", None, &unicode);
    assert_eq!(service.entries_snapshot().len(), 1);
    assert!(
        service.entries_snapshot()[0].message.len() <= MAX_MESSAGE_BYTES,
        "写入的长消息应被截断"
    );
}

#[test]
fn log_file_rotates_at_size_limit() {
    let dir = common::TempDir::new();
    let path = dir.path.join("rotate.log");
    let mut sink = LogFileSink::with_limits(&path, 512, 2).expect("open log sink");
    assert_eq!(sink.max_bytes(), 512);
    assert_eq!(sink.backups(), 2);

    for index in 0..40 {
        sink.write_line(&format!("log line {index} with some padding"))
            .expect("write log line");
    }
    sink.flush().expect("flush");

    assert!(path.exists(), "当前日志文件应存在");
    let backup = dir.path.join("rotate.log.1");
    assert!(backup.exists(), "轮转后的备份文件应存在");
    assert!(
        std::fs::metadata(&path).expect("stat").len() <= 512,
        "当前文件不应超过上限"
    );
}

#[tokio::test]
async fn stats_accumulate_and_persist_across_restart() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();

    let session = Session::open(&data_dir.path).expect("open session");
    let (id, seeder_task, tracker_task) =
        download_once(&session, &save_dir.path, "stats.bin", &content).await;

    // 等待统计结算：全局下载字节应累计并写入 stats.json。
    let stats_path = data_dir.path.join("stats.json");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut global = session.stats().global;
    while tokio::time::Instant::now() < deadline {
        global = session.stats().global;
        if stats_path.exists() && global.session_downloaded > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        global.session_downloaded > 0,
        "全局下载字节应累计: {global:?}"
    );
    assert!(
        stats_path.exists(),
        "stats.json 应已写入 {}",
        stats_path.display()
    );

    // 关闭会话（析构时再次落盘）后重启，累计值应保留并继续增长。
    drop(session);
    seeder_task.abort();
    tracker_task.abort();

    let reopened = Session::open(&data_dir.path).expect("reopen session");
    let restored = reopened.stats();
    assert!(
        restored.global.session_downloaded >= global.session_downloaded,
        "重启后累计值应保留: {} < {}",
        restored.global.session_downloaded,
        global.session_downloaded
    );
    assert!(
        restored.global.torrents_added >= 1,
        "累计添加任务数应保留: {:?}",
        restored.global.torrents_added
    );
    assert!(
        restored.tasks.iter().any(|row| row.id == id),
        "每任务统计行应存在: {:?}",
        restored.tasks
    );
}

#[tokio::test]
async fn per_task_seeding_seconds_increases_only_while_seeding() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let content: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();

    let session = Session::open(&data_dir.path).expect("open session");
    let (seeding_id, seeder_task, tracker_task) =
        download_once(&session, &save_dir.path, "seeding.bin", &content).await;
    assert_eq!(
        session.status(seeding_id).expect("status").state,
        TorrentState::Completed
    );

    // 第二个任务以暂停状态加入：永远不会进入做种状态。
    let paused_meta = common::single_file_torrent(
        "paused.bin",
        b"paused payload",
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let mut options = AddTorrentOptions::new(save_dir.path.clone());
    options.start_paused = true;
    let paused_id = session
        .add_torrent_with_options(paused_meta, options)
        .expect("add paused torrent");

    // 等待统计结算若干秒：做种时长只在做种状态增长。
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let seeding_seconds = session
        .status(seeding_id)
        .expect("status")
        .seeding_seconds;
    assert!(
        seeding_seconds > 0,
        "做种中的任务应累计做种时长: {seeding_seconds}"
    );
    assert_eq!(
        session.status(paused_id).expect("status").seeding_seconds,
        0,
        "暂停的任务不应累计做种时长"
    );

    // 完成次数应在下载完成时记为 1。
    assert_eq!(
        session.status(seeding_id).expect("status").completed_count,
        1,
        "完成任务应记录一次完成"
    );

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn stats_export_matches_accumulated_values() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let content: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();

    let session = Session::open(&data_dir.path).expect("open session");
    let (id, seeder_task, tracker_task) =
        download_once(&session, &save_dir.path, "export.bin", &content).await;
    tokio::time::sleep(Duration::from_millis(800)).await;

    let stats = session.stats();
    let row = stats
        .tasks
        .iter()
        .find(|row| row.id == id)
        .expect("任务统计行应存在");
    assert!(
        row.stats.downloaded > 0,
        "每任务下载字节应累计: {:?}",
        row.stats
    );

    let text = stats.export_text();
    assert!(
        text.contains(&format!("session_downloaded: {}", stats.global.session_downloaded)),
        "文本导出应包含全局累计: {text}"
    );
    assert!(
        text.contains(&format!("downloaded={}", row.stats.downloaded)),
        "文本导出应包含每任务累计: {text}"
    );

    let csv = stats.export_csv();
    let mut lines = csv.lines();
    assert_eq!(lines.next(), Some(STATS_CSV_HEADER), "CSV 首行应为表头");
    let global_line = lines.next().expect("CSV 全局行");
    assert!(global_line.starts_with("global,"), "CSV 全局行: {global_line}");
    assert!(
        global_line.contains(&format!(",{},", stats.global.session_downloaded)),
        "CSV 全局行应包含累计下载字节: {global_line}"
    );
    let task_line = lines
        .find(|line| line.starts_with("task,"))
        .expect("CSV 任务行");
    assert!(
        task_line.contains(&format!(",{},", row.stats.downloaded)),
        "CSV 任务行应包含每任务累计: {task_line}"
    );

    seeder_task.abort();
    tracker_task.abort();
}
