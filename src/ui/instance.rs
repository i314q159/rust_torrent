//! 单实例与启动参数转发：基于 single-instance 互斥锁与本机回环 TCP。
//!
//! `single-instance 0.3.3` 仅提供互斥锁与 `is_single()`，不支持参数转发；
//! 因此主实例在 `data_dir/runtime/instance.port` 发布随机 token 与监听端口，
//! 次实例通过本机回环 TCP 把原始参数转发给主实例（最多重试约 3 秒）。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use single_instance::SingleInstance;

/// 端口文件所在子目录名。
const RUNTIME_DIR_NAME: &str = "runtime";
/// 端口文件名（内容为 `token\nport\n`）。
const PORT_FILE_NAME: &str = "instance.port";
/// 转发时读取响应行的最大字节数。
const MAX_RESPONSE_BYTES: usize = 64;
/// 每个连接请求（两行）总读取上限：64 KiB。
const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// 转发重试次数（首次立即尝试，其后每次间隔 100 ms，总约 3 秒）。
const FORWARD_ATTEMPTS: u32 = 30;
/// 转发重试间隔。
const FORWARD_RETRY_DELAY: Duration = Duration::from_millis(100);
/// 连接主实例的超时。
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// 转发读取响应的超时。
const FORWARD_READ_TIMEOUT: Duration = Duration::from_secs(1);
/// 监听线程处理单个连接的读/写超时。
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(2);
/// 监听线程非阻塞轮询间隔。
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// 无法连接已运行实例时的统一错误。
const FORWARD_TIMEOUT_ERROR: &str = "could not reach running instance";

/// 启动参数解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupInput {
    Magnet(String),
    Url(String),
    TorrentFile(PathBuf),
}

/// 单实例获取结果：主实例持有守卫与参数接收端，次实例完成转发后退出。
pub enum InstanceOutcome {
    Primary {
        guard: InstanceGuard,
        receiver: Receiver<Vec<String>>,
    },
    Forwarded,
}

/// 主实例守卫：Drop 时停止监听线程、删除端口文件、释放互斥锁。
///
/// 字段顺序保证：`Drop::drop` 先 join 监听线程并删除端口文件，随后
/// `_instance` 才被释放，避免释放锁后端口文件仍残留被新主实例误用。
pub struct InstanceGuard {
    _instance: SingleInstance,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port_file: PathBuf,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = fs::remove_file(&self.port_file);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn runtime_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(RUNTIME_DIR_NAME)
}

fn port_file_path(data_dir: &Path) -> PathBuf {
    runtime_dir(data_dir).join(PORT_FILE_NAME)
}

/// 解析启动参数：跳过空串与以 `-` 开头的选项；`magnet:` → 磁力链接；
/// `http(s)://` → URL；其余仅当指向存在的 `.torrent` 文件时保留为文件输入。
/// 保持参数顺序。
pub fn parse_startup_args(args: &[String]) -> Vec<StartupInput> {
    let mut inputs = Vec::new();
    for raw in args {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("magnet:") {
            inputs.push(StartupInput::Magnet(trimmed.to_owned()));
        } else if lower.starts_with("http://") || lower.starts_with("https://") {
            inputs.push(StartupInput::Url(trimmed.to_owned()));
        } else {
            let path = PathBuf::from(trimmed);
            if is_torrent_file(&path) {
                inputs.push(StartupInput::TorrentFile(path));
            }
        }
    }
    inputs
}

fn is_torrent_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
}

/// 用时间戳、进程 id 与原子计数经 `DefaultHasher` 生成 16 位十六进制 token。
fn generate_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let counter = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    nanos.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    counter.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// 原子发布 `token\nport\n`：先写同目录临时文件，再 rename 覆盖端口文件。
fn publish_port_file(runtime: &Path, token: &str, port: u16) -> Result<PathBuf, String> {
    let port_file = runtime.join(PORT_FILE_NAME);
    let temp_file = runtime.join(format!(".{PORT_FILE_NAME}.{}.tmp", std::process::id()));
    let content = format!("{token}\n{port}\n");
    if let Err(err) = fs::write(&temp_file, content.as_bytes()) {
        // 写入失败（含部分写入）即清理临时文件，避免残留。
        let _ = fs::remove_file(&temp_file);
        return Err(format!(
            "write instance port file {}: {err}",
            temp_file.display()
        ));
    }
    if let Err(err) = fs::rename(&temp_file, &port_file) {
        let _ = fs::remove_file(&temp_file);
        return Err(format!(
            "publish instance port file {}: {err}",
            port_file.display()
        ));
    }
    Ok(port_file)
}

