//! 程序化生成应用/托盘图标：蓝绿渐变圆角底 + 白色圆环与下载箭头，不依赖外部资源。

use eframe::egui;

/// 应用窗口图标边长（像素）。
pub const APP_ICON_SIZE: u32 = 64;
/// 托盘图标边长（像素）。
pub const TRAY_ICON_SIZE: u32 = 32;

/// 生成 `size × size` 的 RGBA 像素（未预乘 alpha）。
/// 背景为蓝到青绿的渐变圆角方块，前景为白色圆环与向下下载箭头；圆角外完全透明。
pub fn icon_rgba(size: u32) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let side = size as usize;
    let mut pixels = vec![0u8; side.saturating_mul(side).saturating_mul(4)];
    let size_f = size as f32;
    // 归一化坐标（约 [-1, 1]）下 1 像素对应的宽度，用于抗锯齿覆盖率。
    let pixel = 2.0 / size_f;
    for y in 0..side {
        for x in 0..side {
            let u = (x as f32 + 0.5) * 2.0 / size_f - 1.0;
            let v = (y as f32 + 0.5) * 2.0 / size_f - 1.0;
            // 圆角方块 SDF：边角外像素透明。
            let half = 0.94;
            let radius = 0.30;
            let qx = (u.abs() - (half - radius)).max(0.0);
            let qy = (v.abs() - (half - radius)).max(0.0);
            let box_distance = (qx * qx + qy * qy).sqrt() - radius;
            let alpha = coverage(box_distance, pixel);
            if alpha <= 0.0 {
                continue;
            }
            // 蓝 → 青绿对角渐变。
            let t = (((u + 1.0) * 0.5) * 0.55 + ((v + 1.0) * 0.5) * 0.45).clamp(0.0, 1.0);
            let bg_r = 37.0 + (16.0 - 37.0) * t;
            let bg_g = 99.0 + (185.0 - 99.0) * t;
            let bg_b = 235.0 + (166.0 - 235.0) * t;

            // 白色圆环。
            let center_distance = (u * u + v * v).sqrt();
            let ring = coverage((center_distance - 0.56).abs() - 0.085, pixel);
            // 下载箭杆（竖直矩形，标准 SDF：内部为负值）。
            let shaft_dx = u.abs() - 0.085;
            let shaft_dy = (v + 0.10).abs() - 0.27;
            let shaft_outside = (shaft_dx.max(0.0).powi(2) + shaft_dy.max(0.0).powi(2)).sqrt();
            let shaft_distance = shaft_outside + shaft_dx.max(shaft_dy).min(0.0);
            let shaft = coverage(shaft_distance, pixel);
            // 下载箭头（向下三角形）。
            let head = arrow_head_coverage(u, v, pixel);
            let ink = ring.max(shaft).max(head).clamp(0.0, 1.0);

            let r = bg_r + (255.0 - bg_r) * ink;
            let g = bg_g + (255.0 - bg_g) * ink;
            let b = bg_b + (255.0 - bg_b) * ink;
            let index = (y * side + x) * 4;
            pixels[index] = r.round().clamp(0.0, 255.0) as u8;
            pixels[index + 1] = g.round().clamp(0.0, 255.0) as u8;
            pixels[index + 2] = b.round().clamp(0.0, 255.0) as u8;
            pixels[index + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    pixels
}

/// 窗口/任务栏应用图标。
pub fn app_icon() -> egui::IconData {
    egui::IconData {
        rgba: icon_rgba(APP_ICON_SIZE),
        width: APP_ICON_SIZE,
        height: APP_ICON_SIZE,
    }
}

/// 托盘图标原始数据：`( rgba, width, height )`，固定 32×32。
pub fn tray_icon_data() -> (Vec<u8>, u32, u32) {
    (icon_rgba(TRAY_ICON_SIZE), TRAY_ICON_SIZE, TRAY_ICON_SIZE)
}

/// 向下箭头三角形的有符号距离覆盖率。
fn arrow_head_coverage(u: f32, v: f32, pixel: f32) -> f32 {
    let base = 0.03;
    let tip = 0.42;
    let half_width = 0.30;
    // 三角形内部满足：base <= v <= tip 且 (tip - base) * |u| + half_width * v - half_width * tip <= 0。
    let edge = ((tip - base) * u.abs() + half_width * v - half_width * tip)
        / ((tip - base) * (tip - base) + half_width * half_width).sqrt();
    let signed_distance = (base - v).max(v - tip).max(edge);
    coverage(signed_distance, pixel)
}

/// 依据有符号距离（负值在内部）计算 1 像素宽抗锯齿覆盖率。
fn coverage(signed_distance: f32, pixel: f32) -> f32 {
    if pixel <= 0.0 {
        return if signed_distance <= 0.0 { 1.0 } else { 0.0 };
    }
    (0.5 - signed_distance / pixel).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_rgba_length_and_nontransparent_pixels() {
        let size = 32u32;
        let rgba = icon_rgba(size);
        assert_eq!(rgba.len(), (size * size * 4) as usize);
        assert!(rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
        assert!(rgba.chunks_exact(4).any(|pixel| pixel[3] == 0));
        // 中心像素位于白色下载箭杆上。
        let center_index = (((size / 2) * size + size / 2) * 4) as usize;
        assert!(rgba[center_index] > 200);
        assert!(rgba[center_index + 1] > 200);
        assert!(rgba[center_index + 2] > 200);
        assert_eq!(rgba[center_index + 3], 255);
    }

    #[test]
    fn icon_rgba_zero_size_is_empty() {
        assert!(icon_rgba(0).is_empty());
    }

    #[test]
    fn tray_icon_data_is_32_square() {
        let (rgba, width, height) = tray_icon_data();
        assert_eq!((width, height), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn app_icon_matches_icon_size() {
        let icon = app_icon();
        assert_eq!(icon.width, APP_ICON_SIZE);
        assert_eq!(icon.height, APP_ICON_SIZE);
        assert_eq!(
            icon.rgba.len(),
            (APP_ICON_SIZE * APP_ICON_SIZE * 4) as usize
        );
        assert_eq!(icon.rgba, icon_rgba(APP_ICON_SIZE));
    }
}
