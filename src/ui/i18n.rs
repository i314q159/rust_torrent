#![allow(dead_code)]
//! 多语言（i18n）资源与运行时文案查询。
//!
//! 资源文件 `locales/zh-CN.toml` 与 `locales/en-US.toml` 通过 `include_str!` 内嵌，
//! 首次使用（或显式调用 [`init`]）时用 `OnceLock` 解析为 `HashMap<String, String>` 并做一次启动校验：
//! - TOML 使用带引号的扁平键（如 `"toolbar.start"`），点号是键名字面量而不是 TOML 表路径；
//! - 每个值非空且不超过 4096 字节（[`MAX_VALUE_BYTES`]）；
//! - 两种语言的键集合必须完全一致；
//! - 解析失败时回退为空表并记录一次错误（`eprintln!`），不会 panic。
//!
//! 运行时 `t(key)` 若当前语言缺失该键，则回退到中文并对每个 `(语言, 键)` 只记录一次警告；
//! 若两种语言都缺失，则直接返回 `key` 本身（不 panic）。切换语言通过 [`set_language`] 即时生效。
//!
//! 需要 `&'static str` 生命周期时使用 [`t_static`]（表头文案、枚举标签等）：
//! 它按同一套回退规则返回常驻内存的文案；[`t_for`] / [`t_static_for`] 则显式指定语言。
//! 语言切换后再次调用即可得到新语言的文案（资源常驻内存，不做回收）。
//!
//! # 常量键映射规则
//!
//! `src/ui/strings.rs` 中每个 `pub const` 对应一个资源键：常量名全小写，**第一个** `_` 替换为 `.`，
//! 其余 `_` 原样保留。例如：
//! - `TOOLBAR_START` -> `toolbar.start`
//! - `TOOLBAR_START_HINT` -> `toolbar.start_hint`
//! - `COL_NAME` -> `col.name`
//! - `APP_NAME` -> `app.name`
//! - `DISMISS` -> `dismiss`
//!
//! # 动态文案模板（`tmpl.` 前缀）
//!
//! `strings.rs` 中的动态文案函数（`pub fn`，使用 `format!` 拼接）各自对应 `tmpl.<函数名>` 模板键，
//! 占位符统一为 `{name}`，可用 [`t_fmt`] / [`format_template`] 替换（`args` 传入 `(&str, &str)` 列表）。
//! 模板是自包含的（原本由其他文案常量拼接的部分已内嵌对应语言的措辞），调用方只需传入函数的动态参数。
//! 标有 `{percent}` 的占位符期望传入**已格式化为 1 位小数的百分比数字**（不带 `%`，例如 `format!("{pct:.1}")`），
//! 模板自身已包含 `%`。对应关系如下：
//!
//! | `strings.rs` 函数 | 模板键 | 占位符 |
//! | --- | --- | --- |
//! | `invalid_int_range` | `tmpl.invalid_int_range` | `{min}`, `{max}` |
//! | `settings_field_error` | `tmpl.settings_field_error` | `{field}`, `{message}` |
//! | `settings_restart_hint` | `tmpl.settings_restart_hint` | `{label}` |
//! | `add_selected_file` | `tmpl.add_selected_file` | `{path}` |
//! | `add_inspection_name` | `tmpl.add_inspection_name` | `{name}` |
//! | `add_inspection_size` | `tmpl.add_inspection_size` | `{size}` |
//! | `add_inspection_hash` | `tmpl.add_inspection_hash` | `{hash}` |
//! | `add_files_summary` | `tmpl.add_files_summary` | `{selected}`, `{total}` |
//! | `add_source_invalid` | `tmpl.add_source_invalid` | `{message}` |
//! | `inspect_failed` | `tmpl.inspect_failed` | `{message}` |
//! | `add_failed` | `tmpl.add_failed` | `{message}` |
//! | `settings_save_failed` | `tmpl.settings_save_failed` | `{message}` |
//! | `delete_confirm_message` | `tmpl.delete_confirm_message` | `{count}` |
//! | `toast_removed` | `tmpl.toast_removed` | `{count}` |
//! | `app_title` | `tmpl.app_title` | `{app_name}`, `{version}` |
//! | `download_dir_hint` | `tmpl.download_dir_hint` | `{dir}` |
//! | `filter_count_label` | `tmpl.filter_count_label` | `{label}`, `{count}` |
//! | `status_bar_line` | `tmpl.status_bar_line` | `{download_rate}`, `{upload_rate}`, `{dht_nodes}`, `{connected_peers}`, `{connected_seeds}`, `{torrent_count}` |
//! | `startup_open_error` | `tmpl.startup_open_error` | `{error}` |
//! | `command_failed` | `tmpl.command_failed` | `{error}` |
//! | `toast_completed` | `tmpl.toast_completed` | `{name}` |
//! | `toast_error` | `tmpl.toast_error` | `{name}`, `{message}` |
//! | `toast_metadata_loaded` | `tmpl.toast_metadata_loaded` | `{name}` |
//! | `toast_torrent_added` | `tmpl.toast_torrent_added` | `{name}` |
//! | `piece_ratio` | `tmpl.piece_ratio` | `{completed}`, `{total}` |
//! | `seed_peer_ratio` | `tmpl.seed_peer_ratio` | `{seeds}`, `{peers}` |
//! | `peer_progress` | `tmpl.peer_progress` | `{pieces_have}`, `{total_pieces}`, `{percent}` |
//! | `file_progress` | `tmpl.file_progress` | `{downloaded}`, `{percent}` |
//! | `pieces_summary` | `tmpl.pieces_summary` | `{completed}`, `{total}` |
//! | `tray_create_failed` | `tmpl.tray_create_failed` | `{detail}` |
//! | `current_exe_error` | `tmpl.current_exe_error` | `{detail}` |
//! | `registry_write_error` | `tmpl.registry_write_error` | `{target}`, `{detail}` |
//! | `registry_success` | `tmpl.registry_success` | `{action}` |
//! | `registry_failed` | `tmpl.registry_failed` | `{detail}` |
//! | `registry_torrent_target_lines` | `tmpl.registry_torrent_target_line1` / `line2` / `line3` | line1: `{prog_id}`；line2: `{prog_id}`, `{desc}`；line3: `{prog_id}`, `{command}` |
//! | `registry_magnet_target_lines` | `tmpl.registry_magnet_target_line1` / `line2` / `line3` | line1: `{desc}`；line2: 无；line3: `{command}` |
//! | `selected_count_hint` | `tmpl.selected_count_hint` | `{count}` |
//! | `delete_confirm_count_line` | `tmpl.delete_confirm_count_line` | `{count}` |
//! | `files_batch_hint` | `tmpl.files_batch_hint` | `{priority_label}` |
//! | `file_downloaded_tooltip` | `tmpl.file_downloaded_tooltip` | `{downloaded}`, `{total}`, `{percent}` |
//! | `piece_tooltip_single` | `tmpl.piece_tooltip_single` | `{index}`, `{status}` |
//! | `piece_tooltip_range` | `tmpl.piece_tooltip_range` | `{start}`, `{end}`, `{total}`, `{owned}`, `{percent}` |
//! | `table_progress_tooltip` | `tmpl.table_progress_tooltip` | `{percent}`, `{downloaded}`, `{total}` |
//! | `meta_target_hint` | `tmpl.meta_target_hint` | `{count}` |
//! | `rules_applied` | `tmpl.rules_applied` | `{count}` |
//! | `schedule_entry_summary` | `tmpl.schedule_entry_summary` | `{days}`, `{time_range}`, `{limits}` |
//! | `schedule_time_range` | `tmpl.schedule_time_range` | `{start}`, `{end}` |
//! | `schedule_limits` | `tmpl.schedule_limits` | `{download}`, `{upload}` |
//!
//! 备注：
//! - `{app_name}` 取 `t("app.name")`，`{version}` 取 `env!("CARGO_PKG_VERSION")`。
//! - `registry_*_lines` 中的 `{prog_id}` 取 `t("registry.torrent_prog_id")`；
//!   `{desc}` 分别取 `t("registry.torrent_desc")` / `t("registry.magnet_desc")`。
//! - `piece_tooltip_single` 的 `{status}` 取 `t("piece.status_done")` 或 `t("piece.status_missing")`。
//! - `status_bar_line`、`toast_error`、`settings_restart_hint` 的模板已内嵌状态/错误前缀与
//!   “重启后生效”等措辞，无需再单独拼接对应常量文案。
//!
//! # 语言选择优先级
//!
//! [`language_from_env_and_config`] 在调用时读取 `RUST_TORRENT_LANG`（不在库加载时读取）：
//! 环境变量合法时优先；缺失或非法时回退到传入的配置值；仍无则默认中文 [`Language::ZhCn`]。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

