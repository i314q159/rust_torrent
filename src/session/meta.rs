#![allow(dead_code)]
//! M6 任务元数据：类别、标签与自动管理规则（模块侧实现）。
//!
//! 本模块只提供同步的数据模型、校验/规范化函数与规则匹配逻辑，不依赖
//! `Session`、`SessionError` 或任何 UI 类型；后续集成波在 `Session` 中调用这
//! 些函数并把 [`MetaError`] 映射为 `SessionError::InvalidOptions`。
//!
//! # 规范化与限制（与计划 Task 1 / Task 2 对齐）
//!
//! - 标签：单项 UTF-8 字节长度 ≤ [`MAX_TAG_BYTES`]（64），去重后数量 ≤
//!   [`MAX_TAGS`]（32），禁止空/纯空白与任何控制字符（`char::is_control`）。
//!   [`normalize_tags`] 的去重与排序使用 `BTreeSet`，即按 UTF-8 字节序（等价
//!   Unicode 码点升序）排序；数量上限按去重后的标签数计算。
//! - 类别：非空、非纯空白，UTF-8 字节长度 ≤ [`MAX_CATEGORY_BYTES`]（64），
//!   禁止控制字符。全局类别列表去重后的数量 ≤ [`MAX_CATEGORIES`]（64，
//!   本模块自定的合理上限并在此文档说明）；[`normalize_category`] /
//!   [`normalize_categories`] 会去除首尾空白后去重排序。
//! - 自动管理规则：字段顺序与命名严格遵循 M6 计划 Task 2 Interfaces。
//!   `match_tracker`、`match_name` 为不区分大小写的子串匹配；`match_save_path`
//!   为路径前缀匹配（Windows 下忽略 `/` 与 `\` 差异并忽略大小写，其他平台
//!   按字节前缀比较）；`match_name_regex` 为避免新增 `regex` 依赖，实现为
//!   `*`/`?` 通配符（不区分大小写），**不支持完整正则语法**（`.`、`[...]`、
//!   `+` 等均按字面字符处理，也不支持转义）。
//! - 所有非空匹配条件之间为逻辑 AND；条件字段为 `Some("")` 时等价于未设置。
//!   已禁用的规则（`enabled == false`）永不匹配。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 单个标签的 UTF-8 字节长度上限（64 字节）。
pub const MAX_TAG_BYTES: usize = 64;
/// 单个任务的标签数量上限（去重后最多 32 个）。
pub const MAX_TAGS: usize = 32;
/// 单个类别名的 UTF-8 字节长度上限（64 字节）。
pub const MAX_CATEGORY_BYTES: usize = 64;
/// 全局类别列表的数量上限（去重后最多 64 个）。
pub const MAX_CATEGORIES: usize = 64;
/// 自动管理规则名称的 UTF-8 字节长度上限。
pub const MAX_RULE_NAME_BYTES: usize = 256;
/// 规则条件字段（tracker/路径/名称关键字）的 UTF-8 字节长度上限。
pub const MAX_RULE_MATCH_BYTES: usize = 2048;
/// 规则名称通配符（`match_name_regex`）的 UTF-8 字节长度上限。
pub const MAX_RULE_PATTERN_BYTES: usize = 512;

/// 类别/标签/自动管理规则校验错误。
///
/// 集成波只需将任意 [`MetaError`] 映射为 `SessionError::InvalidOptions`，
/// 不要求区分具体变体。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    #[error("invalid category: {reason}")]
    InvalidCategory { reason: String },
    #[error("invalid tag: {reason}")]
    InvalidTag { reason: String },
    #[error("too many tags: at most {max} allowed, got {actual}")]
    TooManyTags { max: usize, actual: usize },
    #[error("too many categories: at most {max} allowed, got {actual}")]
    TooManyCategories { max: usize, actual: usize },
    #[error("invalid auto rule: {reason}")]
    InvalidRule { reason: String },
}

fn category_error(reason: impl Into<String>) -> MetaError {
    MetaError::InvalidCategory {
        reason: reason.into(),
    }
}

fn tag_error(reason: impl Into<String>) -> MetaError {
    MetaError::InvalidTag {
        reason: reason.into(),
    }
}

fn rule_error(reason: impl Into<String>) -> MetaError {
    MetaError::InvalidRule {
        reason: reason.into(),
    }
}

