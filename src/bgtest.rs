//! 后台测试模式（仅调试构建）：`PD_EDITOR_TEST_BG=1` 时应用以「零打扰」方式运行，
//! 供自动化 GUI 验证使用——不抢前台（无 Dock 图标 / ⌘Tab / 激活）、窗口放在所有
//! 显示器可见范围之外、复制粘贴与删除走隔离文件 / 目录，不触碰真实系统剪贴板与
//! 废纸篓。输入与截图全部经 gpui-kit driver（应用内事件注入 + 离屏渲染）完成。
//!
//! 必须同时设置 `PD_EDITOR_SETTINGS_DIR`（隔离设置目录），否则拒绝进入后台模式，
//! 避免把屏幕外的窗口位置写进用户真实的会话与设置。
//!
//! 相关环境变量：
//! - `PD_EDITOR_TEST_BG=1` 开启后台模式；
//! - `PD_EDITOR_TEST_CLIPBOARD_PATH=<文件>`：复制写入该文件、粘贴从该文件读
//!   （图片粘贴读同目录下同名 `.png`）；未设置时复制 / 粘贴直接丢弃并记录日志；
//! - `PD_EDITOR_TEST_TRASH_DIR=<目录>`：「移到废纸篓」改为移入该目录；
//!   未设置时删除不可用（文件菜单置灰，执行时报错通知）。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui_kit::{App, ActivationPolicy, Bounds, Pixels, Size, WindowBounds, point, px, size};

const BG_ENV: &str = "PD_EDITOR_TEST_BG";
pub(crate) const CLIPBOARD_ENV: &str = "PD_EDITOR_TEST_CLIPBOARD_PATH";
pub(crate) const TRASH_ENV: &str = "PD_EDITOR_TEST_TRASH_DIR";
/// 屏幕外窗口与显示器并集的水平余量。
const OFFSCREEN_MARGIN: f32 = 80.0;

/// 后台模式的隔离配置（进程内解析一次）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BgConfig {
    /// 复制 / 粘贴的隔离剪贴板文件；None = 不隔离，复制粘贴直接丢弃。
    clipboard_path: Option<PathBuf>,
    /// 删除的隔离「废纸篓」目录；None = 删除不可用。
    trash_dir: Option<PathBuf>,
}

static CONFIG: OnceLock<Option<BgConfig>> = OnceLock::new();

/// 纯函数：解析后台模式的进入条件与隔离配置（单测覆盖）。
/// `debug` 对应 `cfg!(debug_assertions)`。
fn resolve(
    bg_env: Option<&str>,
    settings_dir_env: Option<&str>,
    clipboard_env: Option<&str>,
    trash_env: Option<&str>,
    debug: bool,
) -> (bool, Option<BgConfig>) {
    // 明确要求 `=1`；设了别的值视为没开（提示配置错误）。
    if bg_env != Some("1") {
        return (false, None);
    }
    if !debug {
        return (false, None);
    }
    // 必须有隔离设置目录：防止屏幕外窗口位置写入真实会话 / 设置。
    let Some(settings_dir) = settings_dir_env.filter(|value| !value.trim().is_empty()) else {
        return (false, None);
    };
    let _ = settings_dir;
    let config = BgConfig {
        clipboard_path: clipboard_env
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from),
        trash_dir: trash_env
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from),
    };
    (true, Some(config))
}

/// 是否处于后台测试模式（懒解析一次并缓存；结果进程内不变）。
pub(crate) fn enabled() -> bool {
    config().is_some()
}

fn config() -> &'static Option<BgConfig> {
    CONFIG.get_or_init(|| {
        let (enabled, config) = resolve(
            std::env::var(BG_ENV).ok().as_deref(),
            std::env::var("PD_EDITOR_SETTINGS_DIR").ok().as_deref(),
            std::env::var(CLIPBOARD_ENV).ok().as_deref(),
            std::env::var(TRASH_ENV).ok().as_deref(),
            cfg!(debug_assertions),
        );
        if std::env::var_os(BG_ENV).is_some() && !enabled {
            log::warn!(
                "PD_EDITOR_TEST_BG 已设置但未启用后台模式（需要 =1、调试构建，且设置了 \
                 PD_EDITOR_SETTINGS_DIR）"
            );
        }
        if enabled {
            log::info!("后台测试模式已启用: {config:?}");
        }
        config
    })
}