/// 覆盖界面语言的环境变量名。
pub const LANG_ENV_VAR: &str = "RUST_TORRENT_LANG";

/// 单个文案值的最大字节数（UTF-8）。
pub const MAX_VALUE_BYTES: usize = 4096;

/// 内嵌的简体中文资源（`locales/zh-CN.toml`）。
pub const ZH_CN_RESOURCE: &str = include_str!("locales/zh-CN.toml");

/// 内嵌的英文资源（`locales/en-US.toml`）。
pub const EN_US_RESOURCE: &str = include_str!("locales/en-US.toml");

/// 支持的界面语言。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Language {
    /// 简体中文（默认）。
    #[default]
    ZhCn = 0,
    /// 英文。
    EnUs = 1,
}

impl Language {
    /// 全部受支持的语言（供设置界面的语言下拉使用）。
    pub const ALL: [Language; 2] = [Language::ZhCn, Language::EnUs];

    /// 解析语言标签（大小写不敏感）：接受 `zh-CN` / `zh_CN` / `zh` 与
    /// `en-US` / `en_US` / `en` 等同主语言子标签（如 `zh-Hans`、`en-GB`）。
    /// 无法识别时返回 `None`。
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag.trim().replace('_', "-").to_ascii_lowercase();
        if normalized == "zh" || normalized.starts_with("zh-") {
            Some(Self::ZhCn)
        } else if normalized == "en" || normalized.starts_with("en-") {
            Some(Self::EnUs)
        } else {
            None
        }
    }

    /// BCP 47 风格语言标签（`zh-CN` / `en-US`）。
    pub fn tag(&self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::ZhCn => 0,
            Self::EnUs => 1,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::EnUs,
            _ => Self::ZhCn,
        }
    }
}

