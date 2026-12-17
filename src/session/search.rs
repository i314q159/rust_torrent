//! M6 Task 4：搜索插件框架（RSS/Atom 与 JSON 声明式字段映射）。
//!
//! 本模块实现「模块侧」能力：插件描述加载/校验、搜索请求构造与执行、响应解析。
//! Session 集成（命令通道、`Session::search`、`add_search_result`）与 UI 对话框由后续集成波接线；
//! 在此之前以 `#![allow(dead_code)]` 保持编译/测试零警告。
//!
//! # 插件描述（`search/plugins/*.json`）
//!
//! ```json
//! {
//!   "name": "example-json",
//!   "url": "http://127.0.0.1:8080/search?q={query}&c={category}",
//!   "kind": "json",
//!   "categories": ["all", "movies"],
//!   "fields": {
//!     "title": "$.title",
//!     "size": "$.size",
//!     "seeders": "$.seeders",
//!     "leechers": "$.leechers",
//!     "magnet": "$.magnet",
//!     "torrent_url": "$.download"
//!   }
//! }
//! ```
//!
//! - 仅支持 `rss`（RSS 2.0 / Atom 最小子集）与 `json` 两种插件，**不支持 HTML 抓取型站点**；
//! - 插件文件 ≤ 64 KiB，`fields` 映射 ≤ 32 项；`name` 非空且唯一（重复的后者跳过并记录）；
//! - `url` 仅允许 `http://` / `https://`，且必须包含 `{query}`（可选 `{category}`）；
//!   请求时 `{query}` 与 `{category}` 替换为 UTF-8 百分号编码后的值（category 缺失/为空时为空字符串）；
//! - `fields` 仅 `kind = "json"` 必需；`title` 映射必须存在，其余映射可省略（缺失字段为 `None`）；
//! - 不支持完整 JSONPath：支持的点路径语法为可选的 `$` / `$.` 前缀、以 `.` 分隔的对象键、
//!   以及 `[N]` 形式的数组下标，例如 `$.title`、`title`、`$.a.b[0].c`、`$[1].name`；
//!   不支持通配符、过滤器、带引号的键或递归下降。
//!
//! # JSON 响应约定
//!
//! 响应必须是顶层数组 `[...]`，或对象 `{"results": [...]}`（`results` 必须为数组）。
//! 每个条目按 `fields` 中的路径读取；`title` 缺失/为空/非字符串的条目被跳过；
//! `size`/`seeders`/`leechers` 支持数字或数字字符串的宽松转换（非法/越界为 `None`）；
//! `magnet`/`torrent_url` 仅接受非空字符串（超长视为 `None`）。
//!
//! # RSS/Atom 映射
//!
//! - RSS 2.0：`channel/item`；Atom：`feed/entry`（忽略命名空间前缀）；
//! - `title` 取 `<title>`，缺失时回退到 `<link>`/`<guid>`/`<id>`；
//! - `torrent_url` 来自 `<enclosure url=...>`（或 Atom `rel="enclosure"` 的 `<link href=...>`），
//!   其次来自非 `magnet:` 的 `<link>`（仅 http/https）；
//! - `magnet` 来自以 `magnet:` 开头的 `<link>`/`<enclosure>`；
//! - `size` 来自 enclosure 的 `length` 属性；`seeders`/`leechers` 恒为 `None`；
//! - `source` 恒为插件名。
//!
//! # 限制与安全
//!
//! 单次搜索 30 秒超时、响应 ≤ 8 MiB（流式读取，超限立即中止）、结果 ≤ 1000 条；
//! 多插件并发查询 ≤ 4；XML 嵌套深度 ≤ 32、JSON 嵌套深度 ≤ 32、单字段 ≤ 4096 字节；
//! 不可信响应与插件输入不 panic（非测试代码不使用 `unwrap`/`expect`）。
//! 插件加载警告通过 [`PluginLoadReport`] 返回，并由 [`SearchEngine::load_plugins`] 输出到 stderr
//! （M6 日志模块尚未接入本模块，集成波可改为写入 `session::log`）。

#![allow(dead_code)]

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use quick_xml::events::Event;
use quick_xml::{Decoder, Reader};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// 单个插件文件大小上限（64 KiB）。
pub const MAX_PLUGIN_FILE_BYTES: usize = 64 * 1024;
/// `fields` 字段映射项数上限。
pub const MAX_FIELD_MAPPINGS: usize = 32;
/// 单次搜索响应的字节上限（8 MiB）。
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// 单次搜索最多返回的结果条目数。
pub const MAX_RESULTS: usize = 1000;
/// 多插件并发搜索的最大并发数。
pub const MAX_CONCURRENT_SEARCHES: usize = 4;
/// 单次 HTTP 搜索请求的总超时（含响应体读取）。
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
/// 单个结果字段（标题/URL/磁力）的长度上限。
pub const MAX_FIELD_BYTES: usize = 4096;
/// 插件 URL 模板长度上限。
pub const MAX_PLUGIN_URL_BYTES: usize = 4096;
/// XML 元素嵌套深度上限。
const MAX_XML_DEPTH: usize = 32;
/// JSON 值守值嵌套深度上限。
const MAX_JSON_DEPTH: usize = 32;
/// JSON 点路径段数上限。
const MAX_PATH_SEGMENTS: usize = 32;

/// URL 查询参数值编码集合：只保留 RFC 3986 unreserved（`A-Za-z0-9-._~`）。
const QUERY_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// 插件类型：RSS/Atom 订阅源或 JSON 接口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    Rss,
    Json,
}

impl PluginKind {
    /// 插件类型的小写名称（与插件 JSON 中的 `kind` 一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rss => "rss",
            Self::Json => "json",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "rss" => Some(Self::Rss),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// JSON 插件的字段映射（值为点路径表达式，见模块文档）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldMappings {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub seeders: Option<String>,
    #[serde(default)]
    pub leechers: Option<String>,
    #[serde(default)]
    pub magnet: Option<String>,
    #[serde(default)]
    pub torrent_url: Option<String>,
}

/// 已校验的搜索插件描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPlugin {
    /// 唯一插件名（结果中的 `source`）。
    pub name: String,
    /// URL 模板，包含 `{query}`，可选 `{category}`。
    pub url: String,
    /// 插件类型。
    pub kind: PluginKind,
    /// 支持的分类列表（为空时规范化为 `["all"]`）。
    pub categories: Vec<String>,
    /// JSON 字段映射（`kind = rss` 时为空）。
    pub fields: FieldMappings,
}

impl SearchPlugin {
    /// 从插件 JSON 文本解析并校验插件描述。
    pub fn from_json_str(content: &str) -> Result<Self, SearchError> {
        Self::from_json_bytes(content.as_bytes())
    }

    /// 从插件 JSON 字节解析并校验插件描述。
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, SearchError> {
        if bytes.len() > MAX_PLUGIN_FILE_BYTES {
            return Err(SearchError::InvalidPlugin(format!(
                "plugin file exceeds {MAX_PLUGIN_FILE_BYTES} bytes"
            )));
        }
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|err| SearchError::InvalidPlugin(format!("invalid plugin JSON: {err}")))?;
        let object = value.as_object().ok_or_else(|| {
            SearchError::InvalidPlugin("plugin document must be a JSON object".to_owned())
        })?;
        let name = required_string(object, "name")?;
        if name.chars().any(char::is_control) {
            return Err(SearchError::InvalidPlugin(
                "plugin \"name\" must not contain control characters".to_owned(),
            ));
        }
        let url = required_string(object, "url")?;
        validate_url_template(&url)?;
        let kind_raw = required_string(object, "kind")?;
        let kind = PluginKind::parse(&kind_raw).ok_or_else(|| {
            SearchError::InvalidPlugin(format!(
                "unsupported plugin kind {kind_raw:?} (expected \"rss\" or \"json\")"
            ))
        })?;
        let categories = parse_categories(object.get("categories"))?;
        let fields = match kind {
            PluginKind::Json => {
                let fields_value = object.get("fields").ok_or_else(|| {
                    SearchError::InvalidPlugin(
                        "missing required field \"fields\" for json plugin".to_owned(),
                    )
                })?;
                parse_json_fields(fields_value)?
            }
            PluginKind::Rss => {
                if let Some(fields_value) = object.get("fields") {
                    match fields_value.as_object() {
                        Some(map) if map.len() <= MAX_FIELD_MAPPINGS => {}
                        Some(map) => {
                            return Err(SearchError::InvalidPlugin(format!(
                                "too many field mappings: {} (max {MAX_FIELD_MAPPINGS})",
                                map.len()
                            )));
                        }
                        None => {
                            return Err(SearchError::InvalidPlugin(
                                "\"fields\" must be a JSON object".to_owned(),
                            ));
                        }
                    }
                }
                FieldMappings::default()
            }
        };
        Ok(Self {
            name,
            url,
            kind,
            categories,
            fields,
        })
    }

    /// 供 UI/Session 暴露的插件摘要信息。
    pub fn info(&self) -> SearchPluginInfo {
        SearchPluginInfo {
            name: self.name.clone(),
            kind: self.kind,
            categories: self.categories.clone(),
            url: self.url.clone(),
        }
    }

    /// 把 `{query}` 与 `{category}` 替换为百分号编码后的值并返回最终 URL。
    pub fn build_url(&self, query: &str, category: Option<&str>) -> String {
        let encoded_query = utf8_percent_encode(query, QUERY_ENCODE_SET).to_string();
        let category_value = category.unwrap_or("").trim();
        let encoded_category = utf8_percent_encode(category_value, QUERY_ENCODE_SET).to_string();
        self.url
            .replace("{query}", &encoded_query)
            .replace("{category}", &encoded_category)
    }
}

