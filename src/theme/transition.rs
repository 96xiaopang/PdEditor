//! 主题切换时的圆形扩散 / 收缩动画。
//!
//! 思路对应 Web 的 View Transitions clip-path circle：
//! 切换前把旧主题整帧渲染成快照；新主题正常实时渲染，旧快照作为最上层叠加层，
//! 按"圆外"（揭示到暗色）或"圆内"（收缩到浅色）逐行绘制，形成圆形边界。

use gpui_kit::*;
use gpui_kit::base::animation::cubic_bezier;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_DURATION_MS: u64 = 700;
/// 暗→亮收缩时，实时界面从 75% 不透明度淡入到 100%。
pub const SHRINK_LIVE_MIN_OPACITY: f32 = 0.75;

#[derive(Clone)]
pub struct ThemeTransition {
    /// 旧主题整帧快照（设备像素，BGRA）。
    pub snapshot: Arc<RenderImage>,
    /// 快照拍摄时的窗口逻辑尺寸。
    pub viewport: Size<Pixels>,
    /// 圆心（触发按钮中心，窗口逻辑坐标）。
    pub center: Point<Pixels>,
    /// 能覆盖整个窗口的最大半径。
    pub end_radius: f32,
    /// 目标主题是否为暗色：true = 揭示，false = 收缩。
    pub to_dark: bool,
    pub started: Instant,
    pub duration: Duration,
}

impl ThemeTransition {
    pub fn raw_progress(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32())
            .clamp(0.0, 1.0)
    }

    /// cubic-bezier(0.4, 0, 0.2, 1) 缓动后的进度。
    pub fn eased(&self, now: Instant) -> f32 {
        cubic_bezier(0.4, 0.0, 0.2, 1.0)(self.raw_progress(now))
    }
}

/// 收缩方向下实时界面的整体不透明度。
pub fn shrink_live_opacity(eased: f32) -> f32 {
    SHRINK_LIVE_MIN_OPACITY + (1.0 - SHRINK_LIVE_MIN_OPACITY) * eased.clamp(0.0, 1.0)
}

/// 用上一帧已渲染的 scene 离屏渲染出旧主题快照，转成 GPUI 需要的 BGRA。
pub fn capture_snapshot(window: &Window) -> gpui_kit::Result<Arc<RenderImage>> {
    let render_started = Instant::now();
    let image = window.render_to_image()?;
    let render_ms = render_started.elapsed().as_secs_f32() * 1000.0;

    let convert_started = Instant::now();
    let (width, height) = image.dimensions();
    let mut bytes = image.into_raw();
    let mut min_alpha = 255u8;
    for pixel in bytes.chunks_exact_mut(4) {
        // render_to_image 返回 RGBA，RenderImage 约定 BGRA。
        pixel.swap(0, 2);
        min_alpha = min_alpha.min(pixel[3]);
    }
    if min_alpha < 255 {
        log::warn!("theme snapshot has non-opaque pixels (min alpha {min_alpha})");
    }
    let rgba =
        image::RgbaImage::from_raw(width, height, bytes).expect("snapshot buffer dimensions match");
    let frame = image::Frame::new(rgba);
    let convert_ms = convert_started.elapsed().as_secs_f32() * 1000.0;
    log::info!(
        "theme snapshot: render_to_image={render_ms:.2}ms, rgba->bgra={convert_ms:.2}ms, {}x{}",
        width,
        height
    );
    Ok(Arc::new(RenderImage::new([frame])))
}

