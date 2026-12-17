//! qBittorrent 风格矢量图标（由 egui Painter 直接绘制，不依赖外部图片资源）。
//!
//! 全部图标均为原创矢量图形，在传入的矩形内按比例居中绘制：28×28 按钮内绘制约
//! 16×16 的图标，侧栏/页签等小尺寸区域按相同比例缩放。彩色图标使用语义配色
//! （蓝/绿/红/橙/紫/灰/青），禁用态由调用方通过 [`paint_colored_icon`] 以弱化单色绘制。

use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};

/// 28×28 按钮矩形四周的内缩量（对应 16×16 图标区域）。
const ICON_INSET: f32 = 6.0;
/// 图标设计基准边长（内缩后的绘制区域）。
const ICON_DESIGN_SIZE: f32 = 28.0 - ICON_INSET * 2.0;

/// 语义配色（与 qBittorrent 桌面端图标的视觉印象一致）。
const BLUE: Color32 = Color32::from_rgb(30, 144, 255);
const GREEN: Color32 = Color32::from_rgb(50, 205, 50);
const RED: Color32 = Color32::from_rgb(255, 0, 0);
const ORANGE: Color32 = Color32::from_rgb(255, 140, 0);
const PURPLE: Color32 = Color32::from_rgb(138, 43, 226);
const GREY: Color32 = Color32::from_rgb(128, 128, 128);
const TEAL: Color32 = Color32::from_rgb(32, 178, 170);
const WHITE: Color32 = Color32::from_rgb(255, 255, 255);
const FLAME_INNER: Color32 = Color32::from_rgb(255, 214, 102);

/// 图标种类：工具栏、侧栏筛选、搜索栏、详情页签与状态栏共用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    // ---- 工具栏 ----
    /// 添加磁力链接 / URL（链环 + 加号）。
    AddLink,
    /// 添加 `.torrent` 文件（蓝色圆底 + 白色加号）。
    AddFile,
    /// 删除任务（红色垃圾桶 + 白色叉）。
    Delete,
    /// 开始任务（绿色向右实心三角形）。
    Resume,
    /// 暂停任务（橙色圆角方块）。
    Pause,
    /// 重新校验（环形箭头）。
    /// 设置（蓝色齿轮）。
    Settings,
    /// 替代限速（半圆仪表盘 + 指针）。
    AltLimits,
    // ---- 侧栏状态筛选 ----
    StatusAll,
    StatusDownloading,
    StatusSeeding,
    StatusCompleted,
    StatusRunning,
    StatusStopped,
    StatusActive,
    StatusInactive,
    StatusPaused,
    StatusUploadPaused,
    StatusDownloadPaused,
    StatusChecking,
    StatusMoving,
    StatusErrored,
    // ---- 侧栏分组项 ----
    Category,
    Tag,
    TrackerAll,
    TrackerMissing,
    TrackerError,
    TrackerOtherError,
    TrackerWarning,
    // ---- 工具栏右侧搜索 ----
    Search,
    Lock,
    // ---- 主窗口页签 ----
    TabTransfer,
    TabRss,
    TabLogs,
    // ---- 详情页签与速度按钮 ----
    DetailsGeneral,
    DetailsTracker,
    DetailsPeers,
    DetailsHttp,
    DetailsFiles,
    Speed,
    // ---- 状态栏 ----
    Flame,
    Globe,
    DownChevrons,
    UpChevrons,
}

/// 图标的语义主色（用于 [`paint_colored_icon`]）。
fn semantic_color(icon: Icon) -> Color32 {
    match icon {
        Icon::AddLink | Icon::AddFile | Icon::Settings => BLUE,
        Icon::Delete | Icon::StatusInactive | Icon::StatusErrored | Icon::TrackerError => RED,
        Icon::Resume | Icon::StatusDownloading | Icon::StatusRunning
        | Icon::StatusDownloadPaused | Icon::DownChevrons | Icon::Speed => GREEN,
        Icon::Pause | Icon::StatusAll | Icon::TrackerWarning | Icon::Lock | Icon::Flame => ORANGE,
        Icon::StatusUploadPaused | Icon::StatusSeeding => BLUE,
        Icon::StatusCompleted => PURPLE,
        Icon::StatusStopped | Icon::TrackerMissing => GREY,
        Icon::StatusActive | Icon::StatusPaused => GREEN,
        Icon::StatusChecking => TEAL,
        Icon::AltLimits => TEAL,
        Icon::StatusMoving
        | Icon::Category
        | Icon::Tag
        | Icon::TrackerAll
        | Icon::TrackerOtherError
        | Icon::Search
        | Icon::TabTransfer
        | Icon::TabRss
        | Icon::TabLogs
        | Icon::DetailsGeneral
        | Icon::DetailsTracker
        | Icon::DetailsPeers
        | Icon::DetailsHttp
        | Icon::DetailsFiles
        | Icon::UpChevrons => BLUE,
        Icon::Globe => BLUE,
    }
}