/// 暴露给 Session/UI 的插件摘要（不含字段映射细节）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchPluginInfo {
    pub name: String,
    pub kind: PluginKind,
    pub categories: Vec<String>,
    /// URL 模板（含 `{query}` / `{category}` 占位符）。
    pub url: String,
}

/// 单条搜索结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub size: Option<u64>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub magnet: Option<String>,
    pub torrent_url: Option<String>,
    /// 来源插件名。
    pub source: String,
}

/// 搜索错误。
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("search I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid search plugin: {0}")]
    InvalidPlugin(String),
    #[error("unknown search plugin: {0}")]
    PluginNotFound(String),
    #[error("invalid search URL: {0}")]
    InvalidUrl(String),
    #[error("search request failed: {0}")]
    Http(String),
    #[error("search server returned HTTP status {status} for {url}")]
    HttpStatus { status: u16, url: String },
    #[error("search request timed out after {0:?}")]
    Timeout(Duration),
    #[error("search response exceeds maximum size of {0} bytes")]
    ResponseTooLarge(usize),
    #[error("failed to parse search response: {0}")]
    Parse(String),
    #[error("search task failed: {0}")]
    TaskFailed(String),
}

/// 插件目录加载结果：成功加载的插件与被跳过文件的警告信息。
#[derive(Debug, Clone, Default)]
pub struct PluginLoadReport {
    pub plugins: Vec<SearchPlugin>,
    pub warnings: Vec<String>,
}

/// 运行时限制（默认使用生产常量；测试可通过 `with_limits` 注入较小的值）。
#[derive(Debug, Clone, Copy)]
struct SearchLimits {
    timeout: Duration,
    max_response_bytes: usize,
    max_results: usize,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            timeout: SEARCH_TIMEOUT,
            max_response_bytes: MAX_RESPONSE_BYTES,
            max_results: MAX_RESULTS,
        }
    }
}

/// 搜索插件引擎：持有已加载插件与 HTTP 客户端。
#[derive(Clone)]
pub struct SearchEngine {
    plugins: Vec<SearchPlugin>,
    client: reqwest::Client,
    limits: SearchLimits,
}

impl SearchEngine {
    /// 从插件目录加载并校验 `*.json` 插件。
    ///
    /// 目录不存在时返回空列表并记录警告；单个插件的非法 JSON/缺字段/超限文件会被跳过并记录，
    /// 不会导致整体加载失败。同名插件按文件名排序先到先得，后续重复项跳过并记录。
    pub fn load_plugins(dir: impl AsRef<Path>) -> Result<Vec<SearchPlugin>, SearchError> {
        let report = Self::load_plugins_report(dir)?;
        for warning in &report.warnings {
            eprintln!("[search] {warning}");
        }
        Ok(report.plugins)
    }

    /// 与 [`SearchEngine::load_plugins`] 相同，但把警告一并返回（便于测试与日志接线）。
    pub fn load_plugins_report(
        dir: impl AsRef<Path>,
    ) -> Result<PluginLoadReport, SearchError> {
        let dir = dir.as_ref();
        let mut report = PluginLoadReport::default();
        match std::fs::metadata(dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                report.warnings.push(format!(
                    "search plugin path {} is not a directory; no plugins loaded",
                    dir.display()
                ));
                return Ok(report);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                report.warnings.push(format!(
                    "search plugin directory {} does not exist; no plugins loaded",
                    dir.display()
                ));
                return Ok(report);
            }
            Err(err) => return Err(SearchError::Io(err)),
        }
        let entries = std::fs::read_dir(dir).map_err(SearchError::Io)?;
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let path = entry.path();
                    let is_json = path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
                    if is_json && path.is_file() {
                        paths.push(path);
                    }
                }
                Err(err) => report.warnings.push(format!(
                    "failed to read an entry in {}: {err}",
                    dir.display()
                )),
            }
        }
        paths.sort();
        let mut seen_names = std::collections::HashSet::new();
        for path in paths {
            match load_plugin_file(&path) {
                Ok(plugin) => {
                    if seen_names.contains(&plugin.name) {
                        report.warnings.push(format!(
                            "skipping {}: duplicate plugin name {:?} (already loaded)",
                            path.display(),
                            plugin.name
                        ));
                    } else {
                        seen_names.insert(plugin.name.clone());
                        report.plugins.push(plugin);
                    }
                }
                Err(err) => report
                    .warnings
                    .push(format!("skipping {}: {err}", path.display())),
            }
        }
        Ok(report)
    }

    /// 用一组已校验插件构造引擎（使用生产限制：30 s / 8 MiB / 1000 条）。
    pub fn new(plugins: Vec<SearchPlugin>) -> Self {
        Self {
            plugins,
            client: reqwest::Client::new(),
            limits: SearchLimits::default(),
        }
    }

    /// 构造带自定义限制的引擎（供测试注入较小超时/响应上限；生产路径不使用）。
    pub(crate) fn with_limits(
        plugins: Vec<SearchPlugin>,
        timeout: Duration,
        max_response_bytes: usize,
        max_results: usize,
    ) -> Self {
        Self {
            plugins,
            client: reqwest::Client::new(),
            limits: SearchLimits {
                timeout,
                max_response_bytes,
                max_results,
            },
        }
    }

    /// 已加载插件列表。
    pub fn plugins(&self) -> &[SearchPlugin] {
        &self.plugins
    }

    /// 插件摘要列表（供 Session 暴露给 UI）。
    pub fn plugin_infos(&self) -> Vec<SearchPluginInfo> {
        self.plugins.iter().map(SearchPlugin::info).collect()
    }

    /// 按名称查找插件。
    pub fn plugin(&self, name: &str) -> Option<&SearchPlugin> {
        self.plugins.iter().find(|plugin| plugin.name == name)
    }

    /// 按插件名执行一次搜索。
    pub async fn search(
        &self,
        plugin_name: &str,
        query: &str,
        category: Option<&str>,
    ) -> Result<Vec<SearchResult>, SearchError> {
        let plugin = self
            .plugin(plugin_name)
            .ok_or_else(|| SearchError::PluginNotFound(plugin_name.to_owned()))?;
        run_search(plugin, &self.client, self.limits, query, category).await
    }

    /// 直接按已解析的插件描述执行一次搜索。
    pub async fn search_with_plugin(
        &self,
        plugin: &SearchPlugin,
        query: &str,
        category: Option<&str>,
    ) -> Result<Vec<SearchResult>, SearchError> {
        run_search(plugin, &self.client, self.limits, query, category).await
    }

    /// 并发查询所有插件（并发上限 [`MAX_CONCURRENT_SEARCHES`]）；单插件失败不影响其他插件。
    ///
    /// 返回顺序与 [`SearchEngine::plugins`] 一致。
    pub async fn search_all(
        &self,
        query: &str,
        category: Option<&str>,
    ) -> Vec<(String, Result<Vec<SearchResult>, SearchError>)> {
        let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_SEARCHES));
        let mut set = JoinSet::new();
        let plugin_count = self.plugins.len();
        for (index, plugin) in self.plugins.iter().enumerate() {
            let plugin = plugin.clone();
            let name = plugin.name.clone();
            let client = self.client.clone();
            let limits = self.limits;
            let semaphore = Arc::clone(&semaphore);
            let query = query.to_owned();
            let category = category.map(str::to_owned);
            set.spawn(async move {
                let result = match semaphore.acquire_owned().await {
                    Ok(_permit) => {
                        run_search(&plugin, &client, limits, &query, category.as_deref()).await
                    }
                    Err(_) => Err(SearchError::TaskFailed(
                        "search concurrency limiter closed".to_owned(),
                    )),
                };
                (index, name, result)
            });
        }
        let mut slots: Vec<Option<(String, Result<Vec<SearchResult>, SearchError>)>> =
            (0..plugin_count).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((index, name, result)) => {
                    if let Some(slot) = slots.get_mut(index) {
                        *slot = Some((name, result));
                    }
                }
                Err(join_error) => {
                    slots.push(Some((
                        String::new(),
                        Err(SearchError::TaskFailed(format!(
                            "search task failed: {join_error}"
                        ))),
                    )));
                }
            }
        }
        slots.into_iter().flatten().collect()
    }
}

