//! Windows 关联注册（.torrent 与 magnet: 协议）及命令值生成。
//!
//! 严禁在启动流程或测试中调用 `register_*`；仅由设置对话框确认弹窗触发。

use std::path::{Path, PathBuf};

use super::strings;
use super::i18n::t;

/// 生成文件关联/协议注册表中 `shell\\open\\command` 的默认命令值。
/// 路径中的双引号替换为空格，避免注入额外参数或破坏命令行引用。
pub fn open_command_value(exe: &Path) -> String {
    let display = exe.display().to_string().replace('"', " ");
    format!("\"{display}\" \"%1\"")
}

/// 当前可执行文件路径。
pub fn current_exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|err| strings::current_exe_error(&err.to_string()))
}

#[cfg(windows)]
fn write_error(relative: &str, err: &std::io::Error) -> String {
    let target = if relative.is_empty() {
        t(strings::REGISTRY_CLASSES_DISPLAY).to_owned()
    } else {
        format!("{}\\{relative}", t(strings::REGISTRY_CLASSES_DISPLAY))
    };
    strings::registry_write_error(&target, &err.to_string())
}

/// 写入 `HKCU\\Software\\Classes`：`.torrent` 默认值、ProgID 描述与打开命令。
#[cfg(windows)]
pub fn register_torrent_association(exe: &Path) -> Result<(), String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (classes, _) = hkcu
        .create_subkey(strings::REGISTRY_CLASSES_KEY)
        .map_err(|err| write_error("", &err))?;
    let (ext_key, _) = classes
        .create_subkey(strings::REGISTRY_TORRENT_EXT)
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_EXT, &err))?;
    ext_key
        .set_value("", &strings::REGISTRY_TORRENT_PROG_ID)
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_EXT, &err))?;
    let (prog_key, _) = classes
        .create_subkey(strings::REGISTRY_TORRENT_PROG_ID)
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_PROG_ID, &err))?;
    prog_key
        .set_value("", &t(strings::REGISTRY_TORRENT_DESC))
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_PROG_ID, &err))?;
    let (command_key, _) = classes
        .create_subkey(strings::REGISTRY_TORRENT_COMMAND_SUBKEY)
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_COMMAND_SUBKEY, &err))?;
    command_key
        .set_value("", &open_command_value(exe))
        .map_err(|err| write_error(strings::REGISTRY_TORRENT_COMMAND_SUBKEY, &err))?;
    Ok(())
}

/// 写入 `HKCU\\Software\\Classes\\magnet`：协议描述、`URL Protocol` 空值与打开命令。
#[cfg(windows)]
pub fn register_magnet_protocol(exe: &Path) -> Result<(), String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (classes, _) = hkcu
        .create_subkey(strings::REGISTRY_CLASSES_KEY)
        .map_err(|err| write_error("", &err))?;
    let (magnet_key, _) = classes
        .create_subkey(strings::REGISTRY_MAGNET_KEY)
        .map_err(|err| write_error(strings::REGISTRY_MAGNET_KEY, &err))?;
    magnet_key
        .set_value("", &t(strings::REGISTRY_MAGNET_DESC))
        .map_err(|err| write_error(strings::REGISTRY_MAGNET_KEY, &err))?;
    let empty: &str = "";
    magnet_key
        .set_value(strings::REGISTRY_URL_PROTOCOL_VALUE, &empty)
        .map_err(|err| write_error(strings::REGISTRY_MAGNET_KEY, &err))?;
    let (command_key, _) = classes
        .create_subkey(strings::REGISTRY_MAGNET_COMMAND_SUBKEY)
        .map_err(|err| write_error(strings::REGISTRY_MAGNET_COMMAND_SUBKEY, &err))?;
    command_key
        .set_value("", &open_command_value(exe))
        .map_err(|err| write_error(strings::REGISTRY_MAGNET_COMMAND_SUBKEY, &err))?;
    Ok(())
}

/// 非 Windows 平台占位实现：保证跨平台编译，不执行任何操作。
#[cfg(not(windows))]
pub fn register_torrent_association(_exe: &Path) -> Result<(), String> {
    Err(t(strings::WINDOWS_ONLY).to_owned())
}

/// 非 Windows 平台占位实现：保证跨平台编译，不执行任何操作。
#[cfg(not(windows))]
pub fn register_magnet_protocol(_exe: &Path) -> Result<(), String> {
    Err(t(strings::WINDOWS_ONLY).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_command_value_quotes_exe_path_and_placeholder() {
        let exe = Path::new(r"C:\Program Files\rust_torrent\rust_torrent.exe");
        assert_eq!(
            open_command_value(exe),
            r#""C:\Program Files\rust_torrent\rust_torrent.exe" "%1""#
        );
    }

    #[test]
    fn open_command_value_neutralizes_embedded_quotes() {
        let exe = Path::new("C:\\evil\" -x \"path.exe");
        let value = open_command_value(exe);
        assert_eq!(value.matches('"').count(), 4);
        assert!(value.starts_with('"'));
        assert!(value.ends_with(r#"" "%1""#));
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_registration_returns_unsupported_error() {
        let exe = Path::new("rust_torrent.exe");
        assert_eq!(
            register_torrent_association(exe),
            Err(t(strings::WINDOWS_ONLY).to_owned())
        );
        assert_eq!(
            register_magnet_protocol(exe),
            Err(t(strings::WINDOWS_ONLY).to_owned())
        );
    }
}
