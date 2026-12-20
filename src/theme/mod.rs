//! 主题状态与切换入口。
//!
//! 界面配色统一走 `palette(cx)`：返回当前模式生效的调色板（内置 `LIGHT` / `DARK`
//! 或自定义主题合并后的成品）。其余代码不允许直接引用 `LIGHT` / `DARK` 取色
//! （静态量只作为默认值来源与测试基准）。gpui-kit 内置组件的颜色只通过
//! `Theme::update` 对齐过来，不使用会重载默认主题的 `Theme::change`。

pub mod custom;
pub mod palette;
pub mod transition;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::Theme as KitTheme;
use gpui_kit::component::ThemeMode as KitThemeMode;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::*;

pub use palette::{DARK, LIGHT, Palette};
pub use transition::ThemeTransition;

use crate::shell::{
    self, DIALOG_OVERLAY_OPACITY, EDITOR_FONT_SIZE, mono_family, RADIUS, RADIUS_LG, UI_FONT_SIZE,
    ui_family,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub fn opposite(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark)
    }

    pub fn from_settings(value: &str) -> Option<Self> {
        match value {
            "dark" => Some(ThemeMode::Dark),
            "light" => Some(ThemeMode::Light),
            _ => None,
        }
    }

    pub fn as_settings_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }
}

pub struct ThemeState {
    pub mode: ThemeMode,
    pub transition: Option<ThemeTransition>,
    /// 自定义主题文件扫描结果（含解析警告）。
    pub registry: Vec<Arc<custom::ThemeFile>>,
    /// 浅色模式选中的主题 id（`"builtin"` 或文件名去扩展名）。
    pub selected_light: String,
    /// 深色模式选中的主题 id。
    pub selected_dark: String,
    /// 浅色模式生效的调色板（None = 内置 LIGHT）。
    pub active_light: Option<&'static Palette>,
    /// 深色模式生效的调色板（None = 内置 DARK）。
    pub active_dark: Option<&'static Palette>,
}

impl Global for ThemeState {}

/// 注册全局主题。`PD_EDITOR_THEME` 环境变量优先于设置文件里的默认模式。
/// 依赖 `AppState`（设置）已注册与 `shell::resolve_fonts` 已执行。
pub fn init(cx: &mut App, default_mode: ThemeMode) {
    let mode = match std::env::var("PD_EDITOR_THEME") {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "dark" | "d" => ThemeMode::Dark,
            "light" | "l" | "" => ThemeMode::Light,
            other => {
                log::warn!("unknown PD_EDITOR_THEME={other:?}, using {default_mode:?}");
                default_mode
            }
        },
        Err(_) => default_mode,
    };
    // 主题选择读自设置（gpui 测试环境没有 AppState 全局：回退内置）。
    let (selected_light, selected_dark) = cx
        .try_global::<crate::state::AppState>()
        .map(|state| {
            (
                state.settings.theme_light.clone(),
                state.settings.theme_dark.clone(),
            )
        })
        .unwrap_or_else(|| {
            (
                custom::BUILTIN_ID.to_string(),
                custom::BUILTIN_ID.to_string(),
            )
        });
    cx.set_global(ThemeState {
        mode,
        transition: None,
        registry: Vec::new(),
        selected_light,
        selected_dark,
        active_light: None,
        active_dark: None,
    });
    reload_registry(cx);
    log::info!(
        "theme init: mode={mode:?}, light={:?}, dark={:?}, custom themes={}",
        cx.global::<ThemeState>().selected_light,
        cx.global::<ThemeState>().selected_dark,
        cx.global::<ThemeState>().registry.len()
    );
}

/// 主题目录（`<设置目录>/themes`）。
pub fn themes_dir(_cx: &App) -> Option<std::path::PathBuf> {
    crate::settings::data_dir().map(|dir| dir.join("themes"))
}