/// 计算图标绘制中心与缩放系数：28×28 矩形对应 16×16 绘制区域（缩放 1.0）。
fn icon_frame(rect: Rect) -> (Pos2, f32) {
    let side = rect.width().min(rect.height()).max(0.0);
    let inset = side * (ICON_INSET / 28.0);
    let area = rect.shrink(inset);
    let scale = if side > 0.0 {
        area.width() / ICON_DESIGN_SIZE
    } else {
        0.0
    };
    (area.center(), scale)
}

/// 以图标中心 `center` 为原点、按缩放 `s` 偏移 `(dx, dy)` 的坐标点。
fn at(center: Pos2, s: f32, dx: f32, dy: f32) -> Pos2 {
    Pos2::new(center.x + dx * s, center.y + dy * s)
}

/// 在 `rect`（通常为 28×28 按钮区域）中心以单色 `color` 绘制指定图标。
///
/// 用于禁用态或需要统一配色的场景；彩色语义配色请使用 [`paint_colored_icon`]。
#[cfg(test)]
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let (center, s) = icon_frame(rect);
    paint_shape(painter, center, s, icon, color);
}

/// 以语义彩色绘制图标；`enabled == false` 时以弱化灰色单色绘制。
pub fn paint_colored_icon(painter: &Painter, rect: Rect, icon: Icon, enabled: bool) {
    let (center, s) = icon_frame(rect);
    if !enabled {
        paint_shape(painter, center, s, icon, GREY.gamma_multiply(0.8));
        return;
    }
    match icon {
        Icon::StatusActive => {
            paint_vertical_arrow(painter, at(center, s, -3.4, 0.0), s, false, GREEN);
            paint_vertical_arrow(painter, at(center, s, 3.4, 0.0), s, true, BLUE);
        }
        Icon::StatusPaused => {
            paint_vertical_arrow(painter, at(center, s, -3.4, 0.0), s, false, GREEN);
            paint_vertical_arrow(painter, at(center, s, 3.4, 0.0), s, true, BLUE);
        }
        Icon::StatusInactive => {
            paint_vertical_arrow(painter, at(center, s, -3.4, 0.0), s, false, RED);
            paint_vertical_arrow(painter, at(center, s, 3.4, 0.0), s, true, RED);
        }
        Icon::StatusErrored => {
            painter.circle_filled(center, 6.5 * s, RED);
            paint_exclamation(painter, center, s, WHITE);
        }
        Icon::DetailsGeneral => {
            painter.circle_filled(center, 6.5 * s, BLUE);
            paint_info_glyph(painter, center, s, WHITE);
        }
        Icon::Globe => paint_globe_colored(painter, center, s),
        Icon::Flame => paint_flame_colored(painter, center, s),
        Icon::Lock => paint_lock_colored(painter, center, s),
        Icon::Delete => paint_delete(painter, center, s, RED, Some(WHITE)),
        Icon::AddFile => paint_add_file_colored(painter, center, s),
        _ => paint_shape(painter, center, s, icon, semantic_color(icon)),
    }
}

