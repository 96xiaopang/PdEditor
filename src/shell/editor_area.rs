//! 编辑区：标签栏（下划线式文字标签）+ 活动文档编辑器 / 空状态。

use gpui_kit::assets::IconName;
use gpui_kit::base::Scrollbar;
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::Workbench;
use crate::document::{FileIconKind, OpenDoc, file_icon_kind};
use crate::shell::{
    ACTIVITY_BAR_WIDTH, DIVIDER, EMPTY_STATE_BUTTON_FONT_SIZE, EMPTY_STATE_BUTTON_GAP,
    EMPTY_STATE_BUTTON_HEIGHT, EMPTY_STATE_BUTTON_LINE_HEIGHT, EMPTY_STATE_BUTTON_PADDING_X,
    EMPTY_STATE_FONT_SIZE, EMPTY_STATE_GAP, EMPTY_STATE_LINE_HEIGHT,
    EMPTY_STATE_PRIMARY_HOVER_OPACITY, FONT_FAMILY_UI, RADIUS, RADIUS_SM, TAB_ALL_BUTTON_HEIGHT,
    TAB_ALL_BUTTON_WIDTH, TAB_ARROW_ICON_SIZE, TAB_ARROW_SCROLL_STEP, TAB_ARROW_SIZE,
    TAB_BAR_GAP, TAB_BAR_HEIGHT, TAB_CLOSE_BUTTON_SIZE, TAB_CLOSE_ICON_SIZE, TAB_DIRTY_DOT_SIZE,
    TAB_FONT_SIZE, TAB_GAP, TAB_ICON_SIZE, TAB_LINE_HEIGHT, TAB_MAX_WIDTH, TAB_MIN_WIDTH,
    TAB_NAV_GAP, TAB_NAV_RESERVE, TAB_PADDING_X, TAB_SCROLLBAR_HEIGHT, TAB_UNDERLINE_HEIGHT,
    TABS_DROPDOWN_ROW_HEIGHT, TABS_DROPDOWN_WIDTH,
};
use crate::theme::{self, Palette};

/// 标签栏布局的解析结果：每个标签的最终宽度与溢出状态（纯计算，无状态）。
pub(crate) struct TabLayout {
    /// 每个文档对应的标签宽度（与 workspace.docs 同序）。
    pub widths: Vec<f32>,
    /// 标签条可视区宽度（溢出时已扣除两端箭头与全部标签按钮）。
    pub strip_width: f32,
    /// 标签内容总宽（Σ widths + 间距）。
    pub content_width: f32,
    /// 压缩到最小宽度后仍放不下（需要横向滚动与导航）。
    pub overflow: bool,
}

/// 解析编辑区宽度与每个标签的自然宽度，得出压缩 / 溢出布局。
pub(crate) fn tab_layout(workbench: &Workbench, window: &Window) -> TabLayout {
    let viewport = window.viewport_size();
    let mut editor_width = viewport.width.as_f32() - ACTIVITY_BAR_WIDTH - DIVIDER;
    if workbench.workspace.sidebar_visible {
        editor_width -= workbench.workspace.sidebar_width + DIVIDER;
    }
    let editor_width = editor_width.max(120.0);
    let count = workbench.workspace.docs.len();
    let gaps = count.saturating_sub(1) as f32 * TAB_BAR_GAP;
    let naturals: Vec<f32> = workbench
        .workspace
        .docs
        .iter()
        .map(|doc| natural_tab_width(doc.title().as_str(), window).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH))
        .collect();
    let total: f32 = naturals.iter().sum::<f32>() + gaps;
    if count == 0 || total <= editor_width {
        return TabLayout {
            widths: naturals,
            strip_width: editor_width,
            content_width: total,
            overflow: false,
        };
    }
    // 溢出：两侧箭头与全部标签按钮占位后再压缩。
    let strip = (editor_width - TAB_NAV_RESERVE).max(TAB_MIN_WIDTH);
    let budget = (strip - gaps).max(0.0);
    let min_total = TAB_MIN_WIDTH * count as f32;
        let widths = if min_total >= budget {
        // 压到最小宽度仍放不下：横向滚动。
        vec![TAB_MIN_WIDTH; count]
    } else {
        // 等比缩窄：超出最小宽度的部分按比例分摊缺口。
        let weights: Vec<f32> = naturals.iter().map(|w| w - TAB_MIN_WIDTH).collect();
        let weight_total: f32 = weights.iter().sum();
        let extra = budget - min_total;
        weights
            .iter()
            .map(|weight| {
                TAB_MIN_WIDTH
                    + if weight_total > 0.0 {
                        weight / weight_total * extra
                    } else {
                        extra / count as f32
                    }
            })
            .collect()
    };
    let content_width = widths.iter().sum::<f32>() + gaps;
    TabLayout {
        widths,
        strip_width: strip,
        content_width,
        overflow: true,
    }
}

