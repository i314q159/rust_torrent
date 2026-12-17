//! M6 Task 8（多语言 i18n）集成测试。
//!
//! 覆盖计划要求的四个用例：
//! - `zh_and_en_key_sets_are_identical`：两种语言的资源键集合严格一致；
//! - `missing_key_falls_back_to_chinese`：当前语言缺键时回退中文，两种语言都缺键时返回键本身；
//! - `language_switch_changes_rendered_text`：无头渲染下两种语言的工具栏文案不同且不 panic；
//! - `env_var_overrides_config`：`RUST_TORRENT_LANG` 环境变量优先于 UI 配置中的语言。
//!
//! 另外验证 UI 侧配置（`ui.toml`）的语言字段可持久化且损坏时回退默认值。
//!
//! 界面语言是进程级状态，因此本文件内的用例通过互斥锁串行执行。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use eframe::egui;
use rust_torrent::ui::config::UiConfig;
use rust_torrent::ui::i18n::{self, Language};
use rust_torrent::ui::state::SearchField;
use rust_torrent::ui::strings;
use rust_torrent::ui::toolbar::{ToolbarSearch, ToolbarState, show_toolbar};

/// 串行化语言切换与环境变量改写的互斥锁。
static LANG_LOCK: Mutex<()> = Mutex::new(());

fn lang_lock() -> MutexGuard<'static, ()> {
    LANG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 解析内嵌语言资源。
fn locale_table(source: &str) -> HashMap<String, String> {
    toml::from_str(source).expect("locale resource parses")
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

/// 无头渲染一帧工具栏，返回该帧的全部文本。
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

/// 测试用的临时目录（测试结束后自动删除）。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust_torrent_m6_i18n_{}_{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn zh_and_en_key_sets_are_identical() {
    let zh = locale_table(i18n::ZH_CN_RESOURCE);
    let en = locale_table(i18n::EN_US_RESOURCE);
    let zh_keys: HashSet<&str> = zh.keys().map(String::as_str).collect();
    let en_keys: HashSet<&str> = en.keys().map(String::as_str).collect();
    assert_eq!(zh_keys, en_keys, "zh-CN and en-US key sets must match");
    assert!(!zh_keys.is_empty(), "locale resources must not be empty");
    for (key, value) in zh.iter().chain(en.iter()) {
        assert!(!value.is_empty(), "value for {key} must be non-empty");
        assert!(
            value.len() <= i18n::MAX_VALUE_BYTES,
            "value for {key} exceeds {} bytes",
            i18n::MAX_VALUE_BYTES
        );
    }
    assert!(
        i18n::validate_resources().is_ok(),
        "validate_resources should succeed: {:?}",
        i18n::validate_resources()
    );

    // 内嵌键清单与两张表一致，且每个键在两种语言下都有非空文案。
    let keys = i18n::keys();
    assert_eq!(keys.len(), zh_keys.len(), "keys() must cover every resource key");
    for key in keys {
        assert!(zh.contains_key(*key), "zh-CN missing key {key}");
        assert!(en.contains_key(*key), "en-US missing key {key}");
        assert!(
            !i18n::t_for(Language::ZhCn, key).is_empty(),
            "empty zh-CN value for {key}"
        );
        assert!(
            !i18n::t_for(Language::EnUs, key).is_empty(),
            "empty en-US value for {key}"
        );
    }

    // 界面语言下拉的文案键在两种语言下都存在（设置对话框依赖它们）。
    for language in Language::ALL {
        let label = strings::language_label_key(language);
        assert!(zh.contains_key(label), "zh-CN missing key {label}");
        assert!(en.contains_key(label), "en-US missing key {label}");
    }
}

#[test]
fn missing_key_falls_back_to_chinese() {
    let mut zh = HashMap::new();
    zh.insert("test.only_zh".to_owned(), "仅中文".to_owned());
    let en = HashMap::new();

    // 当前语言（英文）缺失该键 -> 回退中文。
    assert_eq!(
        i18n::t_in_tables(&zh, &en, Language::EnUs, "test.only_zh"),
        "仅中文"
    );
    // 当前语言就是中文 -> 直接命中。
    assert_eq!(
        i18n::t_in_tables(&zh, &en, Language::ZhCn, "test.only_zh"),
        "仅中文"
    );
    // 两种语言都缺失 -> 返回键本身，不 panic。
    assert_eq!(
        i18n::t_in_tables(&zh, &en, Language::EnUs, "test.absent"),
        "test.absent"
    );
    assert_eq!(
        i18n::t_in_tables(&zh, &en, Language::ZhCn, "test.absent"),
        "test.absent"
    );

    // 内嵌资源同样遵守缺键不 panic 的约定。
    let _guard = lang_lock();
    i18n::set_language(Language::EnUs);
    assert_eq!(i18n::t("test.absent.key"), "test.absent.key");
    assert_eq!(i18n::t_static("test.absent.key"), "test.absent.key");
    i18n::set_language(Language::ZhCn);
}