/// 便捷函数：等价于 [`SearchEngine::load_plugins`]。
pub fn load_plugins(dir: impl AsRef<Path>) -> Result<Vec<SearchPlugin>, SearchError> {
    SearchEngine::load_plugins(dir)
}

fn load_plugin_file(path: &Path) -> Result<SearchPlugin, SearchError> {
    let metadata = std::fs::metadata(path).map_err(SearchError::Io)?;
    if metadata.len() > MAX_PLUGIN_FILE_BYTES as u64 {
        return Err(SearchError::InvalidPlugin(format!(
            "plugin file size {} exceeds {MAX_PLUGIN_FILE_BYTES} bytes",
            metadata.len()
        )));
    }
    let file = std::fs::File::open(path).map_err(SearchError::Io)?;
    let mut bytes = Vec::new();
    file.take(MAX_PLUGIN_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(SearchError::Io)?;
    if bytes.len() > MAX_PLUGIN_FILE_BYTES {
        return Err(SearchError::InvalidPlugin(format!(
            "plugin file exceeds {MAX_PLUGIN_FILE_BYTES} bytes"
        )));
    }
    SearchPlugin::from_json_bytes(&bytes)
}

fn required_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, SearchError> {
    match object.get(key) {
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Err(SearchError::InvalidPlugin(format!(
                    "field {key:?} must not be empty"
                )))
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Some(_) => Err(SearchError::InvalidPlugin(format!(
            "field {key:?} must be a string"
        ))),
        None => Err(SearchError::InvalidPlugin(format!(
            "missing required field {key:?}"
        ))),
    }
}

fn parse_categories(value: Option<&Value>) -> Result<Vec<String>, SearchError> {
    let Some(value) = value else {
        return Ok(vec!["all".to_owned()]);
    };
    let array = value.as_array().ok_or_else(|| {
        SearchError::InvalidPlugin("\"categories\" must be an array of strings".to_owned())
    })?;
    let mut categories = Vec::new();
    for item in array {
        let value = item.as_str().ok_or_else(|| {
            SearchError::InvalidPlugin("\"categories\" must be an array of strings".to_owned())
        })?;
        let value = value.trim();
        if !value.is_empty() && !categories.iter().any(|existing| existing == value) {
            categories.push(value.to_owned());
        }
    }
    if categories.is_empty() {
        categories.push("all".to_owned());
    }
    Ok(categories)
}

fn parse_json_fields(value: &Value) -> Result<FieldMappings, SearchError> {
    let map = value.as_object().ok_or_else(|| {
        SearchError::InvalidPlugin("\"fields\" must be a JSON object".to_owned())
    })?;
    if map.len() > MAX_FIELD_MAPPINGS {
        return Err(SearchError::InvalidPlugin(format!(
            "too many field mappings: {} (max {MAX_FIELD_MAPPINGS})",
            map.len()
        )));
    }
    let mut fields = FieldMappings::default();
    for (key, raw_path) in map {
        let path = raw_path.as_str().ok_or_else(|| {
            SearchError::InvalidPlugin(format!("field mapping {key:?} must be a string"))
        })?;
        let path = path.trim();
        if path.is_empty() {
            return Err(SearchError::InvalidPlugin(format!(
                "field mapping {key:?} must not be empty"
            )));
        }
        parse_json_path(path).map_err(|reason| {
            SearchError::InvalidPlugin(format!(
                "invalid path for field mapping {key:?}: {reason}"
            ))
        })?;
        match key.as_str() {
            "title" => fields.title = Some(path.to_owned()),
            "size" => fields.size = Some(path.to_owned()),
            "seeders" => fields.seeders = Some(path.to_owned()),
            "leechers" => fields.leechers = Some(path.to_owned()),
            "magnet" => fields.magnet = Some(path.to_owned()),
            "torrent_url" => fields.torrent_url = Some(path.to_owned()),
            other => {
                return Err(SearchError::InvalidPlugin(format!(
                    "unknown field mapping key {other:?}"
                )));
            }
        }
    }
    if fields.title.is_none() {
        return Err(SearchError::InvalidPlugin(
            "\"fields\" must include a \"title\" mapping".to_owned(),
        ));
    }
    Ok(fields)
}

fn validate_url_template(url: &str) -> Result<(), SearchError> {
    if url.is_empty() {
        return Err(SearchError::InvalidPlugin(
            "URL must not be empty".to_owned(),
        ));
    }
    if url.len() > MAX_PLUGIN_URL_BYTES {
        return Err(SearchError::InvalidPlugin(format!(
            "URL exceeds {MAX_PLUGIN_URL_BYTES} bytes"
        )));
    }
    if url.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(SearchError::InvalidPlugin(
            "URL must not contain whitespace or control characters".to_owned(),
        ));
    }
    if !is_http_url(url) {
        return Err(SearchError::InvalidPlugin(
            "URL must use http:// or https://".to_owned(),
        ));
    }
    if !url_has_authority(url) {
        return Err(SearchError::InvalidPlugin(
            "URL must include a host".to_owned(),
        ));
    }
    if !url.contains("{query}") {
        return Err(SearchError::InvalidPlugin(
            "URL template must contain {query}".to_owned(),
        ));
    }
    Ok(())
}

fn is_http_url(url: &str) -> bool {
    let bytes = url.as_bytes();
    if bytes.len() > 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        return true;
    }
    if bytes.len() > 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        return true;
    }
    false
}

fn url_has_authority(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty()
}

// ---------- HTTP 执行 ----------

async fn run_search(
    plugin: &SearchPlugin,
    client: &reqwest::Client,
    limits: SearchLimits,
    query: &str,
    category: Option<&str>,
) -> Result<Vec<SearchResult>, SearchError> {
    let url = plugin.build_url(query, category);
    if !is_http_url(&url) {
        return Err(SearchError::InvalidUrl(format!(
            "unsupported URL scheme: {url}"
        )));
    }
    let response = client
        .get(&url)
        .timeout(limits.timeout)
        .send()
        .await
        .map_err(|err| map_request_error(err, limits.timeout))?;
    let status = response.status();
    if !status.is_success() {
        return Err(SearchError::HttpStatus {
            status: status.as_u16(),
            url,
        });
    }
    let data = read_bounded(response, limits.max_response_bytes, limits.timeout).await?;
    match plugin.kind {
        PluginKind::Rss => parse_rss_results(&data, &plugin.name, limits.max_results),
        PluginKind::Json => {
            parse_json_results(&data, &plugin.fields, &plugin.name, limits.max_results)
        }
    }
}

fn map_request_error(err: reqwest::Error, timeout: Duration) -> SearchError {
    if err.is_timeout() {
        SearchError::Timeout(timeout)
    } else {
        SearchError::Http(err.to_string())
    }
}

async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, SearchError> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            return Err(SearchError::ResponseTooLarge(max_bytes));
        }
    }
    let mut data = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if data.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(SearchError::ResponseTooLarge(max_bytes));
                }
                data.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(err) => return Err(map_request_error(err, timeout)),
        }
    }
    Ok(data)
}

// ---------- JSON 字段映射 ----------

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSegment {
    Key(String),
    Index(usize),
}

