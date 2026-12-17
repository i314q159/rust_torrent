//! Web seed 分片下载器（BEP 19 `url-list` / BEP 17 `httpseeds`）。
//!
//! 本模块只提供「给定 piece 编号 → 从 web seed 拉取、写入 [`TorrentStorage`] 并校验」
//! 的独立能力，**不**负责与 picker / `Downloader` 的「虚拟 peer」接入——那是后续集成波
//! 在 `src/session/torrent.rs` 完成的工作。
//!
//! 规范来源（2026-12-16 联网核对，bittorrent.org 原文可访问）：
//! - BEP 19 <https://www.bittorrent.org/beps/bep_0019.html>：
//!   - `url-list` 可为单个字符串或字符串列表；
//!   - 若 URL 以 `/` 结尾，客户端必须追加 `info.name`；
//!   - 多文件种子中 `url-list` 是根目录，客户端追加 `name/path/file` 构造请求 URL，
//!     各路径段需百分号编码。
//! - BEP 17 <https://www.bittorrent.org/beps/bep_0017.html>：
//!   - `httpseeds` 请求格式为
//!     `<url>?info_hash=<原始 20 字节百分号编码>&piece=<n>[&ranges=<start>-<end>,...]`；
//!   - 原文**没有** `file` 查询参数。按本任务要求，本实现额外附加 `file=<相对路径>`
//!     作为兼容超集（规范脚本会忽略未知参数），详见 [`build_bep17_url`] 的注释与交付报告。
//!
//! 安全：默认拒绝访问私有/环回地址（SSRF 防护，见 [`is_private_host`]），
//! 仅当 [`WebSeedConfig::allow_private`] 为 `true` 时放行。

// 本模块是 M5 Task 7 的协议本体；与 Downloader/picker 的集成由后续集成波完成，
// 在此之前模块的公开(super) API 尚未被非测试代码引用。为保持「编译/测试零警告」，
// 对暂存 API 允许 dead_code；集成接入后可移除本属性（与 src/session/ipfilter.rs 同例）。
#![allow(dead_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Url;
use tokio::sync::Semaphore;

use crate::metainfo::{InfoHash, TorrentMeta};
use crate::storage::{StorageError, TorrentStorage};

/// 单个分片在所有源之间的最大尝试次数（源之间轮换）。
pub(super) const MAX_PIECE_ATTEMPTS: usize = 3;

/// 路径段百分号编码集合（WHATWG path-segment set）：编码控制字符、空格、`"#<>?`、
/// 反引号与花括号；保留 unreserved 与子分隔符。逐段编码时段内不含 `/`。
const PATH_SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// Web seed 下载器配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WebSeedConfig {
    /// 是否允许访问私有/环回地址（SSRF 防护）。默认 `false`（拒绝）。
    pub allow_private: bool,
    /// 单次 HTTP 请求总超时。默认 30 s。
    pub timeout: Duration,
    /// 全局并发下载上限（`tokio::sync::Semaphore` 许可数）。默认 2。
    pub max_concurrent: usize,
}

impl Default for WebSeedConfig {
    fn default() -> Self {
        Self {
            allow_private: false,
            timeout: Duration::from_secs(30),
            max_concurrent: 2,
        }
    }
}

/// Web seed 下载错误。所有长度/状态码均先校验再使用，不 panic。
#[derive(Debug, thiserror::Error)]
pub(super) enum WebSeedError {
    /// URL 语法/协议非法。
    #[error("invalid web seed URL {url:?}: {reason}")]
    InvalidUrl {
        /// 出错的 URL 字符串。
        url: String,
        /// 人类可读原因。
        reason: String,
    },
    /// 目标 host 属于私有/环回地址且未开启 `allow_private`。
    #[error("web seed host {host:?} is private/loopback and allow_private is false")]
    PrivateHost {
        /// 被拒绝的 host。
        host: String,
    },
    /// 分片编号越界或长度为 0。
    #[error("piece {piece} is out of range or empty")]
    InvalidPiece {
        /// 分片编号。
        piece: u32,
    },
    /// 文件下标越界。
    #[error("file index {index} is out of range")]
    InvalidFileIndex {
        /// 文件下标。
        index: usize,
    },
    /// 源返回 404 Not Found（可容忍，轮换/重试后由调用方回退 peer）。
    #[error("web seed returned 404 Not Found for {url}")]
    NotFound {
        /// 请求 URL。
        url: String,
    },
    /// 源返回 416 Range Not Satisfiable（可容忍，轮换/重试后由调用方回退 peer）。
    #[error("web seed returned 416 Range Not Satisfiable for {url}")]
    RangeNotSatisfiable {
        /// 请求 URL。
        url: String,
    },
    /// 源返回其它非 200/206 状态码。
    #[error("web seed returned HTTP {status} for {url}")]
    HttpStatus {
        /// HTTP 状态码。
        status: u16,
        /// 请求 URL。
        url: String,
    },
    /// 响应体超过单片长度上限，已丢弃（不做无界缓冲）。
    #[error("response body exceeds {limit} bytes for {url}")]
    ResponseTooLarge {
        /// 字节上限。
        limit: usize,
        /// 请求 URL。
        url: String,
    },
    /// 响应体长度与请求区间不符（截断/不完整）。
    #[error("incomplete response body: expected {expected} bytes, got {got} for {url}")]
    IncompleteBody {
        /// 期望字节数。
        expected: usize,
        /// 实际字节数。
        got: usize,
        /// 请求 URL。
        url: String,
    },
    /// 网络层错误（连接/读取失败等）。
    #[error("network error for {url}: {source}")]
    Network {
        /// 请求 URL。
        url: String,
        /// 底层 reqwest 错误。
        source: reqwest::Error,
    },
    /// 存储层写入/校验错误。
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    /// 分片写入后 SHA-1 校验失败（数据损坏或源内容错误）。
    #[error("piece {piece} hash verification failed")]
    VerifyFailed {
        /// 分片编号。
        piece: u32,
    },
    /// 没有可用的 web seed 源。
    #[error("no usable web seed source")]
    NoSources,
    /// 内部错误（如信号量关闭）。
    #[error("internal web seed error: {0}")]
    Internal(String),
    /// 单个分片在全部尝试次数内均失败；`attempts` 保留每次尝试的可区分错误，
    /// 调用方可据此把该分片回退给真实 peer。
    #[error("all attempts failed for piece {piece}")]
    AllSourcesFailed {
        /// 分片编号。
        piece: u32,
        /// 每次尝试的错误（长度 ≤ [`MAX_PIECE_ATTEMPTS`]）。
        attempts: Vec<WebSeedError>,
    },
}