/// 单色绘制所有图标形状（多色图标退化为统一颜色）。
fn paint_shape(painter: &Painter, center: Pos2, s: f32, icon: Icon, color: Color32) {
    match icon {
        Icon::AddLink | Icon::TabTransfer => paint_shuffle_or_link(painter, center, s, icon, color),
        Icon::AddFile => paint_add_file(painter, center, s, color),
        Icon::Delete => paint_delete(painter, center, s, color, None),
        Icon::Resume | Icon::StatusRunning => paint_resume(painter, center, s, color),
        Icon::Pause => paint_pause(painter, center, s, color),
        Icon::Settings => paint_settings(painter, center, s, color),
        Icon::StatusAll => paint_shuffle(painter, center, s, color),
        Icon::StatusDownloading | Icon::StatusDownloadPaused | Icon::DownChevrons => {
            paint_double_chevron(painter, center, s, false, color);
        }
        Icon::StatusSeeding | Icon::StatusUploadPaused | Icon::UpChevrons => {
            paint_double_chevron(painter, center, s, true, color);
        }
        Icon::StatusCompleted => paint_check(painter, center, s, color),
        Icon::StatusStopped => paint_square(painter, center, s, color),
        Icon::StatusActive | Icon::StatusPaused | Icon::StatusInactive => {
            paint_vertical_arrow(painter, at(center, s, -3.4, 0.0), s, false, color);
            paint_vertical_arrow(painter, at(center, s, 3.4, 0.0), s, true, color);
        }
        Icon::StatusChecking => paint_cycle(painter, center, s, color),
        Icon::StatusMoving => paint_moving(painter, center, s, color),
        Icon::StatusErrored => {
            painter.circle_stroke(center, 5.8 * s, Stroke::new(1.8 * s, color));
            paint_exclamation(painter, center, s, color);
        }
        Icon::Category => paint_list(painter, center, s, color),
        Icon::Tag => paint_tag(painter, center, s, color),
        Icon::TrackerAll | Icon::TrackerMissing | Icon::TrackerError
        | Icon::TrackerOtherError | Icon::TrackerWarning | Icon::DetailsTracker => {
            paint_pin(painter, center, s, color);
        }
        Icon::Search => paint_search(painter, center, s, color),
        Icon::Lock => paint_lock(painter, center, s, color),
        Icon::TabRss => paint_rss(painter, center, s, color),
        Icon::TabLogs => paint_logs(painter, center, s, color),
        Icon::DetailsGeneral => {
            painter.circle_stroke(center, 5.8 * s, Stroke::new(1.8 * s, color));
            paint_info_glyph(painter, center, s, color);
        }
        Icon::DetailsPeers => paint_peers(painter, center, s, color),
        Icon::DetailsHttp => paint_http_sources(painter, center, s, color),
        Icon::DetailsFiles => paint_files(painter, center, s, color),
        Icon::Speed => paint_speed(painter, center, s, color),
        Icon::AltLimits => paint_gauge(painter, center, s, color),
        Icon::Flame => paint_flame(painter, center, s, color),
        Icon::Globe => paint_globe(painter, center, s, color),
    }
}

/// 替代限速图标：半圆仪表盘 + 指向右上方的指针。
fn paint_gauge(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let radius = 6.0 * s;
    let mut arc = Vec::with_capacity(13);
    for index in 0..=12 {
        let angle = std::f32::consts::PI * (index as f32 / 12.0);
        arc.push(Pos2::new(
            center.x - radius * angle.cos(),
            center.y - radius * angle.sin(),
        ));
    }
    painter.add(Shape::line(arc, Stroke::new(1.5 * s, color)));
    polyline(
        painter,
        vec![
            Pos2::new(center.x, center.y),
            Pos2::new(center.x + 4.0 * s, center.y - 3.6 * s),
        ],
        1.5 * s,
        color,
    );
    painter.circle_filled(center, 1.1 * s, color);
}

/// 填充三角形（带同色细描边使边缘饱满）。
fn filled_triangle(painter: &Painter, points: Vec<Pos2>, color: Color32) {
    painter.add(Shape::convex_polygon(points.clone(), color, Stroke::NONE));
    painter.add(Shape::closed_line(points, Stroke::new(0.8, color)));
}

/// 折线。
fn polyline(painter: &Painter, points: Vec<Pos2>, width: f32, color: Color32) {
    painter.add(Shape::line(points, Stroke::new(width, color)));
}

/// 添加链接：蓝色相扣链环。
fn paint_add_link(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let angle = -std::f32::consts::FRAC_PI_4;
    let link_a = stadium_points(at(center, s, -2.2, 2.2), s, angle, 2.5, 2.35, 8);
    let link_b = stadium_points(at(center, s, 2.2, -2.2), s, angle, 2.5, 2.35, 8);
    let stroke = Stroke::new(1.9 * s, color);
    painter.add(Shape::closed_line(link_a, stroke));
    painter.add(Shape::closed_line(link_b, stroke));
}

/// 添加链接 / 页签传输图标分发：AddLink 画链环，TabTransfer 画交叉箭头。
fn paint_shuffle_or_link(
    painter: &Painter,
    center: Pos2,
    s: f32,
    icon: Icon,
    color: Color32,
) {
    if icon == Icon::TabTransfer {
        paint_shuffle(painter, center, s, color);
    } else {
        paint_add_link(painter, center, s, color);
    }
}

/// 交叉箭头（全部 / 传输页签图标）。
fn paint_shuffle(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let stroke = 1.8 * s;
    polyline(
        painter,
        vec![
            at(center, s, -6.2, -4.2),
            at(center, s, -3.2, -4.2),
            at(center, s, 2.6, 4.2),
            at(center, s, 5.2, 4.2),
        ],
        stroke,
        color,
    );
    polyline(
        painter,
        vec![
            at(center, s, -6.2, 4.2),
            at(center, s, -3.2, 4.2),
            at(center, s, 2.6, -4.2),
            at(center, s, 5.2, -4.2),
        ],
        stroke,
        color,
    );
    for (dy, sign) in [(-4.2, 1.0), (4.2, -1.0)] {
        let _ = sign;
        filled_triangle(
            painter,
            vec![
                at(center, s, 4.6, dy - 2.4),
                at(center, s, 7.4, dy),
                at(center, s, 4.6, dy + 2.4),
            ],
            color,
        );
    }
}