/// 进入后台模式：把激活策略设为辅助型并进一步收紧为 Prohibited。
/// 必须在打开第一个窗口 / `cx.activate` 之前调用（main 的 run 闭包开头）。
pub(crate) fn init(cx: &mut App) {
    if !enabled() {
        return;
    }
    // gpui 的公开 API：Accessory（无 Dock 图标、不进 ⌘Tab）。存进平台状态，
    // 让 gpui 后续若有请求窗口（request_windowing）也不会把策略翻回 Regular。
    cx.set_activation_policy(ActivationPolicy::Accessory);
    // Prohibited：应用完全无法被激活（`cx.activate` / `window.activate_window`
    // 既不抢前台也不抢键盘焦点）。gpui 自身的枚举没有这一档，直接对 NSApp 设置。
    #[cfg(target_os = "macos")]
    set_activation_policy_prohibited();
    #[cfg(not(target_os = "macos"))]
    {
        // 非 macOS 没有 Prohibited；Accessory 已足够（平台层会忽略激活请求）。
        let _ = cx;
    }
}

#[cfg(target_os = "macos")]
fn set_activation_policy_prohibited() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
}

/// 窗口矩形：后台模式返回「所有显示器之外」的 Windowed 位置，否则原样返回。
/// 会话恢复 / 新建窗口 / 主窗口统一走这里。
pub(crate) fn window_bounds(requested: Bounds<Pixels>, _cx: &App) -> WindowBounds {
    if !enabled() {
        return WindowBounds::Windowed(requested);
    }
    #[cfg(target_os = "macos")]
    let displays = display_bounds_cg();
    #[cfg(not(target_os = "macos"))]
    let displays: Vec<Bounds<Pixels>> = _cx.displays().iter().map(|d| d.bounds()).collect();
    let bounds = offscreen_for_displays(requested.size, &displays);
    log::info!(
        "后台模式窗口放置在屏幕之外: origin=({},{}) size={}x{} (显示器并集之外, {} 块显示器)",
        bounds.origin.x.as_f32(),
        bounds.origin.y.as_f32(),
        bounds.size.width.as_f32(),
        bounds.size.height.as_f32(),
        displays.len()
    );
    WindowBounds::Windowed(bounds)
}

/// 全部显示器的 frame（macOS）。gpui 的 `PlatformDisplay::bounds()` 会丢掉
/// 显示器原点（恒为 0,0，见 gpui_platform_macos display.rs），多显示器布局会算错，
/// 这里直接读 NSScreen 并换算到 CG 全局坐标（主屏左上为原点，y 向下）——
/// 这与 gpui 窗口 `WindowBounds` 的坐标系一致（窗口创建时按
/// `screen_frame.origin + (主屏高度 - bounds.y)` 翻转回 Cocoa，主屏 frame 为
/// (0,0) 时两者数值相等）。
#[cfg(target_os = "macos")]
fn display_bounds_cg() -> Vec<Bounds<Pixels>> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    let Some(main_thread) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(main_thread);
    let Some(primary) = screens.iter().next() else {
        return Vec::new();
    };
    // Cocoa 全局坐标（主屏左下为原点，y 向上）→ CG 全局坐标（y 向下）。
    let main_height = primary.frame().size.height as f32;
    screens
        .iter()
        .map(|screen| {
            let frame = screen.frame();
            let x = frame.origin.x as f32;
            let y = main_height - frame.origin.y as f32 - frame.size.height as f32;
            Bounds::new(
                point(px(x), px(y)),
                size(px(frame.size.width as f32), px(frame.size.height as f32)),
            )
        })
        .collect()
}