/// 以 BCP 47 标签（`zh-CN` / `en-US`）序列化，便于人工编辑配置文件。
impl serde::Serialize for Language {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.tag())
    }
}

/// 从语言标签反序列化；无法识别时返回错误（调用方回退默认值）。
impl<'de> serde::Deserialize<'de> for Language {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tag = <String as serde::Deserialize>::deserialize(deserializer)?;
        Language::from_tag(&tag).ok_or_else(|| {
            serde::de::Error::custom(format!("unsupported language tag {tag:?}"))
        })
    }
}

static CURRENT_LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// 设置当前界面语言，立即生效（`t` 每次读取当前值）。
pub fn set_language(language: Language) {
    CURRENT_LANGUAGE.store(language.to_u8(), Ordering::Release);
    // 显式全局切换优先于线程局部覆盖（单元测试用）。
    #[cfg(test)]
    scoped::set(None);
}

/// 返回当前界面语言（默认 [`Language::ZhCn`]）。
///
/// 单元测试构建下，线程局部覆盖（[`scoped_language`]）优先于全局语言。
pub fn current() -> Language {
    #[cfg(test)]
    if let Some(language) = scoped::get() {
        return language;
    }
    Language::from_u8(CURRENT_LANGUAGE.load(Ordering::Acquire))
}

