//! 界面格式化纯函数：大小、速率、预计剩余时间、比率、进度、状态/优先级文案与默认下载目录。

use std::path::PathBuf;

use crate::session::{FilePriority, SessionConfig, TorrentState, TorrentStatus};

use super::strings;
use super::i18n::{t, t_static};

/// 格式化字节数为可读大小：`< 1024` 显示 `N B`；否则按 KiB/MiB/GiB/TiB，
/// 数值小于 10 保留 2 位小数，其余保留 1 位小数（如 `1.50 KiB`、`32.0 MiB`）。
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let label = UNITS.get(unit).copied().unwrap_or("TiB");
    if value < 10.0 {
        format!("{value:.2} {label}")
    } else {
        format!("{value:.1} {label}")
    }
}

/// 格式化速率：`0 B/s` 或 `<大小>/s`。
pub fn format_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_size(bytes_per_sec))
}

/// 格式化预计剩余时间：剩余或速率为 0 显示占位符；超过 99 小时显示上限文案；
/// 否则按 `MM:SS`（不足 1 小时）或 `HH:MM:SS` 显示。
pub fn format_eta(remaining_bytes: u64, rate: u64) -> String {
    if remaining_bytes == 0 || rate == 0 {
        return t(strings::EMPTY_VALUE).to_owned();
    }
    let seconds = u128::from(remaining_bytes).div_ceil(u128::from(rate));
    if seconds > 99 * 3600 {
        return t(strings::ETA_OVER_LIMIT).to_owned();
    }
    let seconds = seconds as u64;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// 格式化分享率：两者皆 0 显示占位符；下载为 0 且上传大于 0 显示无穷；否则保留 2 位小数。
pub fn format_ratio(uploaded: u64, downloaded: u64) -> String {
    if uploaded == 0 && downloaded == 0 {
        return t(strings::EMPTY_VALUE).to_owned();
    }
    if downloaded == 0 {
        return t(strings::INFINITY_VALUE).to_owned();
    }
    format!("{:.2}", uploaded as f64 / downloaded as f64)
}

/// 任务进度比例（0.0..=1.0）：按已选长度与已选已下载计算；
/// 已选长度为 0 时仅 Completed 视为完成（1.0），其余为 0.0。
pub fn progress_fraction(status: &TorrentStatus) -> f32 {
    if status.selected_length == 0 {
        return if status.state == TorrentState::Completed {
            1.0
        } else {
            0.0
        };
    }
    (status.selected_downloaded as f64 / status.selected_length as f64).clamp(0.0, 1.0) as f32
}

/// 任务状态的中文文案（`Completed` 沿用 qBittorrent 的“做种中”语义）。
pub fn state_label(state: TorrentState) -> &'static str {
    match state {
        TorrentState::Queued => t_static(strings::STATE_QUEUED),
        TorrentState::Downloading => t_static(strings::STATE_DOWNLOADING),
        TorrentState::Checking => t_static(strings::STATE_CHECKING),
        TorrentState::Completed => t_static(strings::STATE_SEEDING),
        TorrentState::Paused => t_static(strings::STATE_PAUSED),
        TorrentState::Failed => t_static(strings::STATE_FAILED),
    }
}

/// 文件优先级的中文文案。
pub fn file_priority_label(priority: FilePriority) -> &'static str {
    match priority {
        FilePriority::Skip => t_static(strings::PRIORITY_SKIP),
        FilePriority::Low => t_static(strings::PRIORITY_LOW),
        FilePriority::Normal => t_static(strings::PRIORITY_NORMAL),
        FilePriority::High => t_static(strings::PRIORITY_HIGH),
    }
}