/// 纯函数：在显示器并集之外选一个窗口位置（左侧之外，留出余量）。
/// 拿不到显示器信息时放到远负坐标（正常屏幕都在 x >= 0）。
pub(crate) fn offscreen_for_displays(
    window_size: Size<Pixels>,
    displays: &[Bounds<Pixels>],
) -> Bounds<Pixels> {
    let fallback = |origin: gpui_kit::Point<Pixels>| {
        Bounds::new(origin, window_size)
    };
    if displays.is_empty() {
        return fallback(point(
            px(-(window_size.width.as_f32() + 2.0 * OFFSCREEN_MARGIN)),
            px(40.0),
        ));
    }
    let mut union = displays[0];
    for display in &displays[1..] {
        let left = union.origin.x.min(display.origin.x);
        let top = union.origin.y.min(display.origin.y);
        let right = (union.origin.x + union.size.width)
            .max(display.origin.x + display.size.width);
        let bottom = (union.origin.y + union.size.height)
            .max(display.origin.y + display.size.height);
        union = Bounds::new(point(left, top), size(right - left, bottom - top));
    }
    fallback(point(
        px(union.origin.x.as_f32() - window_size.width.as_f32() - OFFSCREEN_MARGIN),
        px(union.origin.y.as_f32() + 40.0),
    ))
}

/// 会话里记录的窗口矩形：后台模式不记录（保险层 1）。
pub(crate) fn session_window_rect(bounds: WindowBounds) -> Option<crate::settings::WindowRect> {
    session_window_rect_impl(enabled(), bounds)
}

/// 纯函数：会话窗口矩形的记录规则（单测覆盖，`enabled` 显式传入）。
fn session_window_rect_impl(
    enabled: bool,
    bounds: WindowBounds,
) -> Option<crate::settings::WindowRect> {
    if enabled {
        None
    } else {
        Some(crate::settings::WindowRect::from_window_bounds(bounds))
    }
}

/// 设置里记录的窗口矩形：后台模式不记录（保险层 2，settings.json 不出现屏幕外坐标）。
pub(crate) fn persisted_window_rect(
    bounds: WindowBounds,
) -> Option<crate::settings::WindowRect> {
    persisted_window_rect_impl(enabled(), bounds)
}

/// 纯函数：设置窗口矩形的记录规则（单测覆盖）。
fn persisted_window_rect_impl(
    enabled: bool,
    bounds: WindowBounds,
) -> Option<crate::settings::WindowRect> {
    session_window_rect_impl(enabled, bounds)
}

// ---- 剪贴板隔离 ----

/// 后台模式下的「复制」：文本写入隔离文件；未设置隔离文件时丢弃并记日志。
/// 返回是否真的写入了文件。
pub(crate) fn copy_text(text: &str, cx: &App) -> bool {
    let Some(config) = config() else {
        return false;
    };
    let Some(path) = config.clipboard_path.as_deref() else {
        log::info!("后台模式复制已丢弃（未设置 {CLIPBOARD_ENV}）: {} 字", text.chars().count());
        return false;
    };
    let _ = cx; // 保留参数方便调用点统一（未来可能带元数据）
    match write_text(path, text) {
        Ok(()) => {
            log::debug!("后台模式复制 → {}", path.display());
            true
        }
        Err(err) => {
            log::warn!("后台模式复制失败 {}: {err}", path.display());
            false
        }
    }
}

fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

/// 后台模式下的「粘贴」：从隔离文件读文本；未设置或读不到时返回 None（丢弃）。
pub(crate) fn paste_text() -> Option<String> {
    let config = config().as_ref()?;
    let path = config.clipboard_path.as_deref()?;
    match std::fs::read_to_string(path) {
        Ok(text) => {
            log::debug!("后台模式粘贴 ← {}", path.display());
            Some(text)
        }
        Err(err) => {
            log::info!("后台模式粘贴失败（{}: {err}），已丢弃", path.display());
            None
        }
    }
}

