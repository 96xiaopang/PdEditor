//! 活动栏：顶部"文件树 / 大纲"按钮，底部设置与主题切换按钮。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shell::{
    ACTIVITY_BAR_PADDING_Y, ACTIVITY_BAR_WIDTH, ACTIVITY_BUTTON_SIZE, ACTIVITY_ICON_SIZE,
    DIVIDER, RADIUS,
};
use crate::theme::{Palette, ThemeMode};

/// 设置按钮 tooltip：非 mac 平台沿用 Ctrl 形式（与偏好设置浮层的快捷键文案一致）。
const SETTINGS_TOOLTIP: &str = if cfg!(target_os = "macos") {
    "偏好设置 ⌘,"
} else {
    "偏好设置 Ctrl+,"
};

#[allow(clippy::too_many_arguments)]
pub fn render(
    palette: &'static Palette,
    mode: ThemeMode,
    sidebar_visible: bool,
    files_active: bool,
    outline_active: bool,
    search_active: bool,
    theme_button_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_show_files: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_show_outline: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_show_search: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_open_settings: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_toggle_theme: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let files_highlight = sidebar_visible && files_active;
    let outline_highlight = sidebar_visible && outline_active;
    let search_highlight = sidebar_visible && search_active;
    div()
        .h_full()
        .w(px(ACTIVITY_BAR_WIDTH + DIVIDER))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .py(px(ACTIVITY_BAR_PADDING_Y))
        .bg(palette.chrome)
        .border_r(px(DIVIDER))
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.0))
                .child(activity_button(
                    "activity-explorer",
                    IconName::Files,
                    files_highlight,
                    palette,
                    Some("文件树 ⌃⌘3"),
                    on_show_files,
                ))
                .child(activity_button(
                    "activity-outline",
                    IconName::ListTree,
                    outline_highlight,
                    palette,
                    Some("大纲 ⌃⌘1"),
                    on_show_outline,
                ))
                .child(activity_button(
                    "activity-search",
                    IconName::Search,
                    search_highlight,
                    palette,
                    Some("搜索 ⇧⌘F"),
                    on_show_search,
                )),
        )
        // 底部一组：设置在主题切换的正上方，间距与顶部按钮组一致。
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.0))
                .child(settings_button(palette, on_open_settings))
                .child(theme_button(
                    palette,
                    mode,
                    theme_button_bounds,
                    on_toggle_theme,
                )),
        )
}

fn activity_button(
    id: &'static str,
    icon: IconName,
    active: bool,
    palette: &'static Palette,
    tooltip: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let icon_color = if active { palette.fg } else { palette.fg_muted };
    div()
        .id(id)
        .group(id)
        .size(px(ACTIVITY_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .when(active, |this| this.bg(palette.selected_bg))
        .when_some(tooltip, |this, label| {
            this.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        })
        .on_click(on_click)
        .child(
            svg()
                .path(icon.path())
                .size(px(ACTIVITY_ICON_SIZE))
                .text_color(icon_color)
                .when(!active, |this| {
                    this.group_hover(id, |style| style.text_color(palette.fg))
                }),
        )
}

/// 设置按钮：外观与主题切换按钮一致，点击打开偏好设置浮层（与 ⌘, 同一入口）。
fn settings_button(
    palette: &'static Palette,
    on_open_settings: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id("settings")
        .group("settings")
        .size(px(ACTIVITY_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .aria_label("偏好设置")
        .tooltip(|window, cx| Tooltip::new(SETTINGS_TOOLTIP).build(window, cx))
        .on_click(on_open_settings)
        .test_support()
        .child(
            svg()
                .path(IconName::Settings.path())
                .size(px(ACTIVITY_ICON_SIZE))
                .text_color(palette.fg_muted)
                .group_hover("settings", |style| style.text_color(palette.fg)),
        )
}

fn theme_button(
    palette: &'static Palette,
    mode: ThemeMode,
    bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_toggle_theme: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let icon = match mode {
        ThemeMode::Light => IconName::Moon,
        ThemeMode::Dark => IconName::Sun,
    };
    div()
        .id("theme-toggle")
        .group("theme-toggle")
        .relative()
        .size(px(ACTIVITY_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .tooltip(|window, cx| Tooltip::new("切换亮/暗主题 ⌥⇧⌘T").build(window, cx))
        .on_click(on_toggle_theme)
        .child(
            // prepaint 时把按钮在窗口中的实际 bounds 记下来，作为圆形动画的圆心。
            canvas(
                move |bounds, _window, _cx| {
                    bounds_cell.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(
            svg()
                .path(icon.path())
                .size(px(ACTIVITY_ICON_SIZE))
                .text_color(palette.fg_muted)
                .group_hover("theme-toggle", |style| style.text_color(palette.fg)),
        )
}