/// 标签自然宽度：内边距 + 图标 + 间距 + 标题文字 + 关闭按钮。
fn natural_tab_width(title: &str, window: &Window) -> f32 {
    let text_width = if title.is_empty() {
        0.0
    } else {
        let run = TextRun {
            len: title.len(),
            font: Font {
                family: FONT_FAMILY_UI.into(),
                features: Default::default(),
                fallbacks: None,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(
                SharedString::from(title.to_string()),
                px(TAB_FONT_SIZE),
                &[run],
                None,
            )
            .width
            .as_f32()
    };
    TAB_PADDING_X * 2.0 + TAB_ICON_SIZE + TAB_GAP + text_width + TAB_CLOSE_BUTTON_SIZE
}

/// 切换标签后把激活标签滚动到完整可见（考虑两端箭头占位后的可视区）。
pub(crate) fn ensure_active_tab_visible(workbench: &Workbench, window: &Window) {
    let layout = tab_layout(workbench, window);
    let Some(index) = workbench.workspace.active_index() else {
        return;
    };
    let Some(width) = layout.widths.get(index).copied() else {
        return;
    };
    let start = layout.widths[..index].iter().sum::<f32>()
        + index as f32 * TAB_BAR_GAP;
    let end = start + width;
    let max_offset = (layout.content_width - layout.strip_width).max(0.0);
    // div 滚动偏移约定：向右滚动 offset.x 为负值，这里换算成正值距离。
    let current = -workbench.tab_scroll.offset().x.as_f32();
    let target = if start < current {
        start
    } else if end > current + layout.strip_width {
        end - layout.strip_width
    } else {
        current
    };
    let target = target.clamp(0.0, max_offset);
    if (target - current).abs() > 0.5 {
        // div 滚动偏移约定：向右滚动 offset.x 为负值。
        workbench.tab_scroll.set_offset(point(px(-target), px(0.)));
    }
}

/// 标签栏：溢出时压缩宽度并提供滚动条 + 左右箭头 + 全部标签按钮。
fn tab_bar(
    workbench: &Workbench,
    palette: &'static Palette,
    active_id: Option<u64>,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let layout = tab_layout(workbench, window);
    let mut strip = div()
        .id("tab-strip")
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .h_full()
        .min_w(px(0.))
        .flex_shrink(1.)
        .gap(px(TAB_BAR_GAP))
        .overflow_x_scroll()
        .track_scroll(&workbench.tab_scroll)
        .children(
            workbench
                .workspace
                .docs
                .iter()
                .enumerate()
                .map(|(index, doc)| {
                    tab(
                        doc,
                        active_id == Some(doc.id),
                        layout.widths[index],
                        layout.overflow,
                        palette,
                        cx,
                    )
                    .into_any_element()
                })
                .collect::<Vec<_>>(),
        );

    if !layout.overflow {
        strip = strip.h_full();
        return div()
            .w_full()
            .h(px(TAB_BAR_HEIGHT + DIVIDER))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .bg(palette.surface)
            .border_b(px(DIVIDER))
            .border_color(palette.border)
            .overflow_hidden()
            .child(strip)
            .child(
                div()
                    .id("tab-bar-empty")
                    .flex_1()
                    .h_full()
                    .min_w(px(0.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            if event.click_count == 2 {
                                this.new_untitled(window, cx);
                            }
                        }),
                    ),
            );
    }

    // 溢出：两端箭头 + 右端「全部标签」按钮 + 底部细滚动条。
    let max_offset = (layout.content_width - layout.strip_width).max(0.0);
    let offset = (-workbench.tab_scroll.offset().x.as_f32()).clamp(0.0, max_offset);
    let at_start = offset <= 0.5;
    let at_end = offset >= max_offset - 0.5;
    let scroll_by = |delta: f32| {
        let workbench = cx.entity().downgrade();
        move |_: &ClickEvent, _window: &mut Window, cx: &mut App| {
            let _ = workbench.update(cx, |this, _cx| {
                // div 滚动偏移约定：向右滚动 offset.x 为负值。
                let current = -this.tab_scroll.offset().x.as_f32();
                let this_max = (layout.content_width - layout.strip_width).max(0.0);
                let target = (current + delta).clamp(0.0, this_max);
                this.tab_scroll.set_offset(point(px(-target), px(0.)));
            });
        }
    };
    let dropdown_open = workbench.tabs_dropdown;
    div()
        .relative()
        .w_full()
        .h(px(TAB_BAR_HEIGHT + DIVIDER))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(TAB_NAV_GAP))
        .bg(palette.surface)
        .border_b(px(DIVIDER))
        .border_color(palette.border)
        .overflow_hidden()
        .child(tab_arrow("tab-arrow-left", IconName::ChevronLeft, at_start, scroll_by(-TAB_ARROW_SCROLL_STEP), palette))
        .child(strip.h_full().w(px(layout.strip_width)).flex_shrink_0())
        .child(tab_arrow("tab-arrow-right", IconName::ChevronRight, at_end, scroll_by(TAB_ARROW_SCROLL_STEP), palette))
        .child(
            div()
                .id("tab-all-button")
                .w(px(TAB_ALL_BUTTON_WIDTH))
                .h(px(TAB_ALL_BUTTON_HEIGHT))
                .flex_shrink_0()
                .mr(px(TAB_NAV_GAP))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .cursor_pointer()
                .when(dropdown_open, |btn| btn.bg(palette.selected_bg))
                .hover(|style| style.bg(palette.hover_bg))
                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                    this.tabs_dropdown = !this.tabs_dropdown;
                    cx.notify();
                }))
                .child(
                    svg()
                        .path(IconName::ChevronDown.path())
                        .size(px(TAB_ARROW_ICON_SIZE))
                        .flex_shrink_0()
                        .text_color(palette.fg_secondary),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(TAB_ARROW_SIZE + TAB_NAV_GAP))
                .right(px(TAB_ALL_BUTTON_WIDTH + TAB_ARROW_SIZE + TAB_NAV_GAP * 2.0))
                .bottom(px(0.))
                .h(px(TAB_SCROLLBAR_HEIGHT))
                .child(
                    Scrollbar::horizontal(&workbench.tab_scroll)
                        .id("tab-scrollbar")
                        .styles(|styles| {
                            styles
                                .track(|track| track.width(px(TAB_SCROLLBAR_HEIGHT)).bg(hsla(0., 0., 0., 0.)))
                                .track_hover(|track| track.width(px(TAB_SCROLLBAR_HEIGHT)).bg(hsla(0., 0., 0., 0.)))
                                .thumb(|thumb| {
                                    thumb
                                        .width(px(TAB_SCROLLBAR_HEIGHT))
                                        .radius(px(TAB_SCROLLBAR_HEIGHT / 2.0))
                                        .bg(palette.scrollbar_thumb)
                                })
                                .thumb_hover(|thumb| {
                                    thumb
                                        .width(px(TAB_SCROLLBAR_HEIGHT))
                                        .radius(px(TAB_SCROLLBAR_HEIGHT / 2.0))
                                        .bg(palette.scrollbar_thumb_hover)
                                })
                        }),
                ),
        )
}