/// 后台模式下的「图片粘贴」：读隔离剪贴板文件同目录下的同名 `.png`
/// （剪贴板文件本身以 .png 结尾时直接读它）。沿用测试钩子「环境变量指定路径」的做法。
pub(crate) fn paste_image() -> Option<Vec<u8>> {
    let config = config().as_ref()?;
    let path = config.clipboard_path.as_deref()?;
    let image_path = if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png")) {
        path.to_path_buf()
    } else {
        let stem = path.file_stem()?.to_os_string();
        path.with_file_name(stem).with_extension("png")
    };
    match std::fs::read(&image_path) {
        Ok(bytes) => {
            log::debug!("后台模式图片粘贴 ← {}", image_path.display());
            Some(bytes)
        }
        Err(err) => {
            log::info!("后台模式图片粘贴失败（{}: {err}），已丢弃", image_path.display());
            None
        }
    }
}

// ---- 废纸篓隔离 ----

/// 后台模式下的删除隔离目录；None 表示删除不可用。
pub(crate) fn trash_dir() -> Option<&'static Path> {
    config()
        .as_ref()?
        .trash_dir
        .as_deref()
}

/// 文件菜单「删除…」是否置灰（后台模式且未设置隔离废纸篓目录）。
pub(crate) fn menu_delete_disabled() -> bool {
    enabled() && trash_dir().is_none()
}

