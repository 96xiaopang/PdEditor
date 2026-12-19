//! 自定义透明标题栏：整条可拖动/双击缩放，居中显示当前文档标题。
//!
//! macOS：保持系统红绿灯 + 居中标题的原有外观。
//! Windows / Linux：用 gpui-component 的 `TitleBar` 画窗口控制按钮
//! （最小化 / 最大化还原 / 关闭），左侧挂 `AppMenuBar` 显示同一份菜单数据，
//! 文档标题跟在菜单后面；拖动 / 双击 / 右键系统菜单 / Snap Layouts
//! 由组件与平台后端处理。

use gpui_kit::*;
use gpui_kit::component::menu::AppMenuBar;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::TitleBar as KitTitleBar;
#[cfg(not(target_os = "macos"))]
use gpui_kit::prelude::FluentBuilder as _;

use crate::shell::{DIVIDER, TITLE_BAR_FONT_SIZE, TITLE_BAR_HEIGHT, TITLE_BAR_LINE_HEIGHT};
use crate::theme::Palette;

/// 非 mac 的关闭按钮回调（Linux 点击路径；Windows 由系统 HTCLOSE 走
/// `on_window_should_close`，不经过这里）。
pub type CloseWindowCallback = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// `doc` 为当前活动文档的（标签名，是否有未保存修改）；`None` 表示没有打开文档。
/// `menu_bar` / `on_close_window` 仅在 Windows / Linux 使用。
pub fn render(
    palette: &'static Palette,
    doc: Option<(&str, bool)>,
    menu_bar: Option<Entity<AppMenuBar>>,
    on_close_window: CloseWindowCallback,
) -> impl IntoElement {
    #[cfg(target_os = "macos")]
    {
        let _ = (menu_bar, on_close_window);
        render_mac(palette, doc)
    }
    #[cfg(not(target_os = "macos"))]
    {
        render_with_controls(palette, doc, menu_bar, on_close_window)
    }
}

/// macOS：系统红绿灯 + 居中标题（外观与移植前一致）。
#[cfg(target_os = "macos")]
fn render_mac(palette: &'static Palette, doc: Option<(&str, bool)>) -> impl IntoElement {
    div()
        .relative()
        .w_full()
        .h(px(TITLE_BAR_HEIGHT + DIVIDER))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.chrome)
        .border_b(px(DIVIDER))
        .border_color(palette.border)
        // 在空白处按住拖动窗口，双击走系统标题栏行为（最大化 / 还原）。
        .on_mouse_down(MouseButton::Left, |event, window, _cx| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else if event.click_count == 1 {
                window.start_window_move();
            }
        })
        .child(match doc {
            Some((name, dirty)) => div()
                .flex()
                .flex_row()
                .items_center()
                .text_size(px(TITLE_BAR_FONT_SIZE))
                .line_height(px(TITLE_BAR_LINE_HEIGHT))
                .font_weight(FontWeight::MEDIUM)
                .child(
                    div()
                        .text_color(palette.fg)
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .text_color(palette.fg_muted)
                        .child(if dirty { " — 已编辑" } else { " — PdEditor" }),
                )
                .into_any_element(),
            None => div()
                .text_size(px(TITLE_BAR_FONT_SIZE))
                .line_height(px(TITLE_BAR_LINE_HEIGHT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.fg)
                .child("PdEditor")
                .into_any_element(),
        })
}

/// Windows / Linux：AppMenuBar + 标题在左，窗口控制按钮在右。
///
/// 组件行为（gpui-component `TitleBar`）：
/// - Windows：按钮注册为系统 caption 区域（`window_control_area`），
///   点击 / 悬停 Snap Layouts / 拖动 / 双击最大化全部由系统处理；
/// - Linux：按钮走 `on_click` 调 minimize/zoom/remove，标题栏右键弹系统菜单，
///   服务器装饰（无合成器的 X11）下自动不画按钮；
/// - 最大化 / 还原图标随 `window.is_maximized()` 切换。
#[cfg(not(target_os = "macos"))]
fn render_with_controls(
    palette: &'static Palette,
    doc: Option<(&str, bool)>,
    menu_bar: Option<Entity<AppMenuBar>>,
    on_close_window: CloseWindowCallback,
) -> impl IntoElement {
    // 背景与边框颜色沿用现有调色板（覆盖组件默认的主题渐变混色）。
    let mut bar = KitTitleBar::new()
        .h(px(TITLE_BAR_HEIGHT + DIVIDER))
        .bg(palette.chrome)
        .border_color(palette.border);
    if cfg!(target_os = "linux") {
        // Linux 的关闭按钮默认直接 remove_window，绕过未保存确认流程；
        // 传自定义回调保持与系统关窗请求同一流程。
        bar = bar.on_close_window(move |event, window, cx| on_close_window(event, window, cx));
    }
    bar.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(TITLE_BAR_FONT_SIZE))
            .line_height(px(TITLE_BAR_LINE_HEIGHT))
            .when_some(menu_bar, |el, menu_bar| el.child(menu_bar))
            .child(title_text(palette, doc)),
    )
}

/// 标题文本：文档名 + 修改标记；没有文档时显示 PdEditor。
#[cfg(not(target_os = "macos"))]
fn title_text(palette: &'static Palette, doc: Option<(&str, bool)>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .text_size(px(TITLE_BAR_FONT_SIZE))
        .line_height(px(TITLE_BAR_LINE_HEIGHT))
        .font_weight(FontWeight::MEDIUM)
        .child(match doc {
            Some((name, dirty)) => div()
                .flex()
                .flex_row()
                .items_center()
                .child(div().text_color(palette.fg).child(name.to_string()))
                .child(
                    div()
                        .text_color(palette.fg_muted)
                        .child(if dirty { " — 已编辑" } else { " — PdEditor" }),
                )
                .into_any_element(),
            None => div()
                .text_color(palette.fg)
                .child("PdEditor")
                .into_any_element(),
        })
}
