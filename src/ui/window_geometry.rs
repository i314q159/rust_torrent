//! 主窗口几何（位置 / 尺寸 / 最大化状态）的持久化与屏幕可见性校验。
//!
//! 仅真实 GUI 启动路径（[`crate::ui::run`]）与挂载了 [`WindowStore`] 的应用实例
//! 会读写数据目录下的 `window_geometry.json`；无头测试构造 `TorrentApp` 时
//! `wake=None`，不挂载存储，因此测试路径绝不读盘/写盘。
//!
//! 校验分两层：
//! 1. 加载时做结构校验（有限数值、最小尺寸、坐标量级）并裁剪超大尺寸，过滤损坏/异常脏数据；
//! 2. 首帧拿到 egui 报告的显示器尺寸后做可见性校验，窗口落在屏幕外时回退默认
//!    尺寸并居中（见 [`WindowStore::update`]）。

use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use eframe::egui::Vec2;
use serde::{Deserialize, Serialize};

/// 默认窗口内尺寸（与 `ui::run` 的 ViewportBuilder 默认值保持一致）。
pub const DEFAULT_WIDTH: f32 = 1120.0;
pub const DEFAULT_HEIGHT: f32 = 720.0;
/// 允许的最小窗口内尺寸。
pub const MIN_WIDTH: f32 = 800.0;
pub const MIN_HEIGHT: f32 = 500.0;
/// 恢复时允许的最大尺寸，过滤异常脏数据。
const MAX_WIDTH: f32 = 8192.0;
const MAX_HEIGHT: f32 = 4320.0;
/// 位置坐标的合理量级（Windows 虚拟桌面坐标范围约 ±32768）。
const MAX_POSITION_ABS: i32 = 32768;
/// 判定窗口仍可见所需的最小交集（egui 点），保证标题栏/部分客户区可见可拖回。
const MIN_VISIBLE_WIDTH: f32 = 120.0;
const MIN_VISIBLE_HEIGHT: f32 = 80.0;
/// 几何变化后的落盘防抖间隔：拖动/缩放过程中不逐帧写盘。
const SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(800);

const GEOMETRY_FILE_NAME: &str = "window_geometry.json";

/// 持久化的窗口几何。坐标为全局屏幕坐标（egui 点，与 `ViewportInfo.outer_rect` 同系）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: f32,
    pub height: f32,
    /// 是否最大化；`#[serde(default)]` 兼容旧版本缺少该字段的文件。
    #[serde(default)]
    pub maximized: bool,
}

impl WindowGeometry {
    /// 默认几何（位置 0,0 仅作占位，启动时由窗口管理器居中）。
    pub fn default_window() -> Self {
        Self {
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            maximized: false,
        }
    }

    /// 从 egui 视口外框（全局屏幕坐标，点）构造几何。
    pub fn from_outer_rect(rect: egui::Rect, maximized: bool) -> Self {
        Self {
            x: rect.min.x.round() as i32,
            y: rect.min.y.round() as i32,
            width: rect.width(),
            height: rect.height(),
            maximized,
        }
    }
}

/// 几何文件路径。
pub fn geometry_path(data_dir: &Path) -> PathBuf {
    data_dir.join(GEOMETRY_FILE_NAME)
}

/// 结构合法性：数值有限、尺寸不小于最小窗口、坐标在合理虚拟桌面范围内。
/// 超大尺寸不在此拒绝（交由 [`sanitize`] 裁剪到硬上限/显示器尺寸）。
pub fn is_structurally_valid(g: &WindowGeometry) -> bool {
    g.width.is_finite()
        && g.height.is_finite()
        && g.width >= MIN_WIDTH
        && g.height >= MIN_HEIGHT
        && g.x.unsigned_abs() <= MAX_POSITION_ABS as u32
        && g.y.unsigned_abs() <= MAX_POSITION_ABS as u32
}