fn tab_arrow(
    id: &'static str,
    icon: IconName,
    at_end: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    palette: &'static Palette,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(TAB_ARROW_SIZE))
        .h(px(TAB_ARROW_SIZE))
        .flex_shrink_0()
        .ml(px(TAB_NAV_GAP))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .cursor_pointer()
        .map(|btn| {
            if at_end {
                btn.cursor_default()
                    .child(svg().path(icon.path()).size(px(TAB_ARROW_ICON_SIZE)).text_color(palette.fg_faint))
            } else {
                btn.on_click(on_click)
                    .hover(|style| style.bg(palette.hover_bg))
                    .child(svg().path(icon.path()).size(px(TAB_ARROW_ICON_SIZE)).text_color(palette.fg_secondary))
            }
        })
}

/// 「全部标签」下拉列表浮层（在 Workbench::render 顶层挂载）。
pub(crate) fn render_tabs_dropdown(
    workbench: &Workbench,
    palette: &'static Palette,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let active_id = workbench.workspace.active;
    let rows: Vec<AnyElement> = workbench
        .workspace
        .docs
        .iter()
        .map(|doc| {
            let id = doc.id;
            let active = active_id == Some(id);
            let dirty = doc.dirty;
            let icon = tab_icon(doc);
            div()
                .id(("tabs-dropdown-row", id as usize))
                .w_full()
                .h(px(TABS_DROPDOWN_ROW_HEIGHT))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(TAB_NAV_GAP))
                .px(px(TAB_PADDING_X))
                .rounded(px(RADIUS_SM))
                .cursor_pointer()
                .when(active, |row| row.bg(palette.selected_bg))
                .hover(|style| style.bg(palette.hover_bg))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.tabs_dropdown = false;
                    this.activate_doc(id, window, cx);
                }))
                .child(
                    svg()
                        .path(icon.path())
                        .size(px(TAB_ICON_SIZE))
                        .flex_shrink_0()
                        .text_color(if active { palette.fg } else { palette.fg_muted }),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(TAB_GAP))
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(TAB_FONT_SIZE))
                                .line_height(px(TAB_LINE_HEIGHT))
                                .text_color(if active { palette.fg } else { palette.fg_secondary })
                                .child(doc.title()),
                        )
                        .when(dirty, |row| {
                            row.child(
                                div()
                                    .text_size(px(TAB_FONT_SIZE))
                                    .line_height(px(TAB_LINE_HEIGHT))
                                    .text_color(palette.fg_secondary)
                                    .child("●"),
                            )
                        }),
                )
                .when(active, |row| {
                    row.child(
                        svg()
                            .path(IconName::Check.path())
                            .size(px(TAB_ICON_SIZE))
                            .flex_shrink_0()
                            .text_color(palette.accent),
                    )
                })
                .into_any_element()
        })
        .collect();
    div()
        .absolute()
        .inset_0()
        .child(
            // 点击浮层外空白处关闭。
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                        this.tabs_dropdown = false;
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                        this.tabs_dropdown = false;
                        cx.notify();
                    }),
                ),
        )
        .child(
            div()
                .absolute()
                .top(px(crate::shell::TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT + TAB_NAV_GAP))
                .right(px(TAB_NAV_GAP * 2.0))
                .w(px(TABS_DROPDOWN_WIDTH))
                .max_h(px(TABS_DROPDOWN_ROW_HEIGHT * 14.0 + TAB_PADDING_X))
                .flex()
                .flex_col()
                .p(px(TAB_PADDING_X / 2.0))
                .gap(px(2.0))
                .bg(palette.elevated)
                .border(px(DIVIDER))
                .border_color(palette.border)
                .rounded(px(RADIUS))
                .overflow_hidden()
                .child(div().id("tabs-dropdown-list").flex().flex_col().gap(px(2.0)).children(rows)),
        )
}

