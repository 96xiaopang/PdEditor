//! macOS 导出图片：与导出 PDF 相同的 WebKit1 渲染（固定浅色调色板）。
//!
//! - 总高 ≤ 单张上限（16384 输出像素 = 8192 排版 pt）：整篇一次矢量绘制
//!   （`dataWithPDFInsideRect`，低于单页 PDF 14400pt 截断限制），按 2 倍像素
//!   栅格化成一张不透明白底 PNG；
//! - 超过上限：改走与导出 PDF 完全相同的打印分页链路（A4、四边 18pt、自动分页；
//!   `@media print` 的 break-inside/avoid 让 WebKit 在块边界断页，行与代码块
//!   不会被切断），得到分页 PDF 后逐页按 2 倍像素栅格化并裁掉页边距。
//!   打印分页是 WebKit 自己的完整排版，不存在离屏「测量布局 ≠ 绘制布局」的问题
//!   （离屏 JS 测量的切点与分块绘制缓存不一致，实测会造成尾段错位，故不采用）。
//!
//! 全程主线程 AppKit / WebKit1 API，由前台任务分段驱动（与导出 PDF 相同模式）；
//! 压平（去 alpha）与写盘是纯 Rust，放后台线程。
#![allow(deprecated)]

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{AnyThread, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSGraphicsContext, NSImage,
    NSPDFImageRep,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSData, NSDictionary, NSString};

use crate::export::pdf::{A4_HEIGHT, MARGIN, WebRenderSession};

/// 输出像素倍率：2 倍像素（Retina 品质）。
pub const PIXEL_SCALE: f64 = 2.0;
/// 单张图片高度上限（输出像素）；排版高度超过 8192pt（= 16384 ÷ 2）时改用分页。
pub const MAX_OUTPUT_HEIGHT_PX: f64 = 16384.0;
/// 拆分目标段高（排版 pt）：A4 纸在正文宽度下每页的内容高度，与打印分页对齐。
pub fn target_page_height() -> f64 {
    A4_HEIGHT - 2.0 * MARGIN
}
/// 单张允许的最大排版高度 = 输出像素上限 ÷ 倍率。
pub fn max_layout_height() -> f64 {
    MAX_OUTPUT_HEIGHT_PX / PIXEL_SCALE
}

/// 从渲染好的 WebView 读取排版信息的 JS：正文宽度与总高。
/// 高度只取正文自身（article 高度与最后一个块的底边，`getBoundingClientRect`
/// 会强制 WebKit 把布局算到底）；不能取 body.scrollHeight——关滚动后它会跟着
/// 视口高走。块顶边读两遍做一致性检查：图片解码等会让排版中途失效，
/// 两遍不一致（`ok:false`）说明布局仍在变化，调用方需要重测。
const MEASURE_JS: &str = r#"(function(){var b=document.querySelector('.markdown-body');if(!b)return'null';var ks=b.children;var a1=[],a2=[];for(var i=1;i<ks.length;i++){a1.push(Math.round(ks[i].offsetTop));}var last=ks.length?ks[ks.length-1]:null;var lb=0;if(last){var r=last.getBoundingClientRect();lb=Math.round(r.bottom);}for(var i=1;i<ks.length;i++){a2.push(Math.round(ks[i].offsetTop));}var same=true;for(var i=0;i<a1.length;i++){if(a1[i]!==a2[i]){same=false;break;}}var h=Math.max(Math.round(b.offsetTop)+Math.round(b.offsetHeight),lb);return JSON.stringify({w:Math.round(b.offsetWidth),h:h,b:a2,ok:same,lb:lb});})()"#;

/// 渲染排版信息：正文宽度 / 总高 / 块边界（排除 0 与总高）。
/// `stable` = 两遍块顶边读数一致（布局已稳定）。
#[derive(Clone, Debug, PartialEq)]
pub struct PageMetrics {
    pub width: f64,
    pub height: f64,
    pub boundaries: Vec<f64>,
    pub stable: bool,
}

