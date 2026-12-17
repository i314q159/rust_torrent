//! M6：RSS 订阅解析、订阅配置与自动下载规则模型。
//!
//! 本模块只负责无网络/无 I/O 的纯逻辑部分：
//! - [`parse_feed`] 解析 RSS 2.0 `channel/item` 与 Atom `feed/entry` 的最小子集，
//!   所有上限与回退规则都写入对应类型/函数文档；
//! - [`RssFeedConfig`] 与 [`RssRule`] 是 serde 兼容的持久化模型；
//! - 规则匹配辅助 [`RssRule::matches_title`] / [`RssRule::applies_to_feed`]。
//!
//! 调度、HTTP 抓取、去重与自动下载由 Session 集成层负责。
#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

// ---------- 上限常量 ----------

/// 单个订阅文档的字节上限（8 MiB）。
pub const MAX_FEED_BYTES: usize = 8 * 1024 * 1024;
/// XML 元素嵌套深度上限（根元素为第 1 层）。
pub const MAX_FEED_DEPTH: usize = 32;
/// 单次解析的条目数上限。
pub const MAX_FEED_ITEMS: usize = 10_000;
/// 单个文本字段或属性值的字节上限（UTF-8 字节）。
pub const MAX_FEED_FIELD_BYTES: usize = 4096;

/// 单个订阅抓取响应的字节上限（10 MiB，流式读取超限立即中止）。
pub const MAX_FETCH_BYTES: usize = 10 * 1024 * 1024;
/// 单次订阅抓取请求的总超时（30 秒，含连接与响应体读取）。
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 订阅刷新间隔下限（5 分钟）。
pub const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// 订阅刷新间隔上限（24 小时）。
pub const MAX_REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// 订阅刷新间隔默认值（30 分钟）。
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);

// ---------- 错误类型 ----------

/// RSS 解析与配置校验错误。
///
/// 任何不可信输入（畸形 XML、非 UTF-8、超限、非法配置）都通过本错误类型返回，
/// 不 panic。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RssError {
    #[error("feed document size {size} exceeds maximum of {max} bytes")]
    TooLarge { size: usize, max: usize },
    #[error("feed document is not valid UTF-8")]
    InvalidUtf8,
    #[error("XML parse error: {0}")]
    Xml(String),
    #[error("unsupported feed root element: {0}")]
    UnsupportedRoot(String),
    #[error("feed nesting depth exceeds maximum of {max}")]
    DepthExceeded { max: usize },
    #[error("feed item count exceeds maximum of {max}")]
    TooManyItems { max: usize },
    #[error("feed field {field} exceeds maximum of {max} bytes")]
    FieldTooLong { field: &'static str, max: usize },
    #[error("invalid feed: {0}")]
    Invalid(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("invalid refresh interval: {secs}s outside allowed range 300..=86400")]
    InvalidRefreshInterval { secs: u64 },
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("feed fetch failed: {0}")]
    Fetch(String),
    #[error("feed host {0:?} is private/loopback and allow_private is false")]
    PrivateHost(String),
}

// ---------- 解析结果模型 ----------

/// 订阅文档格式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FeedFormat {
    /// RSS 2.0（`rss/channel/item`）。
    #[default]
    Rss2,
    /// Atom 1.0（`feed/entry`）。
    Atom,
}

/// 解析后的订阅条目，供 Session 去重与自动下载使用。
///
/// 字段与 M6 计划接口一致：
/// - `feed_id`：解析阶段固定为 `0`，由 Session 调用 [`RssFeed::with_feed_id`]
///   或直接赋值后再写入历史/展示；同一文档内条目共享该订阅 id。
/// - `guid`：条目唯一标识。缺失时按 `link` → `torrent_url` → `title` 顺序
///   回退；三者皆缺失的条目会被丢弃（不会 panic）。回退规则详见 [`finalize_item`]。
/// - `title`：缺失时按原始 `guid` → `link` → `torrent_url` 回退。
/// - `link`：条目原始链接（RSS `<link>` 或 Atom `<link rel="alternate">`）；
///   缺失时回退为 `torrent_url`，仍缺失则为空字符串。
/// - `torrent_url`：下载地址。优先取 enclosure（RSS `<enclosure url>` 或
///   Atom `<link rel="enclosure" href>`）；无 enclosure 时，若 `link` 是
///   `magnet:` 或以 `.torrent` 结尾的 http(s) 链接则回退为 `link`。
///   仅接受 `http://`、`https://`、`magnet:` 三种 scheme。
/// - `published`：发布时间，统一为 **Unix 时间戳毫秒（UTC）**。
///   支持 RFC 2822（RSS `pubDate`）与 RFC 3339（Atom `published`/`updated`）；
///   无法解析或缺失时为 `None`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RssItem {
    pub feed_id: u64,
    pub guid: String,
    pub title: String,
    pub link: String,
    pub torrent_url: Option<String>,
    pub published: Option<i64>,
}

/// 解析后的订阅文档。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RssFeed {
    /// 源文档格式（RSS 2.0 或 Atom）。
    pub format: FeedFormat,
    /// 订阅标题（RSS `channel/title` 或 Atom `feed/title`）。
    pub title: String,
    /// 订阅站点链接（RSS `channel/link` 或 Atom `feed/link rel=alternate`）。
    pub link: Option<String>,
    /// 订阅描述（RSS `channel/description` 或 Atom `feed/subtitle`）。
    pub description: Option<String>,
    /// 条目列表；解析阶段每条的 `feed_id` 均为 `0`。
    pub items: Vec<RssItem>,
}

impl RssFeed {
    /// 为所有条目赋值所属订阅 id，返回自身（便于链式调用）。
    pub fn with_feed_id(mut self, feed_id: u64) -> Self {
        for item in &mut self.items {
            item.feed_id = feed_id;
        }
        self
    }

    /// 原地设置所有条目的 `feed_id`。
    pub fn assign_feed_id(&mut self, feed_id: u64) {
        for item in &mut self.items {
            item.feed_id = feed_id;
        }
    }
}

// ---------- 解析入口 ----------

/// 解析 RSS 2.0 或 Atom 订阅文档。
///
/// 支持的最小子集：
/// - RSS 2.0：`rss/channel` 的 `title`、`link`、`description`，以及
///   `channel/item` 的 `title`、`link`、`guid`、`pubDate`、`enclosure`
///   （`url`/`type`/`length` 属性）。
/// - Atom：`feed` 的 `title`、`subtitle`、`link`；`feed/entry` 的 `title`、
///   `id`、`link`（`rel="alternate"` 作为链接，`rel="enclosure"` 作为
///   enclosure）、`published`、`updated`。
///
/// 安全上限（超限返回 [`RssError`]，不 panic）：
/// - 文档 ≤ 8 MiB（[`MAX_FEED_BYTES`]）；
/// - 元素嵌套深度 ≤ 32（[`MAX_FEED_DEPTH`]）；
/// - 条目数 ≤ 10_000（[`MAX_FEED_ITEMS`]）；
/// - 单个字段文本/属性值 ≤ 4096 字节（[`MAX_FEED_FIELD_BYTES`]）。
///
/// 缺字段容忍；畸形 XML、非 UTF-8、未知根元素或缺少 `channel` 的 RSS 文档
/// 返回错误。Element/attribute 名按 ASCII 大小写不敏感匹配（覆盖
/// `pubDate`/`pubdate` 等常见变体）。
pub fn parse_feed(bytes: &[u8]) -> Result<RssFeed, RssError> {
    if bytes.len() > MAX_FEED_BYTES {
        return Err(RssError::TooLarge {
            size: bytes.len(),
            max: MAX_FEED_BYTES,
        });
    }
    let (text_bytes, text) = match std::str::from_utf8(bytes) {
        Ok(text) => (bytes, text),
        Err(_) => return Err(RssError::InvalidUtf8),
    };
    // 跳过 UTF-8 BOM（若存在）。
    let text = match text_bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => match std::str::from_utf8(rest) {
            Ok(stripped) => stripped,
            Err(_) => text,
        },
        None => text,
    };
    if text.trim().is_empty() {
        return Err(RssError::Invalid("feed document is empty".to_owned()));
    }
    parse_feed_text(text)
}

fn parse_feed_text(text: &str) -> Result<RssFeed, RssError> {
    let mut reader = Reader::from_str(text);
    {
        let config = reader.config_mut();
        config.check_end_names = true;
        config.trim_text(false);
        config.expand_empty_elements = false;
    }

    let mut buffer = Vec::new();
    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut state = ParserState::default();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|err| RssError::Xml(err.to_string()))?;
        match event {
            Event::Start(start) => {
                if stack.len() + 1 > MAX_FEED_DEPTH {
                    return Err(RssError::DepthExceeded {
                        max: MAX_FEED_DEPTH,
                    });
                }
                let name = local_name_bytes(&start.name()).to_vec();
                if stack.is_empty() {
                    state.begin_root(&name, false)?;
                } else {
                    state.on_start(&name, &stack, &start, false)?;
                }
                stack.push(name);
            }
            Event::Empty(start) => {
                if stack.len() + 1 > MAX_FEED_DEPTH {
                    return Err(RssError::DepthExceeded {
                        max: MAX_FEED_DEPTH,
                    });
                }
                let name = local_name_bytes(&start.name()).to_vec();
                if stack.is_empty() {
                    state.begin_root(&name, true)?;
                } else {
                    state.on_start(&name, &stack, &start, true)?;
                }
            }
            Event::End(_) => {
                if stack.is_empty() {
                    return Err(RssError::Xml("unexpected closing tag".to_owned()));
                }
                state.on_end(&stack);
                stack.pop();
                if stack.is_empty() {
                    state.root_closed = true;
                }
            }
            Event::Text(text) => {
                let decoded = text
                    .unescape()
                    .map_err(|err| RssError::Xml(format!("invalid XML text: {err}")))?;
                state.on_text(&decoded, &stack)?;
            }
            Event::CData(data) => {
                let decoded = data
                    .decode()
                    .map_err(|err| RssError::Xml(format!("invalid XML CDATA: {err}")))?;
                state.on_text(&decoded, &stack)?;
            }
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {}
            Event::Eof => break,
        }
        buffer.clear();
    }

    if !state.root_seen {
        return Err(RssError::Invalid(
            "feed document has no root element".to_owned(),
        ));
    }
    if !state.root_closed || !stack.is_empty() {
        return Err(RssError::Xml("unexpected end of feed document".to_owned()));
    }
    state.finish()
}