/// 解析简化点路径（不支持完整 JSONPath）：可选 `$`/`$.` 前缀、`.` 分隔键、`[N]` 数组下标。
fn parse_json_path(path: &str) -> Result<Vec<PathSegment>, String> {
    let mut rest = path.trim();
    if rest.is_empty() {
        return Err("empty path".to_owned());
    }
    if let Some(stripped) = rest.strip_prefix('$') {
        rest = stripped;
        if let Some(stripped_dot) = rest.strip_prefix('.') {
            rest = stripped_dot;
        }
    }
    if rest.is_empty() {
        return Err("path has no segments".to_owned());
    }
    let mut segments = Vec::new();
    for part in rest.split('.') {
        if part.is_empty() {
            return Err("empty path segment".to_owned());
        }
        let (head, mut tail) = match part.find('[') {
            Some(index) => (&part[..index], &part[index..]),
            None => (part, ""),
        };
        if head.contains(']') {
            return Err("unexpected ']' in path".to_owned());
        }
        if !head.is_empty() {
            if head.chars().any(char::is_control) {
                return Err("control character in path".to_owned());
            }
            segments.push(PathSegment::Key(head.to_owned()));
        } else if !tail.starts_with('[') {
            return Err("invalid path segment".to_owned());
        }
        while !tail.is_empty() {
            if !tail.starts_with('[') {
                return Err("unexpected characters after index".to_owned());
            }
            let Some(close) = tail.find(']') else {
                return Err("unclosed index bracket".to_owned());
            };
            let inner = &tail[1..close];
            if inner.is_empty() || !inner.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("index must be a non-negative integer".to_owned());
            }
            let index = inner
                .parse::<usize>()
                .map_err(|_| "index out of range".to_owned())?;
            segments.push(PathSegment::Index(index));
            tail = &tail[close + 1..];
        }
        if segments.len() > MAX_PATH_SEGMENTS {
            return Err(format!("path exceeds {MAX_PATH_SEGMENTS} segments"));
        }
    }
    if segments.is_empty() {
        return Err("path has no segments".to_owned());
    }
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(format!("path exceeds {MAX_PATH_SEGMENTS} segments"));
    }
    Ok(segments)
}

fn json_lookup<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let segments = parse_json_path(path).ok()?;
    let mut current = value;
    for segment in &segments {
        current = match segment {
            PathSegment::Key(key) => current.as_object()?.get(key)?,
            PathSegment::Index(index) => current.as_array()?.get(*index)?,
        };
    }
    Some(current)
}

fn json_depth_ok(value: &Value, depth: usize) -> bool {
    if depth > MAX_JSON_DEPTH {
        return false;
    }
    match value {
        Value::Array(items) => items
            .iter()
            .all(|item| json_depth_ok(item, depth + 1)),
        Value::Object(map) => map
            .values()
            .all(|item| json_depth_ok(item, depth + 1)),
        _ => true,
    }
}

fn json_value_to_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => {
            if let Some(value) = number.as_u64() {
                Some(value)
            } else if let Some(value) = number.as_i64() {
                u64::try_from(value).ok()
            } else if let Some(value) = number.as_f64() {
                // 2^64 的 f64 表示；严格小于它以保证 `as u64` 不饱和。
                if value.is_finite()
                    && value >= 0.0
                    && value.fract() == 0.0
                    && value < 18_446_744_073_709_551_616.0
                {
                    Some(value as u64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn lookup_u64(item: &Value, path: Option<&str>) -> Option<u64> {
    let value = json_lookup(item, path?)?;
    json_value_to_u64(value)
}

fn lookup_u32(item: &Value, path: Option<&str>) -> Option<u32> {
    u32::try_from(lookup_u64(item, path)?).ok()
}

fn lookup_url_string(item: &Value, path: Option<&str>) -> Option<String> {
    let value = json_lookup(item, path?)?;
    let text = value.as_str()?.trim();
    if text.is_empty() || text.len() > MAX_FIELD_BYTES {
        return None;
    }
    Some(text.to_owned())
}

fn parse_json_results(
    data: &[u8],
    fields: &FieldMappings,
    source: &str,
    max_results: usize,
) -> Result<Vec<SearchResult>, SearchError> {
    let root: Value = serde_json::from_slice(data)
        .map_err(|err| SearchError::Parse(format!("invalid JSON response: {err}")))?;
    if !json_depth_ok(&root, 1) {
        return Err(SearchError::Parse(format!(
            "JSON response nesting exceeds {MAX_JSON_DEPTH} levels"
        )));
    }
    let items = match &root {
        Value::Array(items) => items,
        Value::Object(map) => match map.get("results") {
            Some(Value::Array(items)) => items,
            Some(_) => {
                return Err(SearchError::Parse(
                    "JSON \"results\" must be an array".to_owned(),
                ));
            }
            None => {
                return Err(SearchError::Parse(
                    "JSON object response must contain a \"results\" array".to_owned(),
                ));
            }
        },
        _ => {
            return Err(SearchError::Parse(
                "JSON response must be an array or an object with \"results\"".to_owned(),
            ));
        }
    };
    let title_path = fields
        .title
        .as_deref()
        .ok_or_else(|| SearchError::Parse("JSON plugin has no title field mapping".to_owned()))?;
    let mut results = Vec::new();
    for item in items {
        if results.len() >= max_results {
            break;
        }
        let Some(title_value) = json_lookup(item, title_path) else {
            continue;
        };
        let Some(title_text) = title_value.as_str() else {
            continue;
        };
        let title_text = title_text.trim();
        if title_text.is_empty() {
            continue;
        }
        let title = truncate_utf8(title_text, MAX_FIELD_BYTES).to_owned();
        let size = lookup_u64(item, fields.size.as_deref());
        let seeders = lookup_u32(item, fields.seeders.as_deref());
        let leechers = lookup_u32(item, fields.leechers.as_deref());
        let magnet = lookup_url_string(item, fields.magnet.as_deref());
        let torrent_url = lookup_url_string(item, fields.torrent_url.as_deref());
        results.push(SearchResult {
            title,
            size,
            seeders,
            leechers,
            magnet,
            torrent_url,
            source: source.to_owned(),
        });
    }
    Ok(results)
}

// ---------- RSS/Atom 解析 ----------

fn local_name_bytes<'a>(qname: &quick_xml::name::QName<'a>) -> &'a [u8] {
    let full = qname.into_inner();
    match full.iter().position(|byte| *byte == b':') {
        Some(index) => &full[index + 1..],
        None => full,
    }
}

fn is_item_tag(local: &[u8]) -> bool {
    local.eq_ignore_ascii_case(b"item") || local.eq_ignore_ascii_case(b"entry")
}

fn is_feed_root(local: &[u8]) -> bool {
    local.eq_ignore_ascii_case(b"rss")
        || local.eq_ignore_ascii_case(b"feed")
        || local.eq_ignore_ascii_case(b"rdf")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryField {
    Title,
    Link,
    Guid,
}

#[derive(Debug, Clone, Default)]
struct RssEntry {
    title: String,
    link: String,
    guid: String,
    enclosure_url: Option<String>,
    enclosure_length: Option<u64>,
}

impl RssEntry {
    fn finish(self, source: &str) -> Option<SearchResult> {
        let title_candidate = if !self.title.is_empty() {
            self.title.trim()
        } else if !self.link.is_empty() {
            self.link.trim()
        } else {
            self.guid.trim()
        };
        if title_candidate.is_empty() {
            return None;
        }
        let title = truncate_utf8(title_candidate, MAX_FIELD_BYTES).to_owned();
        let mut magnet = None;
        let mut torrent_url = None;
        let candidates = [self.enclosure_url.as_deref(), Some(self.link.as_str())];
        for candidate in candidates.into_iter().flatten() {
            let url = candidate.trim();
            if url.is_empty() || url.len() > MAX_FIELD_BYTES {
                continue;
            }
            if is_magnet_url(url) {
                if magnet.is_none() {
                    magnet = Some(url.to_owned());
                }
            } else if is_http_url(url) && torrent_url.is_none() {
                torrent_url = Some(url.to_owned());
            }
        }
        Some(SearchResult {
            title,
            size: self.enclosure_length,
            seeders: None,
            leechers: None,
            magnet,
            torrent_url,
            source: source.to_owned(),
        })
    }
}

fn is_magnet_url(url: &str) -> bool {
    url.as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"magnet:"))
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn append_capped(buffer: &mut String, value: &str, max_bytes: usize) {
    if buffer.len() >= max_bytes {
        return;
    }
    let remaining = max_bytes - buffer.len();
    let piece = truncate_utf8(value, remaining);
    buffer.push_str(piece);
}

fn attribute_value(
    start: &quick_xml::events::BytesStart<'_>,
    name: &[u8],
    decoder: Decoder,
) -> Result<Option<String>, SearchError> {
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|err| {
            SearchError::Parse(format!("RSS/Atom XML attribute error: {err}"))
        })?;
        if local_name_bytes(&attribute.key).eq_ignore_ascii_case(name) {
            let value = attribute
                .decode_and_unescape_value(decoder)
                .map_err(|err| {
                    SearchError::Parse(format!("RSS/Atom XML attribute decode error: {err}"))
                })?;
            return Ok(Some(value.into_owned()));
        }
    }
    Ok(None)
}