/// 解析测量 JS 的返回值（容错：字段缺失或非法时返回 None）。
pub fn parse_metrics_json(raw: &str) -> Option<PageMetrics> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let width = value.get("w")?.as_f64()?;
    let height = value.get("h")?.as_f64()?;
    if !(width > 0.0) || !(height > 0.0) {
        return None;
    }
    let mut boundaries: Vec<f64> = value
        .get("b")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_f64())
                .filter(|b| *b > 0.0 && *b < height)
                .collect()
        })
        .unwrap_or_default();
    boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    boundaries.dedup();
    let stable = value.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    Some(PageMetrics {
        width,
        height,
        boundaries,
        stable,
    })
}

/// 拆分计划（兜底路径用）：给定总高、候选块边界（升序、不含 0 与 total）、
/// 目标段高与单段上限，输出每张图的排版高度区间。规则：
/// - 总高 ≤ 上限时只有一段；需要拆分时逐段按目标段高（A4 等比例）附近切块，
///   所有段都 ≤ `max`，首尾相接、无重叠无缺口、覆盖 [0, total]；
/// - 切点优先取 ≤ 目标段高的最大块边界；该范围内没有边界时放宽到 ≤ `max` 的最大边界；
/// - 连块边界都没有（单个块比上限还高）时在 `s + target` 处强制切；
/// - 尾段（≤ 目标段高）单独一张，不留超高段。
pub fn plan_segments(total: f64, boundaries: &[f64], target: f64, max: f64) -> Vec<(f64, f64)> {
    debug_assert!(total > 0.0 && max > 0.0);
    let target = target.min(max).max(1.0);
    if total <= max {
        return vec![(0.0, total)];
    }
    let mut cuts: Vec<f64> = boundaries
        .iter()
        .copied()
        .filter(|b| *b > 0.0 && *b < total)
        .collect();
    cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cuts.dedup();
    let mut segments = Vec::new();
    let mut start = 0.0;
    while total - start > target {
        let cut = cuts
            .iter()
            .rev()
            .find(|&&b| b > start && b <= start + target)
            .copied()
            .or_else(|| {
                cuts.iter()
                    .rev()
                    .find(|&&b| b > start && b <= start + max)
                    .copied()
            })
            .unwrap_or_else(|| (start + target).min(total));
        segments.push((start, cut));
        start = cut;
    }
    // 最后一段：剩余内容已在目标段高内（≤ 上限）。
    segments.push((start, total));
    segments
}

/// 输出文件命名：单张 = 目标路径（无后缀补 `.png`）；多张 = 在扩展名前插 `-1`、`-2`…
/// （目标路径无后缀时直接追加 `-N.png`）。
pub fn output_paths(final_path: &Path, count: usize) -> Vec<PathBuf> {
    let as_str = final_path.to_string_lossy().into_owned();
    if count <= 1 {
        let single = if final_path.extension().is_some() {
            PathBuf::from(&as_str)
        } else {
            PathBuf::from(format!("{as_str}.png"))
        };
        return vec![single];
    }
    let (stem, ext) = match final_path.extension() {
        Some(ext) => (
            as_str
                .strip_suffix(&format!(".{}", ext.to_string_lossy()))
                .unwrap_or(&as_str)
                .to_string(),
            ext.to_string_lossy().into_owned(),
        ),
        None => (as_str.clone(), "png".to_string()),
    };
    (1..=count)
        .map(|n| PathBuf::from(format!("{stem}-{n}.{ext}")))
        .collect()
}

/// 测量已渲染 WebView 的排版信息（正文宽度、总高、块边界）。主线程调用。
pub fn measure_page(webview: &Retained<objc2_web_kit::WebView>) -> Result<PageMetrics, String> {
    let raw = unsafe {
        webview.stringByEvaluatingJavaScriptFromString(Some(&NSString::from_str(MEASURE_JS)))
    }
    .ok_or_else(|| "无法读取渲染结果".to_string())?
    .to_string();
    log::debug!("export image: metrics raw = {raw}");
    parse_metrics_json(&raw).ok_or_else(|| "渲染结果排版信息异常".to_string())
}