#[test]
fn language_switch_changes_rendered_text() {
    let _guard = lang_lock();
    let zh_texts = render_toolbar_texts(Language::ZhCn);
    let en_texts = render_toolbar_texts(Language::EnUs);
    assert!(
        zh_texts.iter().any(|text| text == "过滤 Torrent..."),
        "missing Chinese toolbar hint: {zh_texts:?}"
    );
    assert!(
        en_texts.iter().any(|text| text == "Filter Torrent..."),
        "missing English toolbar hint: {en_texts:?}"
    );
    assert!(
        zh_texts.iter().any(|text| text == "名称"),
        "missing Chinese search field label: {zh_texts:?}"
    );
    assert!(
        en_texts.iter().any(|text| text == "Name"),
        "missing English search field label: {en_texts:?}"
    );
    assert_ne!(
        zh_texts, en_texts,
        "toolbar texts must differ between languages"
    );
    // 切回默认语言，避免影响后续用例。
    i18n::set_language(Language::ZhCn);
}

#[test]
fn env_var_overrides_config() {
    let _guard = lang_lock();

    // 纯函数版本：环境变量 > UI 配置 > 默认中文。
    assert_eq!(
        i18n::resolve_language(Some(Language::ZhCn), Some("en-US")),
        Language::EnUs
    );
    assert_eq!(
        i18n::resolve_language(Some(Language::EnUs), Some("zh_CN")),
        Language::ZhCn
    );
    assert_eq!(
        i18n::resolve_language(Some(Language::EnUs), Some("bogus")),
        Language::EnUs
    );
    assert_eq!(i18n::resolve_language(None, None), Language::ZhCn);

    // 真实环境变量路径：RUST_TORRENT_LANG 优先于 UI 配置里的语言。
    let previous = std::env::var(i18n::LANG_ENV_VAR).ok();
    // SAFETY: 本文件用例由 LANG_LOCK 串行执行，改写后立即恢复原值。
    unsafe { std::env::set_var(i18n::LANG_ENV_VAR, "en-US") };
    assert_eq!(
        i18n::language_from_env_and_config(Some(Language::ZhCn)),
        Language::EnUs
    );
    // SAFETY: 同上，立即移除刚写入的环境变量。
    unsafe { std::env::remove_var(i18n::LANG_ENV_VAR) };
    assert_eq!(
        i18n::language_from_env_and_config(Some(Language::ZhCn)),
        Language::ZhCn
    );
    if let Some(value) = previous {
        // SAFETY: 同上，恢复调用前的环境变量值。
        unsafe { std::env::set_var(i18n::LANG_ENV_VAR, value) };
    }
}

#[test]
fn ui_language_config_round_trips() {
    let dir = TempDir::new("config");
    let path = dir.file("ui.toml");

    let config = UiConfig {
        ui_language: Some(Language::EnUs),
    };
    config.save_to(&path).expect("save ui config");
    assert_eq!(UiConfig::load_from(&path), config);

    // 损坏的配置回退默认值（不 panic）。
    std::fs::write(&path, "ui_language = \"not-a-language\"\n").expect("write broken config");
    assert_eq!(UiConfig::load_from(&path), UiConfig::default());

    // 文件缺失时同样是默认值。
    assert_eq!(UiConfig::load_from(&dir.file("missing.toml")), UiConfig::default());
}

#[test]
fn config_path_lives_in_data_dir() {
    let path: &Path = &UiConfig::path();
    assert!(path.ends_with("ui.toml"), "config path must be ui.toml");
    assert_eq!(
        path.parent(),
        Some(rust_torrent::ui::paths::data_dir().as_path()),
        "config path must live in the data dir"
    );
}