/// 单元测试专用的线程局部语言覆盖：只影响当前线程，避免与并行测试互相干扰。
#[cfg(test)]
mod scoped {
    use std::cell::Cell;

    use super::Language;

    thread_local! {
        static OVERRIDE: Cell<Option<Language>> = const { Cell::new(None) };
    }

    pub fn get() -> Option<Language> {
        OVERRIDE.with(Cell::get)
    }

    pub fn set(language: Option<Language>) {
        OVERRIDE.with(|cell| cell.set(language));
    }
}

/// 单元测试辅助：在当前线程内临时使用指定语言执行闭包，结束后恢复。
#[cfg(test)]
pub(crate) fn scoped_language<R>(language: Language, body: impl FnOnce() -> R) -> R {
    scoped::set(Some(language));
    let result = body();
    scoped::set(None);
    result
}

/// 解析语言选择：`RUST_TORRENT_LANG` 环境变量优先；缺失或非法时回退到 `config`，再回退默认中文。
///
/// 环境变量仅在调用时读取，不在库加载时读取。
pub fn language_from_env_and_config(config: Option<Language>) -> Language {
    let env_value = std::env::var(LANG_ENV_VAR).ok();
    resolve_language(config, env_value.as_deref())
}

/// [`language_from_env_and_config`] 的纯函数版本：显式传入环境变量原始值，便于单元测试。
pub fn resolve_language(config: Option<Language>, env_value: Option<&str>) -> Language {
    env_value
        .and_then(Language::from_tag)
        .or(config)
        .unwrap_or_default()
}

/// 把 `strings.rs` 常量名转换为资源键：常量名小写，首个 `_` 替换为 `.`，其余 `_` 保留。
fn const_name_to_key(const_name: &str) -> String {
    const_name.to_ascii_lowercase().replacen('_', ".", 1)
}

struct Tables {
    zh: HashMap<String, String>,
    en: HashMap<String, String>,
    /// 静态化的中文表：键与值均为常驻 `&'static str`，供 [`t_static`] 查询。
    zh_static: HashMap<&'static str, &'static str>,
    /// 静态化的英文表：键与值均为常驻 `&'static str`，供 [`t_static`] 查询。
    en_static: HashMap<&'static str, &'static str>,
    keys: Vec<&'static str>,
}

/// 把字符串常驻内存（进程生命周期内不回收），用于提供 `&'static str` 文案。
fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

static TABLES: OnceLock<Tables> = OnceLock::new();

fn tables() -> &'static Tables {
    TABLES.get_or_init(init_tables)
}

/// 显式触发资源解析与启动校验（幂等；仅首次调用执行）。
///
/// 集成层可在 GUI 启动阶段调用；`t` / `keys` 也会惰性触发同一初始化。
pub fn init() {
    let _ = tables();
}