/// 视口拉高到指定高度：离屏 WebView 的分块绘制缓存对远离视口的区域可能是
/// 旧排版（图片高度陆续应用前的快照），把可见区域扩到整篇后配合
/// `force_display` 才能整篇重绘。注意测量高度只取正文自身
/// （不能用 body.scrollHeight——关滚动后它会跟着视口高走）。
pub fn expand_viewport_to(webview: &Retained<objc2_web_kit::WebView>, height: f64) {
    webview.setFrame(CGRect::new(
        CGPoint::ZERO,
        CGSize::new(crate::export::pdf::CONTENT_WIDTH, height.max(A4_HEIGHT)),
    ));
}

/// 强制一次完整绘制：离屏时 `displayIfNeeded` 只画可见区域，
/// 视口扩到整篇后这一步会把整篇重绘一遍。
pub fn force_display(webview: &Retained<objc2_web_kit::WebView>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(main_frame) = (unsafe { webview.mainFrame() }) else {
        return;
    };
    let Some(frame_view) = (unsafe { main_frame.frameView(mtm) }) else {
        return;
    };
    let Some(doc_view) = (unsafe { frame_view.documentView() }) else {
        return;
    };
    doc_view.displayIfNeeded();
}

/// 关闭 WebFrameView 原生滚动：长文档的滚动条会挤占内容宽度（系统「始终显示
/// 滚动条」时占 ~15pt），关掉后正文按完整宽度排版。
pub fn disable_scrolling(webview: &Retained<objc2_web_kit::WebView>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(main_frame) = (unsafe { webview.mainFrame() }) else {
        return;
    };
    let Some(frame_view) = (unsafe { main_frame.frameView(mtm) }) else {
        return;
    };
    unsafe { frame_view.setAllowsScrolling(false) };
}

/// 渲染产物：每张图的 PNG 字节、输出路径与写盘前的裁边像素
/// （分页 PDF 带 A4 页边距，需要裁掉四边 18pt 才是正文宽度）。
pub struct RenderedImages {
    pub pngs: Vec<Vec<u8>>,
    pub paths: Vec<PathBuf>,
    pub crop_inset_px: u32,
}