/// 后台模式下的「移到废纸篓」：移动到隔离目录；未设置时直接拒绝。
/// 非 `pd-editor` 真实废纸篓，绝不触碰 `~/.Trash`。
pub(crate) fn move_to_trash(path: &Path) -> Result<(), String> {
    let Some(dir) = trash_dir() else {
        return Err(format!(
            "后台测试模式未设置 {TRASH_ENV}，删除不可用"
        ));
    };
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| path.as_os_str().to_os_string());
    let mut target = dir.join(&name);
    // 重名加毫秒时间戳后缀，避免覆盖隔离目录里的旧文件。
    if target.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let file_name = name.to_string_lossy().into_owned();
        let renamed = match file_name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{stamp}.{ext}"),
            _ => format!("{file_name}-{stamp}"),
        };
        target = dir.join(renamed);
    }
    std::fs::rename(path, &target).or_else(|err| {
        // 跨卷移动 rename 会失败：退回复制 + 删除原文件。
        if path.is_dir() {
            return Err(format!("跨卷移动目录失败: {err}"));
        }
        std::fs::copy(path, &target)
            .and_then(|_| std::fs::remove_file(path))
            .map_err(|copy_err| format!("移动到隔离废纸篓失败: {err} / {copy_err}"))
    })?;
    log::debug!("后台模式删除 → {}", target.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size, Bounds, Pixels};

    use crate::bgtest::{BgConfig, offscreen_for_displays, resolve};

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn window_size() -> gpui_kit::Size<gpui_kit::Pixels> {
        size(px(1280.0), px(800.0))
    }

    // ---- 进入条件 ----

    #[test]
    fn requires_exact_env_value_and_debug_build() {
        // 没开环境变量：不进。
        assert_eq!(resolve(None, Some("/tmp/s"), None, None, true), (false, None));
        assert_eq!(
            resolve(Some("0"), Some("/tmp/s"), None, None, true),
            (false, None)
        );
        assert_eq!(
            resolve(Some("true"), Some("/tmp/s"), None, None, true),
            (false, None)
        );
        // release 构建：拒绝。
        assert_eq!(
            resolve(Some("1"), Some("/tmp/s"), None, None, false),
            (false, None)
        );
    }

    #[test]
    fn refuses_without_isolated_settings_dir() {
        // 没有隔离设置目录：拒绝进入后台模式（防止屏幕外位置写进真实会话）。
        assert_eq!(resolve(Some("1"), None, None, None, true), (false, None));
        assert_eq!(
            resolve(Some("1"), Some("   "), None, None, true),
            (false, None)
        );
    }

    #[test]
    fn enters_with_isolated_settings_dir_and_collects_paths() {
        let (enabled, config) = resolve(
            Some("1"),
            Some("/tmp/pd-editor-dev/bgtest/settings"),
            Some("/tmp/pd-editor-dev/bgtest/clip.txt"),
            Some("/tmp/pd-editor-dev/bgtest/trash"),
            true,
        );
        assert!(enabled);
        assert_eq!(
            config,
            Some(BgConfig {
                clipboard_path: Some("/tmp/pd-editor-dev/bgtest/clip.txt".into()),
                trash_dir: Some("/tmp/pd-editor-dev/bgtest/trash".into()),
            })
        );
        // 未设置隔离变量时：进入后台模式，但复制粘贴 / 删除为「丢弃 / 不可用」。
        let (_, bare) = resolve(Some("1"), Some("/tmp/s"), None, None, true);
        assert_eq!(
            bare,
            Some(BgConfig {
                clipboard_path: None,
                trash_dir: None,
            })
        );
    }

    // ---- 屏幕外窗口位置 ----

    #[test]
    fn offscreen_sits_left_of_display_union() {
        // 双显示器并集（副屏在右侧）：
        let displays = [bounds(0.0, 0.0, 1440.0, 900.0), bounds(1440.0, 0.0, 2560.0, 1440.0)];
        let window = offscreen_for_displays(window_size(), &displays);
        // 完全在并集左侧之外（并集右边界不可能是负数，窗口右缘更小）。
        let right_edge = window.origin.x.as_f32() + window.size.width.as_f32();
        assert!(right_edge < 0.0, "窗口右缘 {right_edge} 必须在所有屏幕之外");
        // 与每个显示器都不相交。
        for display in displays {
            assert!(!intersects(window, display));
        }
        // 尺寸保持请求值。
        assert_eq!(window.size, window_size());
    }

    #[test]
    fn offscreen_handles_secondary_display_left_of_primary() {
        // 外接显示器在主屏左侧（负坐标）：窗口要放在更左侧，而不是落在外接屏上。
        let displays = [bounds(0.0, 0.0, 1440.0, 900.0), bounds(-2560.0, -200.0, 2560.0, 1440.0)];
        let window = offscreen_for_displays(window_size(), &displays);
        for display in displays {
            assert!(!intersects(window, display));
        }
    }

    #[test]
    fn offscreen_without_displays_uses_far_negative_x() {
        let window = offscreen_for_displays(window_size(), &[]);
        // 拿不到显示器信息：放在远负坐标（正常屏幕都在 x >= 0）。
        assert!(window.origin.x.as_f32() + window.size.width.as_f32() < 0.0);
        assert_eq!(window.size, window_size());
    }

    // ---- 会话 / 设置不保存窗口位置 ----

    #[test]
    fn bg_mode_never_persists_window_rect() {
        use crate::bgtest::{persisted_window_rect_impl, session_window_rect_impl};
        use gpui_kit::WindowBounds;
        let bounds = WindowBounds::Windowed(bounds(-3920.0, -416.0, 1280.0, 800.0));
        // 后台模式：会话与设置都不记录窗口位置（屏幕外坐标绝不落盘）。
        assert_eq!(session_window_rect_impl(true, bounds), None);
        assert_eq!(persisted_window_rect_impl(true, bounds), None);
        // 正常模式：与既有行为一致——记录并完整往返。
        let saved = session_window_rect_impl(false, bounds)
            .expect("正常模式必须记录窗口矩形");
        assert_eq!(saved.to_window_bounds(), Some(bounds));
    }

    fn intersects(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
        let a_right = a.origin.x.as_f32() + a.size.width.as_f32();
        let a_bottom = a.origin.y.as_f32() + a.size.height.as_f32();
        let b_right = b.origin.x.as_f32() + b.size.width.as_f32();
        let b_bottom = b.origin.y.as_f32() + b.size.height.as_f32();
        a.origin.x.as_f32() < b_right
            && b.origin.x.as_f32() < a_right
            && a.origin.y.as_f32() < b_bottom
            && b.origin.y.as_f32() < a_bottom
    }
}