/// 获取单实例：次实例转发参数后返回 `Forwarded`；主实例启动回环监听线程并返回
/// `Primary`。
pub fn acquire(app_id: &str, data_dir: &Path, args: &[String]) -> Result<InstanceOutcome, String> {
    let runtime = runtime_dir(data_dir);
    fs::create_dir_all(&runtime)
        .map_err(|err| format!("create runtime directory {}: {err}", runtime.display()))?;
    let instance = SingleInstance::new(app_id)
        .map_err(|err| format!("create single-instance lock {app_id}: {err}"))?;
    if !instance.is_single() {
        forward_args(data_dir, args)?;
        return Ok(InstanceOutcome::Forwarded);
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|err| format!("bind instance listener: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("read instance listener address: {err}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("configure instance listener: {err}"))?;
    let token = generate_token();
    let port_file = publish_port_file(&runtime, &token, port)?;
    let (sender, receiver) = mpsc::channel::<Vec<String>>();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let handle = thread::Builder::new()
        .name("rust_torrent-instance-listener".to_owned())
        .spawn(move || listen_loop(listener, &token, thread_stop, sender))
        .map_err(|err| {
            let _ = fs::remove_file(&port_file);
            format!("spawn instance listener: {err}")
        })?;
    Ok(InstanceOutcome::Primary {
        guard: InstanceGuard {
            _instance: instance,
            stop,
            thread: Some(handle),
            port_file,
        },
        receiver,
    })
}

fn listen_loop(
    listener: TcpListener,
    token: &str,
    stop: Arc<AtomicBool>,
    sender: Sender<Vec<String>>,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _addr)) => handle_connection(stream, token, &sender),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(_) => thread::sleep(ACCEPT_POLL_INTERVAL),
        }
    }
}

fn handle_connection(mut stream: TcpStream, token: &str, sender: &Sender<Vec<String>>) {
    let _ = stream.set_read_timeout(Some(CONNECTION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONNECTION_TIMEOUT));
    let reply: &[u8] = match read_forwarded_args(&stream, token) {
        Some(args) => {
            // 通道接收端已关闭时忽略发送失败，仍按协议回复，避免次实例无谓重试。
            let _ = sender.send(args);
            b"ok\n"
        }
        None => b"err\n",
    };
    let _ = stream.write_all(reply);
    let _ = stream.flush();
}

/// 读取两行请求：第一行 token 必须严格相等，第二行是 JSON `Vec<String>`。
fn read_forwarded_args(stream: &TcpStream, token: &str) -> Option<Vec<String>> {
    let reader_stream = stream.try_clone().ok()?;
    let mut reader = BufReader::new(reader_stream);
    let mut budget = MAX_REQUEST_BYTES;
    let token_line = read_capped_line(&mut reader, &mut budget)?;
    if token_line != token {
        return None;
    }
    let payload_line = read_capped_line(&mut reader, &mut budget)?;
    serde_json::from_str::<Vec<String>>(&payload_line).ok()
}

/// 在剩余预算内读取一行（必须以换行结束），并扣除实际读取字节数。
fn read_capped_line<R: BufRead>(reader: &mut R, budget: &mut usize) -> Option<String> {
    if *budget == 0 {
        return None;
    }
    let mut buf = Vec::new();
    let read = reader
        .by_ref()
        .take(*budget as u64)
        .read_until(b'\n', &mut buf)
        .ok()?;
    if read == 0 || buf.last() != Some(&b'\n') {
        return None;
    }
    *budget = budget.checked_sub(read)?;
    if buf.ends_with(b"\r\n") {
        buf.truncate(buf.len() - 2);
    } else {
        buf.pop();
    }
    String::from_utf8(buf).ok()
}

/// 向已运行的主实例转发原始参数（最多重试 30 次，每次间隔 100 ms）。
/// 主实例尚未写好端口文件或暂时不可达时继续重试；超时返回统一错误。
pub fn forward_args(data_dir: &Path, args: &[String]) -> Result<(), String> {
    let payload = serde_json::to_string(args)
        .map_err(|err| format!("serialize forwarded arguments: {err}"))?;
    let port_file = port_file_path(data_dir);
    for attempt in 0..FORWARD_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(FORWARD_RETRY_DELAY);
        }
        if try_forward_once(&port_file, &payload) {
            return Ok(());
        }
    }
    Err(FORWARD_TIMEOUT_ERROR.to_owned())
}