// ---------- 解析内部状态 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    FeedTitle,
    FeedLink,
    FeedDescription,
    ItemTitle,
    ItemLink,
    ItemGuid,
    ItemPubDate,
    ItemUpdated,
}

impl CaptureTarget {
    fn field_name(self) -> &'static str {
        match self {
            CaptureTarget::FeedTitle | CaptureTarget::ItemTitle => "title",
            CaptureTarget::FeedLink | CaptureTarget::ItemLink => "link",
            CaptureTarget::FeedDescription => "description",
            CaptureTarget::ItemGuid => "guid",
            CaptureTarget::ItemPubDate | CaptureTarget::ItemUpdated => "pub_date",
        }
    }
}

struct Capture {
    target: CaptureTarget,
    /// 捕获开始时该元素在栈中的深度（栈长度，根为 1）。
    depth: usize,
    buffer: String,
}

#[derive(Debug, Clone, Default)]
struct RawEnclosure {
    url: String,
    /// enclosure `type` 属性（例如 `application/x-bittorrent`）。
    mime_type: Option<String>,
    /// enclosure `length` 属性（解析失败时视为缺失，不拒绝整条订阅）。
    length: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct RawItem {
    title: String,
    link: String,
    guid: String,
    pub_date: String,
    updated: String,
    enclosures: Vec<RawEnclosure>,
}

#[derive(Default)]
struct ParserState {
    format: FeedFormat,
    root_seen: bool,
    root_closed: bool,
    channel_seen: bool,
    item_count: usize,
    current_item: Option<RawItem>,
    capture: Option<Capture>,
    title: String,
    feed_link: Option<String>,
    feed_description: Option<String>,
    items: Vec<RssItem>,
}

impl ParserState {
    fn begin_root(&mut self, name: &[u8], is_empty: bool) -> Result<(), RssError> {
        if self.root_seen {
            return Err(RssError::Xml("multiple root elements".to_owned()));
        }
        if name_eq(name, b"rss") {
            self.format = FeedFormat::Rss2;
        } else if name_eq(name, b"feed") {
            self.format = FeedFormat::Atom;
        } else {
            return Err(RssError::UnsupportedRoot(
                String::from_utf8_lossy(name).into_owned(),
            ));
        }
        self.root_seen = true;
        if is_empty {
            self.root_closed = true;
        }
        Ok(())
    }

    fn on_start(
        &mut self,
        name: &[u8],
        stack: &[Vec<u8>],
        element: &BytesStart<'_>,
        is_empty: bool,
    ) -> Result<(), RssError> {
        if stack.is_empty() {
            return Ok(());
        }
        if self.root_closed {
            return Err(RssError::Xml("multiple root elements".to_owned()));
        }

        // RSS channel 标记。
        if self.format == FeedFormat::Rss2
            && stack_matches(stack, &[b"rss"])
            && name_eq(name, b"channel")
        {
            self.channel_seen = true;
        }

        // RSS item / Atom entry 开始。
        let is_item_start = match self.format {
            FeedFormat::Rss2 => {
                stack_matches(stack, &[b"rss", b"channel"]) && name_eq(name, b"item")
            }
            FeedFormat::Atom => stack_matches(stack, &[b"feed"]) && name_eq(name, b"entry"),
        };
        if is_item_start {
            self.item_count = self.item_count.saturating_add(1);
            if self.item_count > MAX_FEED_ITEMS {
                return Err(RssError::TooManyItems {
                    max: MAX_FEED_ITEMS,
                });
            }
            self.current_item = Some(RawItem::default());
            if is_empty {
                self.finalize_current_item();
            }
        }

        // RSS enclosure：直接子元素于 item。
        if self.format == FeedFormat::Rss2
            && stack_matches(stack, &[b"rss", b"channel", b"item"])
            && name_eq(name, b"enclosure")
        {
            self.handle_rss_enclosure(element)?;
        }

        // Atom link：feed 级别为站点链接；entry 级别可能是 alternate/enclosure。
        if self.format == FeedFormat::Atom && name_eq(name, b"link") {
            if stack_matches(stack, &[b"feed"]) {
                self.handle_atom_link(element, false)?;
            } else if stack_matches(stack, &[b"feed", b"entry"]) {
                self.handle_atom_link(element, true)?;
            }
        }

        let target = self.capture_target(name, stack);
        if let Some(target) = target {
            if !is_empty && self.capture.is_none() {
                self.capture = Some(Capture {
                    target,
                    depth: stack.len() + 1,
                    buffer: String::new(),
                });
            }
        }
        Ok(())
    }