/// 主线程部分：测量决策 + 栅格化。返回 [`RenderedImages`]，
/// PNG 可能带全不透明的 alpha 通道，由 [`write_opaque_pngs`] 在后台去除。
pub fn render_pngs(
    session: WebRenderSession,
    final_path: &Path,
    metrics: &PageMetrics,
) -> Result<RenderedImages, String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("导出图片必须在主线程执行".to_string());
    };
    // 单张（总高 ≤ 单张上限）：整篇一次矢量绘制，按 2 倍像素栅格化。
    if metrics.height <= max_layout_height() {
        let main_frame = unsafe { session.webview().mainFrame() }
            .ok_or_else(|| "无法获取 WebKit 主 frame".to_string())?;
        let frame_view = unsafe { main_frame.frameView(mtm) }
            .ok_or_else(|| "无法获取 WebKit frame 视图".to_string())?;
        let doc_view = unsafe { frame_view.documentView() }
            .ok_or_else(|| "无法获取 WebKit 文档视图".to_string())?;
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(metrics.width, metrics.height));
        let pdf_data = doc_view.dataWithPDFInsideRect(rect);
        // WebView 在主线程释放。
        drop(session);
        let png = rasterize_pdf_data(&pdf_data, metrics.width, metrics.height)?;
        return Ok(RenderedImages {
            pngs: vec![png],
            paths: output_paths(final_path, 1),
            crop_inset_px: 0,
        });
    }
    // 多张：总高超过单张上限。改走与导出 PDF 完全相同的打印分页链路，
    // 得到分页 PDF 后逐页按 2 倍像素栅格化、裁掉页边距。
    let tmp_pdf = std::env::temp_dir().join(format!(
        "pd-editor-image-pages-{}-{}.pdf",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default()
    ));
    let print_result = WebRenderSession::run_pdf_save(&session, &tmp_pdf);
    if let Err(err) = print_result {
        let _ = std::fs::remove_file(&tmp_pdf);
        // 兜底：打印链路失败时退回按测量块边界直接切分（尽力而为）。
        log::warn!("export image: 分页 PDF 失败，退回按块边界直接切分：{err}");
        let result = render_pngs_direct(session, final_path, metrics);
        return result;
    }
    drop(session);
    let pdf_bytes = std::fs::read(&tmp_pdf).map_err(|err| format!("读取分页 PDF 失败：{err}"));
    let _ = std::fs::remove_file(&tmp_pdf);
    let pdf_bytes = pdf_bytes?;
    let ns_data = unsafe { NSData::dataWithBytes_length(pdf_bytes.as_ptr().cast(), pdf_bytes.len()) };
    let image = NSImage::initWithData(NSImage::alloc(), &ns_data)
        .ok_or_else(|| "无法解码分页 PDF".to_string())?;
    let rep = image
        .representations()
        .iter()
        .find(|r| r.isKindOfClass(NSPDFImageRep::class()))
        .map(|r| unsafe { Retained::cast_unchecked::<NSPDFImageRep>(r) })
        .ok_or_else(|| "分页 PDF 缺少图像表示".to_string())?;
    let pages = rep.pageCount();
    if pages < 1 {
        return Err("分页 PDF 没有页面".to_string());
    }
    let mut pngs = Vec::with_capacity(pages as usize);
    for page in 0..pages {
        rep.setCurrentPage(page);
        pngs.push(rasterize_pdf_page(&rep)?);
    }
    let crop_inset_px = (MARGIN * PIXEL_SCALE).round() as u32;
    Ok(RenderedImages {
        pngs,
        paths: output_paths(final_path, pages as usize),
        crop_inset_px,
    })
}

/// 兜底路径：按测量的块边界直接逐段绘制（离屏排版缓存不一致时内容可能错位，
/// 仅在打印分页链路失败时使用）。
fn render_pngs_direct(
    session: WebRenderSession,
    final_path: &Path,
    metrics: &PageMetrics,
) -> Result<RenderedImages, String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("导出图片必须在主线程执行".to_string());
    };
    let segments = plan_segments(
        metrics.height,
        &metrics.boundaries,
        target_page_height(),
        max_layout_height(),
    );
    let main_frame = unsafe { session.webview().mainFrame() }
        .ok_or_else(|| "无法获取 WebKit 主 frame".to_string())?;
    let frame_view = unsafe { main_frame.frameView(mtm) }
        .ok_or_else(|| "无法获取 WebKit frame 视图".to_string())?;
    let doc_view = unsafe { frame_view.documentView() }
        .ok_or_else(|| "无法获取 WebKit 文档视图".to_string())?;
    let mut pngs = Vec::with_capacity(segments.len());
    for &(y0, y1) in segments.iter() {
        let rect = CGRect::new(CGPoint::new(0.0, y0), CGSize::new(metrics.width, y1 - y0));
        let pdf_data = doc_view.dataWithPDFInsideRect(rect);
        pngs.push(rasterize_pdf_data(&pdf_data, metrics.width, y1 - y0)?);
    }
    // WebView 在主线程释放。
    drop(session);
    Ok(RenderedImages {
        pngs,
        paths: output_paths(final_path, segments.len()),
        crop_inset_px: 0,
    })
}