/// 重新扫描主题目录并应用当前选择（启动与偏好设置「重新加载」共用）。
/// 选中 id 已不存在时回退内置。
pub fn reload_registry(cx: &mut App) {
    let registry = match themes_dir(cx) {
        Some(dir) => {
            custom::scan_theme_dir(&dir, &|family| shell::font_family_installed(cx, family))
        }
        None => Vec::new(),
    };
    for theme in &registry {
        for warning in &theme.warnings {
            log::warn!("theme {:?} ({}): {warning}", theme.id, theme.file.display());
        }
    }
    let registry: Vec<Arc<custom::ThemeFile>> =
        registry.into_iter().map(Arc::new).collect();
    let (selected_light, selected_dark) = {
        let state = cx.global_mut::<ThemeState>();
        state.registry = registry;
        (state.selected_light.clone(), state.selected_dark.clone())
    };
    // 选中主题已被删除：回退内置。
    if selected_light != custom::BUILTIN_ID && find_theme(cx, &selected_light).is_none() {
        log::warn!("theme_light {selected_light:?} 不存在，回退内置主题");
        cx.global_mut::<ThemeState>().selected_light = custom::BUILTIN_ID.to_string();
    }
    if selected_dark != custom::BUILTIN_ID && find_theme(cx, &selected_dark).is_none() {
        log::warn!("theme_dark {selected_dark:?} 不存在，回退内置主题");
        cx.global_mut::<ThemeState>().selected_dark = custom::BUILTIN_ID.to_string();
    }
    apply_selections(cx);
    apply_fonts(cx);
    align_kit_theme(cx);
}

/// 按 id 找自定义主题（注册表存放在全局里，主题 id 检索后以 Arc 共享）。
pub fn find_theme(cx: &App, id: &str) -> Option<Arc<custom::ThemeFile>> {
    let state = cx.global::<ThemeState>();
    state
        .registry
        .iter()
        .find(|theme| theme.id == id)
        .cloned()
}

/// 当前模式选中的自定义主题（builtin / 未找到 / 外观不匹配时 None）。
pub fn selected_theme(cx: &App, dark: bool) -> Option<Arc<custom::ThemeFile>> {
    let id = {
        let state = cx.global::<ThemeState>();
        if dark {
            state.selected_dark.clone()
        } else {
            state.selected_light.clone()
        }
    };
    selected_theme_by_id(cx, &id, dark)
}

/// 按 id 取外观匹配的自定义主题。
fn selected_theme_by_id(cx: &App, id: &str, dark: bool) -> Option<Arc<custom::ThemeFile>> {
    if id == custom::BUILTIN_ID {
        return None;
    }
    find_theme(cx, id).filter(|theme| theme.supports(dark))
}

/// 当前模式对应的调色板（内置或自定义主题合并后的成品）。
pub fn palette(cx: &App) -> &'static Palette {
    let state = cx.global::<ThemeState>();
    match state.mode {
        ThemeMode::Light => state.active_light.unwrap_or(&LIGHT),
        ThemeMode::Dark => state.active_dark.unwrap_or(&DARK),
    }
}

/// 指定模式的调色板（导出 PDF / 图片固定走浅色主题的取色入口）。
pub fn palette_for_mode(cx: &App, dark: bool) -> &'static Palette {
    let state = cx.global::<ThemeState>();
    if dark {
        state.active_dark.unwrap_or(&DARK)
    } else {
        state.active_light.unwrap_or(&LIGHT)
    }
}

/// 把两个模式的选择解析为生效调色板（合并结果在扫描时已缓存为 `'static`，
/// 同一注册表实例重复应用返回同一指针——Markdown 视图用指针比较检测主题变化）。
fn apply_selections(cx: &mut App) {
    let (selected_light, selected_dark) = {
        let state = cx.global::<ThemeState>();
        (state.selected_light.clone(), state.selected_dark.clone())
    };
    let active_light = resolve_palette(cx, &selected_light, false);
    let active_dark = resolve_palette(cx, &selected_dark, true);
    let state = cx.global_mut::<ThemeState>();
    state.active_light = active_light;
    state.active_dark = active_dark;
}

/// 按 id 解析某模式的生效调色板（builtin 或主题不存在 / 外观不匹配时 None）。
fn resolve_palette(cx: &App, id: &str, dark: bool) -> Option<&'static Palette> {
    let theme = selected_theme_by_id(cx, id, dark)?;
    if dark {
        Some(theme.palette_dark.expect("外观匹配的深色主题必有调色板"))
    } else {
        Some(theme.palette_light.expect("外观匹配的浅色主题必有调色板"))
    }
}

/// 把当前模式选中主题的字体与排版覆盖应用到 shell 层（模式切换时也随之调用）。
pub fn apply_fonts(cx: &mut App) {
    let dark = cx.global::<ThemeState>().mode.is_dark();
    let apply = custom::FontApply::from_theme(selected_theme(cx, dark).as_deref());
    shell::set_theme_fonts(shell::ThemeFontOverrides {
        ui_family: apply.ui_family,
        mono_family: apply.mono_family,
        markdown_family: apply.markdown_family,
        base_size: apply.base_size.unwrap_or(0.0),
        line_height: apply.line_height.unwrap_or(0.0),
        content_width: apply.content_width.unwrap_or(0.0),
    });
}