    fn capture_target(&self, name: &[u8], stack: &[Vec<u8>]) -> Option<CaptureTarget> {
        match self.format {
            FeedFormat::Rss2 => {
                if stack_matches(stack, &[b"rss", b"channel"]) {
                    if name_eq(name, b"title") {
                        Some(CaptureTarget::FeedTitle)
                    } else if name_eq(name, b"link") {
                        Some(CaptureTarget::FeedLink)
                    } else if name_eq(name, b"description") {
                        Some(CaptureTarget::FeedDescription)
                    } else {
                        None
                    }
                } else if stack_matches(stack, &[b"rss", b"channel", b"item"]) {
                    if name_eq(name, b"title") {
                        Some(CaptureTarget::ItemTitle)
                    } else if name_eq(name, b"link") {
                        Some(CaptureTarget::ItemLink)
                    } else if name_eq(name, b"guid") {
                        Some(CaptureTarget::ItemGuid)
                    } else if name_eq(name, b"pubdate") {
                        Some(CaptureTarget::ItemPubDate)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FeedFormat::Atom => {
                if stack_matches(stack, &[b"feed"]) {
                    if name_eq(name, b"title") {
                        Some(CaptureTarget::FeedTitle)
                    } else if name_eq(name, b"subtitle") {
                        Some(CaptureTarget::FeedDescription)
                    } else {
                        None
                    }
                } else if stack_matches(stack, &[b"feed", b"entry"]) {
                    if name_eq(name, b"title") {
                        Some(CaptureTarget::ItemTitle)
                    } else if name_eq(name, b"id") {
                        Some(CaptureTarget::ItemGuid)
                    } else if name_eq(name, b"published") {
                        Some(CaptureTarget::ItemPubDate)
                    } else if name_eq(name, b"updated") {
                        Some(CaptureTarget::ItemUpdated)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        }
    }

    fn on_text(&mut self, text: &str, stack: &[Vec<u8>]) -> Result<(), RssError> {
        let Some(capture) = &mut self.capture else {
            return Ok(());
        };
        if stack.len() < capture.depth {
            return Ok(());
        }
        if capture.buffer.len().saturating_add(text.len()) > MAX_FEED_FIELD_BYTES {
            return Err(RssError::FieldTooLong {
                field: capture.target.field_name(),
                max: MAX_FEED_FIELD_BYTES,
            });
        }
        capture.buffer.push_str(text);
        Ok(())
    }

    fn on_end(&mut self, stack: &[Vec<u8>]) {
        let ending_depth = stack.len();
        let should_apply = self
            .capture
            .as_ref()
            .is_some_and(|capture| capture.depth == ending_depth);
        if should_apply {
            if let Some(capture) = self.capture.take() {
                self.apply_capture(capture);
            }
        }
        let item_ended = match self.format {
            FeedFormat::Rss2 => stack_matches(stack, &[b"rss", b"channel", b"item"]),
            FeedFormat::Atom => stack_matches(stack, &[b"feed", b"entry"]),
        };
        if item_ended {
            self.finalize_current_item();
        }
    }

    fn apply_capture(&mut self, capture: Capture) {
        let value = capture.buffer.trim().to_owned();
        if value.is_empty() {
            return;
        }
        match capture.target {
            CaptureTarget::FeedTitle => {
                if self.title.is_empty() {
                    self.title = value;
                }
            }
            CaptureTarget::FeedLink => {
                if self.feed_link.is_none() {
                    self.feed_link = Some(value);
                }
            }
            CaptureTarget::FeedDescription => {
                if self.feed_description.is_none() {
                    self.feed_description = Some(value);
                }
            }
            CaptureTarget::ItemTitle => {
                if let Some(item) = &mut self.current_item {
                    if item.title.is_empty() {
                        item.title = value;
                    }
                }
            }
            CaptureTarget::ItemLink => {
                if let Some(item) = &mut self.current_item {
                    if item.link.is_empty() {
                        item.link = value;
                    }
                }
            }
            CaptureTarget::ItemGuid => {
                if let Some(item) = &mut self.current_item {
                    if item.guid.is_empty() {
                        item.guid = value;
                    }
                }
            }
            CaptureTarget::ItemPubDate => {
                if let Some(item) = &mut self.current_item {
                    if item.pub_date.is_empty() {
                        item.pub_date = value;
                    }
                }
            }
            CaptureTarget::ItemUpdated => {
                if let Some(item) = &mut self.current_item {
                    if item.updated.is_empty() {
                        item.updated = value;
                    }
                }
            }
        }
    }

    fn handle_rss_enclosure(&mut self, element: &BytesStart<'_>) -> Result<(), RssError> {
        let attributes = parse_attributes(element)?;
        let Some(url) = attr_value(&attributes, "url") else {
            return Ok(());
        };
        let mime_type = attr_value(&attributes, "type").map(str::to_owned);
        let length = attr_value(&attributes, "length").and_then(|value| value.parse::<u64>().ok());
        if let Some(item) = &mut self.current_item {
            item.enclosures.push(RawEnclosure {
                url: url.to_owned(),
                mime_type,
                length,
            });
        }
        Ok(())
    }

    fn handle_atom_link(
        &mut self,
        element: &BytesStart<'_>,
        in_entry: bool,
    ) -> Result<(), RssError> {
        let attributes = parse_attributes(element)?;
        let Some(href) = attr_value(&attributes, "href") else {
            return Ok(());
        };
        let rel = attr_value(&attributes, "rel").map(|value| value.to_ascii_lowercase());
        let mime_type = attr_value(&attributes, "type").map(str::to_owned);
        let length = attr_value(&attributes, "length").and_then(|value| value.parse::<u64>().ok());

        if rel.as_deref() == Some("enclosure") {
            if in_entry {
                if let Some(item) = &mut self.current_item {
                    item.enclosures.push(RawEnclosure {
                        url: href.to_owned(),
                        mime_type,
                        length,
                    });
                }
            }
            return Ok(());
        }

        let is_alternate = matches!(rel.as_deref(), None | Some("alternate"));
        if !is_alternate {
            return Ok(());
        }
        if in_entry {
            if let Some(item) = &mut self.current_item {
                if item.link.is_empty() {
                    item.link = href.to_owned();
                }
            }
        } else if self.feed_link.is_none() {
            self.feed_link = Some(href.to_owned());
        }
        Ok(())
    }

    fn finalize_current_item(&mut self) {
        if let Some(raw) = self.current_item.take() {
            if let Some(item) = finalize_item(raw) {
                self.items.push(item);
            }
        }
    }

    fn finish(self) -> Result<RssFeed, RssError> {
        if self.format == FeedFormat::Rss2 && !self.channel_seen {
            return Err(RssError::Invalid(
                "RSS feed is missing channel element".to_owned(),
            ));
        }
        Ok(RssFeed {
            format: self.format,
            title: self.title,
            link: self.feed_link,
            description: self.feed_description,
            items: self.items,
        })
    }
}

/// 将原始条目转换成 [`RssItem`]，应用字段回退规则：
///
/// - `torrent_url`：优先 enclosure（见 [`select_torrent_url`]）；无 enclosure 时
///   若 `link` 是 `magnet:` 或 http(s) 且看起来是 `.torrent` 链接则取 `link`；
/// - `link`：原始链接，缺失则回退为 `torrent_url`，否则 `""`；
/// - `guid`：原始 guid → `link` → `torrent_url` → 原始 `title`；均缺失时丢弃条目
///   （返回 `None`）；
/// - `title`：原始 title → 原始 `guid` → `link` → `torrent_url`；
/// - `published`：先 `pubDate`/`published`，解析失败则尝试 Atom `updated`。
fn finalize_item(raw: RawItem) -> Option<RssItem> {
    let raw_title = raw.title.trim().to_owned();
    let raw_guid = raw.guid.trim().to_owned();
    let raw_link = raw.link.trim().to_owned();
    let torrent_url = select_torrent_url(&raw);

    let link = if !raw_link.is_empty() {
        raw_link.clone()
    } else if let Some(url) = &torrent_url {
        url.clone()
    } else {
        String::new()
    };

    let guid = if !raw_guid.is_empty() {
        raw_guid.clone()
    } else if !link.is_empty() {
        link.clone()
    } else if !raw_title.is_empty() {
        raw_title.clone()
    } else {
        return None;
    };

    let title = if !raw_title.is_empty() {
        raw_title
    } else if !raw_guid.is_empty() {
        raw_guid
    } else if !link.is_empty() {
        link.clone()
    } else if let Some(url) = &torrent_url {
        url.clone()
    } else {
        return None;
    };

    let published = parse_pub_date(&raw.pub_date).or_else(|| parse_pub_date(&raw.updated));

    Some(RssItem {
        feed_id: 0,
        guid,
        title,
        link,
        torrent_url,
        published,
    })
}

/// 选择条目的下载地址。
///
/// enclosure 选择顺序：
/// 1. `type` 含 `bittorrent`（大小写不敏感）的 enclosure；
/// 2. URL 路径或查询（去 fragment）以 `.torrent` 结尾的 enclosure；
/// 3. 第一个 URL scheme 合法的 enclosure。
///
/// 仅接受 `http://`、`https://`、`magnet:`；其余 scheme 被忽略。
/// 无合法 enclosure 时才检查 `link`：`magnet:` 直接采用，http(s) 链接仅当
/// `url_looks_like_torrent` 为真时采用。
fn select_torrent_url(raw: &RawItem) -> Option<String> {
    let mut preferred: Option<&RawEnclosure> = None;
    let mut fallback: Option<&RawEnclosure> = None;
    for enclosure in &raw.enclosures {
        if !is_allowed_torrent_scheme(&enclosure.url) {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(enclosure);
        }
        let mime_prefers_torrent = enclosure
            .mime_type
            .as_deref()
            .is_some_and(|mime| mime.to_ascii_lowercase().contains("bittorrent"));
        if (mime_prefers_torrent || url_looks_like_torrent(&enclosure.url)) && preferred.is_none() {
            preferred = Some(enclosure);
        }
    }
    if let Some(enclosure) = preferred.or(fallback) {
        return Some(enclosure.url.clone());
    }

    let link = raw.link.trim();
    if link.is_empty() {
        return None;
    }
    if is_magnet_link(link) {
        return Some(link.to_owned());
    }
    if is_http_link(link) && url_looks_like_torrent(link) {
        return Some(link.to_owned());
    }
    None
}

/// 解析日期字符串为 Unix 毫秒（UTC）。
///
/// 依次尝试 RFC 2822 与 RFC 3339；失败返回 `None`（不拒绝条目）。
fn parse_pub_date(raw: &str) -> Option<i64> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::<FixedOffset>::parse_from_rfc2822(value) {
        return Some(parsed.timestamp_millis());
    }
    if let Ok(parsed) = DateTime::<FixedOffset>::parse_from_rfc3339(value) {
        return Some(parsed.timestamp_millis());
    }
    None
}

// ---------- XML 小工具 ----------

/// 取 XML 限定名的本地名（去掉 `prefix:`）。
fn local_name_bytes<'a>(qname: &quick_xml::name::QName<'a>) -> &'a [u8] {
    let full = qname.into_inner();
    match full.iter().position(|byte| *byte == b':') {
        Some(index) => &full[index + 1..],
        None => full,
    }
}

fn name_eq(actual: &[u8], expected: &[u8]) -> bool {
    actual.eq_ignore_ascii_case(expected)
}

fn stack_matches(stack: &[Vec<u8>], expected: &[&[u8]]) -> bool {
    stack.len() == expected.len()
        && stack
            .iter()
            .zip(expected.iter())
            .all(|(actual, wanted)| actual.eq_ignore_ascii_case(wanted))
}

/// 解析元素属性，键统一为本地名小写，值已 trim 并做 XML 反转义。
/// 任何属性值超过 `MAX_FEED_FIELD_BYTES` 返回 [`RssError::FieldTooLong`]。
fn parse_attributes(element: &BytesStart<'_>) -> Result<Vec<(String, String)>, RssError> {
    let mut attributes = Vec::new();
    for attribute in element.attributes() {
        let attribute =
            attribute.map_err(|err| RssError::Xml(format!("invalid XML attribute: {err}")))?;
        let key = local_name_bytes(&attribute.key);
        let key = std::str::from_utf8(key)
            .map_err(|_| RssError::Xml("non-UTF-8 attribute name".to_owned()))?
            .to_ascii_lowercase();
        let value = attribute
            .unescape_value()
            .map_err(|err| RssError::Xml(format!("invalid XML attribute value: {err}")))?;
        let value = value.trim();
        if value.len() > MAX_FEED_FIELD_BYTES {
            return Err(RssError::FieldTooLong {
                field: "attribute",
                max: MAX_FEED_FIELD_BYTES,
            });
        }
        attributes.push((key, value.to_owned()));
    }
    Ok(attributes)
}

fn attr_value<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty())
}

// ---------- URL 辅助 ----------

fn scheme_is(url: &str, scheme: &str) -> bool {
    let bytes = url.as_bytes();
    let scheme_bytes = scheme.as_bytes();
    bytes.len() > scheme_bytes.len()
        && bytes[..scheme_bytes.len()].eq_ignore_ascii_case(scheme_bytes)
        && bytes[scheme_bytes.len()] == b':'
}

fn is_magnet_link(url: &str) -> bool {
    scheme_is(url, "magnet")
}

fn is_http_link(url: &str) -> bool {
    scheme_is(url, "http") || scheme_is(url, "https")
}

fn is_allowed_torrent_scheme(url: &str) -> bool {
    is_magnet_link(url) || is_http_link(url)
}

/// 判断 URL 是否“看起来像 .torrent 链接”：路径以 `.torrent` 结尾，或者去掉
/// fragment 后的完整 URL（含查询串）以 `.torrent` 结尾（大小写不敏感）。
fn url_looks_like_torrent(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let no_fragment = match lower.split_once('#') {
        Some((head, _)) => head,
        None => lower.as_str(),
    };
    let no_query = match no_fragment.split_once('?') {
        Some((head, _)) => head,
        None => no_fragment,
    };
    no_query.ends_with(".torrent") || no_fragment.ends_with(".torrent")
}

/// 校验订阅配置 URL：必须是非空、无空白/控制字符的 http(s) URL，且包含 host，
/// 长度不超过 4096 字节。
pub fn validate_http_url(url: &str) -> Result<(), RssError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(RssError::InvalidUrl("URL must not be empty".to_owned()));
    }
    if trimmed.len() > MAX_FEED_FIELD_BYTES {
        return Err(RssError::InvalidUrl(format!(
            "URL exceeds maximum of {MAX_FEED_FIELD_BYTES} bytes"
        )));
    }
    if trimmed
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(RssError::InvalidUrl(
            "URL must not contain whitespace or control characters".to_owned(),
        ));
    }
    if !(scheme_is(trimmed, "http") || scheme_is(trimmed, "https")) {
        return Err(RssError::InvalidUrl(
            "only http:// and https:// URLs are allowed".to_owned(),
        ));
    }
    let rest = match trimmed.split_once("://") {
        Some((_, rest)) => rest,
        None => "",
    };
    let authority = match rest.find(['/', '?', '#']) {
        Some(index) => &rest[..index],
        None => rest,
    };
    if authority.is_empty() || authority.starts_with(':') {
        return Err(RssError::InvalidUrl("URL is missing a host".to_owned()));
    }
    Ok(())
}

// ---------- 订阅抓取（HTTP + SSRF 防护） ----------

/// 抓取订阅文档：仅允许 http/https，默认拒绝私有/环回主机（SSRF 防护）。
///
/// - `allow_private = false` 时，目标 host 属于环回、私有网段、链路本地、
///   IPv6 ULA 或 `localhost` 名称则在建立任何网络连接前返回 [`RssError::PrivateHost`]；
/// - 非 2xx 状态码、网络/超时错误返回 [`RssError::Fetch`]；
/// - 响应体流式读取，超过 [`MAX_FETCH_BYTES`] 立即中止并返回 [`RssError::TooLarge`]；
/// - 单次请求总超时 [`FETCH_TIMEOUT`]（30 秒）。
pub async fn fetch_feed(url: &str, allow_private: bool) -> Result<Vec<u8>, RssError> {
    fetch_feed_with_limit(url, allow_private, MAX_FETCH_BYTES).await
}