/// 后台部分：把栅格化得到的 PNG 逐张（可选裁边）压平到白底
/// （去掉 alpha 通道，保证不透明白底）后写盘。返回输出张数。
pub fn write_opaque_pngs(rendered: RenderedImages) -> Result<usize, String> {
    let RenderedImages {
        pngs,
        paths,
        crop_inset_px,
    } = rendered;
    if pngs.len() != paths.len() {
        return Err(format!(
            "输出数量不符：{} 张 ↔ {} 个路径",
            pngs.len(),
            paths.len()
        ));
    }
    for (raw, path) in pngs.iter().zip(paths.iter()) {
        let opaque = flatten_to_white(raw, crop_inset_px)?;
        std::fs::write(path, opaque)
            .map_err(|err| format!("写入图片失败 {}: {err}", path.display()))?;
    }
    Ok(pngs.len())
}

/// RGBA PNG → 白底合成后的 RGB PNG（无 alpha 通道，保证不透明白底）。
/// `crop_inset_px` > 0 时先四边裁掉对应像素（分页 PDF 的页边距）。
fn flatten_to_white(png: &[u8], crop_inset_px: u32) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(png).map_err(|err| format!("解码位图失败：{err}"))?;
    let rgba = img.to_rgba8();
    let rgba = if crop_inset_px > 0 {
        let (w, h) = (rgba.width(), rgba.height());
        let inset = crop_inset_px.min(w / 2).min(h / 2);
        image::imageops::crop_imm(
            &rgba,
            inset,
            inset,
            w.saturating_sub(2 * inset),
            h.saturating_sub(2 * inset),
        )
        .to_image()
    } else {
        rgba
    };
    let mut base = image::RgbaImage::from_pixel(
        rgba.width(),
        rgba.height(),
        image::Rgba([255, 255, 255, 255]),
    );
    image::imageops::overlay(&mut base, &rgba, 0, 0);
    let flat = image::DynamicImage::ImageRgba8(base).to_rgb8();
    let mut out = Vec::with_capacity(png.len());
    image::DynamicImage::ImageRgb8(flat)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|err| format!("编码 PNG 失败：{err}"))?;
    Ok(out)
}

/// 建一张 2 倍像素的位图（不透明白底；RGB24 上下文若被系统拒绝则回退 RGBA，
/// 整幅随后会被不透明内容覆盖 / 压平，结果同样不透明）。
fn make_bitmap_rep(px_w: isize, px_h: isize) -> Result<Retained<NSBitmapImageRep>, String> {
    let make = |spp: isize, alpha: bool, cs_name| unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px_w,
            px_h,
            8,
            spp,
            alpha,
            false,
            cs_name,
            px_w * (if alpha { 4 } else { 3 }),
            (spp * 8) as isize,
        )
    };
    let mut rep = unsafe { make(3, false, objc2_app_kit::NSDeviceRGBColorSpace) };
    if rep
        .as_ref()
        .is_none_or(|r| NSGraphicsContext::graphicsContextWithBitmapImageRep(r).is_none())
    {
        rep = unsafe { make(3, false, objc2_app_kit::NSCalibratedRGBColorSpace) };
    }
    if rep
        .as_ref()
        .is_none_or(|r| NSGraphicsContext::graphicsContextWithBitmapImageRep(r).is_none())
    {
        rep = unsafe { make(4, true, objc2_app_kit::NSCalibratedRGBColorSpace) };
    }
    rep.ok_or_else(|| "无法创建位图".to_string())
}

/// 把 PNG 表示从位图里取出来。
fn png_data_of(rep: &NSBitmapImageRep) -> Result<Vec<u8>, String> {
    let props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::dictionary();
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
        .ok_or_else(|| "PNG 编码失败".to_string())?;
    let len = png.length() as usize;
    let mut buf = vec![0u8; len];
    if len > 0 {
        unsafe { png.getBytes_length(std::ptr::NonNull::from(buf.as_mut_slice()).cast(), len) };
    }
    Ok(buf)
}