fn try_forward_once(port_file: &Path, payload: &str) -> bool {
    let Ok(contents) = fs::read_to_string(port_file) else {
        return false;
    };
    let mut lines = contents.lines();
    let (Some(token), Some(port)) = (lines.next(), lines.next()) else {
        return false;
    };
    let Ok(port) = port.trim().parse::<u16>() else {
        return false;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(FORWARD_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(FORWARD_READ_TIMEOUT));
    let request = format!("{}\n{payload}\n", token.trim());
    if stream.write_all(request.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reader = BufReader::new(&stream);
    let mut response = String::new();
    match reader
        .by_ref()
        .take(MAX_RESPONSE_BYTES as u64)
        .read_line(&mut response)
    {
        Ok(read) if read > 0 && response.trim() == "ok" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "rust_torrent_instance_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn unique_app_id(tag: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        format!(
            "rust_torrent-test-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        )
    }

    /// 测试客户端连接：读写超时 3 s，协议回归时快速失败而不是挂起。
    fn connect_test(addr: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .expect("set write timeout");
        stream
    }

    #[test]
    fn parse_startup_args_extracts_magnet_url_and_existing_torrent() {
        let dir = unique_temp_dir("parse");
        let torrent_path = dir.join("sample.TORRENT");
        fs::write(&torrent_path, b"d4:infod4:name1:aee").expect("write torrent fixture");
        let text_path = dir.join("notes.txt");
        fs::write(&text_path, b"not a torrent").expect("write text fixture");
        let missing_path = dir.join("missing.torrent");
        let args = vec![
            "--flag".to_owned(),
            String::new(),
            "  magnet:?xt=urn:btih:ABC  ".to_owned(),
            "HTTPS://example.com/a.torrent".to_owned(),
            torrent_path.display().to_string(),
            text_path.display().to_string(),
            missing_path.display().to_string(),
        ];
        assert_eq!(
            parse_startup_args(&args),
            vec![
                StartupInput::Magnet("magnet:?xt=urn:btih:ABC".to_owned()),
                StartupInput::Url("HTTPS://example.com/a.torrent".to_owned()),
                StartupInput::TorrentFile(torrent_path),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_startup_args_accepts_lowercase_magnet_and_http() {
        let args = vec![
            "MAGNET:?xt=urn:btih:def".to_owned(),
            "http://example.com/b.torrent".to_owned(),
            "-magnet:?xt=urn:btih:ignored".to_owned(),
        ];
        assert_eq!(
            parse_startup_args(&args),
            vec![
                StartupInput::Magnet("MAGNET:?xt=urn:btih:def".to_owned()),
                StartupInput::Url("http://example.com/b.torrent".to_owned()),
            ]
        );
    }

    #[test]
    fn single_instance_forwards_args_and_releases_after_drop() {
        let id = unique_app_id("single");
        let dir = unique_temp_dir("single");
        let outcome = acquire(&id, &dir, &["primary".to_owned()]).expect("primary acquire");
        let (guard, receiver) = match outcome {
            InstanceOutcome::Primary { guard, receiver } => (guard, receiver),
            InstanceOutcome::Forwarded => panic!("first acquire must be primary"),
        };
        let forwarded = acquire(
            &id,
            &dir,
            &["magnet:?xt=urn:btih:0123".to_owned(), "hello".to_owned()],
        );
        assert!(matches!(forwarded, Ok(InstanceOutcome::Forwarded)));
        let received = receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("forwarded args");
        assert_eq!(
            received,
            vec!["magnet:?xt=urn:btih:0123".to_owned(), "hello".to_owned()]
        );

        // 空参数同样转发成功（用于唤起已有窗口）。
        let forwarded_empty = acquire(&id, &dir, &[]);
        assert!(matches!(forwarded_empty, Ok(InstanceOutcome::Forwarded)));
        let received_empty = receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("empty forwarded args");
        assert!(received_empty.is_empty());

        let port_file = dir.join("runtime").join("instance.port");
        assert!(port_file.exists());
        drop(guard);
        assert!(!port_file.exists());

        let again = acquire(&id, &dir, &[]).expect("acquire after release");
        assert!(matches!(again, InstanceOutcome::Primary { .. }));
        drop(again);
        assert!(!port_file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_line_must_match_and_payload_is_json_array() {
        let id = unique_app_id("proto");
        let dir = unique_temp_dir("proto");
        let outcome = acquire(&id, &dir, &[]).expect("primary acquire");
        let (guard, receiver) = match outcome {
            InstanceOutcome::Primary { guard, receiver } => (guard, receiver),
            InstanceOutcome::Forwarded => panic!("first acquire must be primary"),
        };
        let port_file = dir.join("runtime").join("instance.port");
        let contents = fs::read_to_string(&port_file).expect("read port file");
        let mut lines = contents.lines();
        let token = lines.next().expect("token").to_owned();
        let port: u16 = lines.next().expect("port").parse().expect("numeric port");
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));

        // 错误 token：收到 err，UI 通道无消息。
        let mut bad = connect_test(addr);
        bad.write_all(b"wrong-token\n[]\n").expect("write bad");
        let mut reply = String::new();
        BufReader::new(&bad)
            .read_line(&mut reply)
            .expect("read bad reply");
        assert_eq!(reply.trim(), "err");
        assert!(receiver.try_recv().is_err());

        // 正确 token 但第二行不是 JSON 数组：收到 err。
        let mut invalid = connect_test(addr);
        invalid
            .write_all(format!("{token}\nnot-json\n").as_bytes())
            .expect("write invalid");
        let mut reply = String::new();
        BufReader::new(&invalid)
            .read_line(&mut reply)
            .expect("read invalid reply");
        assert_eq!(reply.trim(), "err");

        // 正确 token + JSON 数组：收到 ok 并送达 UI 通道。
        let mut good = connect_test(addr);
        good.write_all(format!("{token}\n[\"a\",\"b\"]\n").as_bytes())
            .expect("write good");
        let mut reply = String::new();
        BufReader::new(&good)
            .read_line(&mut reply)
            .expect("read good reply");
        assert_eq!(reply.trim(), "ok");
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(3))
                .expect("forwarded payload"),
            vec!["a".to_owned(), "b".to_owned()]
        );

        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }
}