/// 生成一条绕 `center` 旋转的体育场形（圆角跑道）轮廓点列，用作链环。
fn stadium_points(
    center: Pos2,
    s: f32,
    angle: f32,
    half_len: f32,
    radius: f32,
    arc_steps: usize,
) -> Vec<Pos2> {
    let mut points = Vec::with_capacity(arc_steps * 2 + 2);
    for i in 0..=arc_steps {
        let a = -std::f32::consts::FRAC_PI_2
            + std::f32::consts::PI * i as f32 / arc_steps as f32;
        points.push(Pos2::new(
            (half_len + radius * a.cos()) * s,
            radius * a.sin() * s,
        ));
    }
    for i in 0..=arc_steps {
        let a = std::f32::consts::FRAC_PI_2
            + std::f32::consts::PI * i as f32 / arc_steps as f32;
        points.push(Pos2::new(
            (-half_len + radius * a.cos()) * s,
            radius * a.sin() * s,
        ));
    }
    points
        .into_iter()
        .map(|point| {
            let (sin, cos) = angle.sin_cos();
            Pos2::new(
                center.x + point.x * cos - point.y * sin,
                center.y + point.x * sin + point.y * cos,
            )
        })
        .collect()
}

/// 添加文件（单色）：折角文件页轮廓 + 右下角加号。
fn paint_add_file(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let page_stroke = Stroke::new(1.7 * s, color);
    let page = vec![
        at(center, s, -6.2, -6.8),
        at(center, s, -1.4, -6.8),
        at(center, s, 1.4, -4.0),
        at(center, s, 1.4, 6.8),
        at(center, s, -6.2, 6.8),
    ];
    painter.add(Shape::closed_line(page, page_stroke));
    let fold = vec![
        at(center, s, -1.4, -6.8),
        at(center, s, -1.4, -4.0),
        at(center, s, 1.4, -4.0),
    ];
    painter.add(Shape::line(fold, page_stroke));
    paint_plus(painter, at(center, s, 4.7, 4.0), s, 2.0, 2.0 * s, color);
}

/// 添加文件（彩色）：蓝色圆底 + 白色加号。
fn paint_add_file_colored(painter: &Painter, center: Pos2, s: f32) {
    painter.circle_filled(center, 7.0 * s, BLUE);
    paint_plus(painter, center, s, 4.0, 2.4 * s, WHITE);
}

/// 加号。
fn paint_plus(
    painter: &Painter,
    center: Pos2,
    s: f32,
    half: f32,
    width: f32,
    color: Color32,
) {
    let stroke = Stroke::new(width, color);
    painter.line_segment(
        [at(center, s, -half, 0.0), at(center, s, half, 0.0)],
        stroke,
    );
    painter.line_segment(
        [at(center, s, 0.0, -half), at(center, s, 0.0, half)],
        stroke,
    );
}

/// 删除：垃圾桶（桶盖、把手、桶身、可选白色叉）。
fn paint_delete(
    painter: &Painter,
    center: Pos2,
    s: f32,
    color: Color32,
    cross_color: Option<Color32>,
) {
    let lid = Rect::from_min_max(
        at(center, s, -6.4, -6.4),
        at(center, s, 6.4, -3.4),
    );
    painter.rect_filled(lid, CornerRadius::same((1.2 * s).round() as u8), color);
    let handle = Rect::from_min_max(
        at(center, s, -2.2, -7.6),
        at(center, s, 2.2, -5.8),
    );
    painter.rect_filled(handle, CornerRadius::same(1), color);
    let body = vec![
        at(center, s, -5.0, -2.4),
        at(center, s, 5.0, -2.4),
        at(center, s, 3.8, 7.0),
        at(center, s, -3.8, 7.0),
    ];
    painter.add(Shape::convex_polygon(body, color, Stroke::NONE));
    if let Some(cross) = cross_color {
        let stroke = Stroke::new(1.9 * s, cross);
        let c = at(center, s, 0.0, 2.2);
        let h = 2.2;
        painter.line_segment(
            [at(c, s, -h, -h), at(c, s, h, h)],
            stroke,
        );
        painter.line_segment(
            [at(c, s, -h, h), at(c, s, h, -h)],
            stroke,
        );
    }
}

/// 开始：向右实心三角形。
fn paint_resume(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    filled_triangle(
        painter,
        vec![
            at(center, s, -4.6, -6.2),
            at(center, s, 5.8, 0.0),
            at(center, s, -4.6, 6.2),
        ],
        color,
    );
}