/// Web seed 协议形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebSeedKind {
    /// BEP 19 `url-list`：静态文件镜像，按文件 URL + HTTP Range 取字节。
    Bep19,
    /// BEP 17 `httpseeds`：种子脚本，`info_hash`/`piece` 查询参数协议。
    Bep17,
}

/// 一个 web seed 源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WebSeedSource {
    /// 源基础 URL（BEP 19 为目录/文件 URL；BEP 17 为脚本 URL）。
    pub url: String,
    /// 协议形态。
    pub kind: WebSeedKind,
}

/// 单个分片下载并校验成功的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PieceSuccess {
    /// 分片编号。
    pub piece: u32,
    /// 分片字节数。
    pub bytes: usize,
    /// 实际成功的源 URL。
    pub source: String,
    /// 非致命警告（如 200 全量响应被截取），供集成层记录/上报。
    pub warnings: Vec<String>,
}

/// Web seed 分片下载器：一个 torrent 对应一个实例，共享并发信号量与源轮换状态。
pub(super) struct WebSeedDownloader {
    config: WebSeedConfig,
    client: reqwest::Client,
    semaphore: Arc<Semaphore>,
    sources: Vec<WebSeedSource>,
    info_hash: InfoHash,
    meta: TorrentMeta,
    /// 因哈希校验失败而被丢弃的源下标（BEP 19 建议：校验不符应弃用该 URL）。
    discarded: std::sync::Mutex<Vec<bool>>,
}

impl WebSeedDownloader {
    /// 从 [`TorrentMeta`] 的 `web_seeds`（BEP 19）与 `http_seeds`（BEP 17）构造下载器。
    ///
    /// 构造时只做 URL 语法/协议校验；SSRF host 检查在每次请求前执行，
    /// 以便 `allow_private=false` 时在不发起网络请求的情况下拒绝。
    pub(super) fn from_meta(
        meta: TorrentMeta,
        config: WebSeedConfig,
    ) -> Result<Self, WebSeedError> {
        let mut sources = Vec::with_capacity(meta.web_seeds.len() + meta.http_seeds.len());
        for url in &meta.web_seeds {
            sources.push(WebSeedSource {
                url: url.clone(),
                kind: WebSeedKind::Bep19,
            });
        }
        for url in &meta.http_seeds {
            sources.push(WebSeedSource {
                url: url.clone(),
                kind: WebSeedKind::Bep17,
            });
        }
        Self::new(meta, config, sources)
    }