/// 选择某模式的主题（`"builtin"` 或自定义主题 id）：立即生效并写设置。
/// 返回该模式的调色板是否发生变化（调用方据此刷新界面）。
pub fn select_theme(cx: &mut App, dark: bool, id: &str) -> bool {
    let id = id.trim().to_string();
    let valid = id == custom::BUILTIN_ID
        || selected_theme_by_id(cx, &id, dark).is_some();
    if !valid {
        log::warn!("select_theme: 未知的主题 id {id:?}（dark={dark}），忽略");
        return false;
    }
    let previous = palette_for_mode(cx, dark);
    {
        let state = cx.global_mut::<ThemeState>();
        if dark {
            state.selected_dark = id;
        } else {
            state.selected_light = id;
        }
    }
    apply_selections(cx);
    let changed = !std::ptr::eq(previous, palette_for_mode(cx, dark));
    let current_mode_affected = cx.global::<ThemeState>().mode.is_dark() == dark;
    if current_mode_affected {
        apply_fonts(cx);
        align_kit_theme(cx);
    }
    // 持久化两个模式的选择（一并写，保持 theme_light / theme_dark 同步）。
    let (selected_light, selected_dark) = {
        let state = cx.global::<ThemeState>();
        (state.selected_light.clone(), state.selected_dark.clone())
    };
    let snapshot = {
        let settings = &mut cx.global_mut::<crate::state::AppState>().settings;
        settings.theme_light = selected_light.clone();
        settings.theme_dark = selected_dark.clone();
        settings.clone()
    };
    crate::settings::save(&snapshot);
    log::info!("theme selection: {} -> {selected_light:?} / {selected_dark:?}", if dark { "dark" } else { "light" });
    changed
}

/// 把语法高亮的语义名解析为当前主题的 `HighlightStyle`；颜色随主题实时解析，
/// 渲染缓存里只保存语义名。
pub fn highlight_style(cx: &App, name: &str) -> Option<HighlightStyle> {
    use gpui_kit::component::input::HighlightStyleResolver as _;
    KitTheme::global(cx).highlight_theme.style(name)
}

fn build_highlight_theme(p: &Palette) -> HighlightTheme {
    let base = if p.is_dark {
        HighlightTheme::default_dark()
    } else {
        HighlightTheme::default_light()
    };
    let mut theme = (*base).clone();
    theme.name = if p.is_dark {
        "PdEditor Dark".to_string()
    } else {
        "PdEditor Light".to_string()
    };

    {
        let syntax = &mut theme.style.syntax;
        // ThemeStyle 等类型是 non_exhaustive，不能从外部字面量构造；从默认主题里
        // 取一个已有条目当模板，只改颜色与字形。
        if let Some(template) = syntax.keyword.or(syntax.comment).or(syntax.string) {
            let colored = |color: Hsla| {
                let mut style = template;
                style.color = Some(color);
                style.font_weight = None;
                style.font_style = None;
                style
            };
            let plain = || {
                let mut style = template;
                style.color = None;
                style.font_weight = None;
                style.font_style = None;
                style
            };

            syntax.attribute = Some(colored(p.syntax.attribute));
            syntax.boolean = Some(colored(p.syntax.constant));
            syntax.comment = Some(colored(p.syntax.comment));
            syntax.comment_doc = Some(colored(p.syntax.comment));
            syntax.constant = Some(colored(p.syntax.constant));
            syntax.constructor = Some(colored(p.syntax.function));
            syntax.emphasis = Some(colored(p.syntax.comment));
            syntax.emphasis_strong = Some(colored(p.syntax.constant));
            syntax.enum_ = Some(colored(p.syntax.constant));
            syntax.function = Some(colored(p.syntax.function));
            syntax.keyword = Some(colored(p.syntax.keyword));
            syntax.label = Some(colored(p.syntax.constant));
            syntax.link_text = Some(colored(p.link));
            syntax.link_uri = Some(colored(p.link));
            syntax.number = Some(colored(p.syntax.constant));
            syntax.operator = Some(plain());
            syntax.preproc = Some(colored(p.syntax.keyword));
            syntax.property = Some(colored(p.syntax.variable));
            syntax.punctuation = Some(plain());
            syntax.punctuation_bracket = Some(plain());
            syntax.punctuation_delimiter = Some(plain());
            syntax.punctuation_list_marker = Some(plain());
            syntax.punctuation_special = Some(plain());
            syntax.string = Some(colored(p.syntax.string));
            syntax.string_escape = Some(colored(p.syntax.constant));
            syntax.string_regex = Some(colored(p.syntax.constant));
            syntax.string_special = Some(colored(p.syntax.string));
            syntax.string_special_symbol = Some(colored(p.syntax.constant));
            syntax.tag = Some(colored(p.syntax.tag));
            syntax.text_code_span = Some(colored(p.syntax.string));
            syntax.text_literal = Some(colored(p.syntax.string));
            syntax.title = Some(colored(p.syntax.function));
            syntax.type_ = Some(colored(p.syntax.constant));
            syntax.variable = Some(colored(p.syntax.variable));
            syntax.variable_special = Some(colored(p.syntax.keyword));
            syntax.variant = Some(colored(p.syntax.variable));
        }
    }

    theme.style.editor_background = Some(p.surface);
    theme.style.editor_foreground = Some(p.fg);
    theme.style.editor_active_line = Some(p.current_line_bg);
    theme.style.editor_line_number = Some(p.fg_muted);
    theme.style.editor_active_line_number = Some(p.fg_secondary);
    theme.style.editor_gutter_background = Some(p.surface);
    theme
}