/// 是否包含控制字符（C0、DEL、C1）。
fn contains_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// 校验单个类别名。
///
/// 要求：非空且非纯空白、UTF-8 字节长度 ≤ [`MAX_CATEGORY_BYTES`]、不含控制字符。
/// 本函数不修改输入（首尾空白由 [`normalize_category`] 去除）。
pub fn validate_category(category: &str) -> Result<(), MetaError> {
    if category.trim().is_empty() {
        return Err(category_error("category must not be empty"));
    }
    if category.len() > MAX_CATEGORY_BYTES {
        return Err(category_error(format!(
            "category must be at most {MAX_CATEGORY_BYTES} bytes, got {}",
            category.len()
        )));
    }
    if contains_control(category) {
        return Err(category_error("category must not contain control characters"));
    }
    Ok(())
}

/// 校验类别并返回去除首尾空白后的拥有型类别名。
///
/// 先按原始字符串调用 [`validate_category`]（因此原始输入中的控制字符与长度
/// 违规不会被空白裁剪掩盖），再返回 `trim()` 后的结果。
pub fn normalize_category(category: &str) -> Result<String, MetaError> {
    validate_category(category)?;
    Ok(category.trim().to_owned())
}

/// 校验全局类别列表。
///
/// 每个类别都按 [`validate_category`] 校验；数量上限 [`MAX_CATEGORIES`] 按
/// 去除首尾空白后的去重类别数计算（重复项先折叠再计数）。
pub fn validate_categories(categories: &[String]) -> Result<(), MetaError> {
    for category in categories {
        validate_category(category)?;
    }
    let unique = categories
        .iter()
        .map(|category| category.trim())
        .collect::<BTreeSet<_>>()
        .len();
    if unique > MAX_CATEGORIES {
        return Err(MetaError::TooManyCategories {
            max: MAX_CATEGORIES,
            actual: unique,
        });
    }
    Ok(())
}

/// 校验并规范化全局类别列表：每个名称去首尾空白、去重，并按 UTF-8 字节序排序。
///
/// 去重后的数量上限为 [`MAX_CATEGORIES`]。
pub fn normalize_categories(categories: &[String]) -> Result<Vec<String>, MetaError> {
    let mut normalized = BTreeSet::new();
    for category in categories {
        validate_category(category)?;
        normalized.insert(category.trim().to_owned());
    }
    if normalized.len() > MAX_CATEGORIES {
        return Err(MetaError::TooManyCategories {
            max: MAX_CATEGORIES,
            actual: normalized.len(),
        });
    }
    Ok(normalized.into_iter().collect())
}

/// 校验单个标签。
///
/// 要求：非空且非纯空白、UTF-8 字节长度 ≤ [`MAX_TAG_BYTES`]、不含控制字符。
/// 本函数不修改输入。
pub fn validate_tag(tag: &str) -> Result<(), MetaError> {
    if tag.trim().is_empty() {
        return Err(tag_error("tag must not be empty"));
    }
    if tag.len() > MAX_TAG_BYTES {
        return Err(tag_error(format!(
            "tag must be at most {MAX_TAG_BYTES} bytes, got {}",
            tag.len()
        )));
    }
    if contains_control(tag) {
        return Err(tag_error("tag must not contain control characters"));
    }
    Ok(())
}

/// 校验标签列表。
///
/// 每个标签按 [`validate_tag`] 校验；数量上限 [`MAX_TAGS`] 按去重后的标签数
/// 计算（重复标签先折叠再计数）。
pub fn validate_tags(tags: &[String]) -> Result<(), MetaError> {
    for tag in tags {
        validate_tag(tag)?;
    }
    let unique = tags
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .len();
    if unique > MAX_TAGS {
        return Err(MetaError::TooManyTags {
            max: MAX_TAGS,
            actual: unique,
        });
    }
    Ok(())
}

/// 校验并规范化标签列表：去重并按 UTF-8 字节序（等价 Unicode 码点序）升序排序。
///
/// 去重后的数量上限为 [`MAX_TAGS`]。标签内容不做裁剪，原样保留。
pub fn normalize_tags(tags: &[String]) -> Result<Vec<String>, MetaError> {
    let mut normalized = BTreeSet::new();
    for tag in tags {
        validate_tag(tag)?;
        normalized.insert(tag.clone());
    }
    if normalized.len() > MAX_TAGS {
        return Err(MetaError::TooManyTags {
            max: MAX_TAGS,
            actual: normalized.len(),
        });
    }
    Ok(normalized.into_iter().collect())
}

/// 不区分大小写的子串匹配。
fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// 路径前缀匹配：`pattern` 是否为 `save_path` 的前缀。
///
/// Windows 下先把 `\` 归一化为 `/` 并忽略大小写（与文件系统语义一致）；
/// 其他平台按 `to_string_lossy()` 前缀比较。
fn path_prefix_matches(pattern: &str, save_path: &Path) -> bool {
    let path_text = save_path.to_string_lossy();
    if cfg!(windows) {
        let pattern_norm = pattern.replace('\\', "/").to_lowercase();
        let path_norm = path_text.replace('\\', "/").to_lowercase();
        path_norm.starts_with(&pattern_norm)
    } else {
        path_text.starts_with(pattern)
    }
}