fn init_tables() -> Tables {
    let (zh, zh_ok) = match parse_table(ZH_CN_RESOURCE) {
        Ok(map) => (map, true),
        Err(err) => {
            eprintln!("[i18n] failed to parse zh-CN locale resource: {err}");
            (HashMap::new(), false)
        }
    };
    let (en, en_ok) = match parse_table(EN_US_RESOURCE) {
        Ok(map) => (map, true),
        Err(err) => {
            eprintln!("[i18n] failed to parse en-US locale resource: {err}");
            (HashMap::new(), false)
        }
    };
    if zh_ok && en_ok {
        if let Err(err) = validate_key_sets(&zh, &en) {
            eprintln!("[i18n] locale resource validation failed: {err}");
        }
    }
    let mut all_keys: Vec<String> = zh.keys().chain(en.keys()).cloned().collect();
    all_keys.sort();
    all_keys.dedup();
    let keys: Vec<&'static str> = all_keys
        .into_iter()
        .map(|key| -> &'static str { Box::leak(key.into_boxed_str()) })
        .collect();
    // 静态表：键与值都常驻内存，`t_static` 由此返回 `&'static str`。
    let mut zh_static = HashMap::with_capacity(zh.len());
    let mut en_static = HashMap::with_capacity(en.len());
    for key in &keys {
        if let Some(value) = zh.get(*key) {
            zh_static.insert(*key, leak(value.clone()));
        }
        if let Some(value) = en.get(*key) {
            en_static.insert(*key, leak(value.clone()));
        }
    }
    Tables {
        zh,
        en,
        zh_static,
        en_static,
        keys,
    }
}

fn parse_table(source: &str) -> Result<HashMap<String, String>, String> {
    let map: HashMap<String, String> = toml::from_str(source).map_err(|err| err.to_string())?;
    for (key, value) in &map {
        if key.is_empty() {
            return Err("locale contains an empty key".to_owned());
        }
        if value.is_empty() {
            return Err(format!("locale key '{key}' has an empty value"));
        }
        if value.len() > MAX_VALUE_BYTES {
            return Err(format!(
                "locale key '{key}' value is {} bytes, exceeding the {MAX_VALUE_BYTES}-byte limit",
                value.len()
            ));
        }
    }
    Ok(map)
}

fn validate_key_sets(
    zh: &HashMap<String, String>,
    en: &HashMap<String, String>,
) -> Result<(), String> {
    let zh_keys: HashSet<&str> = zh.keys().map(String::as_str).collect();
    let en_keys: HashSet<&str> = en.keys().map(String::as_str).collect();
    let mut missing_in_en: Vec<&str> = zh_keys.difference(&en_keys).copied().collect();
    let mut extra_in_en: Vec<&str> = en_keys.difference(&zh_keys).copied().collect();
    missing_in_en.sort_unstable();
    extra_in_en.sort_unstable();
    if !missing_in_en.is_empty() || !extra_in_en.is_empty() {
        return Err(format!(
            "locale key sets differ: missing in en-US: {missing_in_en:?}; extra in en-US: {extra_in_en:?}"
        ));
    }
    Ok(())
}

/// 解析并校验内嵌的两种语言资源（不修改运行时状态），供测试与启动自检使用。
pub fn validate_resources() -> Result<(), String> {
    let zh = parse_table(ZH_CN_RESOURCE).map_err(|err| format!("zh-CN: {err}"))?;
    let en = parse_table(EN_US_RESOURCE).map_err(|err| format!("en-US: {err}"))?;
    validate_key_sets(&zh, &en)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved<'a> {
    Current(&'a str),
    FallbackZh(&'a str),
    Missing,
}

fn resolve_key<'a>(
    zh: &'a HashMap<String, String>,
    en: &'a HashMap<String, String>,
    language: Language,
    key: &str,
) -> Resolved<'a> {
    let primary = match language {
        Language::ZhCn => zh,
        Language::EnUs => en,
    };
    if let Some(value) = primary.get(key) {
        return Resolved::Current(value);
    }
    if language != Language::ZhCn {
        if let Some(value) = zh.get(key) {
            return Resolved::FallbackZh(value);
        }
    }
    Resolved::Missing
}

fn warn_missing_once(language: Language, key: &str, fallback_to_zh: bool) {
    static WARNED: OnceLock<Mutex<HashSet<(Language, String)>>> = OnceLock::new();
    let warned = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = match warned.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.insert((language, key.to_owned())) {
        if fallback_to_zh {
            eprintln!(
                "[i18n] missing key '{key}' in {}; falling back to zh-CN",
                language.tag()
            );
        } else {
            eprintln!(
                "[i18n] missing key '{key}' in {} (and zh-CN fallback); returning key as-is",
                language.tag()
            );
        }
    }
}

/// 按当前语言查询文案。
///
/// 当前语言缺失时回退中文并记录一次警告（同一 `(语言, 键)` 仅记录一次）；
/// 两种语言都缺失时返回 `key` 本身，不 panic。
pub fn t(key: &str) -> String {
    t_for(current(), key)
}

/// 按指定语言查询文案（[`t`] 的显式语言版本）。
///
/// 回退规则与 [`t`] 完全一致；用于需要按语言取值而不改变全局语言状态的场景。
pub fn t_for(language: Language, key: &str) -> String {
    let tables = tables();
    t_in_tables(&tables.zh, &tables.en, language, key)
}

/// 在给定语言表中按语言解析文案：当前语言缺失时回退中文并记录一次警告，
/// 两种语言都缺失时返回键本身（不 panic）。
///
/// [`t_for`] 使用内嵌资源表；本函数允许调用方传入自定义表，用于验证回退语义。
pub fn t_in_tables(
    zh: &HashMap<String, String>,
    en: &HashMap<String, String>,
    language: Language,
    key: &str,
) -> String {
    match resolve_key(zh, en, language, key) {
        Resolved::Current(value) => value.to_owned(),
        Resolved::FallbackZh(value) => {
            warn_missing_once(language, key, true);
            value.to_owned()
        }
        Resolved::Missing => {
            warn_missing_once(language, key, false);
            key.to_owned()
        }
    }
}

/// 按当前语言查询文案，返回常驻的 `&'static str`。
///
/// 与 [`t`] 的回退规则一致，区别是结果的生命周期为 `'static`：
/// 适合表头文案、枚举标签等需要长期借用文案的调用点。
/// 两种语言都缺失时返回键本身（同样常驻内存），不 panic。
pub fn t_static(key: &str) -> &'static str {
    t_static_for(current(), key)
}

