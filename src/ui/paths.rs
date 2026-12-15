//! 应用数据目录解析：支持环境变量覆盖，便于测试与手动隔离数据。

use std::ffi::OsString;
use std::path::PathBuf;

/// 数据目录覆盖环境变量名。
pub const DATA_DIR_ENV: &str = "RUST_TORRENT_DATA_DIR";

/// 返回应用数据目录：`RUST_TORRENT_DATA_DIR` 非空时优先使用，
/// 否则为系统配置目录下的 `rust_torrent` 子目录。
pub fn data_dir() -> PathBuf {
    data_dir_from(std::env::var_os(DATA_DIR_ENV), dirs::config_dir())
}

fn data_dir_from(override_dir: Option<OsString>, config_dir: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = override_dir.filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    config_dir
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rust_torrent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_takes_precedence() {
        let dir = data_dir_from(
            Some(OsString::from(r"C:\isolated\data")),
            Some(PathBuf::from(r"C:\config")),
        );
        assert_eq!(dir, PathBuf::from(r"C:\isolated\data"));
    }

    #[test]
    fn empty_override_falls_back_to_config_dir() {
        let dir = data_dir_from(Some(OsString::new()), Some(PathBuf::from(r"C:\config")));
        assert_eq!(dir, PathBuf::from(r"C:\config").join("rust_torrent"));
    }

    #[test]
    fn missing_config_dir_uses_current_dir_marker() {
        let dir = data_dir_from(None, None);
        assert_eq!(dir, PathBuf::from(".").join("rust_torrent"));
    }
}