/// `*`/`?` 通配符匹配（不区分大小写）。
///
/// - `*` 匹配任意长度（含 0）的字符序列；
/// - `?` 匹配任意单个字符；
/// - 其余字符（包括 `.`、`[`、`+` 等）按字面匹配，不支持转义与完整正则语法。
///
/// 空模式只匹配空字符串。本函数不会 panic，最坏时间复杂度为 `O(n * m)`。
pub fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let pattern_chars: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let text_chars: Vec<char> = text.chars().flat_map(|c| c.to_lowercase()).collect();

    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star: Option<usize> = None;
    let mut star_match_start = 0usize;

    while ti < text_chars.len() {
        if pi < pattern_chars.len()
            && (pattern_chars[pi] == '?' || pattern_chars[pi] == text_chars[ti])
        {
            pi += 1;
            ti += 1;
        } else if pi < pattern_chars.len() && pattern_chars[pi] == '*' {
            star = Some(pi);
            star_match_start = ti;
            pi += 1;
        } else if let Some(star_index) = star {
            // 回溯：让 `*` 多吞一个字符后重试。
            pi = star_index + 1;
            star_match_start += 1;
            ti = star_match_start;
        } else {
            return false;
        }
    }

    while pi < pattern_chars.len() && pattern_chars[pi] == '*' {
        pi += 1;
    }
    pi == pattern_chars.len()
}

/// 自动管理规则（字段严格按 M6 计划 Task 2 Interfaces）。
///
/// 规则在添加任务时按 `id` 升序应用第一条匹配项；所有字段均带
/// `#[serde(default)]`，以便旧版/精简的 `rules.json` 字段缺失时仍可读取。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRule {
    /// 规则唯一标识（持久化；冲突时按 `id` 升序取第一条匹配）。
    #[serde(default)]
    pub id: u64,
    /// 规则名称（校验时要求非空）。
    #[serde(default)]
    pub name: String,
    /// 是否启用；禁用的规则不参与匹配。
    #[serde(default)]
    pub enabled: bool,
    /// tracker 条件：不区分大小写的子串匹配；`None` 或 `Some("")` 表示不限制。
    #[serde(default)]
    pub match_tracker: Option<String>,
    /// 保存路径条件：路径前缀匹配；`None` 或 `Some("")` 表示不限制。
    #[serde(default)]
    pub match_save_path: Option<String>,
    /// 任务名称条件：不区分大小写的子串匹配；`None` 或 `Some("")` 表示不限制。
    #[serde(default)]
    pub match_name: Option<String>,
    /// 任务名称通配符条件（`*`/`?`，不区分大小写，不支持完整正则）；
    /// `None` 或 `Some("")` 表示不限制。
    #[serde(default)]
    pub match_name_regex: Option<String>,
    /// 命中后设置的类别。
    #[serde(default)]
    pub category: Option<String>,
    /// 命中后使用的保存路径（`Some` 时必须为绝对路径）。
    #[serde(default)]
    pub save_path: Option<PathBuf>,
    /// 命中后是否以暂停状态开始。
    #[serde(default)]
    pub start_paused: Option<bool>,
    /// 命中后追加到任务的标签列表（需通过标签校验）。
    #[serde(default)]
    pub add_tags: Vec<String>,
    /// 是否也参与「对现有任务重新应用」。
    #[serde(default)]
    pub apply_to_existing: bool,
}

/// 规则匹配上下文：待匹配任务的 tracker、保存路径与名称。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleContext<'a> {
    /// 任务的 tracker URL / 主机（缺失时不满足 tracker 条件）。
    pub tracker: Option<&'a str>,
    /// 任务当前的保存路径。
    pub save_path: &'a Path,
    /// 任务名称。
    pub name: &'a str,
}

impl<'a> RuleContext<'a> {
    /// 构造匹配上下文。
    pub fn new(tracker: Option<&'a str>, save_path: &'a Path, name: &'a str) -> Self {
        Self {
            tracker,
            save_path,
            name,
        }
    }
}

/// 把 `Some("")` 视为未设置条件。
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.is_empty())
}