/// 把 gpui-kit 内置组件（对话框、通知、tooltip、滚动条、输入框、编辑器等）的颜色与
/// 语法高亮对齐到当前调色板。
fn align_kit_theme(cx: &mut App) {
    let p = *palette(cx);
    let kit_mode = if p.is_dark {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    let highlight_theme = build_highlight_theme(&p);

    // 改 mode 会加载注册表里的默认主题并覆盖颜色，所以先切 mode，再单独写颜色。
    KitTheme::update(cx, |theme| {
        theme.mode = kit_mode;
    });
    KitTheme::update(cx, |theme| {
        theme.font_family = ui_family().into();
        theme.mono_font_family = mono_family().into();
        theme.font_size = px(UI_FONT_SIZE);
        theme.mono_font_size = px(EDITOR_FONT_SIZE);
        theme.radius = px(RADIUS);
        theme.radius_lg = px(RADIUS_LG);
        theme.highlight_theme = Arc::new(highlight_theme);

        let colors = &mut theme.colors;
        colors.background = p.surface;
        colors.foreground = p.fg;
        colors.border = p.border;
        colors.input = p.border;
        colors.window_border = p.border;
        colors.primary = p.accent;
        colors.primary_foreground = p.on_accent;
        colors.primary_hover = p.accent;
        colors.primary_active = p.accent;
        colors.button = p.elevated;
        colors.button_hover = p.hover_bg;
        colors.button_active = p.selected_bg;
        colors.button_foreground = p.fg;
        colors.button_primary = p.accent;
        colors.button_primary_hover = p.accent;
        colors.button_primary_active = p.accent;
        colors.button_primary_foreground = p.on_accent;
        colors.button_secondary = p.elevated;
        colors.button_secondary_hover = p.hover_bg;
        colors.button_secondary_active = p.selected_bg;
        colors.button_secondary_foreground = p.fg;
        colors.secondary = p.elevated;
        colors.secondary_hover = p.hover_bg;
        colors.secondary_active = p.selected_bg;
        colors.secondary_foreground = p.fg;
        colors.muted = p.elevated;
        colors.muted_foreground = p.fg_secondary;
        colors.accent = p.selected_bg;
        colors.accent_foreground = p.fg;
        colors.link = p.link;
        colors.link_hover = p.link;
        colors.link_active = p.link;
        colors.selection = p.selection_bg;
        colors.caret = p.accent;
        colors.sidebar = p.panel;
        colors.sidebar_foreground = p.fg;
        colors.sidebar_border = p.border;
        colors.sidebar_accent = p.selected_bg;
        colors.sidebar_accent_foreground = p.fg;
        colors.title_bar = p.chrome;
        colors.title_bar_border = p.border;
        colors.status_bar = p.chrome;
        colors.status_bar_border = p.border;
        colors.tab_bar = p.surface;
        colors.tab = p.surface;
        colors.tab_active = p.surface;
        colors.tab_active_foreground = p.fg;
        colors.tab_foreground = p.fg_muted;
        colors.list = p.panel;
        colors.list_hover = p.hover_bg;
        colors.list_active = p.selected_bg;
        colors.list_active_border = p.accent;
        colors.list_even = p.panel;
        colors.popover = p.elevated;
        colors.popover_foreground = p.fg;
        colors.ring = p.accent;
        colors.scrollbar = p.surface;
        colors.scrollbar_thumb = p.scrollbar_thumb;
        colors.scrollbar_thumb_hover = p.scrollbar_thumb_hover;
        colors.overlay = p.chrome.opacity(DIALOG_OVERLAY_OPACITY);
    });
}

fn apply_mode(cx: &mut App, mode: ThemeMode) {
    cx.global_mut::<ThemeState>().mode = mode;
    cx.global_mut::<ThemeState>().transition = None;
    // 字体与排版跟随当前模式选中的主题（浅 / 深可各选不同主题）。
    apply_fonts(cx);
    align_kit_theme(cx);
}

fn transition_duration() -> Duration {
    match std::env::var("PD_EDITOR_THEME_TRANSITION_MS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(ms) => Duration::from_millis(ms),
            Err(_) => {
                log::warn!(
                    "invalid PD_EDITOR_THEME_TRANSITION_MS={raw:?}, using {}ms",
                    transition::DEFAULT_DURATION_MS
                );
                Duration::from_millis(transition::DEFAULT_DURATION_MS)
            }
        },
        Err(_) => Duration::from_millis(transition::DEFAULT_DURATION_MS),
    }
}