    /// 用显式源列表构造（测试与集成波自定义源时使用）。
    pub(super) fn new(
        meta: TorrentMeta,
        config: WebSeedConfig,
        sources: Vec<WebSeedSource>,
    ) -> Result<Self, WebSeedError> {
        for source in &sources {
            validate_http_url(&source.url)?;
        }
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|err| WebSeedError::InvalidUrl {
                url: "<reqwest-client>".to_string(),
                reason: err.to_string(),
            })?;
        let permits = config.max_concurrent.max(1);
        let discarded = vec![false; sources.len()];
        Ok(Self {
            config,
            client,
            semaphore: Arc::new(Semaphore::new(permits)),
            sources,
            info_hash: meta.info_hash,
            meta,
            discarded: std::sync::Mutex::new(discarded),
        })
    }

    /// 下载指定分片：并发受限 → 逐源轮换重试（最多 [`MAX_PIECE_ATTEMPTS`] 次）→
    /// 写入存储并校验 SHA-1。全部失败返回 [`WebSeedError::AllSourcesFailed`]，
    /// 调用方据此把该分片回退给真实 peer。
    pub(super) async fn fetch_piece(
        &self,
        storage: &TorrentStorage,
        piece: u32,
    ) -> Result<PieceSuccess, WebSeedError> {
        if self.sources.is_empty() {
            return Err(WebSeedError::NoSources);
        }
        let piece_len = storage.piece_length(piece);
        if piece_len == 0 {
            return Err(WebSeedError::InvalidPiece { piece });
        }
        let spans = storage.piece_span(piece);
        if spans.is_empty() {
            return Err(WebSeedError::InvalidPiece { piece });
        }

        // 并发上限：许可在整个分片下载（含多次 span 请求）期间持有。
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| WebSeedError::Internal("concurrency semaphore closed".to_string()))?;

        let mut attempts: Vec<WebSeedError> = Vec::new();
        for attempt in 0..MAX_PIECE_ATTEMPTS {
            let Some(source_idx) = self.pick_source(attempt) else {
                attempts.push(WebSeedError::NoSources);
                break;
            };

            match self
                .fetch_piece_once(source_idx, piece, piece_len, &spans)
                .await
            {
                Ok((buffer, warnings)) => {
                    if let Err(err) = storage.write_block(piece, 0, &buffer) {
                        attempts.push(WebSeedError::Storage(err));
                        continue;
                    }
                    match storage.verify_piece(piece) {
                        Ok(true) => {
                            return Ok(PieceSuccess {
                                piece,
                                bytes: piece_len,
                                source: self.sources[source_idx].url.clone(),
                                warnings,
                            });
                        }
                        Ok(false) => {
                            // 哈希不符：丢弃该源（BEP 19 建议），轮换到下一源重试。
                            self.mark_discarded(source_idx);
                            attempts.push(WebSeedError::VerifyFailed { piece });
                        }
                        Err(err) => {
                            attempts.push(WebSeedError::Storage(err));
                        }
                    }
                }
                Err(err) => {
                    // 404/416/5xx/截断/网络错误等：记录并轮换源重试。
                    attempts.push(err);
                }
            }
        }

        Err(WebSeedError::AllSourcesFailed { piece, attempts })
    }

    /// 按尝试序号轮换挑选一个未被丢弃的源。
    fn pick_source(&self, attempt: usize) -> Option<usize> {
        let discarded = self
            .discarded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let len = self.sources.len();
        for offset in 0..len {
            let idx = (attempt + offset) % len;
            if !discarded[idx] {
                return Some(idx);
            }
        }
        None
    }

    /// 标记某源因校验失败而丢弃。
    fn mark_discarded(&self, idx: usize) {
        let mut discarded = self
            .discarded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(slot) = discarded.get_mut(idx) {
            *slot = true;
        }
    }

    /// 每次请求前的 SSRF host 检查。
    fn ensure_host_allowed(&self, source: &WebSeedSource) -> Result<(), WebSeedError> {
        if self.config.allow_private {
            return Ok(());
        }
        let parsed = Url::parse(&source.url).map_err(|err| WebSeedError::InvalidUrl {
            url: source.url.clone(),
            reason: err.to_string(),
        })?;
        let host = parsed.host_str().unwrap_or("").to_string();
        if is_private_host(&host) {
            return Err(WebSeedError::PrivateHost { host });
        }
        Ok(())
    }

    /// 从单个源拉取整个分片并组装为连续字节缓冲（不写盘）。
    async fn fetch_piece_once(
        &self,
        source_idx: usize,
        piece: u32,
        piece_len: usize,
        spans: &[(usize, u64, usize)],
    ) -> Result<(Vec<u8>, Vec<String>), WebSeedError> {
        let source = &self.sources[source_idx];
        self.ensure_host_allowed(source)?;

        let mut buffer = vec![0u8; piece_len];
        let mut warnings = Vec::new();

        match source.kind {
            WebSeedKind::Bep17 => {
                // BEP 17 脚本一次返回整个分片；spans 仅用于推导 file 参数。
                let file_index = spans.first().map(|(idx, _, _)| *idx).unwrap_or(0);
                let rel_path = self.file_relative_path(file_index);
                let url = build_bep17_url(
                    &source.url,
                    &self.info_hash,
                    piece,
                    rel_path.as_deref(),
                    None,
                )?;
                let resp = http_get(&self.client, &url, None, piece_len).await?;
                if resp.body.len() != piece_len {
                    return Err(WebSeedError::IncompleteBody {
                        expected: piece_len,
                        got: resp.body.len(),
                        url,
                    });
                }
                buffer.copy_from_slice(&resp.body);
            }
            WebSeedKind::Bep19 => {
                for &(file_index, file_offset, span_len) in spans {
                    if span_len == 0 {
                        continue;
                    }
                    let url = build_bep19_url(&self.meta, &source.url, file_index)?;
                    let range_end = file_offset
                        .checked_add(span_len as u64)
                        .and_then(|v| v.checked_sub(1))
                        .ok_or(WebSeedError::InvalidPiece { piece })?;
                    let resp = http_get(
                        &self.client,
                        &url,
                        Some((file_offset, range_end)),
                        piece_len,
                    )
                    .await?;

                    let data = match resp.status {
                        206 => {
                            if resp.body.len() != span_len {
                                return Err(WebSeedError::IncompleteBody {
                                    expected: span_len,
                                    got: resp.body.len(),
                                    url,
                                });
                            }
                            resp.body
                        }
                        200 => {
                            // 服务器忽略 Range 返回全量文件：按请求区间截取并记录警告。
                            warnings.push(format!(
                                "web seed {url} returned HTTP 200 full body instead of 206; \
                                 sliced bytes [{file_offset}, {})",
                                file_offset + span_len as u64
                            ));
                            let start = file_offset as usize;
                            let end_idx = start
                                .checked_add(span_len)
                                .ok_or(WebSeedError::InvalidPiece { piece })?;
                            if end_idx > resp.body.len() {
                                return Err(WebSeedError::IncompleteBody {
                                    expected: end_idx,
                                    got: resp.body.len(),
                                    url,
                                });
                            }
                            resp.body[start..end_idx].to_vec()
                        }
                        other => {
                            return Err(WebSeedError::HttpStatus { status: other, url });
                        }
                    };

                    let begin = self.piece_relative_begin(piece, file_index, file_offset)?;
                    let end = begin
                        .checked_add(span_len)
                        .ok_or(WebSeedError::InvalidPiece { piece })?;
                    if end > piece_len {
                        return Err(WebSeedError::InvalidPiece { piece });
                    }
                    buffer[begin..end].copy_from_slice(&data);
                }
            }
        }

        Ok((buffer, warnings))
    }

    /// 计算某个 span 在分片缓冲内的起始偏移（V1 按全局字节偏移换算；V2 恒为 0）。
    fn piece_relative_begin(
        &self,
        piece: u32,
        file_index: usize,
        file_offset: u64,
    ) -> Result<usize, WebSeedError> {
        // v2-only 分片恒属于单文件且 span 覆盖整个分片，起始偏移为 0。
        if self.meta.is_v2_only() {
            return Ok(0);
        }
        let piece_start = u64::from(piece)
            .checked_mul(u64::from(self.meta.piece_length))
            .ok_or(WebSeedError::InvalidPiece { piece })?;
        let file = self
            .meta
            .files
            .get(file_index)
            .ok_or(WebSeedError::InvalidPiece { piece })?;
        let global_start = file
            .offset
            .checked_add(file_offset)
            .ok_or(WebSeedError::InvalidPiece { piece })?;
        global_start
            .checked_sub(piece_start)
            .map(|v| v as usize)
            .ok_or(WebSeedError::InvalidPiece { piece })
    }

    /// 文件在 torrent 根目录下的相对路径（单文件为 `name`；多文件为 `name/path/...`）。
    fn file_relative_path(&self, file_index: usize) -> Option<String> {
        file_url_segments(&self.meta, file_index)
            .ok()
            .map(|segments| segments.join("/"))
    }
}

/// 便捷入口：从 meta 构造一次性下载器并下载单个分片。
///
/// 多分片并发场景应复用同一个 [`WebSeedDownloader`]，以共享并发信号量、
/// 源轮换与丢弃状态。
pub(super) async fn download_piece(
    meta: &TorrentMeta,
    storage: &TorrentStorage,
    piece: u32,
    config: WebSeedConfig,
) -> Result<PieceSuccess, WebSeedError> {
    let downloader = WebSeedDownloader::from_meta(meta.clone(), config)?;
    downloader.fetch_piece(storage, piece).await
}

// ---------------------------------------------------------------------------
// URL 构造
// ---------------------------------------------------------------------------