/// 按指定语言查询文案，返回常驻的 `&'static str`（[`t_static`] 的显式语言版本）。
pub fn t_static_for(language: Language, key: &str) -> &'static str {
    let tables = tables();
    let primary = match language {
        Language::ZhCn => &tables.zh_static,
        Language::EnUs => &tables.en_static,
    };
    if let Some(value) = primary.get(key) {
        return value;
    }
    if language != Language::ZhCn {
        if let Some(value) = tables.zh_static.get(key) {
            warn_missing_once(language, key, true);
            return value;
        }
    }
    warn_missing_once(language, key, false);
    leak(key.to_owned())
}

/// 完整键集合（排序且去重的静态切片，合并自两种语言资源）。
pub fn keys() -> &'static [&'static str] {
    &tables().keys
}

/// 查询模板键并用 `args` 替换 `{name}` 占位符。
///
/// 只替换 `args` 中给出的名字；未知占位符与未闭合的 `{` 原样保留；
/// 替换值中的 `{`/`}` 不会被再次解析。
pub fn t_fmt(key: &str, args: &[(&str, &str)]) -> String {
    format_template(&t(key), args)
}

/// 对已取得的模板字符串执行 `{name}` 占位符替换（见 [`t_fmt`]）。
pub fn format_template(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let name = &after[..close];
            if let Some((_, value)) = args.iter().find(|(arg_name, _)| *arg_name == name) {
                out.push_str(value);
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('{');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zh_and_en_key_sets_are_identical() {
        let zh = parse_table(ZH_CN_RESOURCE).expect("zh-CN resource parses");
        let en = parse_table(EN_US_RESOURCE).expect("en-US resource parses");
        let zh_keys: HashSet<&str> = zh.keys().map(String::as_str).collect();
        let en_keys: HashSet<&str> = en.keys().map(String::as_str).collect();
        assert_eq!(zh_keys, en_keys, "zh-CN and en-US key sets must match");
        assert!(!zh_keys.is_empty(), "locale resources must not be empty");
        for (key, value) in zh.iter().chain(en.iter()) {
            assert!(!value.is_empty(), "value for {key} must be non-empty");
            assert!(
                value.len() <= MAX_VALUE_BYTES,
                "value for {key} exceeds {MAX_VALUE_BYTES} bytes"
            );
        }
        assert!(
            validate_resources().is_ok(),
            "validate_resources should succeed"
        );
    }

    #[test]
    fn locale_covers_all_strings_constants() {
        const STRINGS_SOURCE: &str = include_str!("strings.rs");
        let zh = parse_table(ZH_CN_RESOURCE).expect("zh-CN resource parses");
        let en = parse_table(EN_US_RESOURCE).expect("en-US resource parses");

        let mut seen_keys = HashSet::new();
        let mut const_count = 0usize;
        for line in STRINGS_SOURCE.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("pub const ") else {
                continue;
            };
            let Some(colon) = rest.find(':') else {
                continue;
            };
            let name = rest[..colon].trim();
            let is_valid_name = !name.is_empty()
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_');
            if !is_valid_name {
                continue;
            }
            let after_colon = rest[colon + 1..].trim_start();
            if !after_colon.starts_with("&str") {
                continue;
            }
            const_count += 1;
            let key = const_name_to_key(name);
            assert!(
                seen_keys.insert(key.clone()),
                "duplicate key {key} for constant {name}"
            );
            assert!(zh.contains_key(&key), "zh-CN missing key {key} for {name}");
            assert!(en.contains_key(&key), "en-US missing key {key} for {name}");
        }
        assert!(
            const_count >= 200,
            "expected to discover strings.rs constants, found {const_count}"
        );
    }

    #[test]
    fn missing_key_falls_back_to_chinese() {
        let mut zh = HashMap::new();
        zh.insert("test.only_zh".to_owned(), "仅中文".to_owned());
        let en = HashMap::new();

        // 当前语言为英文且缺失该键 -> 回退中文（线程局部语言，不影响并行用例）。
        scoped_language(Language::EnUs, || {
            assert_eq!(current(), Language::EnUs);
            assert_eq!(
                resolve_key(&zh, &en, current(), "test.only_zh"),
                Resolved::FallbackZh("仅中文")
            );
            assert_eq!(t_in_tables(&zh, &en, current(), "test.only_zh"), "仅中文");
        });
        // 当前语言为中文 -> 直接命中中文。
        scoped_language(Language::ZhCn, || {
            assert_eq!(current(), Language::ZhCn);
            assert_eq!(
                resolve_key(&zh, &en, current(), "test.only_zh"),
                Resolved::Current("仅中文")
            );
        });

        // 两种语言都缺失时返回 Missing（`t` 会返回键本身）。
        assert_eq!(
            resolve_key(&zh, &en, Language::EnUs, "test.missing"),
            Resolved::Missing
        );
        assert_eq!(
            resolve_key(&zh, &en, Language::ZhCn, "test.missing"),
            Resolved::Missing
        );
    }

    #[test]
    fn missing_in_both_languages_returns_key() {
        scoped_language(Language::EnUs, || {
            assert_eq!(t("__test.missing.key__"), "__test.missing.key__");
            assert_eq!(t_static("__test.missing.key__"), "__test.missing.key__");
        });
        scoped_language(Language::ZhCn, || {
            assert_eq!(t("__test.missing.key__"), "__test.missing.key__");
        });
    }

    #[test]
    fn t_known_keys_returns_non_empty() {
        let all_keys = keys();
        assert!(!all_keys.is_empty(), "key list must not be empty");
        assert!(
            all_keys.windows(2).all(|pair| pair[0] < pair[1]),
            "keys must be sorted and unique"
        );
        assert!(all_keys.contains(&"toolbar.start"));
        assert!(all_keys.contains(&"app.name"));
        assert!(all_keys.contains(&"tmpl.add_failed"));

        scoped_language(Language::ZhCn, || {
            for key in all_keys {
                let value = t(key);
                assert!(!value.is_empty(), "empty zh-CN value for {key}");
            }
        });
        scoped_language(Language::EnUs, || {
            for key in all_keys {
                let value = t(key);
                assert!(!value.is_empty(), "empty en-US value for {key}");
            }
        });
    }

    #[test]
    fn language_switch_changes_rendered_text() {
        let zh_start = scoped_language(Language::ZhCn, || t("toolbar.start"));
        let en_start = scoped_language(Language::EnUs, || t("toolbar.start"));
        assert_eq!(zh_start, "开始");
        assert_eq!(en_start, "Start");
        assert_ne!(zh_start, en_start);
    }

    #[test]
    fn language_from_tag_roundtrip() {
        for language in Language::ALL {
            assert_eq!(Language::from_tag(language.tag()), Some(language));
        }
        assert_eq!(Language::from_tag("zh-CN"), Some(Language::ZhCn));
        assert_eq!(Language::from_tag("zh_CN"), Some(Language::ZhCn));
        assert_eq!(Language::from_tag("ZH-cn"), Some(Language::ZhCn));
        assert_eq!(Language::from_tag(" zh "), Some(Language::ZhCn));
        assert_eq!(Language::from_tag("zh-Hans"), Some(Language::ZhCn));
        assert_eq!(Language::from_tag("en-US"), Some(Language::EnUs));
        assert_eq!(Language::from_tag("en_US"), Some(Language::EnUs));
        assert_eq!(Language::from_tag("EN"), Some(Language::EnUs));
        assert_eq!(Language::from_tag(" en-us "), Some(Language::EnUs));
        assert_eq!(Language::from_tag("fr"), None);
        assert_eq!(Language::from_tag("zhx"), None);
        assert_eq!(Language::from_tag("english"), None);
        assert_eq!(Language::from_tag(""), None);
        assert_eq!(Language::default(), Language::ZhCn);
        assert_eq!(Language::ZhCn.tag(), "zh-CN");
        assert_eq!(Language::EnUs.tag(), "en-US");
    }

    #[test]
    fn env_config_priority_resolution() {
        assert_eq!(
            resolve_language(Some(Language::ZhCn), Some("en-US")),
            Language::EnUs
        );
        assert_eq!(
            resolve_language(Some(Language::EnUs), Some("zh_CN")),
            Language::ZhCn
        );
        assert_eq!(
            resolve_language(Some(Language::EnUs), Some("bogus")),
            Language::EnUs
        );
        assert_eq!(
            resolve_language(Some(Language::ZhCn), Some("")),
            Language::ZhCn
        );
        assert_eq!(
            resolve_language(Some(Language::EnUs), None),
            Language::EnUs
        );
        assert_eq!(
            resolve_language(None, Some("EN_us")),
            Language::EnUs
        );
        assert_eq!(
            resolve_language(None, Some("invalid")),
            Language::ZhCn
        );
        assert_eq!(resolve_language(None, None), Language::ZhCn);

        // 环境读取辅助函数不得 panic，且结果始终是受支持语言之一。
        assert!(Language::ALL.contains(&language_from_env_and_config(None)));
        assert!(Language::ALL.contains(&language_from_env_and_config(Some(Language::EnUs))));
    }

    #[test]
    fn key_mapping_rule_examples() {
        assert_eq!(const_name_to_key("TOOLBAR_START"), "toolbar.start");
        assert_eq!(const_name_to_key("TOOLBAR_START_HINT"), "toolbar.start_hint");
        assert_eq!(const_name_to_key("COL_NAME"), "col.name");
        assert_eq!(const_name_to_key("APP_NAME"), "app.name");
        assert_eq!(const_name_to_key("DISMISS"), "dismiss");
        assert_eq!(
            const_name_to_key("DETAILS_LABEL_INFO_HASH"),
            "details.label_info_hash"
        );
    }

    #[test]
    fn t_fmt_interpolates_named_placeholders() {
        scoped_language(Language::EnUs, || {
            assert_eq!(
                t_fmt("tmpl.add_failed", &[("message", "timeout")]),
                "Failed to add task: timeout"
            );
        });
        scoped_language(Language::ZhCn, || {
            assert_eq!(
                t_fmt("tmpl.add_failed", &[("message", "timeout")]),
                "添加任务失败: timeout"
            );
        });
        assert_eq!(
            format_template("a {x} b {x} {unknown}", &[("x", "{y}")]),
            "a {y} b {y} {unknown}"
        );
    }
}
