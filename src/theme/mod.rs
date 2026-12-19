//! 主题状态与切换入口。
//!
//! 界面配色由本模块的 `LIGHT` / `DARK` 调色板唯一决定；gpui-kit 内置组件的
//! 颜色只通过 `Theme::update` 对齐过来，不使用会重载默认主题的 `Theme::change`。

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
    DIALOG_OVERLAY_OPACITY, EDITOR_FONT_SIZE, FONT_FAMILY_MONO, FONT_FAMILY_UI, RADIUS, RADIUS_LG,
    UI_FONT_SIZE,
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
}

impl Global for ThemeState {}

/// 注册全局主题。`PD_EDITOR_THEME` 环境变量优先于设置文件里的默认模式。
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
    cx.set_global(ThemeState {
        mode,
        transition: None,
    });
    align_kit_theme(cx);
}

/// 当前模式对应的调色板。
pub fn palette(cx: &App) -> &'static Palette {
    match cx.global::<ThemeState>().mode {
        ThemeMode::Light => &LIGHT,
        ThemeMode::Dark => &DARK,
    }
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
        theme.font_family = FONT_FAMILY_UI.into();
        theme.mono_font_family = FONT_FAMILY_MONO.into();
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
