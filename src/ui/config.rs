//! UI 侧轻量配置持久化：当前仅保存界面语言（`ui.toml`，位于应用数据目录）。
//!
//! 与会话层配置（`SessionConfig`，由 `session` 模块负责）完全独立：
//! 本模块只保存界面偏好，不参与内核与会话参数。
//!
//! - 文件缺失：返回默认配置（不算错误）。
//! - 文件损坏（TOML 解析失败或语言标签非法）：回退默认值并记录一次错误。
//! - 写入：先写同目录临时文件再原子改名，避免中途失败损坏配置。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::i18n::{self, Language};
use super::paths;

/// UI 配置文件名（位于数据目录）。
pub const CONFIG_FILE_NAME: &str = "ui.toml";

/// UI 侧配置：当前仅包含界面语言。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiConfig {
    /// 界面语言；`None` 表示未设置（启动时回退默认中文）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_language: Option<Language>,
}

impl UiConfig {
    /// 配置文件路径：数据目录下的 `ui.toml`。
    pub fn path() -> PathBuf {
        paths::data_dir().join(CONFIG_FILE_NAME)
    }

    /// 读取配置文件：缺失时返回默认配置；损坏时回退默认值并记录错误。
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    /// 从指定路径读取配置（便于测试隔离数据目录）。
    pub fn load_from(path: &Path) -> Self {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                eprintln!("[ui-config] failed to read {}: {err}", path.display());
                return Self::default();
            }
        };
        match toml::from_str::<Self>(&source) {
            Ok(config) => config,
            Err(err) => {
                eprintln!("[ui-config] failed to parse {}: {err}", path.display());
                Self::default()
            }
        }
    }

    /// 原子写入配置文件：先写临时文件再改名。
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    /// 原子写入到指定路径（便于测试隔离数据目录）。
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let body = toml::to_string(self).map_err(|err| format!("serialize ui config: {err}"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!("create ui config dir {}: {err}", parent.display())
            })?;
        }
        let temp = path.with_extension("toml.tmp");
        std::fs::write(&temp, body).map_err(|err| format!("write {}: {err}", temp.display()))?;
        std::fs::rename(&temp, path).map_err(|err| {
            let _ = std::fs::remove_file(&temp);
            format!("replace {}: {err}", path.display())
        })
    }
}

/// 切换界面语言：立即生效（`t` 每次读取当前语言）并持久化到配置文件。
pub fn set_ui_language(language: Language) {
    i18n::set_language(language);
    let mut config = UiConfig::load();
    config.ui_language = Some(language);
    if let Err(err) = config.save() {
        eprintln!("[ui-config] failed to persist ui language: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("rust_torrent_ui_config_{name}.toml"));
        path
    }

    #[test]
    fn missing_file_yields_default_config() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert_eq!(UiConfig::load_from(&path), UiConfig::default());
    }

    #[test]
    fn corrupted_file_falls_back_to_default() {
        let path = temp_path("broken");
        std::fs::write(&path, "ui_language = \"not-a-language\"\n").expect("write broken config");
        assert_eq!(UiConfig::load_from(&path), UiConfig::default());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn language_round_trips_through_file() {
        let path = temp_path("roundtrip");
        let config = UiConfig {
            ui_language: Some(Language::EnUs),
        };
        config.save_to(&path).expect("save ui config");
        assert_eq!(UiConfig::load_from(&path), config);
        let _ = std::fs::remove_file(&path);
    }
}