pub fn render(
    workbench: &Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let palette = theme::palette(cx);
    let active_id = workbench.workspace.active;
    let has_docs = !workbench.workspace.docs.is_empty();
    let active_doc = workbench.workspace.active_doc();
    let active_editor_focus = active_doc.and_then(|doc| doc.editor.focus_handle(cx));

    div()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .flex()
        .flex_col()
        .bg(palette.surface)
        .overflow_hidden()
        .child(tab_bar(workbench, palette, active_id, window, cx))
        .when_some(active_doc, |this, doc| {
            let content = div()
                .id("editor-content")
                .relative()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(doc.editor.render(window, cx))
                .when(workbench.find_is_open(), |this| {
                    this.child(workbench.render_find_bar(palette, cx))
                });
            let content = match active_editor_focus.clone() {
                Some(handle) => {
                    let weak = cx.entity().downgrade();
                    content
                        .context_menu(move |menu, window, cx| match weak.upgrade() {
                            Some(entity) => entity.update(cx, |this, cx| {
                                this.build_editor_menu(handle.clone(), menu, window, cx)
                            }),
                            None => menu,
                        })
                        .into_any_element()
                }
                None => content.into_any_element(),
            };
            this.child(content)
        })
        .when(!has_docs, |this| this.child(empty_state(palette, cx)))
}