/// 把单段 / 整页 PDF 数据（正好覆盖目标区域）栅格化为 2 倍像素 PNG。
fn rasterize_pdf_data(
    pdf_data: &Retained<NSData>,
    width_pt: f64,
    height_pt: f64,
) -> Result<Vec<u8>, String> {
    let seg_image = NSImage::initWithData(NSImage::alloc(), pdf_data)
        .ok_or_else(|| "无法解码渲染 PDF 数据".to_string())?;
    let px_w = ((width_pt * PIXEL_SCALE).round() as isize).max(1);
    let px_h = ((height_pt * PIXEL_SCALE).round() as isize).max(1);
    let rep = make_bitmap_rep(px_w, px_h)?;
    // 位图以 2 倍像素存储，逻辑尺寸为排版 pt（画图坐标以逻辑 pt 计）。
    rep.setSize(CGSize::new(px_w as f64 / PIXEL_SCALE, px_h as f64 / PIXEL_SCALE));
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)
        .ok_or_else(|| "无法创建位图上下文".to_string())?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    // PDF 页面本身就是这段内容：整页 1:1 画进整幅位图（尺寸以 PDF 页面为准）。
    let page_size = seg_image.size();
    seg_image.drawInRect_fromRect_operation_fraction(
        CGRect::new(
            CGPoint::ZERO,
            CGSize::new(px_w as f64 / PIXEL_SCALE, px_h as f64 / PIXEL_SCALE),
        ),
        CGRect::new(CGPoint::ZERO, page_size),
        NSCompositingOperation::Copy,
        1.0,
    );
    NSGraphicsContext::restoreGraphicsState_class();
    png_data_of(&rep)
}

/// 把分页 PDF 的当前页整页栅格化为 2 倍像素 PNG（页边距由写盘阶段裁掉）。
fn rasterize_pdf_page(rep: &NSPDFImageRep) -> Result<Vec<u8>, String> {
    let bounds = rep.bounds();
    let px_w = ((bounds.size.width * PIXEL_SCALE).round() as isize).max(1);
    let px_h = ((bounds.size.height * PIXEL_SCALE).round() as isize).max(1);
    let bitmap = make_bitmap_rep(px_w, px_h)?;
    bitmap.setSize(CGSize::new(
        px_w as f64 / PIXEL_SCALE,
        px_h as f64 / PIXEL_SCALE,
    ));
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)
        .ok_or_else(|| "无法创建位图上下文".to_string())?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    // setCurrentPage 后 drawInRect 按 1:1 画当前页整页。
    rep.drawInRect(CGRect::new(CGPoint::ZERO, bounds.size));
    NSGraphicsContext::restoreGraphicsState_class();
    png_data_of(&bitmap)
}

#[cfg(test)]
mod plan_tests {
    use crate::export::image::{
        max_layout_height, output_paths, parse_metrics_json, plan_segments, target_page_height,
        MAX_OUTPUT_HEIGHT_PX, PIXEL_SCALE,
    };
    use std::path::{Path, PathBuf};

    /// 段区间合法性：首尾相接、无重叠无缺口、每段 ≤ max、完整覆盖 [0, total]。
    fn assert_valid(segments: &[(f64, f64)], total: f64, max: f64) {
        assert!(!segments.is_empty(), "至少一段");
        let mut cursor = 0.0;
        for &(s, e) in segments {
            assert!((s - cursor).abs() < 1e-9, "段首 {s} 应接上前段尾 {cursor}");
            assert!(e > s, "段高必须为正");
            assert!(e - s <= max + 1e-9, "段高 {} 超过上限 {max}", e - s);
            cursor = e;
        }
        assert!((cursor - total).abs() < 1e-9, "最后一段应到 total {total}");
    }

    #[test]
    fn scale_and_limits_match_spec() {
        assert_eq!(PIXEL_SCALE, 2.0);
        assert_eq!(MAX_OUTPUT_HEIGHT_PX, 16384.0);
        assert_eq!(max_layout_height(), 8192.0);
        // A4 等比例目标段高：正文宽度下每页的内容高度（595.2×841.8、边距 18）。
        let target = target_page_height();
        assert!((target - (841.8 - 36.0)).abs() < 1e-9);
        assert!(target < max_layout_height());
    }