/// 暂停：圆角方块（单色）。
fn paint_pause(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let rect = Rect::from_min_max(at(center, s, -6.0, -6.0), at(center, s, 6.0, 6.0));
    let radius = CornerRadius::same((2.0 * s).round().max(1.0) as u8);
    painter.rect_filled(rect, radius, color);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(0.6 * s, color),
        StrokeKind::Inside,
    );
}

fn paint_settings(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_stroke(center, 4.3 * s, Stroke::new(1.7 * s, color));
    painter.circle_stroke(center, 1.9 * s, Stroke::new(1.5 * s, color));
    let tooth_stroke = Stroke::new(2.6 * s, color);
    for i in 0..8 {
        let angle = std::f32::consts::TAU * i as f32 / 8.0;
        let (sin, cos) = angle.sin_cos();
        let inner = at(center, s, 4.2 * cos, 4.2 * sin);
        let outer = at(center, s, 6.3 * cos, 6.3 * sin);
        painter.line_segment([inner, outer], tooth_stroke);
    }
}

/// 双箭头（`up == false` 指向下，`up == true` 指向上）。
fn paint_double_chevron(painter: &Painter, center: Pos2, s: f32, up: bool, color: Color32) {
    let stroke = Stroke::new(2.0 * s, color);
    for offset in [-3.0_f32, 1.8_f32] {
        let points = if up {
            vec![
                at(center, s, -5.2, offset + 2.2),
                at(center, s, 0.0, offset - 2.2),
                at(center, s, 5.2, offset + 2.2),
            ]
        } else {
            vec![
                at(center, s, -5.2, offset - 2.2),
                at(center, s, 0.0, offset + 2.2),
                at(center, s, 5.2, offset - 2.2),
            ]
        };
        polyline(painter, points, stroke.width, stroke.color);
    }
}

/// 单个竖直箭头（`up == false` 向下，`up == true` 向上）。
fn paint_vertical_arrow(painter: &Painter, center: Pos2, s: f32, up: bool, color: Color32) {
    let stroke = Stroke::new(2.0 * s, color);
    let (shaft_a, shaft_b, tip, left, right) = if up {
        (
            at(center, s, 0.0, 6.0),
            at(center, s, 0.0, -1.5),
            at(center, s, 0.0, -6.6),
            at(center, s, -3.6, -1.4),
            at(center, s, 3.6, -1.4),
        )
    } else {
        (
            at(center, s, 0.0, -6.0),
            at(center, s, 0.0, 1.5),
            at(center, s, 0.0, 6.6),
            at(center, s, -3.6, 1.4),
            at(center, s, 3.6, 1.4),
        )
    };
    painter.line_segment([shaft_a, shaft_b], stroke);
    painter.add(Shape::convex_polygon(
        vec![tip, left, right],
        color,
        Stroke::NONE,
    ));
}

/// 对勾（完成）。
fn paint_check(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    polyline(
        painter,
        vec![
            at(center, s, -6.0, 0.4),
            at(center, s, -1.8, 4.8),
            at(center, s, 6.2, -4.8),
        ],
        2.6 * s,
        color,
    );
}

/// 实心方块（已停止）。
fn paint_square(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let rect = Rect::from_min_max(at(center, s, -5.8, -5.8), at(center, s, 5.8, 5.8));
    let radius = CornerRadius::same((1.2 * s).round().max(1.0) as u8);
    painter.rect_filled(rect, radius, color);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(0.6 * s, color),
        StrokeKind::Inside,
    );
}

/// 环形箭头（正在检查）。
fn paint_cycle(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.9 * s, color);
    for (start, sweep) in [(-0.4_f32, 2.5_f32), (std::f32::consts::PI - 0.4, 2.5)] {
        let radius = 4.6;
        let steps = 14_usize;
        let mut points = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let angle = start + sweep * i as f32 / steps as f32;
            points.push(at(center, s, radius * angle.cos(), radius * angle.sin()));
        }
        painter.add(Shape::line(points, stroke));
        let end_angle = start + sweep;
        let end = at(center, s, radius * end_angle.cos(), radius * end_angle.sin());
        let tangent = egui::vec2(-end_angle.sin(), end_angle.cos()) * s;
        let normal = egui::vec2(-tangent.y, tangent.x);
        let tip = end + tangent * 2.6;
        let base = end - tangent * 0.3;
        painter.add(Shape::convex_polygon(
            vec![tip, base + normal * 2.0, base - normal * 2.0],
            color,
            Stroke::NONE,
        ));
    }
}

