//! 自定义透明标题栏：整条可拖动/双击缩放，居中显示当前文档标题。

use gpui_kit::*;

use crate::shell::{DIVIDER, TITLE_BAR_FONT_SIZE, TITLE_BAR_HEIGHT, TITLE_BAR_LINE_HEIGHT};
use crate::theme::Palette;

/// `doc` 为当前活动文档的（标签名，是否有未保存修改）；`None` 表示没有打开文档。
pub fn render(palette: &'static Palette, doc: Option<(&str, bool)>) -> impl IntoElement {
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