/// 当前生效的下载目录：配置非空时使用配置值，否则回退到系统下载目录，
/// 再回退到当前工作目录，最终回退为空路径。
pub fn effective_download_dir(config: &SessionConfig) -> PathBuf {
    if !config.download_dir.as_os_str().is_empty() {
        return config.download_dir.clone();
    }
    dirs::download_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{TorrentId, TorrentState};

    fn make_status(
        state: TorrentState,
        selected_length: u64,
        selected_downloaded: u64,
    ) -> TorrentStatus {
        TorrentStatus {
            id: TorrentId(1),
            state,
            name: "sample".to_owned(),
            total_length: selected_length,
            downloaded: selected_downloaded,
            uploaded: 0,
            total_pieces: 10,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length,
            selected_downloaded,
            save_path: PathBuf::new(),
            ..Default::default()
        }
    }

    #[test]
    fn format_size_handles_bytes_and_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.50 KiB");
        assert!(format_size(1536).contains("KiB"));
        assert_eq!(format_size(32 * 1024 * 1024), "32.0 MiB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(format_size(1024u64 * 1024 * 1024 * 1024), "1.00 TiB");
        assert_eq!(format_size(2048u64 * 1024 * 1024 * 1024), "2.00 TiB");
        assert_eq!(
            format_size(1024u64 * 1024 * 1024 * 1024 * 1024),
            "1024.0 TiB"
        );
    }

    #[test]
    fn format_rate_uses_size_and_suffix() {
        assert_eq!(format_rate(0), "0 B/s");
        assert_eq!(format_rate(1536), "1.50 KiB/s");
        assert_eq!(format_rate(64 * 1024), "64.0 KiB/s");
    }

    #[test]
    fn format_eta_handles_placeholders_and_clock_formats() {
        assert_eq!(format_eta(0, 100), t(strings::EMPTY_VALUE));
        assert_eq!(format_eta(100, 0), t(strings::EMPTY_VALUE));
        assert_eq!(format_eta(3661, 1), "01:01:01");
        assert_eq!(format_eta(65, 1), "01:05");
        assert_eq!(format_eta(1, 1), "00:01");
        assert_eq!(format_eta(100 * 3600, 1), t(strings::ETA_OVER_LIMIT));
        assert_eq!(format_eta(99 * 3600, 1), "99:00:00");
        assert_eq!(format_eta(u64::MAX, 1), t(strings::ETA_OVER_LIMIT));
    }

    #[test]
    fn format_ratio_covers_zero_infinity_and_decimals() {
        assert_eq!(format_ratio(0, 0), t(strings::EMPTY_VALUE));
        assert_eq!(format_ratio(5, 0), t(strings::INFINITY_VALUE));
        assert_eq!(format_ratio(1_500_000, 1_000_000), "1.50");
        assert_eq!(format_ratio(0, 5), "0.00");
    }

    #[test]
    fn progress_fraction_zero_selected_length_depends_on_state() {
        let completed = make_status(TorrentState::Completed, 0, 0);
        assert_eq!(progress_fraction(&completed), 1.0);
        let queued = make_status(TorrentState::Queued, 0, 0);
        assert_eq!(progress_fraction(&queued), 0.0);
        let paused = make_status(TorrentState::Paused, 0, 0);
        assert_eq!(progress_fraction(&paused), 0.0);
    }

    #[test]
    fn progress_fraction_is_clamped_and_partial() {
        let half = make_status(TorrentState::Downloading, 200, 100);
        assert!((progress_fraction(&half) - 0.5).abs() < f32::EPSILON);
        let over = make_status(TorrentState::Downloading, 100, 250);
        assert_eq!(progress_fraction(&over), 1.0);
        let empty = make_status(TorrentState::Downloading, 100, 0);
        assert_eq!(progress_fraction(&empty), 0.0);
    }

    #[test]
    fn labels_match_strings() {
        assert_eq!(state_label(TorrentState::Queued), t(strings::STATE_QUEUED));
        assert_eq!(
            state_label(TorrentState::Downloading),
            t(strings::STATE_DOWNLOADING)
        );
        assert_eq!(
            state_label(TorrentState::Checking),
            t(strings::STATE_CHECKING)
        );
        assert_eq!(
            state_label(TorrentState::Completed),
            t(strings::STATE_SEEDING)
        );
        assert_eq!(state_label(TorrentState::Paused), t(strings::STATE_PAUSED));
        assert_eq!(state_label(TorrentState::Failed), t(strings::STATE_FAILED));
        assert_eq!(file_priority_label(FilePriority::Skip), t(strings::PRIORITY_SKIP));
        assert_eq!(file_priority_label(FilePriority::Low), t(strings::PRIORITY_LOW));
        assert_eq!(
            file_priority_label(FilePriority::Normal),
            t(strings::PRIORITY_NORMAL)
        );
        assert_eq!(file_priority_label(FilePriority::High), t(strings::PRIORITY_HIGH));
    }

    #[test]
    fn effective_download_dir_prefers_configured_value() {
        let mut config = SessionConfig::default();
        config.download_dir = PathBuf::from(r"C:\custom\dir");
        assert_eq!(
            effective_download_dir(&config),
            PathBuf::from(r"C:\custom\dir")
        );
    }

    #[test]
    fn effective_download_dir_falls_back_when_config_empty() {
        let config = SessionConfig::default();
        let expected = dirs::download_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        assert_eq!(effective_download_dir(&config), expected);
    }
}