/// 校验 URL 仅为 http/https 且带 host。
fn validate_http_url(url: &str) -> Result<(), WebSeedError> {
    let parsed = Url::parse(url).map_err(|err| WebSeedError::InvalidUrl {
        url: url.to_owned(),
        reason: err.to_string(),
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(WebSeedError::InvalidUrl {
            url: url.to_owned(),
            reason: "only http:// and https:// URLs are allowed".to_string(),
        });
    }
    if parsed.host_str().is_none() {
        return Err(WebSeedError::InvalidUrl {
            url: url.to_owned(),
            reason: "URL is missing a host".to_string(),
        });
    }
    Ok(())
}

/// 取 URL 中 `?`/`#` 之前的路径部分（用于判断是否以 `/` 结尾）。
fn url_path_prefix(url: &str) -> &str {
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    &url[..cut]
}

/// 构造某个文件的 BEP 19 静态镜像 URL。
///
/// - 单文件种子：`base` 以 `/` 结尾时追加 `info.name`（BEP 19 明文要求）；
///   否则直接使用 `base`（URL 已指向具体文件）。
/// - 多文件种子：`base` 视为根目录，追加 `info.name` 与文件相对路径的各段，
///   每段单独百分号编码（段内 `/` 为结构分隔符）。
pub(super) fn build_bep19_url(
    meta: &TorrentMeta,
    base: &str,
    file_index: usize,
) -> Result<String, WebSeedError> {
    let file = meta
        .files
        .get(file_index)
        .ok_or(WebSeedError::InvalidFileIndex { index: file_index })?;
    let single_file = meta.files.len() == 1
        && file.path.len() == 1
        && file.path[0] == meta.name;

    let segments = if single_file && !url_path_prefix(base).ends_with('/') {
        // 单文件且 base 不斜杠结尾：base 已直接指向文件，不追加任何路径。
        Vec::new()
    } else {
        file_url_segments(meta, file_index)?
    };
    join_url_path(base, &segments)
}

/// 计算文件在 torrent 根目录下的路径段（单文件为 `[name]`；多文件为 `[name, ...path]`）。
fn file_url_segments(meta: &TorrentMeta, file_index: usize) -> Result<Vec<String>, WebSeedError> {
    let file = meta
        .files
        .get(file_index)
        .ok_or(WebSeedError::InvalidFileIndex { index: file_index })?;
    let single_file = meta.files.len() == 1
        && file.path.len() == 1
        && file.path[0] == meta.name;

    let mut segments = Vec::with_capacity(file.path.len() + 1);
    if single_file {
        segments.push(meta.name.clone());
    } else {
        segments.push(meta.name.clone());
        segments.extend(file.path.iter().cloned());
    }
    Ok(segments)
}

/// 在 base 的路径部分后追加已编码路径段，保留 query/fragment 后缀。
fn join_url_path(base: &str, segments: &[String]) -> Result<String, WebSeedError> {
    validate_http_url(base)?;
    let cut = base.find(['?', '#']).unwrap_or(base.len());
    let prefix = &base[..cut];
    let suffix = &base[cut..];

    let mut out = prefix.trim_end_matches('/').to_string();
    for segment in segments {
        out.push('/');
        out.push_str(&utf8_percent_encode(segment, PATH_SEGMENT).to_string());
    }
    out.push_str(suffix);
    Ok(out)
}

/// 构造 BEP 17 `httpseeds` 脚本请求 URL。
///
/// 规范原文（BEP 17，2026-12-16 联网核对）：
/// `<url>?info_hash=<原始 20 字节百分号编码>&piece=<n>[&ranges=<start>-<end>,...]`。
/// 其中 `info_hash` 是**原始 20 字节**（非 hex），用 [`NON_ALPHANUMERIC`] 编码，
/// 与规范示例 `%9C%D9i%8A%F5...` 一致。
///
/// 规范原文没有 `file` 参数；按任务要求额外附加 `file=<相对路径>`（路径段编码，
/// `/` 保留为分隔符），作为兼容超集——标准 BEP 17 脚本会忽略未知查询参数。
pub(super) fn build_bep17_url(
    base: &str,
    info_hash: &InfoHash,
    piece: u32,
    file_rel_path: Option<&str>,
    ranges: Option<&str>,
) -> Result<String, WebSeedError> {
    validate_http_url(base)?;

    let mut query = String::with_capacity(160);
    query.push_str("info_hash=");
    query.push_str(&percent_encoding::percent_encode(
        &info_hash.0,
        NON_ALPHANUMERIC,
    )
    .to_string());
    query.push_str("&piece=");
    query.push_str(&piece.to_string());

    if let Some(ranges) = ranges {
        // 防御性校验：ranges 仅允许数字、'-'、','，避免注入额外查询参数。
        let safe = !ranges.is_empty()
            && ranges
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-' || b == b',');
        if safe {
            query.push_str("&ranges=");
            query.push_str(ranges);
        }
    }

    if let Some(file) = file_rel_path {
        if !file.is_empty() {
            query.push_str("&file=");
            query.push_str(&utf8_percent_encode(file, PATH_SEGMENT).to_string());
        }
    }

    let separator = if base.contains('?') { '&' } else { '?' };
    Ok(format!("{base}{separator}{query}"))
}

// ---------------------------------------------------------------------------
// SSRF 防护
// ---------------------------------------------------------------------------

/// 判断 host 是否为私有/环回地址（SSRF 防护）。
///
/// 覆盖：`127.0.0.0/8`、`::1`、`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`、
/// `169.254.0.0/16`、`fc00::/7`（IPv6 ULA）、`localhost`（大小写不敏感，
/// 含 `[::1]` 方括号字面量与 `host:port` 形态）。
///
/// 非 IP 字面量的其它主机名（如内网域名）无法离线判定，返回 `false`；
/// 严格 SSRF 防护需在 DNS 解析后对解析结果再次调用本函数（集成波接线点）。
pub(super) fn is_private_host(host: &str) -> bool {
    let raw = host.trim();

    // 方括号 IPv6 字面量：[::1] 或 [::1]:8080。
    if let Some(rest) = raw.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            if let Ok(ip) = rest[..end].parse::<Ipv6Addr>() {
                return is_private_ipv6(ip);
            }
        }
    }

    // 整体按 IP 解析（覆盖裸 IPv4 与裸 IPv6，如 ::1）。
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_private_ipv4(v4),
            IpAddr::V6(v6) => is_private_ipv6(v6),
        };
    }

    // 形如 127.0.0.1:8080 / localhost:8080：去掉末尾数字端口后递归判定。
    if let Some((maybe_host, port)) = raw.rsplit_once(':') {
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            return is_private_host(maybe_host);
        }
    }

    let lower = raw.to_ascii_lowercase();
    lower == "localhost" || lower == "localhost." || lower.ends_with(".localhost")
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    match o[0] {
        127 => true, // 127.0.0.0/8 环回
        10 => true,  // 10.0.0.0/8
        192 if o[1] == 168 => true, // 192.168.0.0/16
        169 if o[1] == 254 => true, // 169.254.0.0/16 链路本地
        172 if (16..=31).contains(&o[1]) => true, // 172.16.0.0/12
        _ => false,
    }
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() {
        return true; // ::1
    }
    // fc00::/7：首 16 位段最高 7 位为 1111110，即 0xfc00 / 0xfd00。
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