fn set_enclosure(entry: &mut RssEntry, url: String, length: Option<String>) {
    let url = url.trim();
    if url.is_empty() || entry.enclosure_url.is_some() {
        return;
    }
    entry.enclosure_url = Some(url.to_owned());
    if entry.enclosure_length.is_none() {
        if let Some(parsed) = length
            .as_deref()
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            entry.enclosure_length = Some(parsed);
        }
    }
}

fn handle_element_attributes(
    local: &[u8],
    start: &quick_xml::events::BytesStart<'_>,
    decoder: Decoder,
    entry: &mut RssEntry,
) -> Result<(), SearchError> {
    if local.eq_ignore_ascii_case(b"link") {
        if let Some(href) = attribute_value(start, b"href", decoder)? {
            let rel = attribute_value(start, b"rel", decoder)?;
            let rel_lower = rel
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if rel_lower == "enclosure" {
                let length = attribute_value(start, b"length", decoder)?;
                set_enclosure(entry, href, length);
            } else if (rel_lower.is_empty() || rel_lower == "alternate")
                && entry.link.is_empty()
            {
                let href = href.trim();
                if !href.is_empty() {
                    entry.link = href.to_owned();
                }
            }
        }
    } else if local.eq_ignore_ascii_case(b"enclosure") {
        if let Some(url) = attribute_value(start, b"url", decoder)? {
            let length = attribute_value(start, b"length", decoder)?;
            set_enclosure(entry, url, length);
        }
    }
    Ok(())
}

fn commit_capture(entry: &mut RssEntry, field: EntryField, text: &str) {
    let value = text.trim();
    if value.is_empty() {
        return;
    }
    match field {
        EntryField::Title => {
            if entry.title.is_empty() {
                entry.title = value.to_owned();
            }
        }
        EntryField::Link => {
            if entry.link.is_empty() {
                entry.link = value.to_owned();
            }
        }
        EntryField::Guid => {
            if entry.guid.is_empty() {
                entry.guid = value.to_owned();
            }
        }
    }
}

fn tag_matches_field(local: &[u8], field: EntryField) -> bool {
    match field {
        EntryField::Title => local.eq_ignore_ascii_case(b"title"),
        EntryField::Link => local.eq_ignore_ascii_case(b"link"),
        EntryField::Guid => {
            local.eq_ignore_ascii_case(b"guid") || local.eq_ignore_ascii_case(b"id")
        }
    }
}