    #[test]
    fn single_segment_when_within_limit() {
        let total = target_page_height() * 3.0;
        let segments =
            plan_segments(total, &[100.0, 500.0], target_page_height(), max_layout_height());
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0], (0.0, total));
    }

    #[test]
    fn splits_at_block_boundaries_near_target() {
        let target = target_page_height();
        let max = max_layout_height();
        // 总高超过单张上限（16384 输出像素 = 8192 排版 pt）：块边界每 ~200pt 一个。
        let total = max * 1.5;
        let boundaries: Vec<f64> = (1..)
            .map(|i| i as f64 * 200.0)
            .take_while(|b| *b < total)
            .collect();
        let segments = plan_segments(total, &boundaries, target, max);
        assert_valid(&segments, total, max);
        assert!(
            segments.len() >= 14,
            "约 15 页文档应拆 ~16 段，实际 {}",
            segments.len()
        );
        // 每个内部切点都必须落在块边界上，且段高接近目标页高。
        for &(s, cut) in &segments[..segments.len() - 1] {
            assert!(boundaries.contains(&cut), "切点 {cut} 应是块边界");
            assert!(cut - s <= target + 1e-9, "有边界可用时段高不超过目标段高");
        }
    }

    #[test]
    fn no_boundary_in_target_range_falls_back_to_any_boundary_within_limit() {
        let target = 800.0;
        let max = 1000.0;
        // 目标段高内没有边界，但 900 处有：放宽到上限内最大边界。
        let segments = plan_segments(2500.0, &[900.0, 1900.0], target, max);
        assert_valid(&segments, 2500.0, max);
        assert_eq!(
            segments,
            vec![(0.0, 900.0), (900.0, 1900.0), (1900.0, 2500.0)]
        );
    }

    #[test]
    fn tall_block_without_boundary_forces_cut_within_limit() {
        // 一个 3000pt 的巨型块（如超长代码块），边界一个没有：按目标段高强制切。
        let segments = plan_segments(3000.0, &[], 800.0, 1000.0);
        assert_valid(&segments, 3000.0, 1000.0);
        assert_eq!(
            segments,
            vec![(0.0, 800.0), (800.0, 1600.0), (1600.0, 2400.0), (2400.0, 3000.0)]
        );
    }

    #[test]
    fn parse_metrics_json_sorts_and_filters_boundaries() {
        let m = parse_metrics_json(r#"{"w":560,"h":3000,"b":[700,0,1500,3000,900,700]}"#).unwrap();
        assert_eq!(m.width, 560.0);
        assert_eq!(m.height, 3000.0);
        assert_eq!(m.boundaries, vec![700.0, 900.0, 1500.0]);
        assert!(m.stable, "缺 ok 字段时按稳定处理");
        let m = parse_metrics_json(r#"{"w":560,"h":3000,"b":[],"ok":false}"#).unwrap();
        assert!(!m.stable);
        assert!(parse_metrics_json("null").is_none());
        assert!(parse_metrics_json(r#"{"w":0,"h":10,"b":[]}"#).is_none());
        assert!(parse_metrics_json("not json").is_none());
    }

    #[test]
    fn output_paths_single_and_multi() {
        assert_eq!(
            output_paths(Path::new("/tmp/a/笔记.png"), 1),
            vec![PathBuf::from("/tmp/a/笔记.png")]
        );
        assert_eq!(
            output_paths(Path::new("/tmp/a/笔记"), 1),
            vec![PathBuf::from("/tmp/a/笔记.png")]
        );
        assert_eq!(
            output_paths(Path::new("/tmp/a/笔记.png"), 3),
            vec![
                PathBuf::from("/tmp/a/笔记-1.png"),
                PathBuf::from("/tmp/a/笔记-2.png"),
                PathBuf::from("/tmp/a/笔记-3.png"),
            ]
        );
        assert_eq!(
            output_paths(Path::new("/tmp/a/笔记"), 2),
            vec![
                PathBuf::from("/tmp/a/笔记-1.png"),
                PathBuf::from("/tmp/a/笔记-2.png")
            ]
        );
    }
}