// ---------------------------------------------------------------------------
// HTTP 原语
// ---------------------------------------------------------------------------

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

/// 发起 GET（可选 `Range: bytes=start-end`），流式读取响应体；
/// 累计字节超过 `max_bytes` 立即中止并返回 [`WebSeedError::ResponseTooLarge`]，
/// 避免无界缓冲。404/416 直接分类返回，其它非 200/206 状态码返回 [`WebSeedError::HttpStatus`]。
async fn http_get(
    client: &reqwest::Client,
    url: &str,
    range: Option<(u64, u64)>,
    max_bytes: usize,
) -> Result<HttpResponse, WebSeedError> {
    let mut request = client.get(url);
    if let Some((start, end)) = range {
        request = request.header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
    }

    let mut response = request
        .send()
        .await
        .map_err(|source| WebSeedError::Network {
            url: url.to_owned(),
            source,
        })?;

    let status = response.status().as_u16();
    if status == 416 {
        return Err(WebSeedError::RangeNotSatisfiable {
            url: url.to_owned(),
        });
    }
    if status == 404 {
        return Err(WebSeedError::NotFound {
            url: url.to_owned(),
        });
    }
    if status != 200 && status != 206 {
        return Err(WebSeedError::HttpStatus {
            status,
            url: url.to_owned(),
        });
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|source| {
        WebSeedError::Network {
            url: url.to_owned(),
            source,
        }
    })? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(WebSeedError::ResponseTooLarge {
                limit: max_bytes,
                url: url.to_owned(),
            });
        }
        body.extend_from_slice(&chunk);
    }

    Ok(HttpResponse { status, body })
}