/// 解析 RSS 2.0 / Atom 最小子集为搜索结果。
fn parse_rss_results(
    data: &[u8],
    source: &str,
    max_results: usize,
) -> Result<Vec<SearchResult>, SearchError> {
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut depth: usize = 0;
    let mut root_checked = false;
    let mut in_entry = false;
    let mut entry_depth: usize = 0;
    let mut entry = RssEntry::default();
    let mut capture: Option<(EntryField, usize)> = None;
    let mut text_buffer = String::new();
    let mut results = Vec::new();

    loop {
        let event = reader.read_event_into(&mut buffer).map_err(|err| {
            SearchError::Parse(format!("RSS/Atom XML parse error: {err}"))
        })?;
        match event {
            Event::Start(start) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(SearchError::Parse(format!(
                        "RSS/Atom XML nesting exceeds {MAX_XML_DEPTH} levels"
                    )));
                }
                let local = local_name_bytes(&start.name());
                if depth == 1 && !root_checked {
                    root_checked = true;
                    if !is_feed_root(local) {
                        return Err(SearchError::Parse(format!(
                            "unsupported XML root element: {}",
                            String::from_utf8_lossy(local)
                        )));
                    }
                }
                if is_item_tag(local) && !in_entry {
                    in_entry = true;
                    entry_depth = depth;
                    entry = RssEntry::default();
                    capture = None;
                    text_buffer.clear();
                } else if in_entry && depth == entry_depth + 1 {
                    let decoder = reader.decoder();
                    handle_element_attributes(local, &start, decoder, &mut entry)?;
                    if local.eq_ignore_ascii_case(b"title") {
                        capture = Some((EntryField::Title, depth));
                        text_buffer.clear();
                    } else if local.eq_ignore_ascii_case(b"link") {
                        capture = Some((EntryField::Link, depth));
                        text_buffer.clear();
                    } else if local.eq_ignore_ascii_case(b"guid")
                        || local.eq_ignore_ascii_case(b"id")
                    {
                        capture = Some((EntryField::Guid, depth));
                        text_buffer.clear();
                    }
                }
            }
            Event::Empty(start) => {
                if depth + 1 > MAX_XML_DEPTH {
                    return Err(SearchError::Parse(format!(
                        "RSS/Atom XML nesting exceeds {MAX_XML_DEPTH} levels"
                    )));
                }
                let local = local_name_bytes(&start.name());
                if depth == 0 && !root_checked {
                    root_checked = true;
                    if !is_feed_root(local) {
                        return Err(SearchError::Parse(format!(
                            "unsupported XML root element: {}",
                            String::from_utf8_lossy(local)
                        )));
                    }
                } else if in_entry && depth == entry_depth {
                    let decoder = reader.decoder();
                    handle_element_attributes(local, &start, decoder, &mut entry)?;
                }
            }
            Event::Text(text) => {
                if capture.is_some() {
                    let decoded = text.unescape().map_err(|err| {
                        SearchError::Parse(format!("RSS/Atom XML text decode error: {err}"))
                    })?;
                    append_capped(&mut text_buffer, &decoded, MAX_FIELD_BYTES);
                }
            }
            Event::CData(text) => {
                if capture.is_some() {
                    let decoded = text.decode().map_err(|err| {
                        SearchError::Parse(format!("RSS/Atom CDATA decode error: {err}"))
                    })?;
                    append_capped(&mut text_buffer, &decoded, MAX_FIELD_BYTES);
                }
            }
            Event::End(end) => {
                let local = local_name_bytes(&end.name());
                if let Some((field, capture_depth)) = capture {
                    if depth == capture_depth && tag_matches_field(local, field) {
                        commit_capture(&mut entry, field, &text_buffer);
                        capture = None;
                        text_buffer.clear();
                    }
                }
                if in_entry && depth == entry_depth && is_item_tag(local) {
                    let finished = std::mem::take(&mut entry);
                    in_entry = false;
                    capture = None;
                    text_buffer.clear();
                    if let Some(result) = finished.finish(source) {
                        if results.len() < max_results {
                            results.push(result);
                        }
                        if results.len() >= max_results {
                            return Ok(results);
                        }
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => {
                if !root_checked {
                    return Err(SearchError::Parse("empty RSS/Atom XML document".to_owned()));
                }
                if depth != 0 || in_entry {
                    return Err(SearchError::Parse(
                        "unexpected end of RSS/Atom XML document (unclosed tags)".to_owned(),
                    ));
                }
                break;
            }
            _ => {}
        }
        buffer.clear();
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "rust_torrent_search_{label}_{}_{}_{}",
                std::process::id(),
                sequence,
                nanos
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, name: &str, content: impl AsRef<[u8]>) {
            std::fs::write(self.path.join(name), content).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    struct FakeServer {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl FakeServer {
        fn url(&self, path: &str) -> String {
            format!("{}{}", self.base_url, path)
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn spawn_raw_server(response: Vec<u8>, delay: Duration) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_clone = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let mut request = Vec::new();
            loop {
                match stream.read(&mut buffer).await {
                    Ok(0) => break,
                    Ok(read) => {
                        request.extend_from_slice(&buffer[..read]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                        if request.len() > 64 * 1024 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            if let Ok(mut guard) = requests_clone.lock() {
                guard.push(String::from_utf8_lossy(&request).into_owned());
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _ = stream.write_all(&response).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        });
        FakeServer {
            base_url: format!("http://{address}"),
            requests,
            handle,
        }
    }

    fn http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn http_response_without_length(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn standard_fields() -> FieldMappings {
        FieldMappings {
            title: Some("$.title".to_owned()),
            size: Some("$.size".to_owned()),
            seeders: Some("$.seeders".to_owned()),
            leechers: Some("$.leechers".to_owned()),
            magnet: Some("$.magnet".to_owned()),
            torrent_url: Some("$.download".to_owned()),
        }
    }

    fn json_plugin(name: &str, url_template: String, fields: FieldMappings) -> SearchPlugin {
        SearchPlugin {
            name: name.to_owned(),
            url: url_template,
            kind: PluginKind::Json,
            categories: vec!["all".to_owned()],
            fields,
        }
    }

    fn rss_plugin(name: &str, url_template: String) -> SearchPlugin {
        SearchPlugin {
            name: name.to_owned(),
            url: url_template,
            kind: PluginKind::Rss,
            categories: vec!["all".to_owned()],
            fields: FieldMappings::default(),
        }
    }

    fn rss_plugin_json(name: &str, url: &str) -> String {
        format!(
            r#"{{"name":"{name}","url":"{url}","kind":"rss","categories":["all","movies"]}}"#
        )
    }

    fn json_plugin_json(name: &str, url: &str) -> String {
        format!(
            r#"{{"name":"{name}","url":"{url}","kind":"json","categories":["all"],"fields":{{"title":"$.title","size":"$.size","seeders":"$.seeders","leechers":"$.leechers","magnet":"$.magnet","torrent_url":"$.download"}}}}"#
        )
    }

    #[test]
    fn plugins_are_loaded_and_validated() {
        let dir = TempDir::new("load");
        dir.write(
            "01-valid-rss.json",
            rss_plugin_json(
                "valid-rss",
                "http://127.0.0.1:8080/search?q={query}&c={category}",
            ),
        );
        dir.write(
            "02-valid-json.json",
            json_plugin_json("valid-json", "http://127.0.0.1:8080/search?q={query}"),
        );
        dir.write("README.txt", "ignored non-json file");
        dir.write("03-broken.json", "{ not json");
        dir.write(
            "04-missing-name.json",
            r#"{"url":"http://127.0.0.1:1/?q={query}","kind":"rss"}"#,
        );
        dir.write(
            "05-missing-url.json",
            r#"{"name":"no-url","kind":"rss"}"#,
        );
        dir.write(
            "06-missing-kind.json",
            r#"{"name":"no-kind","url":"http://127.0.0.1:1/?q={query}"}"#,
        );
        dir.write(
            "07-bad-scheme.json",
            rss_plugin_json("bad-scheme", "ftp://127.0.0.1/?q={query}"),
        );
        dir.write(
            "08-no-query-placeholder.json",
            rss_plugin_json("no-query", "http://127.0.0.1:1/search?q=x"),
        );
        dir.write(
            "09-duplicate-name.json",
            rss_plugin_json("valid-rss", "http://127.0.0.1:1/?q={query}"),
        );
        dir.write(
            "10-json-no-fields.json",
            r#"{"name":"no-fields","url":"http://127.0.0.1:1/?q={query}","kind":"json","categories":["all"]}"#,
        );
        dir.write(
            "11-json-no-title.json",
            r#"{"name":"no-title","url":"http://127.0.0.1:1/?q={query}","kind":"json","categories":["all"],"fields":{"size":"$.size"}}"#,
        );
        dir.write(
            "12-json-bad-path.json",
            r#"{"name":"bad-path","url":"http://127.0.0.1:1/?q={query}","kind":"json","categories":["all"],"fields":{"title":"$.a[bad]"}}"#,
        );
        let mut oversized = rss_plugin_json("too-big", "http://127.0.0.1:1/?q={query}");
        oversized.push_str(&" ".repeat(MAX_PLUGIN_FILE_BYTES));
        dir.write("13-too-big.json", oversized);
        let mut fields = String::from("{");
        for index in 0..(MAX_FIELD_MAPPINGS + 1) {
            if index > 0 {
                fields.push(',');
            }
            fields.push_str(&format!("\"k{index}\":\"$.k{index}\""));
        }
        fields.push('}');
        dir.write(
            "14-too-many-fields.json",
            format!(
                r#"{{"name":"too-many","url":"http://127.0.0.1:1/?q={{query}}","kind":"json","categories":["all"],"fields":{fields}}}"#
            ),
        );

        let report = SearchEngine::load_plugins_report(dir.path()).unwrap();
        let names: Vec<&str> = report
            .plugins
            .iter()
            .map(|plugin| plugin.name.as_str())
            .collect();
        assert_eq!(names, vec!["valid-rss", "valid-json"]);
        assert_eq!(report.plugins[0].kind, PluginKind::Rss);
        assert_eq!(report.plugins[0].categories, vec!["all", "movies"]);
        assert_eq!(report.plugins[1].kind, PluginKind::Json);
        assert_eq!(report.plugins[1].fields.title.as_deref(), Some("$.title"));
        assert_eq!(
            report.plugins[1].fields.torrent_url.as_deref(),
            Some("$.download")
        );

        let skipped = [
            "03-broken.json",
            "04-missing-name.json",
            "05-missing-url.json",
            "06-missing-kind.json",
            "07-bad-scheme.json",
            "08-no-query-placeholder.json",
            "09-duplicate-name.json",
            "10-json-no-fields.json",
            "11-json-no-title.json",
            "12-json-bad-path.json",
            "13-too-big.json",
            "14-too-many-fields.json",
        ];
        for name in skipped {
            assert!(
                report
                    .warnings
                    .iter()
                    .any(|warning| warning.contains(name)),
                "expected warning for {name}, got {:?}",
                report.warnings
            );
        }
        assert!(
            !report
                .warnings
                .iter()
                .any(|warning| warning.contains("README.txt")),
            "non-json files should be ignored: {:?}",
            report.warnings
        );

        let loaded = SearchEngine::load_plugins(dir.path()).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            load_plugins(dir.path()).unwrap().len(),
            2
        );

        let missing_dir = dir.path().join("does-not-exist");
        let missing_report = SearchEngine::load_plugins_report(&missing_dir).unwrap();
        assert!(missing_report.plugins.is_empty());
        assert_eq!(missing_report.warnings.len(), 1);
        assert!(SearchEngine::load_plugins(&missing_dir).unwrap().is_empty());
    }

    #[test]
    fn plugin_parser_accepts_minimal_rss_and_defaults_categories() {
        let plugin = SearchPlugin::from_json_str(
            r#"{"name":"minimal","url":"https://example.invalid/search?q={query}","kind":"rss"}"#,
        )
        .unwrap();
        assert_eq!(plugin.name, "minimal");
        assert_eq!(plugin.kind, PluginKind::Rss);
        assert_eq!(plugin.categories, vec!["all"]);
        assert_eq!(plugin.fields, FieldMappings::default());
        assert_eq!(plugin.info().url, plugin.url);

        assert!(matches!(
            SearchPlugin::from_json_str("[]"),
            Err(SearchError::InvalidPlugin(_))
        ));
        assert!(matches!(
            SearchPlugin::from_json_str(
                r#"{"name":"x","url":"http://127.0.0.1/?q={query}","kind":"html"}"#
            ),
            Err(SearchError::InvalidPlugin(_))
        ));
        assert!(matches!(
            SearchPlugin::from_json_str(
                r#"{"name":" ","url":"http://127.0.0.1/?q={query}","kind":"rss"}"#
            ),
            Err(SearchError::InvalidPlugin(_))
        ));
        assert!(matches!(
            SearchPlugin::from_json_str(
                r#"{"name":"x","url":"http://127.0.0.1/?q={query}","kind":"rss","categories":"all"}"#
            ),
            Err(SearchError::InvalidPlugin(_))
        ));
    }

    #[test]
    fn example_plugins_load_from_repo() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("search")
            .join("plugins");
        let report = SearchEngine::load_plugins_report(&dir).unwrap();
        assert!(report.warnings.is_empty(), "warnings: {:?}", report.warnings);
        let names: Vec<&str> = report
            .plugins
            .iter()
            .map(|plugin| plugin.name.as_str())
            .collect();
        assert_eq!(names, vec!["example-json", "example-rss"]);

        let json = report
            .plugins
            .iter()
            .find(|plugin| plugin.name == "example-json")
            .unwrap();
        assert_eq!(json.kind, PluginKind::Json);
        assert!(json.categories.iter().any(|category| category == "all"));
        assert_eq!(json.fields.title.as_deref(), Some("$.title"));
        assert_eq!(json.fields.torrent_url.as_deref(), Some("$.download"));
        assert_eq!(
            json.build_url("a b", Some("movies")),
            "http://127.0.0.1:8080/search?q=a%20b&c=movies"
        );

        let rss = report
            .plugins
            .iter()
            .find(|plugin| plugin.name == "example-rss")
            .unwrap();
        assert_eq!(rss.kind, PluginKind::Rss);
        assert!(rss.url.starts_with("http://127.0.0.1"));
        assert!(rss.url.contains("{query}"));
        assert_eq!(
            rss.build_url("a b", None),
            "http://127.0.0.1:8080/rss?q=a%20b&c="
        );
    }

    #[test]
    fn url_template_substitutes_percent_encoded_values() {
        let plugin = SearchPlugin {
            name: "enc".to_owned(),
            url: "http://127.0.0.1:8080/search?q={query}&c={category}".to_owned(),
            kind: PluginKind::Rss,
            categories: vec!["all".to_owned()],
            fields: FieldMappings::default(),
        };
        assert_eq!(
            plugin.build_url("a b&c=d/é%", Some("tv shows")),
            "http://127.0.0.1:8080/search?q=a%20b%26c%3Dd%2F%C3%A9%25&c=tv%20shows"
        );
        assert_eq!(
            plugin.build_url("x", None),
            "http://127.0.0.1:8080/search?q=x&c="
        );
        assert_eq!(
            plugin.build_url("x", Some("   ")),
            "http://127.0.0.1:8080/search?q=x&c="
        );
        // 查询值里的占位符字面量被编码，不会在第二次替换时被展开。
        assert_eq!(
            plugin.build_url("{category}", Some("all")),
            "http://127.0.0.1:8080/search?q=%7Bcategory%7D&c=all"
        );
        let without_category = SearchPlugin {
            url: "https://example.invalid/search?q={query}".to_owned(),
            ..plugin.clone()
        };
        assert_eq!(
            without_category.build_url("a b", Some("ignored")),
            "https://example.invalid/search?q=a%20b"
        );
    }

    #[test]
    fn json_path_parser_supports_documented_syntax() {
        assert_eq!(
            parse_json_path("$.title").unwrap(),
            vec![PathSegment::Key("title".to_owned())]
        );
        assert_eq!(
            parse_json_path("title").unwrap(),
            vec![PathSegment::Key("title".to_owned())]
        );
        assert_eq!(
            parse_json_path("$.a.b[0].c").unwrap(),
            vec![
                PathSegment::Key("a".to_owned()),
                PathSegment::Key("b".to_owned()),
                PathSegment::Index(0),
                PathSegment::Key("c".to_owned()),
            ]
        );
        assert_eq!(
            parse_json_path("$[1].x").unwrap(),
            vec![
                PathSegment::Index(1),
                PathSegment::Key("x".to_owned())
            ]
        );
        for bad in [
            "", "$", "$.", "a..b", "a[", "a[x]", "a[-1]", "a[0]b", "a['x']", "a]b",
        ] {
            assert!(
                parse_json_path(bad).is_err(),
                "expected parse error for {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn rss_plugin_parses_results() {
        let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><title>Feed</title>
<item>
  <title>Ubuntu ISO</title>
  <link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link>
  <enclosure url="http://127.0.0.1:9/ubuntu.torrent" length="123456" type="application/x-bittorrent"/>
</item>
<item>
  <title>Debian Netinst</title>
  <link>http://127.0.0.1:9/debian.torrent</link>
</item>
<item><link>http://127.0.0.1:9/no-title.torrent</link></item>
</channel></rss>"#;
        let server = spawn_raw_server(
            http_response("200 OK", "application/rss+xml", body),
            Duration::ZERO,
        )
        .await;
        let plugin = rss_plugin(
            "local-rss",
            format!("{}/rss?q={{query}}&c={{category}}", server.base_url),
        );
        let engine = SearchEngine::new(vec![plugin]);
        let results = engine
            .search("local-rss", "ubuntu 24.04 & x", Some("linux"))
            .await
            .unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].title, "Ubuntu ISO");
        assert_eq!(results[0].size, Some(123456));
        assert_eq!(
            results[0].magnet.as_deref(),
            Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(
            results[0].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/ubuntu.torrent")
        );
        assert_eq!(results[0].seeders, None);
        assert_eq!(results[0].leechers, None);
        assert_eq!(results[0].source, "local-rss");

        assert_eq!(results[1].title, "Debian Netinst");
        assert_eq!(
            results[1].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/debian.torrent")
        );
        assert_eq!(results[1].magnet, None);
        assert_eq!(results[1].size, None);

        assert_eq!(results[2].title, "http://127.0.0.1:9/no-title.torrent");
        assert_eq!(
            results[2].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/no-title.torrent")
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].starts_with("GET /rss?q=ubuntu%2024.04%20%26%20x&c=linux HTTP/1.1"),
            "request: {}",
            requests[0]
        );
    }

    #[test]
    fn rss_parser_handles_atom_and_rejects_malformed() {
        let atom = br#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom Feed</title>
  <entry>
    <title type="text">Atom &amp; Entry</title>
    <id>urn:uuid:1</id>
    <link rel="enclosure" href="http://127.0.0.1:9/atom.torrent" length="777"/>
    <link rel="alternate" href="magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd"/>
  </entry>
  <entry>
    <title><![CDATA[CDATA Title]]></title>
    <link href="http://127.0.0.1:9/plain.torrent"/>
  </entry>
</feed>"#;
        let results = parse_rss_results(atom, "atom", 1000).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Atom & Entry");
        assert_eq!(results[0].size, Some(777));
        assert_eq!(
            results[0].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/atom.torrent")
        );
        assert_eq!(
            results[0].magnet.as_deref(),
            Some("magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd")
        );
        assert_eq!(results[0].seeders, None);
        assert_eq!(results[1].title, "CDATA Title");
        assert_eq!(
            results[1].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/plain.torrent")
        );

        // 畸形/截断/非 feed 根/空文档均返回错误而非 panic。
        assert!(matches!(
            parse_rss_results(b"<rss><channel><item><title>x</title>", "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_rss_results(b"", "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_rss_results(b"<html><body>nope</body></html>", "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_rss_results(b"<rss><channel></rss></channel>", "s", 1000),
            Err(SearchError::Parse(_))
        ));
        let nested = format!(
            "<rss><channel>{}{}</channel></rss>",
            "<a>".repeat(40),
            "</a>".repeat(40)
        );
        assert!(matches!(
            parse_rss_results(nested.as_bytes(), "s", 1000),
            Err(SearchError::Parse(_))
        ));

        // 结果条数上限（max_results）。
        let mut many = String::from("<rss><channel>");
        for index in 0..5 {
            many.push_str(&format!(
                "<item><title>Item {index}</title><link>http://127.0.0.1/{index}.torrent</link></item>"
            ));
        }
        many.push_str("</channel></rss>");
        let capped = parse_rss_results(many.as_bytes(), "s", 2).unwrap();
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].source, "s");
    }

    #[tokio::test]
    async fn json_plugin_maps_fields() {
        let body = serde_json::json!({
            "results": [
                {
                    "title": "Movie 1",
                    "size": "1024",
                    "seeders": "12",
                    "leechers": 3,
                    "magnet": "magnet:?xt=urn:btih:1111111111111111111111111111111111111111",
                    "download": "http://127.0.0.1:9/movie.torrent"
                },
                {
                    "title": "Movie 2",
                    "size": 2048,
                    "seeders": -5,
                    "leechers": 999999999999u64,
                    "magnet": "",
                    "download": 123
                },
                {
                    "size": 100
                }
            ]
        })
        .to_string();
        let server = spawn_raw_server(
            http_response("200 OK", "application/json", body.as_bytes()),
            Duration::ZERO,
        )
        .await;
        let plugin = json_plugin(
            "local-json",
            format!("{}/search?q={{query}}&c={{category}}", server.base_url),
            standard_fields(),
        );
        let engine = SearchEngine::new(vec![plugin]);
        let results = engine
            .search("local-json", "matrix", Some("movies"))
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Movie 1");
        assert_eq!(results[0].size, Some(1024));
        assert_eq!(results[0].seeders, Some(12));
        assert_eq!(results[0].leechers, Some(3));
        assert_eq!(
            results[0].magnet.as_deref(),
            Some("magnet:?xt=urn:btih:1111111111111111111111111111111111111111")
        );
        assert_eq!(
            results[0].torrent_url.as_deref(),
            Some("http://127.0.0.1:9/movie.torrent")
        );
        assert_eq!(results[0].source, "local-json");

        assert_eq!(results[1].title, "Movie 2");
        assert_eq!(results[1].size, Some(2048));
        assert_eq!(results[1].seeders, None);
        assert_eq!(results[1].leechers, None);
        assert_eq!(results[1].magnet, None);
        assert_eq!(results[1].torrent_url, None);
        assert_eq!(results[1].source, "local-json");

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].starts_with("GET /search?q=matrix&c=movies HTTP/1.1"),
            "request: {}",
            requests[0]
        );
    }

    #[test]
    fn json_parser_supports_response_shapes_and_nested_paths() {
        let fields = FieldMappings {
            title: Some("$.meta.items[0].name".to_owned()),
            size: Some("a.b[1]".to_owned()),
            seeders: Some("$.seeds".to_owned()),
            leechers: Some("$.leech".to_owned()),
            magnet: Some("$.missing.path".to_owned()),
            torrent_url: Some("$[0].never".to_owned()),
        };
        let root = serde_json::json!([
            {
                "meta": { "items": [{ "name": "Nested" }] },
                "a": { "b": [10, 20] },
                "seeds": "7",
                "leech": 2.0,
                "never": ["x"]
            },
            { "meta": {} }
        ]);
        let results =
            parse_json_results(root.to_string().as_bytes(), &fields, "src", 1000).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Nested");
        assert_eq!(results[0].size, Some(20));
        assert_eq!(results[0].seeders, Some(7));
        assert_eq!(results[0].leechers, Some(2));
        assert_eq!(results[0].magnet, None);
        assert_eq!(results[0].torrent_url, None);
        assert_eq!(results[0].source, "src");

        // 对象形态 {"results": [...]} 与结果截断。
        let many = serde_json::json!({
            "results": (0..5).map(|index| serde_json::json!({"title": format!("T{index}")})).collect::<Vec<_>>()
        });
        let fields = FieldMappings {
            title: Some("title".to_owned()),
            ..FieldMappings::default()
        };
        let capped =
            parse_json_results(many.to_string().as_bytes(), &fields, "s", 3).unwrap();
        assert_eq!(capped.len(), 3);
        assert_eq!(capped[2].title, "T2");

        // 错误形态。
        assert!(matches!(
            parse_json_results(b"not json", &fields, "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_json_results(br#"{"items":[]}"#, &fields, "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_json_results(br#"{"results":"nope"}"#, &fields, "s", 1000),
            Err(SearchError::Parse(_))
        ));
        assert!(matches!(
            parse_json_results(b"\"scalar\"", &fields, "s", 1000),
            Err(SearchError::Parse(_))
        ));
        let deep = format!("{}1{}", "[".repeat(40), "]".repeat(40));
        assert!(matches!(
            parse_json_results(deep.as_bytes(), &fields, "s", 1000),
            Err(SearchError::Parse(_))
        ));

        // 缺 title 映射的字段配置直接报错（不 panic）。
        let no_title = FieldMappings::default();
        assert!(matches!(
            parse_json_results(b"[]", &no_title, "s", 1000),
            Err(SearchError::Parse(_))
        ));
    }

    #[tokio::test]
    async fn search_timeout_and_oversize_are_errors() {
        // 超时：服务端延迟 5 s，引擎超时 150 ms。
        let timeout_server = spawn_raw_server(
            http_response("200 OK", "application/json", b"{\"results\":[]}"),
            Duration::from_secs(5),
        )
        .await;
        let plugin = json_plugin(
            "timeout",
            format!("{}/?q={{query}}", timeout_server.base_url),
            standard_fields(),
        );
        let engine = SearchEngine::with_limits(
            vec![plugin],
            Duration::from_millis(150),
            MAX_RESPONSE_BYTES,
            MAX_RESULTS,
        );
        let result = engine.search("timeout", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::Timeout(_))),
            "unexpected result: {result:?}"
        );

        // 超大响应（Content-Length 预检 + 流式读取两路径），使用注入的小上限保持测试快速。
        let big_body = vec![b'a'; 4096];
        let header_server = spawn_raw_server(
            http_response("200 OK", "application/json", &big_body),
            Duration::ZERO,
        )
        .await;
        let header_plugin = json_plugin(
            "oversize-header",
            format!("{}/?q={{query}}", header_server.base_url),
            standard_fields(),
        );
        let header_engine = SearchEngine::with_limits(
            vec![header_plugin],
            Duration::from_secs(5),
            512,
            MAX_RESULTS,
        );
        let result = header_engine.search("oversize-header", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::ResponseTooLarge(512))),
            "unexpected result: {result:?}"
        );

        let stream_server = spawn_raw_server(
            http_response_without_length("200 OK", "application/json", &big_body),
            Duration::ZERO,
        )
        .await;
        let stream_plugin = json_plugin(
            "oversize-stream",
            format!("{}/?q={{query}}", stream_server.base_url),
            standard_fields(),
        );
        let stream_engine = SearchEngine::with_limits(
            vec![stream_plugin],
            Duration::from_secs(5),
            512,
            MAX_RESULTS,
        );
        let result = stream_engine.search("oversize-stream", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::ResponseTooLarge(512))),
            "unexpected result: {result:?}"
        );

        // 生产默认上限确为 8 MiB：仅发送超过上限的 Content-Length 头部即可触发错误。
        assert_eq!(MAX_RESPONSE_BYTES, 8 * 1024 * 1024);
        let huge_header = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 8388609\r\nConnection: close\r\n\r\n".to_vec();
        let production_server = spawn_raw_server(huge_header, Duration::ZERO).await;
        let production_plugin = json_plugin(
            "oversize-production",
            format!("{}/?q={{query}}", production_server.base_url),
            standard_fields(),
        );
        let production_engine = SearchEngine::new(vec![production_plugin]);
        let result = production_engine.search("oversize-production", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::ResponseTooLarge(MAX_RESPONSE_BYTES))),
            "unexpected result: {result:?}"
        );

        // 非 2xx、畸形响应与未知插件。
        let error_server = spawn_raw_server(
            http_response("500 Internal Server Error", "text/plain", b"boom"),
            Duration::ZERO,
        )
        .await;
        let error_plugin = json_plugin(
            "status-error",
            format!("{}/?q={{query}}", error_server.base_url),
            standard_fields(),
        );
        let error_engine = SearchEngine::new(vec![error_plugin]);
        let result = error_engine.search("status-error", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::HttpStatus { status: 500, .. })),
            "unexpected result: {result:?}"
        );

        let malformed_server = spawn_raw_server(
            http_response("200 OK", "application/json", b"not json"),
            Duration::ZERO,
        )
        .await;
        let malformed_plugin = json_plugin(
            "malformed",
            format!("{}/?q={{query}}", malformed_server.base_url),
            standard_fields(),
        );
        let malformed_engine = SearchEngine::new(vec![malformed_plugin]);
        let result = malformed_engine.search("malformed", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::Parse(_))),
            "unexpected result: {result:?}"
        );

        let empty_engine = SearchEngine::new(Vec::new());
        let result = empty_engine.search("missing", "q", None).await;
        assert!(
            matches!(result, Err(SearchError::PluginNotFound(_))),
            "unexpected result: {result:?}"
        );
    }

    #[tokio::test]
    async fn search_all_runs_multiple_plugins() {
        let server_a = spawn_raw_server(
            http_response(
                "200 OK",
                "application/json",
                br#"{"results":[{"title":"From A"}]}"#,
            ),
            Duration::ZERO,
        )
        .await;
        let server_b = spawn_raw_server(
            http_response(
                "200 OK",
                "application/json",
                br#"{"results":[{"title":"From B"}]}"#,
            ),
            Duration::ZERO,
        )
        .await;
        let fields = FieldMappings {
            title: Some("$.title".to_owned()),
            ..FieldMappings::default()
        };
        let plugin_a = json_plugin(
            "plugin-a",
            format!("{}/?q={{query}}", server_a.base_url),
            fields.clone(),
        );
        let plugin_b = json_plugin(
            "plugin-b",
            format!("{}/?q={{query}}", server_b.base_url),
            fields,
        );
        let engine = SearchEngine::new(vec![plugin_a, plugin_b]);
        let outcomes = engine.search_all("q", Some("all")).await;
        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[0].0, "plugin-a");
        assert_eq!(outcomes[1].0, "plugin-b");
        let first = outcomes[0].1.as_ref().unwrap();
        let second = outcomes[1].1.as_ref().unwrap();
        assert_eq!(first[0].title, "From A");
        assert_eq!(second[0].title, "From B");
        assert_eq!(engine.plugin_infos().len(), 2);
        assert_eq!(engine.plugins().len(), 2);
    }
}