/// 带自定义响应字节上限的抓取实现（测试注入较小上限，避免实际传输 10 MiB）。
async fn fetch_feed_with_limit(
    url: &str,
    allow_private: bool,
    max_bytes: usize,
) -> Result<Vec<u8>, RssError> {
    let trimmed = url.trim();
    validate_http_url(trimmed)?;
    let host = parse_url_host(trimmed)?;
    if !allow_private && is_private_fetch_host(&host) {
        return Err(RssError::PrivateHost(host));
    }

    let client = build_http_client(allow_private)?;
    let mut response = client
        .get(trimmed)
        .send()
        .await
        .map_err(|err| RssError::Fetch(format!("request failed: {err}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(RssError::Fetch(format!(
            "feed server returned HTTP status {} for {trimmed}",
            status.as_u16()
        )));
    }
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            let size = match usize::try_from(content_length) {
                Ok(size) => size,
                Err(_) => usize::MAX,
            };
            return Err(RssError::TooLarge {
                size,
                max: max_bytes,
            });
        }
    }

    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let new_len = body.len().saturating_add(chunk.len());
                if new_len > max_bytes {
                    return Err(RssError::TooLarge {
                        size: new_len,
                        max: max_bytes,
                    });
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(err) => {
                return Err(RssError::Fetch(format!(
                    "failed reading feed response: {err}"
                )));
            }
        }
    }
    Ok(body)
}

/// 从 URL 提取规范化 host（剥离端口与用户信息；IPv6 保留方括号）。
fn parse_url_host(url: &str) -> Result<String, RssError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|err| RssError::InvalidUrl(format!("invalid URL: {err}")))?;
    match parsed.host_str() {
        Some(host) if !host.is_empty() => Ok(host.to_owned()),
        _ => Err(RssError::InvalidUrl("URL is missing a host".to_owned())),
    }
}

/// 构造抓取客户端：30 秒总超时；`allow_private = false` 时重定向目标同样做 SSRF 检查。
fn build_http_client(allow_private: bool) -> Result<reqwest::Client, RssError> {
    let mut builder = reqwest::Client::builder().timeout(FETCH_TIMEOUT);
    if !allow_private {
        builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            let host = match attempt.url().host_str() {
                Some(host) => host,
                None => return attempt.error("redirect URL is missing a host"),
            };
            if is_private_fetch_host(host) {
                return attempt.error("redirect to a private host is blocked");
            }
            attempt.follow()
        }));
    }
    builder
        .build()
        .map_err(|err| RssError::Fetch(format!("failed to build HTTP client: {err}")))
}

/// 判断 host 是否为私有/环回地址（RSS 抓取的 SSRF 防护）。
///
/// 与 `webseed::is_private_host` 的网段策略一致，并额外覆盖 IPv6 链路本地
/// `fe80::/10`、未指定地址、受限广播以及 IPv4-mapped IPv6（`::ffff:a.b.c.d`）。
/// 非 IP 字面量的普通域名（除 `localhost` / `*.localhost`）无法离线判定，返回 `false`。
fn is_private_fetch_host(host: &str) -> bool {
    let raw = host.trim();
    if raw.is_empty() {
        return false;
    }

    // 方括号 IPv6 字面量：[::1]、[::1]:8080、[fe80::1%25eth0]。
    if let Some(rest) = raw.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let content = &rest[..end];
            let literal = match content.split('%').next() {
                Some(literal) => literal,
                None => content,
            };
            if let Ok(ip) = literal.parse::<Ipv6Addr>() {
                return is_private_ipv6(ip);
            }
        }
    }

    // 裸 IP（方括号包裹的裸 IPv6 或带 zone id 的 IPv6 也在此覆盖）。
    let unbracketed = match raw
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Some(inner) => inner,
        None => raw,
    };
    let bare = match unbracketed.split('%').next() {
        Some(bare) => bare,
        None => unbracketed,
    };
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_private_ipv4(v4),
            IpAddr::V6(v6) => is_private_ipv6(v6),
        };
    }

    // host:port（或 [::1]:port）：去掉末尾纯数字端口后递归判定。
    if let Some((maybe_host, port)) = raw.rsplit_once(':') {
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            return is_private_fetch_host(maybe_host);
        }
    }

    let lower = raw.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0 // 0.0.0.0/8 未指定
        || o[0] == 127 // 127.0.0.0/8 环回
        || o[0] == 10 // 10.0.0.0/8
        || (o[0] == 192 && o[1] == 168) // 192.168.0.0/16
        || (o[0] == 169 && o[1] == 254) // 169.254.0.0/16 链路本地
        || (o[0] == 172 && (16..=31).contains(&o[1])) // 172.16.0.0/12
        || o == [255, 255, 255, 255] // 受限广播
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() {
        return true; // ::1、::
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let first = ip.segments()[0];
    // fc00::/7：唯一本地地址（ULA）。
    if (first & 0xfe00) == 0xfc00 {
        return true;
    }
    // fe80::/10：链路本地地址。
    if (first & 0xffc0) == 0xfe80 {
        return true;
    }
    false
}

// ---------- 配置与规则模型 ----------

/// `Duration` 以整数秒序列化：`"refresh_interval": 1800`。
///
/// 反序列化接受非负整数秒；`Duration` 的亚秒部分不参与序列化（配置校验会
/// 拒绝小于 5 分钟的间隔）。
mod duration_secs {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u64(duration.as_secs())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Duration, D::Error>
    where
        D: Deserializer<'de>,
    {
        let secs = u64::deserialize(deserializer)?;
        Ok(Duration::from_secs(secs))
    }
}

/// RSS 订阅配置。
///
/// serde 形态：`refresh_interval` 序列化为整数秒（如 `1800`）；容器带
/// `#[serde(default)]`，缺省字段使用 [`Default`]：`refresh_interval` 默认
/// [`DEFAULT_REFRESH_INTERVAL`]（30 分钟），其余字段为空/关闭。持久化加载后
/// 调用方应执行 [`RssFeedConfig::validate`] 检查 URL 与刷新间隔范围。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RssFeedConfig {
    pub id: u64,
    pub url: String,
    pub name: String,
    pub enabled: bool,
    #[serde(with = "duration_secs")]
    pub refresh_interval: Duration,
}

impl Default for RssFeedConfig {
    fn default() -> Self {
        Self {
            id: 0,
            url: String::new(),
            name: String::new(),
            enabled: false,
            refresh_interval: DEFAULT_REFRESH_INTERVAL,
        }
    }
}

impl RssFeedConfig {
    /// 构造一个启用状态、默认刷新间隔（30 分钟）的订阅配置，并立即校验。
    pub fn new(id: u64, url: impl Into<String>, name: impl Into<String>) -> Result<Self, RssError> {
        let config = Self {
            id,
            url: url.into().trim().to_owned(),
            name: name.into().trim().to_owned(),
            enabled: true,
            refresh_interval: DEFAULT_REFRESH_INTERVAL,
        };
        config.validate()?;
        Ok(config)
    }

    /// 校验 URL（仅 http/https 且有 host）与刷新间隔范围（5 min..=24 h）。
    pub fn validate(&self) -> Result<(), RssError> {
        validate_http_url(&self.url)?;
        validate_refresh_interval(self.refresh_interval)?;
        Ok(())
    }

    /// 设置刷新间隔并校验；越界时返回错误且不产生新配置（消费 self）。
    pub fn with_refresh_interval(mut self, interval: Duration) -> Result<Self, RssError> {
        validate_refresh_interval(interval)?;
        self.refresh_interval = interval;
        Ok(self)
    }

    /// 是否启用自动刷新。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

/// 校验刷新间隔是否位于 `5 min..=24 h`。
pub fn validate_refresh_interval(interval: Duration) -> Result<(), RssError> {
    if interval < MIN_REFRESH_INTERVAL || interval > MAX_REFRESH_INTERVAL {
        return Err(RssError::InvalidRefreshInterval {
            secs: interval.as_secs(),
        });
    }
    Ok(())
}

/// RSS 自动下载规则。
///
/// serde 形态为普通 JSON/TOML 对象，所有字段受 `#[serde(default)]` 保护：
/// 缺失字段使用 [`Default`]（`enabled = false`、空向量、`None`、
/// `start_paused = false`）。新建规则请使用 [`RssRule::new`]（默认启用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RssRule {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    /// 适用订阅 id 列表；空表示应用于全部订阅。
    pub feed_ids: Vec<u64>,
    /// 标题必须全部包含的关键字（不区分大小写，Unicode lowercase）。
    pub must_contain: Vec<String>,
    /// 标题不得包含的关键字（不区分大小写，Unicode lowercase）。
    pub must_not_contain: Vec<String>,
    pub category: Option<String>,
    pub save_path: Option<PathBuf>,
    pub add_tags: Vec<String>,
    pub start_paused: bool,
}

impl RssRule {
    /// 构造并校验一条启用状态的新规则。
    pub fn new(id: u64, name: impl Into<String>) -> Result<Self, RssError> {
        let rule = Self {
            id,
            name: name.into().trim().to_owned(),
            enabled: true,
            ..Self::default()
        };
        rule.validate()?;
        Ok(rule)
    }

    /// 校验规则：名称去除空白后必须非空。
    pub fn validate(&self) -> Result<(), RssError> {
        if self.name.trim().is_empty() {
            return Err(RssError::InvalidConfig(
                "rule name must not be empty".to_owned(),
            ));
        }
        Ok(())
    }

    /// 标题匹配：`must_contain` 全部出现（子串匹配）且 `must_not_contain`
    /// 均不出现。比较前双方均转为 Unicode 小写，因此大小写不敏感。
    ///
    /// 空列表视为无约束；空字符串关键字按字面量参与匹配（`""` 是任意字符串
    /// 的子串）。本方法不检查 `enabled`，调用方应自行判断规则是否启用。
    pub fn matches_title(&self, title: &str) -> bool {
        let haystack = title.to_lowercase();
        let must_ok = self
            .must_contain
            .iter()
            .all(|needle| haystack.contains(&needle.to_lowercase()));
        if !must_ok {
            return false;
        }
        self.must_not_contain
            .iter()
            .all(|needle| !haystack.contains(&needle.to_lowercase()))
    }