// ===========================================================================
// 测试
// ===========================================================================

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use crate::bencode::{Value, encode};
    use crate::metainfo::InfoHash;
    use crate::storage::TorrentStorage;

    use super::*;

    /// 所有测试的统一超时上限（≤15 s）。
    const TEST_TIMEOUT: Duration = Duration::from_secs(15);

    // ---- 临时目录（Drop 清理，不写真实用户数据目录） -----------------------

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "rust_torrent_webseed_{}_{}_{}",
                std::process::id(),
                nanos,
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    // ---- 最小本地 HTTP 服务器（手写 TcpListener，支持 Range 与注入响应） ----

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MockMode {
        /// 正常 Range 服务器：有 Range 头返回 206 切片，否则 200 全量。
        Range,
        /// 总是 200 全量（忽略 Range），用于验证客户端截取。
        Full200,
        /// 总是 404。
        NotFound,
        /// 总是 416。
        RangeNotSatisfiable,
        /// 206 但 body 短于请求区间（截断）。
        Truncated,
        /// Range 模式 + 每请求延迟（并发上限测试）。
        Slow,
    }

    struct MockServer {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        _task: tokio::task::JoinHandle<()>,
    }

    impl MockServer {
        async fn spawn(mode: MockMode, content: Vec<u8>, delay: Option<Duration>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock server");
            let addr = listener.local_addr().expect("local addr");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let in_flight = Arc::new(AtomicUsize::new(0));
            let max_in_flight = Arc::new(AtomicUsize::new(0));

            // 为 accept 任务预克隆一份 Arc；原始 Arc 保留给 MockServer 结构体。
            let server_requests = requests.clone();
            let server_in_flight = in_flight.clone();
            let server_max_in_flight = max_in_flight.clone();

            let task = tokio::spawn(async move {
                loop {
                    let Ok((socket, _)) = listener.accept().await else {
                        break;
                    };
                    let content = content.clone();
                    let req_log = server_requests.clone();
                    let inflight = server_in_flight.clone();
                    let maxflight = server_max_in_flight.clone();
                    tokio::spawn(async move {
                        handle_connection(
                            socket,
                            mode,
                            content,
                            delay,
                            req_log,
                            inflight,
                            maxflight,
                        )
                        .await;
                    });
                }
            });

            Self {
                addr,
                requests,
                in_flight,
                max_in_flight,
                _task: task,
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn request_count(&self) -> usize {
            self.requests.lock().expect("lock").len()
        }

        fn last_request(&self) -> String {
            self.requests
                .lock()
                .expect("lock")
                .last()
                .cloned()
                .unwrap_or_default()
        }

        fn max_in_flight(&self) -> usize {
            self.max_in_flight.load(Ordering::SeqCst)
        }
    }

    fn status_reason(status: u16) -> &'static str {
        match status {
            200 => "OK",
            206 => "Partial Content",
            404 => "Not Found",
            416 => "Range Not Satisfiable",
            _ => "Error",
        }
    }

    fn parse_range(header: &Option<String>) -> Option<(u64, u64)> {
        let spec = header.as_ref()?.strip_prefix("bytes=")?;
        let (start_s, end_s) = spec.split_once('-')?;
        let start: u64 = start_s.trim().parse().ok()?;
        let end: u64 = end_s.trim().parse().ok()?;
        Some((start, end))
    }

    async fn handle_connection(
        mut socket: TcpStream,
        mode: MockMode,
        content: Vec<u8>,
        delay: Option<Duration>,
        requests: Arc<Mutex<Vec<String>>>,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
    ) {
        // 读取请求头直到 \r\n\r\n。
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    buffer.extend_from_slice(&chunk[..n]);
                    if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }

        let text = String::from_utf8_lossy(&buffer).into_owned();
        let request_line = text.lines().next().unwrap_or("").to_string();
        if let Ok(mut log) = requests.lock() {
            log.push(request_line);
        }

        let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        max_in_flight.fetch_max(current, Ordering::SeqCst);

        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }

        let range_header = text.lines().find_map(|line| {
            line.strip_prefix("Range:")
                .or_else(|| line.strip_prefix("range:"))
                .map(|v| v.trim().to_string())
        });

        // 计算 (status, body, content_range)。
        let (status, body, content_range) = match mode {
            MockMode::NotFound => (404u16, Vec::new(), None),
            MockMode::RangeNotSatisfiable => (416u16, Vec::new(), None),
            MockMode::Full200 => (200u16, content.clone(), None),
            MockMode::Truncated => match parse_range(&range_header) {
                Some((start, end)) if (start as usize) < content.len() => {
                    let s = start as usize;
                    let e = (end as usize + 1).min(content.len());
                    let mut body = content[s..e].to_vec();
                    body.truncate(body.len() / 2); // 故意截断
                    (206u16, body, None)
                }
                _ => (200u16, content.clone(), None),
            },
            MockMode::Range | MockMode::Slow => match parse_range(&range_header) {
                Some((start, end)) if (start as usize) < content.len() => {
                    let s = start as usize;
                    let e = (end as usize + 1).min(content.len());
                    let body = content[s..e].to_vec();
                    (206u16, body, Some((s, e - 1, content.len())))
                }
                _ => (200u16, content.clone(), None),
            },
        };

        let mut header = format!(
            "HTTP/1.1 {status} {reason}\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Length: {len}\r\n\
             Connection: close\r\n",
            status = status,
            reason = status_reason(status),
            len = body.len()
        );
        if let Some((s, e, total)) = content_range {
            header.push_str(&format!("Content-Range: bytes {s}-{e}/{total}\r\n"));
        }
        header.push_str("\r\n");

        let _ = socket.write_all(header.as_bytes()).await;
        let _ = socket.write_all(&body).await;
        let _ = socket.shutdown().await;

        in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    // ---- 种子构造辅助 -------------------------------------------------------

    fn sha1_of(data: &[u8]) -> [u8; 20] {
        use sha1::{Digest, Sha1};
        let digest = Sha1::digest(data);
        let mut out = [0u8; 20];
        out.copy_from_slice(digest.as_slice());
        out
    }

    /// 构造单文件 v1 torrent（piece_length 可指定），返回解析后的 meta 与原始字节。
    fn single_file_meta(content: &[u8], piece_length: u32) -> TorrentMeta {
        let mut pieces = Vec::new();
        for chunk in content.chunks(piece_length as usize) {
            pieces.extend_from_slice(&sha1_of(chunk));
        }
        let mut info = BTreeMap::new();
        info.insert(b"length".to_vec(), Value::Int(content.len() as i64));
        info.insert(b"name".to_vec(), Value::Bytes(b"test.bin".to_vec()));
        info.insert(
            b"piece length".to_vec(),
            Value::Int(piece_length as i64),
        );
        info.insert(b"pieces".to_vec(), Value::Bytes(pieces));
        let mut root = BTreeMap::new();
        root.insert(b"info".to_vec(), Value::Dict(info));
        TorrentMeta::from_bytes(&encode(&Value::Dict(root))).expect("valid torrent")
    }

    /// 构造多文件 meta（用于 URL 构造测试，含空格等需编码字符）。
    fn multi_file_meta() -> TorrentMeta {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"AAAA");
        stream.extend_from_slice(b"BBBB");
        let pieces = sha1_of(&stream).to_vec();

        let mut file_a = BTreeMap::new();
        file_a.insert(b"length".to_vec(), Value::Int(4));
        file_a.insert(
            b"path".to_vec(),
            Value::List(vec![
                Value::Bytes(b"dir a".to_vec()),
                Value::Bytes(b"f b.txt".to_vec()),
            ]),
        );
        let mut file_b = BTreeMap::new();
        file_b.insert(b"length".to_vec(), Value::Int(4));
        file_b.insert(
            b"path".to_vec(),
            Value::List(vec![Value::Bytes(b"other.txt".to_vec())]),
        );

        let mut info = BTreeMap::new();
        info.insert(b"name".to_vec(), Value::Bytes(b"bundle".to_vec()));
        info.insert(b"piece length".to_vec(), Value::Int(8));
        info.insert(b"pieces".to_vec(), Value::Bytes(pieces));
        info.insert(
            b"files".to_vec(),
            Value::List(vec![Value::Dict(file_a), Value::Dict(file_b)]),
        );
        let mut root = BTreeMap::new();
        root.insert(b"info".to_vec(), Value::Dict(info));
        TorrentMeta::from_bytes(&encode(&Value::Dict(root))).expect("valid multi-file torrent")
    }

    fn test_config(allow_private: bool, max_concurrent: usize) -> WebSeedConfig {
        WebSeedConfig {
            allow_private,
            timeout: TEST_TIMEOUT,
            max_concurrent,
        }
    }

    // ---- URL 构造测试 -------------------------------------------------------

    #[test]
    fn bep19_url_single_file_direct_or_append_name() {
        let meta = single_file_meta(b"hello", 16);

        // 非斜杠结尾：base 已指向文件，原样使用。
        let url = build_bep19_url(&meta, "http://127.0.0.1:8080/files/test.bin", 0).unwrap();
        assert_eq!(url, "http://127.0.0.1:8080/files/test.bin");

        // 斜杠结尾：按 BEP 19 追加 name。
        let url = build_bep19_url(&meta, "http://127.0.0.1:8080/", 0).unwrap();
        assert_eq!(url, "http://127.0.0.1:8080/test.bin");

        // 带 query 的 base 追加路径时保留 query。
        let url = build_bep19_url(&meta, "http://127.0.0.1:8080/dir/?token=abc", 0).unwrap();
        assert_eq!(url, "http://127.0.0.1:8080/dir/test.bin?token=abc");
    }

    #[test]
    fn bep19_url_multi_file_encodes_each_segment() {
        let meta = multi_file_meta();

        let url = build_bep19_url(&meta, "http://127.0.0.1:8080/pub/", 0).unwrap();
        assert_eq!(
            url,
            "http://127.0.0.1:8080/pub/bundle/dir%20a/f%20b.txt"
        );

        // 非斜杠 base 同样正确拼接（path_segments 语义）。
        let url = build_bep19_url(&meta, "http://127.0.0.1:8080/pub", 1).unwrap();
        assert_eq!(url, "http://127.0.0.1:8080/pub/bundle/other.txt");
    }

    #[test]
    fn bep19_url_rejects_bad_scheme_and_file_index() {
        let meta = single_file_meta(b"x", 16);
        assert!(build_bep19_url(&meta, "ftp://127.0.0.1/x", 0).is_err());
        assert!(build_bep19_url(&meta, "http://127.0.0.1/x", 99).is_err());
    }

    #[test]
    fn bep17_url_matches_spec_encoding_and_file_param() {
        // 取自 BEP 17 原文示例的 20 字节 infohash。
        let hash = InfoHash([
            0x9C, 0xD9, 0x69, 0x8A, 0xF5, 0x55, 0x75, 0x1A, 0x91, 0x86, 0xAE, 0x06, 0x6C, 0x57,
            0xEA, 0x21, 0x57, 0x23, 0x35, 0xE0,
        ]);
        let url = build_bep17_url(
            "http://127.0.0.1:8080/seed.php",
            &hash,
            3,
            Some("bundle/dir a/f b.txt"),
            None,
        )
        .unwrap();

        assert!(
            url.starts_with("http://127.0.0.1:8080/seed.php?"),
            "url={url}"
        );
        // 原始二进制 hash 经 NON_ALPHANUMERIC 编码，与 BEP 17 示例逐字一致。
        assert!(
            url.contains("info_hash=%9C%D9i%8A%F5Uu%1A%91%86%AE%06lW%EA%21W%235%E0"),
            "url={url}"
        );
        assert!(url.contains("piece=3"), "url={url}");
        // 任务要求的 file 兼容参数（路径段编码，/ 保留）。
        assert!(
            url.contains("file=bundle/dir%20a/f%20b.txt"),
            "url={url}"
        );

        // 已有 query 时用 & 连接；ranges 透传。
        let url2 = build_bep17_url(
            "http://127.0.0.1:8080/seed.php?x=1",
            &hash,
            0,
            None,
            Some("0-1023,2048-4095"),
        )
        .unwrap();
        assert!(url2.contains("&piece=0"), "url2={url2}");
        assert!(url2.contains("&ranges=0-1023,2048-4095"), "url2={url2}");
        assert!(!url2.contains("file="));
    }

    // ---- SSRF 测试 ----------------------------------------------------------

    #[test]
    fn is_private_host_covers_required_ranges() {
        // 公网/放行地址。
        for public in [
            "8.8.8.8",
            "1.1.1.1",
            "114.114.114.114",
            "93.184.216.34",
            "2001:4860:4860::8888",
            "2606:4700:4700::1111",
            "example.com",
            "172.15.255.255", // 172.16/12 边界外
            "172.32.0.1",
            "192.167.255.255", // 192.168/16 边界外
            "192.169.0.1",
            "169.253.255.255", // 169.254/16 边界外
            "169.255.0.1",
            "fe00::1",         // fc00::/7 边界外
        ] {
            assert!(!is_private_host(public), "public host {public} should be allowed");
        }

        // 私有/环回地址。
        for private in [
            "127.0.0.1",
            "127.255.255.255",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "169.254.255.255",
            "::1",
            "[::1]",
            "fc00::1",
            "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "localhost",
            "LOCALHOST",
            "LocalHost",
            "localhost:8080",
            "[::1]:8080",
        ] {
            assert!(is_private_host(private), "private host {private} should be blocked");
        }
    }

    // ---- 端到端下载测试 -----------------------------------------------------

    fn content_pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    async fn build_downloader(
        meta: TorrentMeta,
        server: &MockServer,
        path: &str,
        kind: WebSeedKind,
        allow_private: bool,
        max_concurrent: usize,
    ) -> (TempDir, Arc<TorrentStorage>, WebSeedDownloader) {
        let dir = TempDir::new();
        let storage = Arc::new(TorrentStorage::open(&meta, dir.path()).expect("open storage"));
        let source = WebSeedSource {
            url: server.url(path),
            kind,
        };
        let downloader = WebSeedDownloader::new(
            meta,
            test_config(allow_private, max_concurrent),
            vec![source],
        )
        .expect("build downloader");
        (dir, storage, downloader)
    }

    #[tokio::test]
    async fn normal_206_piece_downloads_and_verifies() {
        let content = content_pattern(200);
        let meta = single_file_meta(&content, 64);
        let server = MockServer::spawn(MockMode::Range, content.clone(), None).await;
        let (_dir, storage, dl) =
            build_downloader(meta.clone(), &server, "/files/test.bin", WebSeedKind::Bep19, true, 2)
                .await;

        // piece 0：64 字节。
        let ok = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
            .await
            .expect("timeout")
            .expect("piece 0 should succeed");
        assert_eq!(ok.piece, 0);
        assert_eq!(ok.bytes, 64);
        assert!(ok.warnings.is_empty());
        assert!(storage.verify_piece(0).expect("verify"));

        // 最后一片（8 字节）也应正确。
        let ok = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 3))
            .await
            .expect("timeout")
            .expect("piece 3 should succeed");
        assert_eq!(ok.bytes, 8);
        assert!(storage.verify_piece(3).expect("verify"));

        // 服务器确实收到了 Range 头请求。
        assert!(server.request_count() >= 2);
        assert!(server.last_request().contains("GET /files/test.bin"));
    }

    #[tokio::test]
    async fn full_200_response_is_sliced_with_warning() {
        let content = content_pattern(100);
        let meta = single_file_meta(&content, 256); // 单片，piece 长度 100
        let server = MockServer::spawn(MockMode::Full200, content.clone(), None).await;
        let (_dir, storage, dl) =
            build_downloader(meta, &server, "/files/test.bin", WebSeedKind::Bep19, true, 2).await;

        let ok = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
            .await
            .expect("timeout")
            .expect("200 fallback should succeed");
        assert_eq!(ok.bytes, 100);
        assert_eq!(ok.warnings.len(), 1);
        assert!(ok.warnings[0].contains("200"));
        assert!(storage.verify_piece(0).expect("verify"));
    }

    #[tokio::test]
    async fn bep17_script_request_uses_query_params_and_verifies() {
        let content = content_pattern(64);
        let meta = single_file_meta(&content, 64);
        let server = MockServer::spawn(MockMode::Range, content.clone(), None).await;
        let (_dir, storage, dl) =
            build_downloader(meta, &server, "/seed.php", WebSeedKind::Bep17, true, 2).await;

        let ok = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
            .await
            .expect("timeout")
            .expect("bep17 piece should succeed");
        assert_eq!(ok.bytes, 64);
        assert!(storage.verify_piece(0).expect("verify"));

        let request = server.last_request();
        assert!(request.contains("GET /seed.php?"), "request={request}");
        assert!(request.contains("info_hash="), "request={request}");
        assert!(request.contains("piece=0"), "request={request}");
        assert!(request.contains("file=test.bin"), "request={request}");
    }

    #[tokio::test]
    async fn not_found_and_416_are_tolerated_with_distinguishable_errors() {
        for mode in [MockMode::NotFound, MockMode::RangeNotSatisfiable] {
            let content = content_pattern(64);
            let meta = single_file_meta(&content, 64);
            let server = MockServer::spawn(mode, content, None).await;
            let (_dir, storage, dl) =
                build_downloader(meta, &server, "/files/test.bin", WebSeedKind::Bep19, true, 2)
                    .await;

            let err = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
                .await
                .expect("timeout")
                .expect_err("should fail after retries");

            let WebSeedError::AllSourcesFailed { piece, attempts } = err else {
                panic!("expected AllSourcesFailed, got {err:?}");
            };
            assert_eq!(piece, 0);
            assert_eq!(attempts.len(), MAX_PIECE_ATTEMPTS);
            match mode {
                MockMode::NotFound => assert!(
                    attempts
                        .iter()
                        .any(|e| matches!(e, WebSeedError::NotFound { .. })),
                    "expected NotFound among attempts: {attempts:?}"
                ),
                MockMode::RangeNotSatisfiable => assert!(
                    attempts
                        .iter()
                        .any(|e| matches!(e, WebSeedError::RangeNotSatisfiable { .. })),
                    "expected RangeNotSatisfiable among attempts: {attempts:?}"
                ),
                _ => unreachable!(),
            }
            assert_eq!(server.request_count(), MAX_PIECE_ATTEMPTS);
        }
    }

    #[tokio::test]
    async fn retries_three_times_then_fails() {
        let content = content_pattern(128);
        let meta = single_file_meta(&content, 64);
        let server = MockServer::spawn(MockMode::Truncated, content, None).await;
        let (_dir, storage, dl) =
            build_downloader(meta, &server, "/files/test.bin", WebSeedKind::Bep19, true, 2).await;

        let err = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
            .await
            .expect("timeout")
            .expect_err("truncated responses must fail");
        assert!(matches!(err, WebSeedError::AllSourcesFailed { .. }), "err={err:?}");
        assert_eq!(server.request_count(), MAX_PIECE_ATTEMPTS);
    }

    #[tokio::test]
    async fn private_host_rejected_unless_allowed() {
        let content = content_pattern(64);
        let meta = single_file_meta(&content, 64);

        // allow_private=false：构造成功，但下载前 SSRF 拒绝，不发起网络请求。
        let server = MockServer::spawn(MockMode::Range, content.clone(), None).await;
        let (_dir, storage, dl) =
            build_downloader(meta.clone(), &server, "/files/test.bin", WebSeedKind::Bep19, false, 2)
                .await;
        let err = tokio::time::timeout(TEST_TIMEOUT, dl.fetch_piece(&storage, 0))
            .await
            .expect("timeout")
            .expect_err("private host must be rejected");
        assert!(
            matches!(
                &err,
                WebSeedError::AllSourcesFailed {
                    attempts,
                    ..
                } if attempts
                    .iter()
                    .any(|e| matches!(e, WebSeedError::PrivateHost { .. }))
            ),
            "err={err:?}"
        );
        assert_eq!(server.request_count(), 0, "no request should be sent");

        // allow_private=true：放行并成功。
        let (_dir2, storage2, dl2) =
            build_downloader(meta, &server, "/files/test.bin", WebSeedKind::Bep19, true, 2).await;
        let ok = tokio::time::timeout(TEST_TIMEOUT, dl2.fetch_piece(&storage2, 0))
            .await
            .expect("timeout")
            .expect("allowed private host should download");
        assert_eq!(ok.bytes, 64);
        assert!(storage2.verify_piece(0).expect("verify"));
    }

    #[tokio::test]
    async fn concurrency_limit_is_enforced() {
        let content = content_pattern(6 * 64); // 6 个分片
        let meta = single_file_meta(&content, 64);
        let server = MockServer::spawn(
            MockMode::Slow,
            content,
            Some(Duration::from_millis(300)),
        )
        .await;
        let dir = TempDir::new();
        let storage = Arc::new(TorrentStorage::open(&meta, dir.path()).expect("open storage"));
        let source = WebSeedSource {
            url: server.url("/files/test.bin"),
            kind: WebSeedKind::Bep19,
        };
        let dl = Arc::new(
            WebSeedDownloader::new(meta, test_config(true, 2), vec![source]).expect("downloader"),
        );

        let mut handles = Vec::new();
        for piece in 0..6u32 {
            let dl = dl.clone();
            let storage = storage.clone();
            handles.push(tokio::spawn(async move {
                dl.fetch_piece(&storage, piece).await
            }));
        }

        // 等待在途请求数达到上限 2（轮询，避免调度抖动导致的假失败）。
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if server.max_in_flight() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(server.max_in_flight(), 2, "max in-flight should hit cap 2");

        for handle in handles {
            let result = tokio::time::timeout(TEST_TIMEOUT, handle)
                .await
                .expect("task timeout")
                .expect("task join");
            result.expect("all pieces should download");
        }
        assert!(server.max_in_flight() <= 2);
    }

    #[tokio::test]
    async fn invalid_piece_and_empty_sources_are_distinguishable() {
        let content = content_pattern(64);
        let meta = single_file_meta(&content, 64);
        let dir = TempDir::new();
        let storage = TorrentStorage::open(&meta, dir.path()).expect("open storage");

        let dl = WebSeedDownloader::new(meta.clone(), test_config(true, 2), Vec::new())
            .expect("empty sources downloader");
        let err = dl.fetch_piece(&storage, 0).await.expect_err("no sources");
        assert!(matches!(err, WebSeedError::NoSources));

        let server = MockServer::spawn(MockMode::Range, content, None).await;
        let source = WebSeedSource {
            url: server.url("/files/test.bin"),
            kind: WebSeedKind::Bep19,
        };
        let dl = WebSeedDownloader::new(meta, test_config(true, 2), vec![source]).expect("dl");
        let err = dl.fetch_piece(&storage, 999).await.expect_err("bad piece");
        assert!(matches!(err, WebSeedError::InvalidPiece { piece: 999 }));
    }
}