/// 切换亮/暗主题。`origin` 是圆形动画的圆心（主题按钮中心，窗口逻辑坐标）。
pub fn toggle_theme(window: &mut Window, cx: &mut App, origin: Point<Pixels>) {
    let current = cx.global::<ThemeState>().mode;
    let next = current.opposite();

    // 动画进行中再次触发：放弃旧动画直接落到新状态，避免叠加两层快照。
    if cx.global::<ThemeState>().transition.is_some() {
        log::info!("theme transition interrupted, switching to {next:?} immediately");
        apply_mode(cx, next);
        window.refresh();
        return;
    }

    if cx.reduce_motion() {
        log::info!("theme -> {next:?} (reduce motion, no animation)");
        apply_mode(cx, next);
        window.refresh();
        return;
    }

    let capture_started = Instant::now();
    let snapshot = match transition::capture_snapshot(window) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            log::warn!("theme snapshot failed, switching without animation: {err:#}");
            apply_mode(cx, next);
            window.refresh();
            return;
        }
    };
    let snapshot_ms = capture_started.elapsed().as_secs_f32() * 1000.0;
    // 动画从快照完成后开始计时，否则首次快照的耗时（Metal 管线初始化）会吞掉一段动画。
    let started = Instant::now();

    let viewport = window.viewport_size();
    let width = viewport.width.as_f32();
    let height = viewport.height.as_f32();
    let center_x = origin.x.as_f32().clamp(0.0, width);
    let center_y = origin.y.as_f32().clamp(0.0, height);
    let center = point(px(center_x), px(center_y));
    let end_radius =
        (center_x.max(width - center_x).powi(2) + center_y.max(height - center_y).powi(2)).sqrt();
    let duration = transition_duration();

    let snapshot_size = snapshot.size(0);
    let expected_width = (width * window.scale_factor()).round() as i32;
    let expected_height = (height * window.scale_factor()).round() as i32;
    if snapshot_size.width.0 != expected_width || snapshot_size.height.0 != expected_height {
        log::warn!(
            "theme snapshot size {}x{} differs from viewport {}x{} @{}x",
            snapshot_size.width.0,
            snapshot_size.height.0,
            expected_width,
            expected_height,
            window.scale_factor()
        );
    }

    {
        let state = cx.global_mut::<ThemeState>();
        state.mode = next;
        state.transition = Some(ThemeTransition {
            snapshot,
            viewport,
            center,
            end_radius,
            to_dark: next.is_dark(),
            started,
            duration,
        });
    }
    // 字体与排版跟随当前模式选中的主题（圆形扩散动画路径同样生效）。
    apply_fonts(cx);
    align_kit_theme(cx);
    window.refresh();

    log::info!(
        "theme transition start: {current:?} -> {next:?}, snapshot {}x{} in {snapshot_ms:.2}ms, center=({:.1},{:.1}), end_radius={end_radius:.1}, duration={}ms",
        snapshot_size.width.0,
        snapshot_size.height.0,
        center_x,
        center_y,
        duration.as_millis()
    );
}