/// 正在移动：圆环 + 左右小箭头。
fn paint_moving(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_stroke(center, 5.4 * s, Stroke::new(1.8 * s, color));
    let stroke = Stroke::new(1.8 * s, color);
    painter.line_segment(
        [at(center, s, -3.0, 0.0), at(center, s, 3.0, 0.0)],
        stroke,
    );
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, -4.6, 0.0),
            at(center, s, -1.8, -2.0),
            at(center, s, -1.8, 2.0),
        ],
        color,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, 4.6, 0.0),
            at(center, s, 1.8, -2.0),
            at(center, s, 1.8, 2.0),
        ],
        color,
        Stroke::NONE,
    ));
}

/// 感叹号（错误图标内部 / 单色模式）。
fn paint_exclamation(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let bar = Rect::from_min_max(at(center, s, -1.1, -4.2), at(center, s, 1.1, 1.4));
    painter.rect_filled(bar, CornerRadius::same(1), color);
    painter.circle_filled(at(center, s, 0.0, 3.8), 1.2 * s, color);
}

/// 列表（类别）。
fn paint_list(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.8 * s, color);
    for dy in [-4.4_f32, 0.0, 4.4] {
        painter.circle_filled(at(center, s, -5.2, dy), 1.3 * s, color);
        painter.line_segment(
            [at(center, s, -2.2, dy), at(center, s, 6.2, dy)],
            stroke,
        );
    }
}

/// 标签（旋转 45° 的菱形 + 孔）。
fn paint_tag(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let points = vec![
        at(center, s, -6.2, -1.6),
        at(center, s, -1.6, -6.2),
        at(center, s, 6.2, 1.6),
        at(center, s, 1.6, 6.2),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    painter.circle_filled(at(center, s, -2.2, -2.2), 1.3 * s, WHITE);
}

/// 地图图钉（Tracker 分组）。
fn paint_pin(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_filled(at(center, s, 0.0, -2.0), 4.4 * s, color);
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, -3.6, 0.6),
            at(center, s, 3.6, 0.6),
            at(center, s, 0.0, 7.2),
        ],
        color,
        Stroke::NONE,
    ));
    painter.circle_filled(at(center, s, 0.0, -2.0), 1.7 * s, WHITE);
}

/// 放大镜（搜索框）。
fn paint_search(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_stroke(
        at(center, s, -1.6, -1.6),
        4.2 * s,
        Stroke::new(2.0 * s, color),
    );
    painter.line_segment(
        [at(center, s, 1.6, 1.6), at(center, s, 6.2, 6.2)],
        Stroke::new(2.4 * s, color),
    );
}

/// 挂锁（单色）。
fn paint_lock(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let body = Rect::from_min_max(at(center, s, -5.0, -0.6), at(center, s, 5.0, 6.6));
    painter.rect_filled(body, CornerRadius::same((1.4 * s).round().max(1.0) as u8), color);
    let mut arc = Vec::with_capacity(17);
    for i in 0..=16 {
        let angle = std::f32::consts::PI + std::f32::consts::PI * i as f32 / 16.0;
        arc.push(at(center, s, 3.4 * angle.cos(), -0.6 + 3.4 * angle.sin()));
    }
    painter.add(Shape::line(arc, Stroke::new(2.0 * s, color)));
}

/// 挂锁（彩色）：橙色锁身 + 右下小下拉箭头。
fn paint_lock_colored(painter: &Painter, center: Pos2, s: f32) {
    paint_lock(painter, at(center, s, -0.6, 0.0), s, ORANGE);
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, 4.6, 4.6),
            at(center, s, 7.8, 4.6),
            at(center, s, 6.2, 7.0),
        ],
        ORANGE,
        Stroke::NONE,
    ));
}

/// RSS 图标（点 + 两条弧线）。
fn paint_rss(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let origin = at(center, s, -5.6, 5.6);
    painter.circle_filled(origin, 1.6 * s, color);
    for radius in [4.4_f32, 8.0_f32] {
        let mut points = Vec::with_capacity(13);
        for i in 0..=12 {
            let angle = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::FRAC_PI_2 * i as f32 / 12.0;
            points.push(at(
                origin,
                s,
                radius * angle.cos(),
                radius * angle.sin(),
            ));
        }
        painter.add(Shape::line(points, Stroke::new(1.9 * s, color)));
    }
}

/// 日志图标（文档外框 + 三条文本线）。
fn paint_logs(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let frame = vec![
        at(center, s, -5.0, -6.0),
        at(center, s, 5.0, -6.0),
        at(center, s, 5.0, 6.0),
        at(center, s, -5.0, 6.0),
    ];
    painter.add(Shape::closed_line(frame, Stroke::new(1.8 * s, color)));
    for offset in [-2.4_f32, 0.6, 3.6] {
        painter.add(Shape::line(
            vec![at(center, s, -2.8, offset), at(center, s, 2.8, offset)],
            Stroke::new(1.6 * s, color),
        ));
    }
}