    /// 是否适用于指定订阅：`feed_ids` 为空代表全部订阅，否则要求包含该 id。
    pub fn applies_to_feed(&self, feed_id: u64) -> bool {
        self.feed_ids.is_empty() || self.feed_ids.contains(&feed_id)
    }
}

/// 根据已有 id 生成下一个 id：空列表返回 `1`，否则返回最大值加一
/// （`u64::MAX` 时饱和为 `u64::MAX`，不 panic）。
pub fn next_id(existing: &[u64]) -> u64 {
    match existing.iter().copied().max() {
        Some(max) => max.saturating_add(1),
        None => 1,
    }
}

// ---------- 规则选择 ----------

/// 按 `rules` 的迭代顺序返回第一条同时满足「已启用」「适用于 `feed_id`」
/// 「标题匹配」的规则；无匹配返回 `None`。
pub fn first_matching_rule<'a>(
    rules: &'a [RssRule],
    feed_id: u64,
    title: &str,
) -> Option<&'a RssRule> {
    rules
        .iter()
        .find(|rule| rule.enabled && rule.applies_to_feed(feed_id) && rule.matches_title(title))
}

// ---------- 去重历史持久化 ----------

/// 去重历史的最大条数；超过后按 FIFO 淘汰最旧条目。
pub const MAX_RSS_HISTORY: usize = 20_000;

/// 单条 RSS 去重历史记录。
///
/// 以 `torrent_url` 与（下载成功后）`info_hash` 去重；`feed_id` + `guid`
/// 用于识别同一订阅条目。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RssHistoryEntry {
    pub feed_id: u64,
    pub guid: String,
    pub torrent_url: Option<String>,
    pub info_hash: Option<String>,
}

/// RSS 去重历史（持久化为 `rss_history.json`，最多 [`MAX_RSS_HISTORY`] 条）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RssHistory {
    entries: Vec<RssHistoryEntry>,
}

impl RssHistory {
    /// 构造空历史。
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// 当前记录条数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 历史是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按插入顺序（最旧 → 最新）返回全部条目。
    pub fn entries(&self) -> &[RssHistoryEntry] {
        &self.entries
    }

    /// 是否已记录该 `torrent_url`。
    pub fn contains_url(&self, url: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.torrent_url.as_deref() == Some(url))
    }

    /// 是否已记录该订阅（`feed_id`）的该 GUID。
    pub fn contains_guid(&self, feed_id: u64, guid: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.feed_id == feed_id && entry.guid == guid)
    }

    /// 是否已记录该 info hash（下载成功后记录）。
    pub fn contains_info_hash(&self, info_hash: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.info_hash.as_deref() == Some(info_hash))
    }

    /// 追加一条历史：与已有条目完全相同则忽略（不重复记录、不改变顺序）；
    /// 超过 [`MAX_RSS_HISTORY`] 时淘汰最旧条目（FIFO）。
    pub fn record(&mut self, entry: RssHistoryEntry) {
        if self.entries.iter().any(|existing| existing == &entry) {
            return;
        }
        self.entries.push(entry);
        if self.entries.len() > MAX_RSS_HISTORY {
            let excess = self.entries.len() - MAX_RSS_HISTORY;
            self.entries.drain(..excess);
        }
    }

    /// 从文件加载历史；文件不存在、不可读或内容损坏均返回空历史（不 panic）。
    /// 超过上限的文件保留最新的 [`MAX_RSS_HISTORY`] 条。
    pub fn load(path: &Path) -> Self {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => return Self::new(),
        };
        let mut history: Self = match serde_json::from_slice(&bytes) {
            Ok(history) => history,
            Err(_) => return Self::new(),
        };
        if history.entries.len() > MAX_RSS_HISTORY {
            let excess = history.entries.len() - MAX_RSS_HISTORY;
            history.entries.drain(..excess);
        }
        history
    }

    /// 原子保存历史：先写入同目录唯一临时文件并 `sync_all`，再重命名覆盖目标。
    ///
    /// 父目录不存在时自动创建；rename 失败时清理临时文件并返回 I/O 错误，
    /// 不先删除旧目标文件。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let bytes = serde_json::to_vec(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file_name = match path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "rss_history".to_owned(),
        };
        let temp_path = path.with_file_name(format!(
            ".{}.{}.{}.tmp",
            file_name,
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&temp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
        match fs::rename(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(_) => match fs::rename(&temp_path, path) {
                Ok(()) => Ok(()),
                Err(err) => {
                    let _ = fs::remove_file(&temp_path);
                    Err(err)
                }
            },
        }
    }
}

// ---------- Session 集成辅助 ----------

/// 单条 RSS 条目的下载状态（供 UI 展示与历史重试计数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RssItemState {
    /// 已解析但尚未触发自动下载。
    #[default]
    Pending,
    /// 已成功添加到会话（自动或手动）。
    Downloaded,
    /// 添加失败；达到重试上限后不再自动尝试。
    Failed,
}

/// 条目在会话中的展示记录：解析数据与下载状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RssItemStatus {
    pub item: RssItem,
    pub state: RssItemState,
    pub error: Option<String>,
    /// 自动下载已尝试次数（最多 [`MAX_RSS_RETRIES`]）。
    pub retries: u32,
}

/// RSS 订阅的持久化状态（写入 `rss.json`，与 [`SessionConfig`] 里的 `rss_feeds`/
/// `rss_rules` 字段保持同步）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RssState {
    pub feeds: Vec<RssFeedConfig>,
    pub rules: Vec<RssRule>,
}

/// 单条目自动下载最大尝试次数（含首次）；失败后按递增间隔重试。
pub const MAX_RSS_RETRIES: u32 = 3;

/// 校验并规范化订阅列表：重复 id 拒绝，按 id 升序保存。
pub fn validate_feeds(feeds: &[RssFeedConfig]) -> Result<Vec<RssFeedConfig>, RssError> {
    let mut seen = std::collections::BTreeSet::new();
    for feed in feeds {
        feed.validate()?;
        if !seen.insert(feed.id) {
            return Err(RssError::InvalidConfig(format!(
                "duplicate RSS feed id {}",
                feed.id
            )));
        }
    }
    let mut normalized = feeds.to_vec();
    normalized.sort_by_key(|feed| feed.id);
    Ok(normalized)
}

/// 校验并规范化规则列表：重复 id 拒绝，按 id 升序保存。
pub fn validate_rules(rules: &[RssRule]) -> Result<Vec<RssRule>, RssError> {
    let mut seen = std::collections::BTreeSet::new();
    for rule in rules {
        rule.validate()?;
        if !seen.insert(rule.id) {
            return Err(RssError::InvalidConfig(format!(
                "duplicate RSS rule id {}",
                rule.id
            )));
        }
    }
    let mut normalized = rules.to_vec();
    normalized.sort_by_key(|rule| rule.id);
    Ok(normalized)
}

// ---------- 测试 ----------

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU64 as TestAtomicU64, Ordering as TestOrdering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn ms(iso: &str) -> i64 {
        DateTime::<FixedOffset>::parse_from_rfc3339(iso)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|err| panic!("bad test timestamp {iso}: {err}"))
    }

    const RSS_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>Example &amp; Feed</title>
    <link>https://example.org/</link>
    <description>Feed description</description>
    <item>
      <title>Alpha &lt;1080p&gt;</title>
      <link>https://example.org/post/alpha</link>
      <guid isPermaLink="false">alpha-guid</guid>
      <pubDate>Mon, 16 Dec 2024 12:34:56 +0000</pubDate>
      <enclosure url="https://cdn.example.org/alpha.torrent" length="12345" type="application/x-bittorrent" />
    </item>
    <item>
      <title>Beta</title>
      <link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&amp;dn=Beta</link>
      <pubDate>Tue, 17 Dec 2024 08:00:00 GMT</pubDate>
    </item>
  </channel>
</rss>"#;

    const ATOM_SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom Feed</title>
  <subtitle>Atom Subtitle</subtitle>
  <link href="https://atom.example.org/" rel="alternate"/>
  <entry>
    <title>Atom Item</title>
    <id>urn:uuid:1111</id>
    <link rel="alternate" href="https://atom.example.org/items/1"/>
    <link rel="enclosure" type="application/x-bittorrent" length="999" href="https://files.example.org/1.torrent"/>
    <published>2024-12-16T12:34:56+02:00</published>
    <updated>2024-12-16T13:00:00Z</updated>
  </entry>
  <entry>
    <updated>2024-12-18T00:00:00Z</updated>
    <link href="https://files.example.org/two.torrent"/>
  </entry>
