//! 状态栏：左侧工作区文件夹名，右侧字数（仅 Markdown）、行列位置与语言名。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::editor::ViewMode;
use crate::shell::{
    DIVIDER, STATUS_BAR_FONT_SIZE, STATUS_BAR_HEIGHT, STATUS_BAR_ICON_GAP, STATUS_BAR_ICON_SIZE,
    STATUS_BAR_ITEM_PADDING_X, STATUS_BAR_LINE_HEIGHT,
};
use crate::theme::Palette;

pub struct ActiveDocInfo<'a> {
    /// 仅 Markdown 文档有字数，其它类型为 `None`。
    pub word_count: Option<usize>,
    pub cursor: (usize, usize),
    pub language: &'a str,
    /// Markdown 文档的视图模式；非 Markdown 文档为 `None`。
    pub view_mode: Option<ViewMode>,
    /// 待输入样式（如“粗体”），无则为 `None`。
    pub pending_style: Option<String>,
}

pub struct StatusInfo<'a> {
    pub root_name: Option<&'a str>,
    pub active: Option<ActiveDocInfo<'a>>,
}

pub fn render(
    palette: &'static Palette,
    info: &StatusInfo<'_>,
    on_toggle_mode: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_open_word_count: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let root_label = info.root_name.unwrap_or("未打开文件夹");
    div()
        .w_full()
        .h(px(STATUS_BAR_HEIGHT + DIVIDER))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .bg(palette.chrome)
        .border_t(px(DIVIDER))
        .border_color(palette.border)
        .text_size(px(STATUS_BAR_FONT_SIZE))
        .line_height(px(STATUS_BAR_LINE_HEIGHT))
        .text_color(palette.fg_secondary)
        .child(
            status_item(palette)
                .gap(px(STATUS_BAR_ICON_GAP))
                .child(
                    svg()
                        .path(IconName::Folder.path())
                        .size(px(STATUS_BAR_ICON_SIZE))
                        .text_color(palette.fg_secondary),
                )
                .child(root_label.to_string()),
        )
        .when_some(info.active.as_ref(), |this, active| {
            this.child(
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .when_some(active.word_count, |this, count| {
                        this.child(
                            div()
                                .id("status-word-count")
                                .h_full()
                                .flex()
                                .items_center()
                                .px(px(STATUS_BAR_ITEM_PADDING_X))
                                .cursor_pointer()
                                .hover(|style| style.bg(palette.hover_bg))
                                .on_click(on_open_word_count)
                                .child(format!("{} 字", format_thousands(count))),
                        )
                    })
                    .child(
                        status_item(palette)
                            .child(format!("行 {}，列 {}", active.cursor.0, active.cursor.1)),
                    )
                    .when_some(active.pending_style.clone(), |this, label| {
                        this.child(
                            status_item(palette)
                                .text_color(palette.accent)
                                .child(format!("待输入：{label}")),
                        )
                    })
                    .child(status_item(palette).child(active.language.to_string()))
                    .when_some(active.view_mode, |this, mode| {
                        let label = match mode {
                            ViewMode::Wysiwyg => "所见即所得",
                            ViewMode::Source => "源码模式",
                        };
                        this.child(
                            div()
                                .id("status-mode-toggle")
                                .h_full()
                                .flex()
                                .items_center()
                                .px(px(STATUS_BAR_ITEM_PADDING_X))
                                .cursor_pointer()
                                .hover(|style| style.bg(palette.hover_bg))
                                .on_click(on_toggle_mode)
                                .child(label),
                        )
                    }),
            )
        })
}

fn status_item(palette: &'static Palette) -> Div {
    div()
        .h_full()
        .flex()
        .items_center()
        .px(px(STATUS_BAR_ITEM_PADDING_X))
        .hover(|style| style.bg(palette.hover_bg))
}

/// 给字数加千分位：`1024` -> `1,024`。
fn format_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