fn tab(
    doc: &OpenDoc,
    active: bool,
    width: f32,
    overflow: bool,
    palette: &'static Palette,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let id = doc.id;
    let title = doc.title();
    let dirty = doc.dirty;
    let group: SharedString = format!("tab-{id}").into();
    let base_color = if active { palette.fg } else { palette.fg_muted };
    let hover_color = palette.fg;
    let icon = tab_icon(doc);
    let tab_weak = cx.entity().downgrade();

    let mut el = div()
        .id(("tab", id as usize))
        .group(group.clone())
        .relative()
        .h_full()
        .min_w(px(TAB_MIN_WIDTH))
        .max_w(px(TAB_MAX_WIDTH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(TAB_GAP))
        .px(px(TAB_PADDING_X))
        .cursor_pointer();
    // 溢出 / 压缩模式下用解析出的显式宽度，保证滚动定位与可视区计算一致。
    if overflow {
        el = el.w(px(width)).max_w(px(width));
    }
    let el = el
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.activate_doc(id, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.request_close_tab(id, window, cx);
            }),
        )
        .child(
            svg()
                .path(icon.path())
                .size(px(TAB_ICON_SIZE))
                .flex_shrink_0()
                .text_color(base_color)
                .group_hover(group.clone(), |style| style.text_color(hover_color)),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_shrink(1.)
                .truncate()
                .text_size(px(TAB_FONT_SIZE))
                .line_height(px(TAB_LINE_HEIGHT))
                .text_color(base_color)
                .group_hover(group.clone(), |style| style.text_color(hover_color))
                .child(title),
        )
        .child(
            div()
                .relative()
                .size(px(TAB_CLOSE_BUTTON_SIZE))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(dirty, |this| {
                    this.child(
                        div()
                            .size(px(TAB_DIRTY_DOT_SIZE))
                            .rounded_full()
                            .bg(palette.fg)
                            .group_hover(group.clone(), |style| style.opacity(0.)),
                    )
                })
                .child(
                    div()
                        .id(("tab-close", id as usize))
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_SM))
                        .cursor_pointer()
                        .opacity(0.)
                        .group_hover(group.clone(), |style| style.opacity(1.))
                        .hover(|style| style.bg(palette.hover_bg))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.request_close_tab(id, window, cx);
                        }))
                        .child(
                            svg()
                                .path(IconName::X.path())
                                .size(px(TAB_CLOSE_ICON_SIZE))
                                .text_color(palette.fg_muted),
                        ),
                ),
        )
        .when(active, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(TAB_UNDERLINE_HEIGHT))
                    .bg(palette.accent),
            )
        });
    el.context_menu(move |menu, window, cx| match tab_weak.upgrade() {
            Some(entity) => {
                entity.update(cx, |this, cx| this.build_tab_menu(id, menu, window, cx))
            }
            None => menu,
        })
}

fn tab_icon(doc: &OpenDoc) -> IconName {
    match &doc.path {
        Some(path) => match file_icon_kind(path) {
            FileIconKind::Text => IconName::FileText,
            FileIconKind::Code => IconName::FileCode,
            FileIconKind::Image => IconName::Image,
            FileIconKind::Generic => IconName::File,
        },
        None => IconName::File,
    }
}

fn empty_state(palette: &'static Palette, cx: &mut Context<Workbench>) -> impl IntoElement {
    div()
        .flex_1()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(EMPTY_STATE_GAP))
        .child(
            div()
                .text_size(px(EMPTY_STATE_FONT_SIZE))
                .line_height(px(EMPTY_STATE_LINE_HEIGHT))
                .text_color(palette.fg_secondary)
                .child("打开或新建一个 Markdown 文件开始写作"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(EMPTY_STATE_BUTTON_GAP))
                .child(empty_state_button(
                    "empty-open",
                    "打开文件…",
                    true,
                    palette,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.prompt_open_files(window, cx);
                    }),
                ))
                .child(empty_state_button(
                    "empty-new",
                    "新建文件",
                    false,
                    palette,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.new_untitled(window, cx);
                    }),
                )),
        )
}

fn empty_state_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    palette: &'static Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .h(px(EMPTY_STATE_BUTTON_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .px(px(EMPTY_STATE_BUTTON_PADDING_X))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .text_size(px(EMPTY_STATE_BUTTON_FONT_SIZE))
        .line_height(px(EMPTY_STATE_BUTTON_LINE_HEIGHT))
        .on_click(on_click)
        .child(label);

    if primary {
        base.bg(palette.accent)
            .text_color(palette.on_accent)
            .hover(|style| style.opacity(EMPTY_STATE_PRIMARY_HOVER_OPACITY))
    } else {
        base.bg(palette.surface)
            .text_color(palette.fg)
            .border(px(DIVIDER))
            .border_color(palette.border)
            .hover(|style| style.bg(palette.hover_bg))
    }
}