</feed>"#;

    #[test]
    fn parse_rss2_sample_with_enclosure_date_and_guid() {
        let feed = parse_feed(RSS_SAMPLE.as_bytes()).expect("rss sample should parse");
        assert_eq!(feed.format, FeedFormat::Rss2);
        assert_eq!(feed.title, "Example & Feed");
        assert_eq!(feed.link.as_deref(), Some("https://example.org/"));
        assert_eq!(feed.description.as_deref(), Some("Feed description"));
        assert_eq!(feed.items.len(), 2);

        let first = &feed.items[0];
        assert_eq!(first.feed_id, 0);
        assert_eq!(first.guid, "alpha-guid");
        assert_eq!(first.title, "Alpha <1080p>");
        assert_eq!(first.link, "https://example.org/post/alpha");
        assert_eq!(
            first.torrent_url.as_deref(),
            Some("https://cdn.example.org/alpha.torrent")
        );
        assert_eq!(first.published, Some(ms("2024-12-16T12:34:56Z")));

        let second = &feed.items[1];
        assert_eq!(second.title, "Beta");
        assert_eq!(
            second.link,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Beta"
        );
        assert_eq!(second.guid, second.link);
        assert_eq!(second.torrent_url.as_deref(), Some(second.link.as_str()));
        assert_eq!(second.published, Some(ms("2024-12-17T08:00:00Z")));
    }

    #[test]
    fn parse_atom_sample_with_enclosure_and_dates() {
        let feed = parse_feed(ATOM_SAMPLE.as_bytes()).expect("atom sample should parse");
        assert_eq!(feed.format, FeedFormat::Atom);
        assert_eq!(feed.title, "Atom Feed");
        assert_eq!(feed.link.as_deref(), Some("https://atom.example.org/"));
        assert_eq!(feed.description.as_deref(), Some("Atom Subtitle"));
        assert_eq!(feed.items.len(), 2);

        let first = &feed.items[0];
        assert_eq!(first.guid, "urn:uuid:1111");
        assert_eq!(first.title, "Atom Item");
        assert_eq!(first.link, "https://atom.example.org/items/1");
        assert_eq!(
            first.torrent_url.as_deref(),
            Some("https://files.example.org/1.torrent")
        );
        assert_eq!(first.published, Some(ms("2024-12-16T10:34:56Z")));

        let second = &feed.items[1];
        assert_eq!(second.guid, "https://files.example.org/two.torrent");
        assert_eq!(second.title, "https://files.example.org/two.torrent");
        assert_eq!(second.link, "https://files.example.org/two.torrent");
        assert_eq!(second.torrent_url.as_deref(), Some(second.link.as_str()));
        assert_eq!(second.published, Some(ms("2024-12-18T00:00:00Z")));
    }

    #[test]
    fn feed_id_can_be_assigned_after_parse() {
        let feed = parse_feed(RSS_SAMPLE.as_bytes())
            .expect("parse")
            .with_feed_id(42);
        assert!(feed.items.iter().all(|item| item.feed_id == 42));

        let mut feed = parse_feed(ATOM_SAMPLE.as_bytes()).expect("parse");
        feed.assign_feed_id(7);
        assert!(feed.items.iter().all(|item| item.feed_id == 7));
    }

    #[test]
    fn missing_fields_use_deterministic_fallbacks() {
        let xml = r#"<rss><channel>
          <item><link>https://example.org/a.torrent</link></item>
          <item><title>Only Title</title></item>
          <item><link>magnet:?xt=urn:btih:abc</link></item>
          <item><guid>only-guid</guid></item>
          <item><pubDate>not a date</pubDate></item>
          <item>
            <title>Has Enclosure</title>
            <link>https://example.org/page</link>
            <enclosure url="https://example.org/e.bin" type="application/x-bittorrent" length="42"/>
            <pubDate>bogus date</pubDate>
          </item>
          <item>
            <title>Plain Page</title>
            <link>https://example.org/plain</link>
          </item>
        </channel></rss>"#;
        let feed = parse_feed(xml.as_bytes()).expect("parse fallback feed");
        assert_eq!(feed.items.len(), 6);

        // 仅 link (.torrent)：guid/title 回退到 link，torrent_url 回退到 link。
        assert_eq!(feed.items[0].guid, "https://example.org/a.torrent");
        assert_eq!(feed.items[0].title, "https://example.org/a.torrent");
        assert_eq!(
            feed.items[0].torrent_url.as_deref(),
            Some("https://example.org/a.torrent")
        );
        assert_eq!(feed.items[0].published, None);

        // 仅 title：guid 回退到 title，无 link/torrent_url。
        assert_eq!(feed.items[1].title, "Only Title");
        assert_eq!(feed.items[1].guid, "Only Title");
        assert_eq!(feed.items[1].link, "");
        assert_eq!(feed.items[1].torrent_url, None);

        // magnet link 作为 torrent_url。
        assert_eq!(feed.items[2].title, "magnet:?xt=urn:btih:abc");
        assert_eq!(feed.items[2].guid, "magnet:?xt=urn:btih:abc");
        assert_eq!(
            feed.items[2].torrent_url.as_deref(),
            Some("magnet:?xt=urn:btih:abc")
        );

        // 仅 guid：title 回退到 guid。
        assert_eq!(feed.items[3].guid, "only-guid");
        assert_eq!(feed.items[3].title, "only-guid");
        assert_eq!(feed.items[3].link, "");
        assert_eq!(feed.items[3].torrent_url, None);

        // enclosure 存在时即使非 .torrent 也采用；guid 仍按 link 回退；
        // 非法日期解析为 None。
        assert_eq!(feed.items[4].guid, "https://example.org/page");
        assert_eq!(feed.items[4].title, "Has Enclosure");
        assert_eq!(
            feed.items[4].torrent_url.as_deref(),
            Some("https://example.org/e.bin")
        );
        assert_eq!(feed.items[4].published, None);

        // 普通网页 link 不会被误判为 torrent_url。
        assert_eq!(feed.items[5].guid, "https://example.org/plain");
        assert_eq!(feed.items[5].torrent_url, None);
    }

    #[test]
    fn enclosure_is_preferred_over_link_and_best_enclosure_is_selected() {
        let xml = r#"<rss><channel>
          <item>
            <title>Prefer</title>
            <link>https://example.org/other.torrent</link>
            <guid>g1</guid>
            <enclosure url="https://example.org/not-torrent.bin" type="application/octet-stream" length="1"/>
            <enclosure url="https://example.org/real.torrent" type="application/x-bittorrent" length="2"/>
          </item>
        </channel></rss>"#;
        let feed = parse_feed(xml.as_bytes()).expect("parse");
        assert_eq!(feed.items.len(), 1);
        assert_eq!(
            feed.items[0].torrent_url.as_deref(),
            Some("https://example.org/real.torrent")
        );
        assert_eq!(feed.items[0].guid, "g1");
    }

    #[test]
    fn cdata_and_whitespace_fields_are_handled() {
        let xml = r#"<rss><channel>
          <title><![CDATA[Channel <Title>]]></title>
          <item>
            <title>  Spaced Title  </title>
            <guid><![CDATA[guid-cdata]]></guid>
            <link> https://example.org/file.torrent?token=1 </link>
          </item>
        </channel></rss>"#;
        let feed = parse_feed(xml.as_bytes()).expect("parse");
        assert_eq!(feed.title, "Channel <Title>");
        assert_eq!(feed.items[0].title, "Spaced Title");
        assert_eq!(feed.items[0].guid, "guid-cdata");
        assert_eq!(
            feed.items[0].torrent_url.as_deref(),
            Some("https://example.org/file.torrent?token=1")
        );
    }

    #[test]
    fn rss_document_without_channel_is_rejected() {
        assert!(matches!(
            parse_feed(b"<rss version=\"2.0\"></rss>"),
            Err(RssError::Invalid(_))
        ));
        assert!(matches!(parse_feed(b"<rss/>"), Err(RssError::Invalid(_))));
        // Atom 空 feed 合法。
        let empty = parse_feed(b"<feed></feed>").expect("empty atom feed");
        assert!(empty.items.is_empty());
        assert_eq!(empty.format, FeedFormat::Atom);
    }

    #[test]
    fn malformed_inputs_return_errors_without_panicking() {
        assert!(parse_feed(b"").is_err());
        assert!(parse_feed(b"   \n\t  ").is_err());
        assert!(parse_feed(b"plain text, not xml").is_err());
        assert!(parse_feed(b"<rss><channel>").is_err());
        assert!(parse_feed(b"<rss><channel></rss></channel>").is_err());
        assert!(parse_feed(b"<html><body></body></html>").is_err());
        assert!(parse_feed(&[0xFF, 0xFE, 0x00, 0x01]).is_err());
        assert!(
            parse_feed(b"<rss><channel><item><title>a &bogus; b</title></item></channel></rss>")
                .is_err()
        );
        assert!(parse_feed(b"<feed><entry></feed></entry>").is_err());
        assert!(matches!(
            parse_feed(b"<html/>"),
            Err(RssError::UnsupportedRoot(_))
        ));
        assert!(matches!(
            parse_feed(&[0xFF, 0xFE, 0x00]),
            Err(RssError::InvalidUtf8)
        ));
    }

    #[test]
    fn document_over_size_limit_is_rejected() {
        let oversized = vec![b' '; MAX_FEED_BYTES + 1];
        assert!(matches!(
            parse_feed(&oversized),
            Err(RssError::TooLarge { .. })
        ));
    }

    #[test]
    fn too_many_items_are_rejected() {
        let mut xml = String::from("<rss><channel>");
        for index in 0..=MAX_FEED_ITEMS {
            xml.push_str("<item><title>t</title><guid>");
            xml.push_str(&index.to_string());
            xml.push_str("</guid></item>");
        }
        xml.push_str("</channel></rss>");
        assert!(xml.len() < MAX_FEED_BYTES);
        assert!(matches!(
            parse_feed(xml.as_bytes()),
            Err(RssError::TooManyItems { .. })
        ));
    }

    #[test]
    fn overlong_field_is_rejected_and_limit_boundary_is_accepted() {
        let too_long = "a".repeat(MAX_FEED_FIELD_BYTES + 1);
        let xml = format!(
            "<rss><channel><item><title>{too_long}</title><guid>g</guid></item></channel></rss>"
        );
        assert!(matches!(
            parse_feed(xml.as_bytes()),
            Err(RssError::FieldTooLong { field: "title", .. })
        ));

        let at_limit = "b".repeat(MAX_FEED_FIELD_BYTES);
        let xml = format!(
            "<rss><channel><item><title>{at_limit}</title><guid>g</guid></item></channel></rss>"
        );
        let feed = parse_feed(xml.as_bytes()).expect("field at limit should parse");
        assert_eq!(feed.items[0].title.len(), MAX_FEED_FIELD_BYTES);

        // 属性值同样受限。
        let long_url = format!("https://example.org/{too_long}.torrent");
        let xml = format!(
            "<rss><channel><item><guid>g</guid><enclosure url=\"{long_url}\" length=\"1\"/></item></channel></rss>"
        );
        assert!(matches!(
            parse_feed(xml.as_bytes()),
            Err(RssError::FieldTooLong {
                field: "attribute",
                ..
            })
        ));
    }

    #[test]
    fn nesting_depth_over_limit_is_rejected() {
        let mut xml = String::from("<rss><channel>");
        for _ in 0..(MAX_FEED_DEPTH - 1) {
            xml.push_str("<x>");
        }
        for _ in 0..(MAX_FEED_DEPTH - 1) {
            xml.push_str("</x>");
        }
        xml.push_str("</channel></rss>");
        // 深度：rss(1) + channel(2) + 31 个 x = 33 > 32。
        assert!(matches!(
            parse_feed(xml.as_bytes()),
            Err(RssError::DepthExceeded { .. })
        ));

        // 恰好 32 层允许。
        let mut xml = String::from("<rss><channel>");
        for _ in 0..(MAX_FEED_DEPTH - 2) {
            xml.push_str("<x>");
        }
        for _ in 0..(MAX_FEED_DEPTH - 2) {
            xml.push_str("</x>");
        }
        xml.push_str("</channel></rss>");
        assert!(parse_feed(xml.as_bytes()).is_ok());
    }

    #[test]
    fn rule_title_matching_is_case_insensitive_and_conjunctive() {
        let mut rule = RssRule::new(1, "HD Movies").expect("rule");
        rule.must_contain = vec!["1080p".into(), "bluray".into()];
        rule.must_not_contain = vec!["cam".into()];

        assert!(rule.matches_title("Movie.2024.1080p.BluRay.x264"));
        assert!(rule.matches_title("movie 1080p bluray"));
        assert!(!rule.matches_title("Movie.2024.1080p.WEB-DL"));
        assert!(!rule.matches_title("Movie.2024.1080p.BluRay.CAM"));
        assert!(!rule.matches_title("unrelated"));

        let unicode = RssRule {
            must_contain: vec!["über".into()],
            ..RssRule::default()
        };
        assert!(unicode.matches_title("ÜBER show"));

        let unconstrained = RssRule::default();
        assert!(unconstrained.matches_title("anything"));
    }

    #[test]
    fn rule_applies_to_feeds() {
        let all_feeds = RssRule::default();
        assert!(all_feeds.applies_to_feed(1));
        assert!(all_feeds.applies_to_feed(999));

        let specific = RssRule {
            feed_ids: vec![2, 4],
            ..RssRule::default()
        };
        assert!(specific.applies_to_feed(2));
        assert!(specific.applies_to_feed(4));
        assert!(!specific.applies_to_feed(1));
    }

    #[test]
    fn rule_validation_and_serde_roundtrip() {
        assert!(RssRule::new(1, "").is_err());
        assert!(RssRule::new(1, "   ").is_err());
        let mut invalid = RssRule::new(2, "ok").expect("rule");
        invalid.name = " \t ".into();
        assert!(invalid.validate().is_err());

        let rule = RssRule {
            id: 9,
            name: "Movie Rule".into(),
            enabled: true,
            feed_ids: vec![1, 3],
            must_contain: vec!["1080p".into()],
            must_not_contain: vec!["cam".into()],
            category: Some("Movies".into()),
            save_path: Some(PathBuf::from("downloads/movies")),
            add_tags: vec!["hd".into(), "auto".into()],
            start_paused: true,
        };
        rule.validate().expect("valid rule");
        let json = serde_json::to_string(&rule).expect("serialize rule");
        let back: RssRule = serde_json::from_str(&json).expect("deserialize rule");
        assert_eq!(back, rule);

        // 缺字段兼容：旧配置只有部分字段也能反序列化。
        let partial: RssRule =
            serde_json::from_str(r#"{"id":5,"name":"Legacy","must_contain":["720p"]}"#)
                .expect("partial rule");
        assert_eq!(partial.id, 5);
        assert_eq!(partial.name, "Legacy");
        assert_eq!(partial.must_contain, vec!["720p".to_owned()]);
        assert!(partial.feed_ids.is_empty());
        assert!(partial.must_not_contain.is_empty());
        assert_eq!(partial.category, None);
        assert_eq!(partial.save_path, None);
        assert!(partial.add_tags.is_empty());
        assert!(!partial.start_paused);
        assert!(!partial.enabled);
        let empty: RssRule = serde_json::from_str("{}").expect("empty rule");
        assert_eq!(empty, RssRule::default());
    }

    #[test]
    fn feed_config_validation_refresh_bounds_and_serde() {
        let config =
            RssFeedConfig::new(7, "https://example.org/rss.xml", "Example").expect("valid config");
        assert_eq!(config.id, 7);
        assert_eq!(config.url, "https://example.org/rss.xml");
        assert_eq!(config.name, "Example");
        assert!(config.enabled);
        assert_eq!(config.refresh_interval, Duration::from_secs(30 * 60));
        assert!(config.is_enabled());
        config.validate().expect("valid");

        // 边界：5 分钟与 24 小时允许，越界拒绝。
        assert!(
            config
                .clone()
                .with_refresh_interval(Duration::from_secs(5 * 60))
                .is_ok()
        );
        assert!(
            config
                .clone()
                .with_refresh_interval(Duration::from_secs(24 * 60 * 60))
                .is_ok()
        );
        assert!(
            config
                .clone()
                .with_refresh_interval(Duration::from_secs(5 * 60 - 1))
                .is_err()
        );
        assert!(
            config
                .clone()
                .with_refresh_interval(Duration::from_secs(24 * 60 * 60 + 1))
                .is_err()
        );
        let delayed = config
            .clone()
            .with_refresh_interval(Duration::from_secs(600))
            .expect("10 min valid");
        assert_eq!(delayed.refresh_interval, Duration::from_secs(600));

        // URL 校验。
        for bad in [
            "",
            "ftp://example.org/rss.xml",
            "example.org/rss.xml",
            "http://",
            "http:///path",
            "http://:80/rss",
            "https://exa mple.org/rss",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_http_url(bad).is_err(),
                "expected URL to be rejected: {bad:?}"
            );
        }
        for good in [
            "http://example.org/rss.xml",
            "https://example.org:8443/feed?x=1#frag",
            "HTTPS://Example.org/feed",
        ] {
            assert!(
                validate_http_url(good).is_ok(),
                "expected URL to be accepted: {good:?}"
            );
        }

        // serde 形态：refresh_interval 为整数秒。
        let json = serde_json::to_string(&config).expect("serialize config");
        assert!(json.contains("\"refresh_interval\":1800"), "json: {json}");
        let back: RssFeedConfig = serde_json::from_str(&json).expect("deserialize config");
        assert_eq!(back, config);

        // 缺 refresh_interval 时使用默认 30 分钟。
        let partial: RssFeedConfig = serde_json::from_str(
            r#"{"id":1,"url":"http://example.org/rss","name":"Partial","enabled":true}"#,
        )
        .expect("partial config");
        assert_eq!(partial.refresh_interval, DEFAULT_REFRESH_INTERVAL);
        assert!(partial.validate().is_ok());

        // 越界刷新间隔反序列化后可被 validate 捕获。
        let out_of_range: RssFeedConfig = serde_json::from_str(
            r#"{"id":1,"url":"http://example.org/rss","name":"Bad","enabled":true,"refresh_interval":60}"#,
        )
        .expect("deserialize numeric interval");
        assert!(matches!(
            out_of_range.validate(),
            Err(RssError::InvalidRefreshInterval { secs: 60 })
        ));
        assert!(matches!(
            validate_refresh_interval(Duration::from_secs(1)),
            Err(RssError::InvalidRefreshInterval { .. })
        ));
    }

    #[test]
    fn next_id_increments_maximum() {
        assert_eq!(next_id(&[]), 1);
        assert_eq!(next_id(&[5]), 6);
        assert_eq!(next_id(&[1, 9, 3]), 10);
        assert_eq!(next_id(&[u64::MAX]), u64::MAX);
    }

    // ---- RSS 抓取、历史与规则选择测试 ---------------------------------------

    /// 测试用最小 HTTP 服务器（仅绑定 127.0.0.1，返回固定响应）。
    struct TestServer {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl TestServer {
        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn request_count(&self) -> usize {
            self.requests.lock().map(|log| log.len()).unwrap_or(0)
        }

        fn last_request(&self) -> String {
            self.requests
                .lock()
                .ok()
                .and_then(|log| log.last().cloned())
                .unwrap_or_default()
        }
    }

    async fn spawn_server(response: Vec<u8>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let addr = listener.local_addr().expect("local test server addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server_requests = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let response = response.clone();
                let requests = Arc::clone(&server_requests);
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 2048];
                    loop {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                request.extend_from_slice(&chunk[..n]);
                                if request.windows(4).any(|w| w == b"\r\n\r\n")
                                    || request.len() > 64 * 1024
                                {
                                    break;
                                }
                            }
                        }
                    }
                    if let Ok(mut log) = requests.lock() {
                        log.push(String::from_utf8_lossy(&request).into_owned());
                    }
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        TestServer {
            addr,
            requests,
            task,
        }
    }

    fn http_response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn http_response_without_length(status: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/xml\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    async fn fetch_with_timeout(url: &str, allow_private: bool) -> Result<Vec<u8>, RssError> {
        tokio::time::timeout(Duration::from_secs(15), fetch_feed(url, allow_private))
            .await
            .expect("fetch_feed timed out")
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static NEXT: TestAtomicU64 = TestAtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "rust_torrent_rss_{}_{}_{}",
                std::process::id(),
                nanos,
                NEXT.fetch_add(1, TestOrdering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn history_entry(
        feed_id: u64,
        guid: &str,
        torrent_url: Option<&str>,
        info_hash: Option<&str>,
    ) -> RssHistoryEntry {
        RssHistoryEntry {
            feed_id,
            guid: guid.to_owned(),
            torrent_url: torrent_url.map(str::to_owned),
            info_hash: info_hash.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn fetch_feed_returns_body_for_allowed_private_host() {
        let body = RSS_SAMPLE.as_bytes().to_vec();
        let server = spawn_server(http_response("200 OK", &body)).await;

        let fetched = fetch_with_timeout(&server.url("/feed.xml"), true)
            .await
            .expect("fetch should succeed when allow_private=true");
        assert_eq!(fetched, body);
        let feed = parse_feed(&fetched).expect("fetched document should parse");
        assert_eq!(feed.items.len(), 2);

        assert_eq!(server.request_count(), 1);
        let request = server.last_request();
        assert!(
            request.starts_with("GET /feed.xml "),
            "unexpected request: {request}"
        );
    }

    #[tokio::test]
    async fn fetch_feed_rejects_private_host_without_connecting() {
        // 绑定监听但不 accept：若客户端尝试连接，accept 会立即成功。
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("listener addr");
        let url = format!("http://{addr}/feed.xml");
        let err = fetch_with_timeout(&url, false)
            .await
            .expect_err("private host must be rejected");
        assert!(matches!(err, RssError::PrivateHost(_)), "err={err:?}");
        let accepted = tokio::time::timeout(Duration::from_millis(150), listener.accept()).await;
        assert!(
            accepted.is_err(),
            "fetch must not open a connection when allow_private=false"
        );

        // localhost 名称、其它环回/私有/链路本地字面量同样在连接前拒绝。
        for host in [
            "localhost",
            "127.0.0.2",
            "[::1]",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "[fc00::1]",
            "[fe80::1]",
        ] {
            let url = format!("http://{host}:9/feed.xml");
            let err = fetch_with_timeout(&url, false)
                .await
                .expect_err("private host must be rejected");
            assert!(
                matches!(err, RssError::PrivateHost(_)),
                "host={host} err={err:?}"
            );
        }
    }

    #[test]
    fn fetch_private_host_ranges_match_policy() {
        for public in [
            "8.8.8.8",
            "1.1.1.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.167.1.1",
            "192.169.1.1",
            "169.253.1.1",
            "169.255.1.1",
            "::ffff:8.8.8.8",
            "2001:4860:4860::8888",
            "2606:4700:4700::1111",
            "fe00::1",
            "example.com",
            "example.com.",
        ] {
            assert!(
                !is_private_fetch_host(public),
                "public host {public} should be allowed"
            );
        }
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
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "[::1]",
            "[::1]:8080",
            "::ffff:127.0.0.1",
            "[::ffff:127.0.0.1]",
            "fc00::1",
            "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "fe80::1",
            "[fe80::1]:8080",
            "localhost",
            "LOCALHOST",
            "LocalHost",
            "localhost:8080",
            "localhost.",
            "feed.localhost",
        ] {
            assert!(
                is_private_fetch_host(private),
                "private host {private} should be blocked"
            );
        }
    }

    #[tokio::test]
    async fn fetch_feed_oversize_response_is_rejected() {
        // 不声明 Content-Length：覆盖流式读取路径，超限立即中止。
        let streamed = vec![b'a'; 2048];
        let server = spawn_server(http_response_without_length("200 OK", &streamed)).await;
        let err = tokio::time::timeout(
            Duration::from_secs(15),
            fetch_feed_with_limit(&server.url("/big.xml"), true, 512),
        )
        .await
        .expect("timeout")
        .expect_err("oversize streamed response must fail");
        assert!(
            matches!(err, RssError::TooLarge { max: 512, .. }),
            "err={err:?}"
        );

        // 公开入口使用 MAX_FETCH_BYTES（10 MiB）：仅声明超大 Content-Length 即拒绝，
        // 无需实际传输 10 MiB 实体。
        assert_eq!(MAX_FETCH_BYTES, 10 * 1024 * 1024);
        let header_only = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_FETCH_BYTES + 1
        )
        .into_bytes();
        let server2 = spawn_server(header_only).await;
        let err = fetch_with_timeout(&server2.url("/huge.xml"), true)
            .await
            .expect_err("declared oversize response must fail");
        assert!(
            matches!(err, RssError::TooLarge { max, .. } if max == MAX_FETCH_BYTES),
            "err={err:?}"
        );
    }

    #[tokio::test]
    async fn fetch_feed_non_success_status_and_invalid_url_are_errors() {
        let server = spawn_server(http_response("500 Internal Server Error", b"boom")).await;
        let err = fetch_with_timeout(&server.url("/feed"), true)
            .await
            .expect_err("500 must be an error");
        assert!(matches!(err, RssError::Fetch(_)), "err={err:?}");
        assert!(err.to_string().contains("500"), "err={err}");
        assert_eq!(server.request_count(), 1);

        let err = fetch_with_timeout("ftp://example.org/feed.xml", true)
            .await
            .expect_err("ftp URL must be rejected");
        assert!(matches!(err, RssError::InvalidUrl(_)), "err={err:?}");
    }

    #[test]
    fn history_dedups_and_evicts_oldest_fifo() {
        let mut history = RssHistory::new();
        assert!(history.is_empty());
        assert_eq!(history.len(), 0);
        assert!(history.entries().is_empty());

        let first = history_entry(1, "guid-1", Some("https://example.org/1.torrent"), None);
        history.record(first.clone());
        history.record(first.clone()); // 完全相同条目去重
        assert_eq!(history.len(), 1);
        assert!(history.contains_guid(1, "guid-1"));
        assert!(!history.contains_guid(2, "guid-1"));
        assert!(history.contains_url("https://example.org/1.torrent"));
        assert!(!history.contains_url("https://example.org/2.torrent"));
        assert!(!history.contains_info_hash("abc"));

        history.record(history_entry(
            1,
            "guid-2",
            Some("https://example.org/2.torrent"),
            Some("abc"),
        ));
        assert_eq!(history.len(), 2);
        assert!(history.contains_info_hash("abc"));
        assert!(!history.contains_info_hash("missing"));

        // 仅 info_hash 不同（其余字段相同）不算相同条目，可以追加。
        history.record(history_entry(
            1,
            "guid-2",
            Some("https://example.org/2.torrent"),
            Some("def"),
        ));
        assert_eq!(history.len(), 3);

        // 直接填充至上限（同模块可访问私有字段），再记录一条应 FIFO 淘汰最旧条目。
        history.entries = (0..MAX_RSS_HISTORY)
            .map(|index| history_entry(7, &format!("old-{index}"), None, None))
            .collect();
        history.record(history_entry(
            8,
            "newest",
            Some("https://example.org/new.torrent"),
            Some("fff"),
        ));
        assert_eq!(history.len(), MAX_RSS_HISTORY);
        assert!(
            !history.contains_guid(7, "old-0"),
            "oldest entry must be evicted"
        );
        assert!(history.contains_guid(7, "old-1"));
        assert!(history.contains_guid(7, &format!("old-{}", MAX_RSS_HISTORY - 1)));
        assert!(history.contains_guid(8, "newest"));
        assert_eq!(
            history.entries().last(),
            Some(&history_entry(
                8,
                "newest",
                Some("https://example.org/new.torrent"),
                Some("fff")
            ))
        );

        // 重复记录当前最新条目不应导致增长或额外淘汰。
        history.record(history_entry(
            8,
            "newest",
            Some("https://example.org/new.torrent"),
            Some("fff"),
        ));
        assert_eq!(history.len(), MAX_RSS_HISTORY);
        assert!(history.contains_guid(7, "old-1"));
    }

    #[test]
    fn history_save_and_load_roundtrip_is_tolerant() {
        let dir = TempDir::new();
        let path = dir.path.join("rss_history.json");

        // 文件不存在 => 空历史。
        assert_eq!(RssHistory::load(&path), RssHistory::new());

        let mut history = RssHistory::new();
        history.record(history_entry(
            3,
            "g1",
            Some("https://example.org/a.torrent"),
            Some("hash-a"),
        ));
        history.record(RssHistoryEntry {
            feed_id: 4,
            guid: "g2".to_owned(),
            torrent_url: None,
            info_hash: None,
        });
        history.save(&path).expect("save history");
        assert!(path.exists());
        let loaded = RssHistory::load(&path);
        assert_eq!(loaded, history);
        assert_eq!(loaded.entries(), history.entries());
        assert!(loaded.contains_guid(3, "g1"));
        assert!(loaded.contains_url("https://example.org/a.torrent"));
        assert!(loaded.contains_info_hash("hash-a"));
        assert!(loaded.contains_guid(4, "g2"));

        // 再次保存覆盖旧内容，且不残留临时文件。
        let mut updated = history.clone();
        updated.record(history_entry(
            9,
            "g9",
            Some("https://example.org/z.torrent"),
            Some("hash-z"),
        ));
        updated.save(&path).expect("overwrite history");
        assert_eq!(RssHistory::load(&path), updated);
        let leftovers: Vec<String> = std::fs::read_dir(&dir.path)
            .expect("read temp dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

        // 父目录缺失时自动创建。
        let nested = dir
            .path
            .join("nested")
            .join("deeper")
            .join("rss_history.json");
        updated
            .save(&nested)
            .expect("save creates parent directories");
        assert_eq!(RssHistory::load(&nested), updated);

        // 损坏或类型不符的文件 => 空历史，不 panic。
        std::fs::write(&path, b"{ this is not valid json").expect("write corrupt file");
        assert_eq!(RssHistory::load(&path), RssHistory::new());
        std::fs::write(&path, b"{\"entries\":\"wrong-type\"}").expect("write wrong shape");
        assert_eq!(RssHistory::load(&path), RssHistory::new());
        std::fs::write(&path, b"").expect("write empty file");
        assert_eq!(RssHistory::load(&path), RssHistory::new());
    }

    #[test]
    fn first_matching_rule_skips_disabled_wrong_feed_and_non_matching() {
        let mut disabled = RssRule::new(1, "disabled").expect("rule");
        disabled.enabled = false;
        disabled.must_contain = vec!["alpha".into()];

        let wrong_feed = RssRule {
            id: 2,
            name: "wrong-feed".into(),
            enabled: true,
            feed_ids: vec![99],
            must_contain: vec!["alpha".into()],
            ..RssRule::default()
        };
        let non_matching = RssRule {
            id: 3,
            name: "non-matching".into(),
            enabled: true,
            must_contain: vec!["beta".into()],
            ..RssRule::default()
        };
        let first_match = RssRule {
            id: 4,
            name: "first-match".into(),
            enabled: true,
            must_contain: vec!["alpha".into()],
            must_not_contain: vec!["cam".into()],
            ..RssRule::default()
        };
        let second_match = RssRule {
            id: 5,
            name: "second-match".into(),
            enabled: true,
            must_contain: vec!["alpha".into()],
            ..RssRule::default()
        };
        let rules = vec![
            disabled,
            wrong_feed,
            non_matching,
            first_match,
            second_match,
        ];

        let matched = first_matching_rule(&rules, 7, "Alpha 1080p").expect("should match");
        assert_eq!(matched.id, 4);
        assert_eq!(matched.name, "first-match");

        // 标题含排除词时第一条匹配规则被跳过，落到后续匹配规则。
        let matched = first_matching_rule(&rules, 7, "Alpha CAM").expect("second match");
        assert_eq!(matched.id, 5);

        // feed_id=99 时 wrong_feed 是第一条启用且适用于该订阅的匹配规则。
        let matched = first_matching_rule(&rules, 99, "alpha").expect("feed 99 match");
        assert_eq!(matched.id, 2);

        assert!(first_matching_rule(&[], 1, "anything").is_none());
        let all_disabled = vec![RssRule {
            id: 1,
            name: "off".into(),
            enabled: false,
            ..RssRule::default()
        }];
        assert!(first_matching_rule(&all_disabled, 1, "anything").is_none());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_feed(&data);
        }

        #[test]
        fn xml_like_text_never_panics(text in r#"[<>a-zA-Z0-9 /="'&;:!?._-]{0,400}"#) {
            let _ = parse_feed(text.as_bytes());
        }
    }
}