/// 绘制叠加层，返回本帧提交的矩形数量。
pub fn paint_overlay(
    window: &mut Window,
    transition: &ThemeTransition,
    eased: f32,
    clip: Bounds<Pixels>,
) -> usize {
    let viewport = transition.viewport;
    let width = viewport.width.as_f32();
    let height = viewport.height.as_f32();
    let clip_w = clip.size.width.as_f32().min(width);
    let clip_h = clip.size.height.as_f32().min(height);
    if clip_w <= 0.0 || clip_h <= 0.0 {
        return 0;
    }

    let image_bounds = Bounds::new(point(px(0.), px(0.)), viewport);
    let center_x = transition.center.x.as_f32();
    let center_y = transition.center.y.as_f32();
    let scale = window.scale_factor();
    let mut painter = SnapshotPainter {
        window,
        snapshot: &transition.snapshot,
        image_bounds,
        scale,
        clip_w,
        clip_h,
        rects: 0,
    };

    if transition.to_dark {
        // 揭示：旧快照画在圆外，半径随进度从 0 扩到满屏。
        let r = (transition.end_radius * eased).max(0.0);
        let top_h = (center_y - r).floor().clamp(0.0, clip_h);
        if top_h > 0.0 {
            painter.rect(0.0, 0.0, clip_w, top_h);
        }
        let bottom_start = (center_y + r).ceil().clamp(0.0, clip_h);
        if bottom_start < clip_h {
            painter.rect(0.0, bottom_start, clip_w, clip_h - bottom_start);
        }
        // 中间带按 1px 逻辑像素一行扫描；d 取行内离圆心最近的边，保证旧图绝不盖进圆内。
        for y in top_h as i32..bottom_start as i32 {
            let row_top = y as f32;
            let row_bottom = row_top + 1.0;
            let d = if row_bottom <= center_y {
                center_y - row_bottom
            } else if row_top >= center_y {
                row_top - center_y
            } else {
                0.0
            };
            let hw = (r * r - d * d).max(0.0).sqrt();
            let left = center_x - hw;
            if left > 0.0 {
                painter.rect(0.0, row_top, left.min(clip_w), 1.0);
            }
            let right_start = (center_x + hw).max(0.0);
            if right_start < clip_w {
                painter.rect(right_start, row_top, clip_w - right_start, 1.0);
            }
        }
    } else {
        // 收缩：旧快照只画在圆内，半径随进度从满屏缩到 0。
        // 圆的包围盒中心在触发按钮（左下角），方形包围盒会超出窗口，
        // 而 paint_image 的 corner_radii 会被裁剪后的可视矩形再次 clamp（半径上限变成半个可视边），
        // 无法得到正确的圆，所以同样用逐行扫描线只画圆内弦。
        let r = (transition.end_radius * (1.0 - eased)).max(0.0);
        let y_start = (center_y - r).floor().clamp(0.0, clip_h) as i32;
        let y_end = (center_y + r).ceil().clamp(0.0, clip_h) as i32;
        for y in y_start..y_end {
            let row_top = y as f32;
            let row_bottom = row_top + 1.0;
            // 取行内离圆心最远的边，保证整段都在圆内（宁可少画 1px 也不让旧图漏到圆外）。
            let d = (row_top - center_y).abs().max((row_bottom - center_y).abs());
            if d >= r {
                continue;
            }
            let hw = (r * r - d * d).sqrt();
            let left = (center_x - hw).max(0.0);
            let right = (center_x + hw).min(clip_w);
            if right > left {
                painter.rect(left, row_top, right - left, 1.0);
            }
        }
    }

    painter.rects
}

struct SnapshotPainter<'a> {
    window: &'a mut Window,
    snapshot: &'a Arc<RenderImage>,
    image_bounds: Bounds<Pixels>,
    scale: f32,
    clip_w: f32,
    clip_h: f32,
    rects: usize,
}

impl SnapshotPainter<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        // 对齐到设备像素网格：paint_image 的 sub-tile 取样按比例取整，
        // 如果矩形边界落在半个设备像素上，源区域和目标区域可能差 1px 导致整行被拉伸/错位。
        let x0 = snap(x, self.scale).clamp(0.0, self.clip_w);
        let y0 = snap(y, self.scale).clamp(0.0, self.clip_h);
        let x1 = snap(x + w, self.scale).clamp(0.0, self.clip_w);
        let y1 = snap(y + h, self.scale).clamp(0.0, self.clip_h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let bounds = Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0)));
        if let Err(err) = self.window.paint_image(
            bounds,
            self.image_bounds,
            Corners::all(px(0.)),
            self.snapshot.clone(),
            0,
            false,
        ) {
            log::error!("painting theme snapshot failed: {err:#}");
        }
        self.rects += 1;
    }
}

fn snap(value: f32, scale: f32) -> f32 {
    (value * scale).round() / scale
}