impl AutoRule {
    /// 判断规则是否匹配给定上下文。
    ///
    /// - 已禁用的规则（`enabled == false`）返回 `false`。
    /// - 所有非空条件之间为 AND；`Some("")` 等价于未设置。
    /// - 全部条件为空（且已启用）时匹配任意上下文。
    /// - `match_tracker`：不区分大小写子串；上下文无 tracker 时不匹配。
    /// - `match_save_path`：路径前缀。
    /// - `match_name`：不区分大小写子串。
    /// - `match_name_regex`：`*`/`?` 通配符（不区分大小写，不支持完整正则）。
    pub fn matches(&self, ctx: &RuleContext<'_>) -> bool {
        if !self.enabled {
            return false;
        }

        if let Some(pattern) = non_empty(self.match_tracker.as_deref()) {
            let Some(tracker) = ctx.tracker else {
                return false;
            };
            if !contains_ignore_case(tracker, pattern) {
                return false;
            }
        }

        if let Some(pattern) = non_empty(self.match_save_path.as_deref()) {
            if !path_prefix_matches(pattern, ctx.save_path) {
                return false;
            }
        }

        if let Some(pattern) = non_empty(self.match_name.as_deref()) {
            if !contains_ignore_case(ctx.name, pattern) {
                return false;
            }
        }

        if let Some(pattern) = non_empty(self.match_name_regex.as_deref()) {
            if !wildcard_matches(pattern, ctx.name) {
                return false;
            }
        }

        true
    }

    /// 校验规则合法性。
    ///
    /// - `name`：非空且非纯空白，UTF-8 字节长度 ≤ [`MAX_RULE_NAME_BYTES`]，
    ///   不含控制字符；
    /// - `category`：若为 `Some`，按类别规则校验；
    /// - `add_tags`：按标签规则校验（含数量上限）；
    /// - `save_path`：若为 `Some`，必须为绝对路径且不含控制字符；
    /// - 条件字段（`match_tracker` / `match_save_path` / `match_name`）：非空时
    ///   长度 ≤ [`MAX_RULE_MATCH_BYTES`] 且不含控制字符；
    /// - `match_name_regex`：非空时长度 ≤ [`MAX_RULE_PATTERN_BYTES`] 且不含控制
    ///   字符（语法仅为 `*`/`?` 通配符，无其他非法形式）。
    ///
    /// `Some("")` 的条件字符串视为未设置并允许通过。
    pub fn validate(&self) -> Result<(), MetaError> {
        if self.name.trim().is_empty() {
            return Err(rule_error("rule name must not be empty"));
        }
        if self.name.len() > MAX_RULE_NAME_BYTES {
            return Err(rule_error(format!(
                "rule name must be at most {MAX_RULE_NAME_BYTES} bytes, got {}",
                self.name.len()
            )));
        }
        if contains_control(&self.name) {
            return Err(rule_error("rule name must not contain control characters"));
        }

        if let Some(category) = &self.category {
            validate_category(category)?;
        }

        validate_tags(&self.add_tags)?;

        if let Some(save_path) = &self.save_path {
            if !save_path.is_absolute() {
                return Err(rule_error(format!(
                    "save_path must be an absolute path, got {}",
                    save_path.display()
                )));
            }
            if save_path.to_string_lossy().chars().any(char::is_control) {
                return Err(rule_error("save_path must not contain control characters"));
            }
        }

        validate_rule_condition(&self.match_tracker, "match_tracker", MAX_RULE_MATCH_BYTES)?;
        validate_rule_condition(&self.match_save_path, "match_save_path", MAX_RULE_MATCH_BYTES)?;
        validate_rule_condition(&self.match_name, "match_name", MAX_RULE_MATCH_BYTES)?;
        validate_rule_condition(
            &self.match_name_regex,
            "match_name_regex",
            MAX_RULE_PATTERN_BYTES,
        )?;

        Ok(())
    }
}