/// 信息图标内部（白色 i）。
fn paint_info_glyph(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_filled(at(center, s, 0.0, -3.4), 1.15 * s, color);
    let bar = Rect::from_min_max(at(center, s, -1.05, -0.8), at(center, s, 1.05, 4.2));
    painter.rect_filled(bar, CornerRadius::same(1), color);
}

/// 用户/节点（双人剪影）。
fn paint_peers(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_filled(at(center, s, -2.6, -2.6), 2.4 * s, color);
    let body_a = Rect::from_min_max(at(center, s, -5.8, 0.6), at(center, s, 0.6, 5.8));
    painter.rect_filled(body_a, CornerRadius::same((2.2 * s).round().max(1.0) as u8), color);
    painter.circle_filled(at(center, s, 2.8, -2.6), 2.4 * s, color);
    let body_b = Rect::from_min_max(at(center, s, 0.0, 0.6), at(center, s, 5.8, 5.8));
    painter.rect_filled(body_b, CornerRadius::same((2.2 * s).round().max(1.0) as u8), color);
}

/// HTTP 源（堆叠的圆柱/数据库）。
fn paint_http_sources(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let radius = CornerRadius::same((1.6 * s).round().max(1.0) as u8);
    for (top, bottom) in [(-6.4_f32, -2.6_f32), (-1.8, 2.0), (2.8, 6.6)] {
        let rect = Rect::from_min_max(at(center, s, -5.8, top), at(center, s, 5.8, bottom));
        painter.rect_filled(rect, radius, color);
    }
}

/// 内容（文件页）。
fn paint_files(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let page = Rect::from_min_max(at(center, s, -5.6, -6.4), at(center, s, 5.6, 6.4));
    painter.rect_filled(page, CornerRadius::same((1.6 * s).round().max(1.0) as u8), color);
    let line = Stroke::new(1.5 * s, WHITE);
    for dy in [-2.6_f32, 0.4, 3.4] {
        painter.line_segment(
            [at(center, s, -3.2, dy), at(center, s, 3.2, dy)],
            line,
        );
    }
}

/// 速度（柱状图）。
fn paint_speed(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    let radius = CornerRadius::same(1);
    for (x, top) in [(-5.6_f32, 1.0_f32), (-1.4, -2.6), (2.8, -6.0)] {
        let bar = Rect::from_min_max(at(center, s, x, top), at(center, s, x + 2.8, 6.2));
        painter.rect_filled(bar, radius, color);
    }
}

/// 火焰（单色）。
fn paint_flame(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, 0.6, -7.2),
            at(center, s, 4.0, -1.4),
            at(center, s, 4.6, 3.0),
            at(center, s, 2.2, 6.6),
            at(center, s, -2.2, 6.6),
            at(center, s, -4.6, 3.0),
            at(center, s, -3.4, -1.0),
            at(center, s, -1.2, -3.0),
        ],
        color,
        Stroke::NONE,
    ));
}

/// 火焰（彩色）：橙色外焰 + 浅黄内焰。
fn paint_flame_colored(painter: &Painter, center: Pos2, s: f32) {
    paint_flame(painter, center, s, ORANGE);
    painter.add(Shape::convex_polygon(
        vec![
            at(center, s, 0.2, -1.6),
            at(center, s, 2.2, 2.6),
            at(center, s, 1.2, 5.6),
            at(center, s, -1.4, 5.6),
            at(center, s, -2.4, 2.6),
        ],
        FLAME_INNER,
        Stroke::NONE,
    ));
}

/// 地球/网络（单色）。
fn paint_globe(painter: &Painter, center: Pos2, s: f32, color: Color32) {
    painter.circle_stroke(center, 5.8 * s, Stroke::new(1.6 * s, color));
    let mut meridian = Vec::with_capacity(17);
    for i in 0..=16 {
        let angle = std::f32::consts::TAU * i as f32 / 16.0;
        meridian.push(at(center, s, 2.6 * angle.sin(), 5.8 * angle.cos()));
    }
    painter.add(Shape::line(meridian, Stroke::new(1.2 * s, color)));
    painter.line_segment(
        [at(center, s, -5.8, 0.0), at(center, s, 5.8, 0.0)],
        Stroke::new(1.2 * s, color),
    );
}