/// 屏幕可见性校验：窗口与显示器矩形（原点 (0,0)、尺寸 `monitor_size`）至少有
/// 120×80 的交集。`monitor_size` 未知（`None`）或非正时不拦截，返回 `true`。
///
/// 注：egui 0.38 的 `ViewportInfo` 只提供当前显示器尺寸、不提供显示器原点，
/// 因此这里按主显示器原点 (0,0) 近似；多显示器中位于负坐标的副屏可能被误判，
/// 属于已知限制（见交付说明）。
pub fn is_visible_on_monitor(g: &WindowGeometry, monitor_size: Option<Vec2>) -> bool {
    let Some(monitor) = monitor_size else {
        return true;
    };
    if !(monitor.x > 0.0 && monitor.y > 0.0) {
        return true;
    }
    let left = g.x as f32;
    let top = g.y as f32;
    let right = left + g.width;
    let bottom = top + g.height;
    let overlap_w = (right.min(monitor.x) - left.max(0.0)).max(0.0);
    let overlap_h = (bottom.min(monitor.y) - top.max(0.0)).max(0.0);
    overlap_w >= MIN_VISIBLE_WIDTH && overlap_h >= MIN_VISIBLE_HEIGHT
}

/// 综合校验：结构非法或在已知显示器上不可见时返回 `None`（调用方回退默认）；
/// 尺寸超界时先裁剪到硬上限，已知显示器时再收敛到当前显示器尺寸，位置保持不变
/// （完全离屏由 [`WindowStore::update`] 走默认居中纠正）。
pub fn sanitize(mut g: WindowGeometry, monitor_size: Option<Vec2>) -> Option<WindowGeometry> {
    if !is_structurally_valid(&g) {
        return None;
    }
    g.width = g.width.clamp(MIN_WIDTH, MAX_WIDTH);
    g.height = g.height.clamp(MIN_HEIGHT, MAX_HEIGHT);
    if let Some(monitor) = monitor_size
        && monitor.x >= MIN_WIDTH
        && monitor.y >= MIN_HEIGHT
    {
        g.width = g.width.min(monitor.x);
        g.height = g.height.min(monitor.y);
    }
    if !is_visible_on_monitor(&g, monitor_size) {
        return None;
    }
    Some(g)
}

/// 从数据目录读取几何并做结构校验与硬上限裁剪；文件缺失、损坏或非法时均返回 `None`。
pub fn load(data_dir: &Path) -> Option<WindowGeometry> {
    let text = std::fs::read_to_string(geometry_path(data_dir)).ok()?;
    let g: WindowGeometry = serde_json::from_str(&text).ok()?;
    sanitize(g, None)
}

/// 原子写入几何（临时文件 + rename），失败返回 `io::Error`。
pub fn save(data_dir: &Path, g: &WindowGeometry) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = geometry_path(data_dir);
    let tmp = data_dir.join(format!("{GEOMETRY_FILE_NAME}.tmp"));
    let json = serde_json::to_string_pretty(g)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 真实 GUI 下的窗口几何持久化状态。
///
/// 由 `TorrentApp::attach_window_store` 在启动时挂载；无头测试不挂载，
/// 因此测试路径不会构造本结构、不会触盘。
pub struct WindowStore {
    data_dir: PathBuf,
    /// 启动时加载并交给 ViewportBuilder 恢复的几何（首帧屏幕校验用）。
    restored: Option<WindowGeometry>,
    /// 最近一次已落盘的几何（变化检测基线）。
    last_saved: Option<WindowGeometry>,
    /// 最近一次非最大化态的普通几何：最大化时只更新标志，保留普通尺寸/位置，
    /// 避免取消最大化后窗口变成显示器大小。
    last_normal: Option<WindowGeometry>,
    /// 待写入的最新几何。
    pending: Option<WindowGeometry>,
    /// 首次检测到变化的时间（防抖起点）。
    dirty_since: Option<Instant>,
    /// 首帧屏幕可见性校验/纠正是否已完成。
    screen_checked: bool,
}

impl WindowStore {
    pub fn new(data_dir: PathBuf, restored: Option<WindowGeometry>) -> Self {
        let last_normal = restored.filter(|g| !g.maximized);
        Self {
            data_dir,
            restored,
            last_saved: restored,
            last_normal,
            pending: None,
            dirty_since: None,
            screen_checked: false,
        }
    }