fn validate_rule_condition(
    value: &Option<String>,
    field: &str,
    max_bytes: usize,
) -> Result<(), MetaError> {
    let Some(text) = value else {
        return Ok(());
    };
    if text.is_empty() {
        // 空字符串条件等价于未设置。
        return Ok(());
    }
    if text.len() > max_bytes {
        return Err(rule_error(format!(
            "{field} must be at most {max_bytes} bytes, got {}",
            text.len()
        )));
    }
    if contains_control(text) {
        return Err(rule_error(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

/// 计算下一个可用的规则 id：现有最大 `id` 加一；空列表返回 1。
///
/// 若已有 `id == u64::MAX`，使用饱和加法返回 `u64::MAX`（不 panic）。
pub fn next_rule_id(rules: &[AutoRule]) -> u64 {
    rules
        .iter()
        .map(|rule| rule.id)
        .max()
        .map_or(1, |max_id| max_id.saturating_add(1))
}

/// 按计划语义选出第一条匹配规则：忽略未启用规则，在所有匹配规则中取 `id`
/// 最小者（`id` 相同时取列表中靠前者）。
pub fn first_matching_rule<'a>(
    rules: &'a [AutoRule],
    ctx: &RuleContext<'_>,
) -> Option<&'a AutoRule> {
    rules
        .iter()
        .filter(|rule| rule.matches(ctx))
        .min_by_key(|rule| rule.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_rule() -> AutoRule {
        AutoRule {
            id: 1,
            name: "rule".to_owned(),
            enabled: true,
            ..AutoRule::default()
        }
    }

    fn tag_list(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn tags_are_deduped_and_sorted() {
        let tags = tag_list(&["zeta", "alpha", "beta", "alpha", "zeta"]);
        let normalized = normalize_tags(&tags).expect("valid tags");
        assert_eq!(normalized, tag_list(&["alpha", "beta", "zeta"]));

        // 中文/混合字符按 UTF-8 码点序排序且保留原字节。
        let mixed = tag_list(&["中文", "abc", "中文", "电影"]);
        let normalized = normalize_tags(&mixed).expect("valid tags");
        assert_eq!(normalized, tag_list(&["abc", "中文", "电影"]));

        assert_eq!(normalize_tags(&[]).expect("empty tags"), Vec::<String>::new());
    }

    #[test]
    fn tag_length_boundary_is_measured_in_utf8_bytes() {
        let max_ascii = "a".repeat(MAX_TAG_BYTES);
        assert!(validate_tag(&max_ascii).is_ok());

        let too_long = "a".repeat(MAX_TAG_BYTES + 1);
        assert!(matches!(
            validate_tag(&too_long),
            Err(MetaError::InvalidTag { .. })
        ));

        // 21 个中文字符 = 63 字节（合法）；22 个 = 66 字节（超限）。
        let max_cjk = "中".repeat(MAX_TAG_BYTES / 3);
        assert_eq!(max_cjk.len(), 63);
        assert!(validate_tag(&max_cjk).is_ok());

        let too_long_cjk = "中".repeat(MAX_TAG_BYTES / 3 + 1);
        assert_eq!(too_long_cjk.len(), 66);
        assert!(matches!(
            validate_tag(&too_long_cjk),
            Err(MetaError::InvalidTag { .. })
        ));
        assert!(normalize_tags(&[too_long_cjk]).is_err());
    }

    #[test]
    fn tag_count_boundary_and_duplicates() {
        let max_tags: Vec<String> = (0..MAX_TAGS).map(|i| format!("tag-{i:02}")).collect();
        assert_eq!(
            normalize_tags(&max_tags).expect("32 tags ok").len(),
            MAX_TAGS
        );
        assert!(validate_tags(&max_tags).is_ok());

        let mut too_many = max_tags.clone();
        too_many.push("tag-99".to_owned());
        assert!(matches!(
            normalize_tags(&too_many),
            Err(MetaError::TooManyTags {
                max: MAX_TAGS,
                actual: 33
            })
        ));
        assert!(matches!(
            validate_tags(&too_many),
            Err(MetaError::TooManyTags { .. })
        ));

        // 重复标签折叠后不超过上限，因此合法。
        let mut duplicated = max_tags.clone();
        duplicated.push("tag-00".to_owned());
        duplicated.push("tag-00".to_owned());
        assert_eq!(
            normalize_tags(&duplicated).expect("deduped count ok").len(),
            MAX_TAGS
        );
        assert!(validate_tags(&duplicated).is_ok());
    }

    #[test]
    fn invalid_tags_are_rejected() {
        for bad in ["", "   ", "bad\ntag", "bad\rtag", "bad\0tag", "bad\t", "bad\u{7f}tag"] {
            assert!(
                matches!(validate_tag(bad), Err(MetaError::InvalidTag { .. })),
                "expected {bad:?} to be rejected"
            );
        }
        let tags = tag_list(&["ok", "bad\t"]);
        assert!(normalize_tags(&tags).is_err());
        assert!(validate_tags(&tags).is_err());
    }

    #[test]
    fn categories_are_validated_and_normalized() {
        assert!(validate_category("Movies").is_ok());
        assert!(validate_category("  Movies  ").is_ok());
        assert_eq!(
            normalize_category("  Movies  ").expect("valid category"),
            "Movies"
        );

        assert!(matches!(
            normalize_category(""),
            Err(MetaError::InvalidCategory { .. })
        ));
        assert!(matches!(
            normalize_category("   "),
            Err(MetaError::InvalidCategory { .. })
        ));

        let max = "x".repeat(MAX_CATEGORY_BYTES);
        assert!(validate_category(&max).is_ok());
        let too_long = "x".repeat(MAX_CATEGORY_BYTES + 1);
        assert!(matches!(
            validate_category(&too_long),
            Err(MetaError::InvalidCategory { .. })
        ));
        // 控制字符不会被 trim 掩盖。
        assert!(normalize_category(" Movies\n").is_err());
        assert!(validate_category("bad\u{7f}category").is_err());
    }

    #[test]
    fn category_list_is_validated_and_normalized() {
        let categories = tag_list(&[" TV ", "Movies", "TV", "Movies"]);
        assert!(validate_categories(&categories).is_ok());
        assert_eq!(
            normalize_categories(&categories).expect("valid categories"),
            tag_list(&["Movies", "TV"])
        );

        let too_many: Vec<String> = (0..=MAX_CATEGORIES).map(|i| format!("c{i:02}")).collect();
        assert!(matches!(
            validate_categories(&too_many),
            Err(MetaError::TooManyCategories { .. })
        ));
        assert!(normalize_categories(&too_many).is_err());

        let invalid = tag_list(&["ok", ""]);
        assert!(validate_categories(&invalid).is_err());
        assert!(normalize_categories(&invalid).is_err());

        // 去重后不超过上限即合法。
        let mut duplicated: Vec<String> = (0..MAX_CATEGORIES)
            .map(|i| format!("c{i:02}"))
            .collect();
        duplicated.push("c00".to_owned());
        assert!(validate_categories(&duplicated).is_ok());
        assert_eq!(
            normalize_categories(&duplicated)
                .expect("deduped count ok")
                .len(),
            MAX_CATEGORIES
        );
    }

    #[test]
    fn rule_matches_by_tracker_case_insensitive_substring() {
        let mut rule = base_rule();
        rule.match_tracker = Some("Example.COM".to_owned());

        let matching = RuleContext::new(
            Some("http://tracker.example.com:6969/announce"),
            Path::new("/downloads"),
            "Ubuntu ISO",
        );
        assert!(rule.matches(&matching));

        let other = RuleContext::new(
            Some("https://other.invalid/announce"),
            Path::new("/downloads"),
            "Ubuntu ISO",
        );
        assert!(!rule.matches(&other));

        let missing = RuleContext::new(None, Path::new("/downloads"), "Ubuntu ISO");
        assert!(!rule.matches(&missing));

        // 空条件视为未设置。
        rule.match_tracker = Some(String::new());
        assert!(rule.matches(&missing));
    }

    #[test]
    fn rule_matches_by_save_path_prefix() {
        let root = std::env::temp_dir().join("rust_torrent_meta_test_downloads");
        let nested = root.join("movies").join("action");
        let other = std::env::temp_dir().join("rust_torrent_meta_test_other");

        let mut rule = base_rule();
        rule.match_save_path = Some(root.to_string_lossy().into_owned());

        assert!(rule.matches(&RuleContext::new(None, &nested, "film")));
        assert!(rule.matches(&RuleContext::new(None, &root, "film")));
        assert!(!rule.matches(&RuleContext::new(None, &other, "film")));
    }

    #[test]
    fn rule_matches_by_name_case_insensitive_substring() {
        let mut rule = base_rule();
        rule.match_name = Some("UBUNTU".to_owned());

        assert!(rule.matches(&RuleContext::new(
            None,
            Path::new("/downloads"),
            "Ubuntu 24.04 LTS amd64"
        )));
        assert!(!rule.matches(&RuleContext::new(
            None,
            Path::new("/downloads"),
            "Fedora Workstation"
        )));
    }

    #[test]
    fn wildcard_matching_supports_star_and_question() {
        assert!(wildcard_matches("*.iso", "Ubuntu.iso"));
        assert!(wildcard_matches("*.iso", "UBUNTU.ISO"));
        assert!(wildcard_matches("ubuntu-??.04*.iso", "Ubuntu-24.04-desktop.iso"));
        assert!(!wildcard_matches("ubuntu-??.iso", "ubuntu-24.04.iso"));
        assert!(wildcard_matches("*s01e?*", "Show.S01E1.mkv"));
        assert!(wildcard_matches("*", "anything"));
        assert!(wildcard_matches("*", ""));
        assert!(wildcard_matches("a*b*c", "axxxbyycc"));
        assert!(!wildcard_matches("a*b*c", "axxxbyy"));
        assert!(wildcard_matches("a*a*a", "aaaa"));
        assert!(!wildcard_matches("a*a*a", "aa"));
        assert!(wildcard_matches("", ""));
        assert!(!wildcard_matches("", "x"));

        // 非通配符的元字符按字面处理，不支持完整正则。
        assert!(wildcard_matches("a.b", "a.b"));
        assert!(!wildcard_matches("a.b", "axb"));
        assert!(wildcard_matches("[abc]", "[ABC]"));
        assert!(!wildcard_matches("[abc]", "a"));
    }

    #[test]
    fn rule_matches_wildcard_name_condition() {
        let mut rule = base_rule();
        rule.match_name_regex = Some("ubuntu-??.04*.iso".to_owned());

        assert!(rule.matches(&RuleContext::new(
            None,
            Path::new("/downloads"),
            "UBUNTU-24.04-desktop.iso"
        )));
        assert!(!rule.matches(&RuleContext::new(
            None,
            Path::new("/downloads"),
            "ubuntu-24.04-desktop.mkv"
        )));
        assert!(!rule.matches(&RuleContext::new(
            None,
            Path::new("/downloads"),
            "ubuntu-2.04-desktop.iso"
        )));
    }

    #[test]
    fn rule_with_no_conditions_matches_everything_unless_disabled() {
        let mut rule = base_rule();
        assert!(rule.matches(&RuleContext::new(
            None,
            Path::new(""),
            ""
        )));
        assert!(rule.matches(&RuleContext::new(
            Some("http://tracker.invalid/announce"),
            Path::new("/downloads"),
            "some name"
        )));

        // Some("") 的各个条件同样等价于未设置。
        rule.match_tracker = Some(String::new());
        rule.match_save_path = Some(String::new());
        rule.match_name = Some(String::new());
        rule.match_name_regex = Some(String::new());
        assert!(rule.matches(&RuleContext::new(None, Path::new(""), "")));

        // 禁用的规则永不匹配。
        rule.enabled = false;
        assert!(!rule.matches(&RuleContext::new(None, Path::new(""), "")));
    }

    #[test]
    fn rule_conditions_are_combined_with_and() {
        let mut rule = base_rule();
        rule.match_tracker = Some("tracker.example".to_owned());
        rule.match_name = Some("ubuntu".to_owned());

        let all_match = RuleContext::new(
            Some("https://tracker.example/announce"),
            Path::new("/downloads"),
            "Ubuntu 24.04",
        );
        assert!(rule.matches(&all_match));

        let tracker_only = RuleContext::new(
            Some("https://tracker.example/announce"),
            Path::new("/downloads"),
            "Fedora 41",
        );
        assert!(!rule.matches(&tracker_only));

        let name_only = RuleContext::new(
            Some("https://other.invalid/announce"),
            Path::new("/downloads"),
            "Ubuntu 24.04",
        );
        assert!(!rule.matches(&name_only));

        let no_tracker = RuleContext::new(None, Path::new("/downloads"), "Ubuntu 24.04");
        assert!(!rule.matches(&no_tracker));
    }

    #[test]
    fn valid_rule_passes_validation() {
        let mut rule = base_rule();
        rule.category = Some("Movies".to_owned());
        rule.save_path = Some(std::env::temp_dir().join("downloads"));
        rule.add_tags = tag_list(&["linux", "iso", "linux"]);
        rule.match_tracker = Some("example.org".to_owned());
        rule.match_save_path = Some("/downloads".to_owned());
        rule.match_name = Some("ubuntu".to_owned());
        rule.match_name_regex = Some("*.iso".to_owned());
        assert!(rule.validate().is_ok());

        // Some("") 条件视为未设置，允许通过。
        rule.match_tracker = Some(String::new());
        rule.match_save_path = Some(String::new());
        rule.match_name = Some(String::new());
        rule.match_name_regex = Some(String::new());
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn rule_with_empty_name_is_rejected() {
        let mut rule = base_rule();
        rule.name = String::new();
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));

        rule.name = "   ".to_owned();
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));

        rule.name = "bad\nname".to_owned();
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));

        rule.name = "n".repeat(MAX_RULE_NAME_BYTES + 1);
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));
    }

    #[test]
    fn rule_with_relative_save_path_is_rejected() {
        let mut rule = base_rule();
        rule.save_path = Some(PathBuf::from("relative/downloads"));
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));

        rule.save_path = Some(PathBuf::new());
        assert!(rule.validate().is_err());

        rule.save_path = Some(PathBuf::from("C:relative"));
        #[cfg(not(windows))]
        {
            // 非 Windows 下 `C:relative` 也是相对路径。
            assert!(rule.validate().is_err());
        }
        #[cfg(windows)]
        {
            // Windows 下驱动器相对路径同样不是绝对路径。
            assert!(rule.validate().is_err());
        }

        rule.save_path = Some(std::env::temp_dir().join("downloads"));
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn rule_rejects_invalid_category_tags_conditions_and_wildcard() {
        let mut rule = base_rule();

        rule.category = Some(String::new());
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidCategory { .. })
        ));
        rule.category = Some("bad\ncategory".to_owned());
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidCategory { .. })
        ));
        rule.category = Some("Movies".to_owned());
        assert!(rule.validate().is_ok());
        rule.category = None;

        rule.add_tags = tag_list(&["ok", "bad\u{1}"]);
        assert!(matches!(rule.validate(), Err(MetaError::InvalidTag { .. })));
        rule.add_tags = (0..=MAX_TAGS).map(|i| format!("t{i}")).collect();
        assert!(matches!(
            rule.validate(),
            Err(MetaError::TooManyTags { .. })
        ));
        rule.add_tags.clear();

        rule.match_name_regex = Some("bad\npattern".to_owned());
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));
        rule.match_name_regex = Some("*".repeat(MAX_RULE_PATTERN_BYTES + 1));
        assert!(matches!(
            rule.validate(),
            Err(MetaError::InvalidRule { .. })
        ));
        rule.match_name_regex = Some("*.iso".to_owned());
        assert!(rule.validate().is_ok());
        rule.match_name_regex = None;

        rule.match_tracker = Some("x".repeat(MAX_RULE_MATCH_BYTES + 1));
        assert!(rule.validate().is_err());
        rule.match_tracker = Some("bad\u{7f}tracker".to_owned());
        assert!(rule.validate().is_err());
        rule.match_tracker = Some("tracker.example".to_owned());
        rule.match_save_path = Some("bad\npath".to_owned());
        assert!(rule.validate().is_err());
        rule.match_save_path = None;
        rule.match_name = Some("bad\u{0}name".to_owned());
        assert!(rule.validate().is_err());
        rule.match_name = Some("ubuntu".to_owned());
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn auto_rule_serde_roundtrip_and_defaults() {
        let rule = AutoRule {
            id: 42,
            name: "Anime".to_owned(),
            enabled: true,
            match_tracker: Some("tracker.example".to_owned()),
            match_save_path: Some("/downloads/anime".to_owned()),
            match_name: Some("anime".to_owned()),
            match_name_regex: Some("*[1080p]*".to_owned()),
            category: Some("Anime".to_owned()),
            save_path: Some(PathBuf::from("/downloads/anime")),
            start_paused: Some(true),
            add_tags: tag_list(&["1080p", "subs"]),
            apply_to_existing: true,
        };

        let json = serde_json::to_string(&rule).expect("serialize rule");
        let restored: AutoRule = serde_json::from_str(&json).expect("deserialize rule");
        assert_eq!(restored, rule);

        // 缺失字段依靠 #[serde(default)] 填充为默认值。
        let minimal: AutoRule =
            serde_json::from_str(r#"{"id": 7, "name": "minimal"}"#).expect("minimal rule");
        assert_eq!(minimal.id, 7);
        assert_eq!(minimal.name, "minimal");
        assert!(!minimal.enabled);
        assert_eq!(minimal.match_tracker, None);
        assert_eq!(minimal.match_save_path, None);
        assert_eq!(minimal.match_name, None);
        assert_eq!(minimal.match_name_regex, None);
        assert_eq!(minimal.category, None);
        assert_eq!(minimal.save_path, None);
        assert_eq!(minimal.start_paused, None);
        assert!(minimal.add_tags.is_empty());
        assert!(!minimal.apply_to_existing);
    }

    #[test]
    fn next_rule_id_and_first_matching_rule_prefer_lowest_id() {
        assert_eq!(next_rule_id(&[]), 1);

        let mut first = base_rule();
        first.id = 5;
        first.name = "first".to_owned();

        let mut second = base_rule();
        second.id = 2;
        second.name = "second".to_owned();

        let mut third = base_rule();
        third.id = 9;
        third.name = "third".to_owned();

        let rules = vec![first, second, third];
        assert_eq!(next_rule_id(&rules), 10);

        let ctx = RuleContext::new(None, Path::new("/downloads"), "Ubuntu");
        let matched = first_matching_rule(&rules, &ctx).expect("a rule matches");
        assert_eq!(matched.id, 2);

        // 禁用 id 最小的规则后，选择下一个最小 id 的匹配规则。
        let mut with_disabled = rules.clone();
        with_disabled[1].enabled = false;
        let matched = first_matching_rule(&with_disabled, &ctx).expect("a rule matches");
        assert_eq!(matched.id, 5);

        // 全部禁用时没有匹配。
        for rule in &mut with_disabled {
            rule.enabled = false;
        }
        assert!(first_matching_rule(&with_disabled, &ctx).is_none());
    }

    #[test]
    fn next_rule_id_saturates_at_max() {
        let mut rule = base_rule();
        rule.id = u64::MAX;
        assert_eq!(next_rule_id(&[rule]), u64::MAX);
    }
}