/// 地球/网络（彩色）：蓝色球体 + 绿色弧线。
fn paint_globe_colored(painter: &Painter, center: Pos2, s: f32) {
    painter.circle_stroke(center, 5.8 * s, Stroke::new(1.7 * s, BLUE));
    let mut meridian = Vec::with_capacity(17);
    for i in 0..=16 {
        let angle = std::f32::consts::TAU * i as f32 / 16.0;
        meridian.push(at(center, s, 2.6 * angle.sin(), 5.8 * angle.cos()));
    }
    painter.add(Shape::line(meridian, Stroke::new(1.3 * s, GREEN)));
    painter.line_segment(
        [at(center, s, -5.8, 0.0), at(center, s, 5.8, 0.0)],
        Stroke::new(1.3 * s, BLUE),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ICONS: [Icon; 37] = [
        Icon::AddLink,
        Icon::AddFile,
        Icon::Delete,
        Icon::Resume,
        Icon::Pause,
        Icon::Settings,
        Icon::StatusAll,
        Icon::StatusDownloading,
        Icon::StatusSeeding,
        Icon::StatusCompleted,
        Icon::StatusRunning,
        Icon::StatusStopped,
        Icon::StatusActive,
        Icon::StatusInactive,
        Icon::StatusPaused,
        Icon::StatusUploadPaused,
        Icon::StatusDownloadPaused,
        Icon::StatusChecking,
        Icon::StatusMoving,
        Icon::StatusErrored,
        Icon::Category,
        Icon::Tag,
        Icon::TrackerAll,
        Icon::TrackerMissing,
        Icon::TrackerError,
        Icon::TrackerOtherError,
        Icon::TrackerWarning,
        Icon::Search,
        Icon::Lock,
        Icon::TabTransfer,
        Icon::TabRss,
        Icon::TabLogs,
        Icon::DetailsGeneral,
        Icon::DetailsTracker,
        Icon::DetailsPeers,
        Icon::DetailsHttp,
        Icon::DetailsFiles,
    ];

    fn painted_bounds(ctx: &egui::Context, rect: Rect, draw: impl FnOnce(&Painter)) -> Rect {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        let mut draw = Some(draw);
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let painter = ui.painter().clone();
                if let Some(draw) = draw.take() {
                    draw(&painter);
                }
            },
        );
        let bounds = output
            .shapes
            .iter()
            .map(|clipped| clipped.shape.visual_bounding_rect())
            .filter(|bounds| *bounds != Rect::NOTHING)
            .fold(Rect::NOTHING, |acc, bounds| acc.union(bounds));
        output.drop_without_applying_deltas();
        let _ = rect;
        bounds
    }

    #[test]
    fn every_icon_paints_inside_button_rect() {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), egui::vec2(28.0, 28.0));
        let color = Color32::from_rgb(200, 200, 200);

        for icon in ALL_ICONS {
            for colored in [false, true] {
                let ctx = egui::Context::default();
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let painter = ui.painter().clone();
                        if colored {
                            paint_colored_icon(&painter, rect, icon, true);
                        } else {
                            paint_icon(&painter, rect, icon, color);
                        }
                    },
                );

                let painted: Vec<_> = output
                    .shapes
                    .iter()
                    .filter(|clipped| {
                        clipped.shape.visual_bounding_rect() != Rect::NOTHING
                    })
                    .collect();
                assert!(
                    !painted.is_empty(),
                    "{icon:?} (colored={colored}) should paint at least one shape"
                );
                for clipped in painted {
                    let bounds = clipped.shape.visual_bounding_rect();
                    assert!(
                        bounds.is_finite(),
                        "{icon:?} painted non-finite bounds: {bounds:?}"
                    );
                    assert!(
                        rect.expand(0.5).contains_rect(bounds),
                        "{icon:?} (colored={colored}) painted shape {bounds:?} outside button rect {rect:?}"
                    );
                }
                output.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn icon_receives_button_rect_and_centers_within_inset() {
        let rect = Rect::from_min_size(Pos2::new(20.0, 30.0), egui::vec2(28.0, 28.0));
        let ctx = egui::Context::default();
        let bounds = painted_bounds(&ctx, rect, |painter| {
            paint_icon(painter, rect, Icon::Pause, Color32::WHITE);
        });
        assert!((bounds.center().x - rect.center().x).abs() < 0.5);
        assert!((bounds.center().y - rect.center().y).abs() < 0.5);
        assert!(bounds.width() <= 16.0 + 1.0);
        assert!(bounds.height() <= 16.0 + 1.0);
    }

    #[test]
    fn small_sidebar_icons_scale_down_and_stay_inside_rect() {
        let rect = Rect::from_min_size(Pos2::new(4.0, 4.0), egui::vec2(14.0, 14.0));
        for icon in [Icon::StatusAll, Icon::StatusErrored, Icon::TrackerAll] {
            let ctx = egui::Context::default();
            let bounds = painted_bounds(&ctx, rect, |painter| {
                paint_colored_icon(painter, rect, icon, true);
            });
            assert!(bounds.is_finite());
            assert!(
                rect.expand(0.5).contains_rect(bounds),
                "{icon:?} small icon {bounds:?} outside {rect:?}"
            );
            assert!(bounds.width() > 3.0 && bounds.width() <= 12.0);
        }
    }
}