    /// 每帧维护：首帧屏幕可见性校验/纠正，以及变化防抖落盘。
    pub fn update(&mut self, ctx: &egui::Context) {
        let (outer_rect, maximized, minimized, monitor_size) = ctx.input(|input| {
            let viewport = input.viewport();
            (
                viewport.outer_rect,
                viewport.maximized,
                viewport.minimized,
                viewport.monitor_size,
            )
        });

        if !self.screen_checked {
            if let Some(monitor) = monitor_size {
                if let Some(rect) = outer_rect {
                    self.screen_checked = true;
                    let current = WindowGeometry::from_outer_rect(
                        rect,
                        maximized.unwrap_or(false),
                    );
                    let safe = sanitize(current, Some(monitor));
                    let off_screen = if current.maximized {
                        // 最大化时外框即显示器，必然可见；但恢复的普通态几何可能已失效，
                        // 仅重置内存中的普通态基线，不打断最大化窗口。
                        self.restored.map_or(false, |g| {
                            !g.maximized && sanitize(g, Some(monitor)).is_none()
                        })
                    } else {
                        // 结构非法或在显示器外都视为需要回退默认。
                        safe.is_none()
                    };
                    if off_screen && !current.maximized {
                        self.correct_to_default(ctx, monitor);
                        // 本帧不再把尚未更新的离屏外框作为待保存几何。
                        return;
                    } else if off_screen {
                        self.last_normal = Some(WindowGeometry::default_window());
                        self.last_saved = None;
                    } else {
                        let safe = safe.unwrap_or(current);
                        // 恢复值被裁剪到显示器/硬上限时，一次性把窗口尺寸纠正到位。
                        if !current.maximized
                            && ((safe.width - current.width).abs() > 0.5
                                || (safe.height - current.height).abs() > 0.5)
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                egui::vec2(safe.width, safe.height),
                            ));
                        }
                        self.last_normal = Some(safe);
                        self.last_saved = None;
                    }
                }
            }
            if !self.screen_checked {
                // 视口信息尚未就绪，下一帧再试。
                return;
            }
        }

        // 最小化时外框可能无效，不记录。
        if minimized == Some(true) {
            return;
        }
        let Some(rect) = outer_rect else {
            return;
        };
        let current = WindowGeometry::from_outer_rect(rect, maximized.unwrap_or(false));
        if !is_structurally_valid(&current) {
            return;
        }

        // 维护普通态几何基线；最大化时持久化的是“普通几何 + maximized 标志”。
        let to_save = if current.maximized {
            let mut geometry = self.last_normal.unwrap_or(current);
            geometry.maximized = true;
            geometry
        } else {
            self.last_normal = Some(current);
            current
        };

        if self.last_saved != Some(to_save) {
            if self.pending != Some(to_save) {
                self.pending = Some(to_save);
                self.dirty_since = Some(Instant::now());
            }
            if let Some(since) = self.dirty_since
                && since.elapsed() >= SAVE_DEBOUNCE
            {
                self.flush();
            }
        }
    }

    /// 窗口落在屏幕外时：取消最大化、恢复默认尺寸并居中到当前显示器。
    fn correct_to_default(&mut self, ctx: &egui::Context, monitor: Vec2) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            DEFAULT_WIDTH,
            DEFAULT_HEIGHT,
        )));
        let position = egui::pos2(
            (monitor.x - DEFAULT_WIDTH) * 0.5,
            (monitor.y - DEFAULT_HEIGHT) * 0.5,
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
        self.last_normal = Some(WindowGeometry::default_window());
        self.last_saved = None;
        self.pending = None;
        self.dirty_since = None;
    }

    /// 立即把待写几何落盘（退出时调用，避免防抖窗口内的最后一次变化丢失）。
    pub fn flush(&mut self) {
        let Some(geometry) = self.pending.take() else {
            return;
        };
        if save(&self.data_dir, &geometry).is_ok() {
            self.last_saved = Some(geometry);
        }
        self.dirty_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom(x: i32, y: i32, w: f32, h: f32) -> WindowGeometry {
        WindowGeometry {
            x,
            y,
            width: w,
            height: h,
            maximized: false,
        }
    }

    #[test]
    fn structural_validation_rejects_bad_values() {
        assert!(is_structurally_valid(&geom(0, 0, 1120.0, 720.0)));
        assert!(is_structurally_valid(&geom(-100, 200, 800.0, 500.0)));
        // 尺寸过小拒绝；超大尺寸不在结构层拒绝（由 sanitize 裁剪到上限）。
        assert!(!is_structurally_valid(&geom(0, 0, 799.0, 720.0)));
        assert!(!is_structurally_valid(&geom(0, 0, 1120.0, 499.0)));
        assert!(is_structurally_valid(&geom(0, 0, 9000.0, 720.0)));
        // 坐标越界。
        assert!(!is_structurally_valid(&geom(40000, 0, 1120.0, 720.0)));
        // 非有限值。
        assert!(!is_structurally_valid(&geom(0, 0, f32::NAN, 720.0)));
        assert!(!is_structurally_valid(&geom(0, 0, 1120.0, f32::INFINITY)));
    }

    #[test]
    fn visibility_check_requires_minimum_overlap() {
        let monitor = Some(Vec2::new(1920.0, 1080.0));
        // 完全在屏幕内。
        assert!(is_visible_on_monitor(&geom(100, 100, 1120.0, 720.0), monitor));
        // 部分超出右/下边界但仍有足够交集。
        assert!(is_visible_on_monitor(&geom(1500, 800, 1120.0, 720.0), monitor));
        // 完全在屏幕外（右侧）。
        assert!(!is_visible_on_monitor(&geom(2500, 100, 1120.0, 720.0), monitor));
        // 只剩标题栏宽度的窄条：交集不足，判定不可见。
        assert!(!is_visible_on_monitor(&geom(1850, 100, 1120.0, 720.0), monitor));
        // 未知显示器信息时不拦截。
        assert!(is_visible_on_monitor(&geom(99999, 99999, 1120.0, 720.0), None));
    }

    #[test]
    fn sanitize_returns_none_when_off_screen_and_clamps_oversize() {
        let monitor = Some(Vec2::new(1920.0, 1080.0));
        assert!(sanitize(geom(3000, 3000, 1120.0, 720.0), monitor).is_none());
        // 无显示器信息时按硬上限裁剪。
        let clamped = sanitize(geom(0, 0, 9000.0, 9000.0), None).expect("clamped");
        assert_eq!(clamped.width, MAX_WIDTH);
        assert_eq!(clamped.height, MAX_HEIGHT);
        // 已知显示器时进一步收敛到当前显示器尺寸，保证恢复窗口不超出屏幕。
        let fitted = sanitize(geom(0, 0, 9000.0, 9000.0), monitor).expect("fitted");
        assert_eq!(fitted.width, 1920.0);
        assert_eq!(fitted.height, 1080.0);
        // 结构非法直接 None，即使显示器未知。
        assert!(sanitize(geom(0, 0, 10.0, 10.0), None).is_none());
    }

    #[test]
    fn geometry_file_round_trips_and_loads_missing_as_none() {
        let dir = std::env::temp_dir().join(format!(
            "rust_torrent_ui_geom_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let geometry = WindowGeometry {
            x: 120,
            y: 80,
            width: 1280.0,
            height: 800.0,
            maximized: true,
        };
        save(&dir, &geometry).expect("save geometry");
        let loaded = load(&dir).expect("load geometry");
        assert_eq!(loaded, geometry);
        // 损坏文件返回 None 而不是 panic。
        std::fs::write(geometry_path(&dir), "{not json").unwrap();
        assert!(load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_returns_none_for_missing_directory() {
        let dir = std::env::temp_dir().join(format!(
            "rust_torrent_ui_geom_missing_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load(&dir).is_none());
    }

    #[test]
    fn default_geometry_matches_required_fallback_size() {
        let g = WindowGeometry::default_window();
        assert_eq!(g.width, 1120.0);
        assert_eq!(g.height, 720.0);
        assert!(!g.maximized);
    }
}
