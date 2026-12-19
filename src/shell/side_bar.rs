//! 侧边栏：资源管理器。区头右侧 hover 显示新建文件/新建文件夹/刷新按钮，
//! 文件树用虚拟列表渲染，支持懒加载、排序、隐藏文件过滤与空状态，以及行内命名与右键菜单。

use std::path::Path;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::v_virtual_list;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{
    DeleteEntry, OpenEntry, RenameEntry, SelectNextEntry, SelectPrevEntry, SearchRow, Workbench,
};
use crate::document::{FileIconKind, file_icon_kind};
use crate::search::{self, FileResult};
use crate::editor::markdown_view::OutlineItem;
use crate::shell::{
    DIVIDER, OUTLINE_FONT_SIZE, RADIUS_SM, SIDEBAR_ACTION_BUTTON_SIZE, SIDEBAR_ACTION_ICON_SIZE,
    SIDEBAR_EMPTY_FONT_SIZE, SIDEBAR_EMPTY_GAP, SIDEBAR_EMPTY_LINE_HEIGHT,
    SIDEBAR_HEADER_ACTIONS_GAP, SIDEBAR_HEADER_ACTIONS_RIGHT_PADDING, SIDEBAR_HEADER_FONT_SIZE,
    SIDEBAR_HEADER_HEIGHT, SIDEBAR_HEADER_LEFT_PADDING, SIDEBAR_HEADER_LINE_HEIGHT,
    TREE_FONT_SIZE, TREE_ICON_SIZE, TREE_INDENT_STEP, TREE_LINE_HEIGHT, TREE_ROW_GAP,
    TREE_ROW_HEIGHT, TREE_ROW_LEFT_PADDING, TREE_ROW_RIGHT_PADDING,
};
use crate::theme::{self, Palette};
use crate::workspace::{InlineEditKind, Workspace};

/// 大纲面板数据：标题列表 + 当前标题 + 不可用提示。
pub struct OutlineData {
    pub items: Vec<OutlineItem>,
    pub current: Option<u64>,
    pub unavailable: Option<&'static str>,
}

/// 大纲面板：活动文档的标题层级列表，点击跳转。
pub fn render_outline(
    outline: &OutlineData,
    scroll: &ListState,
    sidebar_width: f32,
    on_reveal: impl Fn(u64, &mut Window, &mut App) + 'static,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let palette = theme::palette(cx);
    let width = sidebar_width + DIVIDER;
    if let Some(reason) = outline.unavailable {
        return div()
            .h_full()
            .w(px(width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(palette.panel)
            .border_r(px(DIVIDER))
            .border_color(palette.border)
            .overflow_hidden()
            .child(outline_header(palette))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SIDEBAR_HEADER_LEFT_PADDING))
                    .text_size(px(SIDEBAR_EMPTY_FONT_SIZE))
                    .line_height(px(SIDEBAR_EMPTY_LINE_HEIGHT))
                    .text_color(palette.fg_muted)
                    .child(reason),
            )
            .into_any_element();
    }
    if outline.items.is_empty() {
        return div()
            .h_full()
            .w(px(width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(palette.panel)
            .border_r(px(DIVIDER))
            .border_color(palette.border)
            .overflow_hidden()
            .child(outline_header(palette))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SIDEBAR_HEADER_LEFT_PADDING))
                    .text_size(px(SIDEBAR_EMPTY_FONT_SIZE))
                    .line_height(px(SIDEBAR_EMPTY_LINE_HEIGHT))
                    .text_color(palette.fg_muted)
                    .child("没有标题"),
            )
            .into_any_element();
    }
    let items = outline.items.clone();
    let current = outline.current;
    let on_reveal: Rc<dyn Fn(u64, &mut Window, &mut App)> = Rc::new(on_reveal);
    div()
        .h_full()
        .w(px(width))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(palette.panel)
        .border_r(px(DIVIDER))
        .border_color(palette.border)
        .overflow_hidden()
        .child(outline_header(palette))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    list(scroll.clone(), move |index, _window, _cx| {
                        let Some(item) = items.get(index) else {
                            return div().into_any_element();
                        };
                        let is_current = current == Some(item.block_id);
                        let indent = SIDEBAR_HEADER_LEFT_PADDING
                            + item.level.saturating_sub(1) as f32 * TREE_INDENT_STEP;
                        let item = item.clone();
                        let on_reveal = on_reveal.clone();
                        div()
                            .id(("outline-row", index))
                            .w_full()
                            .h(px(TREE_ROW_HEIGHT))
                            .flex()
                            .items_center()
                            .pl(px(indent))
                            .pr(px(TREE_ROW_RIGHT_PADDING))
                            .cursor_pointer()
                            .when(is_current, |row| row.bg(palette.selected_bg))
                            .when(!is_current, |row| {
                                row.hover(|style| style.bg(palette.hover_bg))
                            })
                            .on_click(move |_, window, cx| {
                                on_reveal(item.block_id, window, cx);
                            })
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(OUTLINE_FONT_SIZE))
                                    .line_height(px(TREE_LINE_HEIGHT))
                                    .text_color(if is_current {
                                        palette.fg
                                    } else {
                                        palette.fg_secondary
                                    })
                                    .font_weight(if item.level <= 1 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .child(item.title),
                            )
                            .into_any_element()
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(scroll).viewport_from_layout()),
        )
        .into_any_element()
}

fn outline_header(palette: &'static Palette) -> impl IntoElement {
    div()
        .w_full()
        .h(px(SIDEBAR_HEADER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .pl(px(SIDEBAR_HEADER_LEFT_PADDING))
        .child(
            div()
                .text_size(px(SIDEBAR_HEADER_FONT_SIZE))
                .line_height(px(SIDEBAR_HEADER_LINE_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.fg_secondary)
                .child("大纲"),
        )
}

/// 搜索面板行高（与文件树 / 大纲一致）。
const SEARCH_ROW_HEIGHT: f32 = TREE_ROW_HEIGHT;
/// 匹配行里行号列的宽度。
const SEARCH_LINE_NO_WIDTH: f32 = 36.0;

/// 搜索面板：输入框 + 匹配选项 + 按文件分组的结果列表。
pub fn render_search(
    workbench: &mut Workbench,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let palette = theme::palette(cx);
    let width = workbench.workspace.sidebar_width;
    let has_root = workbench.workspace.explorer.root.is_some();
    let Some(state) = workbench.search.as_ref() else {
        return div().into_any_element();
    };
    let searching = state.searching;
    let executed_query = state.executed_query.clone();
    let error = state.error.clone();
    let input = state.input.clone();
    let options = state.options;
    let outcome = state.outcome.clone();
    let rows = state.rows.clone();
    let selected = state.selected;
    let found_rows: usize = rows.iter().filter(|row| matches!(row, SearchRow::Hit(..))).count();

    let header = search_header(palette);
    let input_row = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.0))
        .px(px(SIDEBAR_HEADER_LEFT_PADDING))
        .pb(px(6.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(
                    Input::new(&input)
                        .id("search-input")
                        .small()
                        .h(px(26.0))
                        .px(px(6.0))
                        .text_size(px(TREE_FONT_SIZE))
                        .aria_label("跨文件搜索"),
                ),
        )
        .child(option_button(
            "search-option-case",
            IconName::CaseSensitive,
            "区分大小写",
            options.case_sensitive,
            palette,
            cx.listener(|this, _: &ClickEvent, _window, cx| {
                if let Some(state) = this.search.as_mut() {
                    state.options.case_sensitive = !state.options.case_sensitive;
                }
                this.start_search(cx);
            }),
        ))
        .child(option_button(
            "search-option-word",
            IconName::WholeWord,
            "全词匹配",
            options.whole_word,
            palette,
            cx.listener(|this, _: &ClickEvent, _window, cx| {
                if let Some(state) = this.search.as_mut() {
                    state.options.whole_word = !state.options.whole_word;
                }
                this.start_search(cx);
            }),
        ))
        .child(option_button(
            "search-option-regex",
            IconName::Regex,
            "正则表达式",
            options.regex,
            palette,
            cx.listener(|this, _: &ClickEvent, _window, cx| {
                if let Some(state) = this.search.as_mut() {
                    state.options.regex = !state.options.regex;
                }
                this.start_search(cx);
            }),
        ))
        .child(option_button(
            "search-clear",
            IconName::X,
            "清空",
            false,
            palette,
            cx.listener(|this, _: &ClickEvent, window, cx| {
                if let Some(state) = this.search.as_ref() {
                    let input = state.input.clone();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                if let Some(state) = this.search.as_mut() {
                    state.input_text.clear();
                    state.executed_query.clear();
                    state.outcome = None;
                    state.files.clear();
                    state.selected = None;
                }
                this.start_search(cx);
                cx.notify();
            }),
        ));

    // 摘要 / 空态文案。
    let summary_text = if let Some(error) = &error {
        error.clone()
    } else if !has_root {
        String::new()
    } else if searching {
        format!("正在搜索…（已找到 {found_rows} 条）")
    } else if executed_query.is_empty() {
        String::new()
    } else {
        match outcome.as_ref() {
            Some(outcome) => format!("{} 个文件，{} 条结果", outcome.total_files, outcome.total_hits),
            None => String::new(),
        }
    };
    let empty_text = if !has_root {
        "打开文件夹后可以跨文件搜索".to_string()
    } else if searching {
        format!("正在搜索…（已找到 {found_rows} 条）")
    } else if executed_query.is_empty() {
        "输入关键词开始搜索".to_string()
    } else if error.is_some() {
        String::new()
    } else {
        format!("没有找到 \"{executed_query}\"")
    };

    let show_list = has_root
        && error.is_none()
        && !rows.is_empty()
        && !(searching && outcome.is_none() && found_rows == 0);
    let outcome_for_hint = outcome.clone();
    // 结果行的点击处理：weak 引用回 Workbench（虚拟列表闭包不能直接用 cx.listener）。
    let weak_panel = cx.entity().downgrade();
    let on_open_hit: Rc<dyn Fn(usize, usize, &mut Window, &mut App)> =
        Rc::new(move |file_ix, hit_ix, window, cx| {
            let _ = weak_panel.upgrade().map(|entity| {
                entity.update(cx, |this, cx| {
                    this.open_search_match(file_ix, hit_ix, window, cx);
                })
            });
        });
    let weak_panel = cx.entity().downgrade();
    let on_open_group: Rc<dyn Fn(usize, &mut Window, &mut App)> =
        Rc::new(move |file_ix, window, cx| {
            let _ = weak_panel.upgrade().map(|entity| {
                entity.update(cx, |this, cx| {
                    let files: &[FileResult] = match this.search.as_ref().and_then(|state| state.outcome.as_ref()) {
                        Some(outcome) => &outcome.files,
                        None => this.search.as_ref().map(|state| state.files.as_slice()).unwrap_or(&[]),
                    };
                    if let Some(file) = files.get(file_ix)
                        && !file.hits.is_empty()
                    {
                        this.open_search_match(file_ix, 0, window, cx);
                    }
                })
            });
        });
    let mut panel = div()
        .h_full()
        .w(px(width + DIVIDER))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(palette.panel)
        .border_r(px(DIVIDER))
        .border_color(palette.border)
        .overflow_hidden()
        .child(header)
        .child(input_row);
    if show_list {
        let list_state = workbench.search.as_ref().map(|state| state.list.clone()).expect("search panel");
        panel = panel
            .child(
                div()
                    .px(px(SIDEBAR_HEADER_LEFT_PADDING))
                    .py(px(3.0))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(palette.fg_muted)
                    .when(!summary_text.is_empty(), |this| this.child(summary_text)),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        list(list_state.clone(), move |index, _window, _cx| {
                            let Some(row) = rows.get(index) else {
                                return div().into_any_element();
                            };
                            match row {
                                SearchRow::Group(file_ix, count) => {
                                    let file_ix = *file_ix;
                                    let count = *count;
                                    let Some(outcome) = outcome.as_ref() else {
                                        return div().into_any_element();
                                    };
                                    let Some(file) = outcome.files.get(file_ix) else {
                                        return div().into_any_element();
                                    };
                                    let icon = file_icon(&file.path);
                                    let on_open = on_open_group.clone();
                                    div()
                                        .id(("search-group", index))
                                        .group("search-group")
                                        .w_full()
                                        .h(px(SEARCH_ROW_HEIGHT))
                                        .flex()
                                        .items_center()
                                        .gap(px(TREE_ROW_GAP))
                                        .px(px(4.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .cursor_pointer()
                                        .hover(|style| style.bg(palette.hover_bg))
                                        .on_click(move |_, window, cx| {
                                            // 点击组头：打开该文件的第一个匹配。
                                            on_open(file_ix, window, cx);
                                        })
                                        .child(
                                            svg()
                                                .path(icon.path())
                                                .size(px(TREE_ICON_SIZE))
                                                .flex_shrink_0()
                                                .text_color(palette.fg_secondary),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(relative(0.45))
                                                .truncate()
                                                .text_size(px(TREE_FONT_SIZE))
                                                .text_color(palette.fg)
                                                .child(file.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_size(px(11.0))
                                                .text_color(palette.fg_muted)
                                                .child(file.relative.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(11.0))
                                                .text_color(palette.fg_muted)
                                                .child(count.to_string()),
                                        )
                                        .into_any_element()
                                }
                                SearchRow::Hit(file_ix, hit_ix) => {
                                    let (file_ix, hit_ix) = (*file_ix, *hit_ix);
                                    let Some(outcome) = outcome.as_ref() else {
                                        return div().into_any_element();
                                    };
                                    let Some(file) = outcome.files.get(file_ix) else {
                                        return div().into_any_element();
                                    };
                                    let Some(hit) = file.hits.get(hit_ix) else {
                                        return div().into_any_element();
                                    };
                                    let display = hit.display.clone();
                                    let is_selected = selected == Some(index);
                                    let line_no = (hit.line + 1).to_string();
                                    let on_open = on_open_hit.clone();
                                    div()
                                        .id(("search-hit", index))
                                        .w_full()
                                        .h(px(SEARCH_ROW_HEIGHT))
                                        .flex()
                                        .items_center()
                                        .gap(px(TREE_ROW_GAP))
                                        .pl(px(24.0))
                                        .pr(px(4.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .cursor_pointer()
                                        .when(is_selected, |this| this.bg(palette.selected_bg))
                                        .when(!is_selected, |this| {
                                            this.hover(|style| style.bg(palette.hover_bg))
                                        })
                                        .on_click(move |_, window, cx| {
                                            on_open(file_ix, hit_ix, window, cx);
                                        })
                                        .child(
                                            div()
                                                .w(px(SEARCH_LINE_NO_WIDTH))
                                                .flex_shrink_0()
                                                .text_right()
                                                .font_family(crate::shell::FONT_FAMILY_MONO)
                                                .text_size(px(11.0))
                                                .text_color(palette.fg_muted)
                                                .child(line_no),
                                        )
                                        .child(hit_text_element(&display, palette))
                                        .into_any_element()
                                }
                            }
                        })
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&list_state).viewport_from_layout()),
            )
            .when(outcome_for_hint.is_some_and(|outcome| outcome.truncated), |this| {
                this.child(
                    div()
                        .px(px(SIDEBAR_HEADER_LEFT_PADDING))
                        .py(px(6.0))
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .text_color(palette.fg_secondary)
                        .child(format!("结果过多，仅显示前 {} 条，请细化关键词", search::MAX_TOTAL)),
                )
            });
    } else {
        panel = panel.child(
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(SIDEBAR_HEADER_LEFT_PADDING))
                .text_size(px(SIDEBAR_EMPTY_FONT_SIZE))
                .line_height(px(SIDEBAR_EMPTY_LINE_HEIGHT))
                .text_color(palette.fg_muted)
                .child(empty_text),
        );
    }
    panel.into_any_element()
}

/// 命中行文本：前段 + 强调色圆角底高亮段 + 后段（单行，超出由行容器裁掉）。
fn hit_text_element(display: &search::LineSlice, palette: &'static Palette) -> AnyElement {
    let mut row = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(px(12.0));
    if display.head_trimmed {
        row = row.child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(palette.fg_muted)
                .child("…"),
        );
    }
    let text = display.text.clone();
    let hl = display.highlight.clone();
    let before = text[..hl.start.min(text.len())].to_string();
    let hit_text = text[hl.start.min(text.len())..hl.end.min(text.len())].to_string();
    let after = text[hl.end.min(text.len())..].to_string();
    if !before.is_empty() {
        row = row.child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(palette.fg)
                .child(before),
        );
    }
    if !hit_text.is_empty() {
        row = row.child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .rounded(px(RADIUS_SM))
                .bg(palette.accent.opacity(0.22))
                .text_color(palette.fg)
                .child(hit_text),
        );
    }
    if !after.is_empty() {
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_color(palette.fg)
                .child(after),
        );
    }
    if display.tail_trimmed {
        row = row.child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(palette.fg_muted)
                .child("…"),
        );
    }
    row.into_any_element()
}

/// 匹配选项小按钮：高亮表示开启。
fn option_button(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    active: bool,
    palette: &'static Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(SIDEBAR_ACTION_BUTTON_SIZE + 4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .when(active, |this| this.bg(palette.selected_bg))
        .when(!active, |this| this.hover(|style| style.bg(palette.hover_bg)))
        .on_click(on_click)
        .child(
            svg()
                .path(icon.path())
                .size(px(14.0))
                .text_color(if active { palette.accent } else { palette.fg_secondary }),
        )
}

fn file_icon(path: &Path) -> IconName {
    match file_icon_kind(path) {
        FileIconKind::Text => IconName::FileText,
        FileIconKind::Code => IconName::FileCode,
        FileIconKind::Image => IconName::Image,
        FileIconKind::Generic => IconName::File,
    }
}

fn search_header(palette: &'static Palette) -> impl IntoElement {
    div()
        .w_full()
        .h(px(SIDEBAR_HEADER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .pl(px(SIDEBAR_HEADER_LEFT_PADDING))
        .child(
            div()
                .text_size(px(SIDEBAR_HEADER_FONT_SIZE))
                .line_height(px(SIDEBAR_HEADER_LINE_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.fg_secondary)
                .child("搜索"),
        )
}

pub fn render(
    workspace: &Workspace,
    explorer_focus: &FocusHandle,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let palette = theme::palette(cx);
    let width = workspace.sidebar_width;
    let has_root = workspace.explorer.root.is_some();

    let sidebar_weak = cx.entity().downgrade();
    div()
        .id("explorer-sidebar")
        .key_context("Explorer")
        .track_focus(explorer_focus)
        .on_action(cx.listener(|this, _: &RenameEntry, window, cx| {
            this.rename_selected_entry(window, cx);
        }))
        .on_action(cx.listener(|this, _: &DeleteEntry, window, cx| {
            this.delete_selected_entry(window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenEntry, window, cx| {
            this.open_selected_entry(window, cx);
        }))
        .on_action(cx.listener(|this, _: &SelectPrevEntry, window, cx| {
            this.move_explorer_selection(-1, window, cx);
        }))
        .on_action(cx.listener(|this, _: &SelectNextEntry, window, cx| {
            this.move_explorer_selection(1, window, cx);
        }))
        .on_action(cx.listener(|this, _: &Escape, window, cx| {
            if this.cancel_explorer_edit_from_key(window, cx) {
                cx.stop_propagation();
            }
        }))
        .h_full()
        .w(px(width + DIVIDER))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(palette.panel)
        .border_r(px(DIVIDER))
        .border_color(palette.border)
        .overflow_hidden()
        .child(header(palette, cx))
        .when(has_root, |this| {
            let explorer = &workspace.explorer;
            this.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_virtual_list(
                            cx.entity(),
                            "explorer-tree",
                            explorer.sizes.clone(),
                            |this, range, _window, cx| {
                                range
                                    .map(|ix| render_row(this, ix, cx))
                                    .collect::<Vec<_>>()
                            },
                        )
                        .size_full()
                        .track_scroll(&explorer.scroll),
                    )
                    .child(
                        Scrollbar::vertical(&explorer.scroll)
                            .viewport_from_layout(),
                    ),
            )
        })
        .when(!has_root, |this| this.child(empty_state(palette, cx)))
        .context_menu(move |menu, window, cx| match sidebar_weak.upgrade() {
            Some(entity) => {
                entity.update(cx, |this, cx| this.build_sidebar_context_menu(menu, window, cx))
            }
            None => menu,
        })
}

fn header(palette: &'static Palette, cx: &mut Context<Workbench>) -> impl IntoElement {
    div()
        .group("explorer-header")
        .w_full()
        .h(px(SIDEBAR_HEADER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .pl(px(SIDEBAR_HEADER_LEFT_PADDING))
        .pr(px(SIDEBAR_HEADER_ACTIONS_RIGHT_PADDING))
        .child(
            div()
                .text_size(px(SIDEBAR_HEADER_FONT_SIZE))
                .line_height(px(SIDEBAR_HEADER_LINE_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.fg_secondary)
                .child("资源管理器"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SIDEBAR_HEADER_ACTIONS_GAP))
                .opacity(0.)
                .group_hover("explorer-header", |style| style.opacity(1.))
                .child(header_action(
                    "explorer-new-file",
                    IconName::FilePlus,
                    palette,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.create_explorer_entry(false, window, cx);
                    }),
                ))
                .child(header_action(
                    "explorer-new-folder",
                    IconName::FolderPlus,
                    palette,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.create_explorer_entry(true, window, cx);
                    }),
                ))
                .child(header_action(
                    "explorer-refresh",
                    IconName::RefreshCw,
                    palette,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.refresh_explorer(window, cx);
                    }),
                )),
        )
}

fn header_action(
    id: &'static str,
    icon: IconName,
    palette: &'static Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(SIDEBAR_ACTION_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .cursor_pointer()
        .hover(|style| style.bg(palette.hover_bg))
        .on_click(on_click)
        .child(
            svg()
                .path(icon.path())
                .size(px(SIDEBAR_ACTION_ICON_SIZE))
                .text_color(palette.fg_secondary),
        )
}

fn render_row(this: &mut Workbench, ix: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let palette = theme::palette(cx);
    let Some(row) = this.workspace.explorer.rows.get(ix).cloned() else {
        return div().into_any_element();
    };
    let selected = this.workspace.explorer.selected.as_deref() == Some(row.path.as_path());
    let editing = this.workspace.explorer.editing.as_ref();
    let is_renaming = editing.is_some_and(|edit| {
        edit.kind == InlineEditKind::Rename && !row.is_new && edit.path == row.path
    });
    let inline_input = if row.is_new || is_renaming {
        editing.map(|edit| edit.input.clone())
    } else {
        None
    };
    let icon_color = if selected || row.is_new {
        palette.fg
    } else {
        palette.fg_secondary
    };
    let indent = TREE_ROW_LEFT_PADDING + row.depth as f32 * TREE_INDENT_STEP;

    let arrow = if row.is_dir {
        let chevron = if row.expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        div()
            .size(px(TREE_ICON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .path(chevron.path())
                    .size(px(TREE_ICON_SIZE))
                    .text_color(icon_color),
            )
    } else {
        // 文件行用等宽占位，保证同层图标与名称对齐。
        div().size(px(TREE_ICON_SIZE)).flex_shrink_0()
    };

    let path = row.path.clone();
    let path_for_click = row.path.clone();
    let is_dir = row.is_dir;
    let is_root = row.is_root;
    let clickable = inline_input.is_none() && !row.is_new;

    let name_element: AnyElement = match inline_input {
        Some(input) => div()
            .flex_1()
            .min_w(px(0.))
            .child(
                Input::new(&input)
                    .small()
                    .h(px(TREE_ROW_HEIGHT - 4.0))
                    .px(px(4.0))
                    .text_size(px(TREE_FONT_SIZE)),
            )
            .into_any_element(),
        None => div()
            .flex_1()
            .min_w(px(0.))
            .truncate()
            .text_size(px(TREE_FONT_SIZE))
            .line_height(px(TREE_LINE_HEIGHT))
            .text_color(palette.fg)
            .child(row.name)
            .into_any_element(),
    };

    let row_weak = cx.entity().downgrade();
    let menu_path = path.clone();
    let menu_is_dir = row.is_dir;
    let show_row_menu = !row.is_new;

    let row = div()
        .id(("explorer-row", ix))
        .relative()
        .w_full()
        .h(px(TREE_ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(TREE_ROW_GAP))
        .pl(px(indent))
        .pr(px(TREE_ROW_RIGHT_PADDING))
        .when(clickable, |this| this.cursor_pointer())
        .when(selected || row.is_new, |this| this.bg(palette.selected_bg))
        .when(!selected && !row.is_new, |this| {
            this.hover(|style| style.bg(palette.hover_bg))
        })
        .when(clickable, |this| {
            this.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.on_explorer_row_click(path_for_click.clone(), is_dir, is_root, window, cx);
            }))
        })
        .child(arrow)
        .child(
            svg()
                .path(entry_icon(&path, is_dir, row.expanded).path())
                .size(px(TREE_ICON_SIZE))
                .flex_shrink_0()
                .text_color(icon_color),
        )
        .child(name_element);
    if show_row_menu {
        row.context_menu(move |menu, _window, cx| match row_weak.upgrade() {
            Some(entity) => entity.update(cx, |this, cx| {
                this.build_row_context_menu(menu_path.clone(), menu_is_dir, menu, cx)
            }),
            None => menu,
        })
        .into_any_element()
    } else {
        row.into_any_element()
    }
}

fn entry_icon(path: &Path, is_dir: bool, expanded: bool) -> IconName {
    if is_dir {
        if expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        }
    } else {
        match file_icon_kind(path) {
            FileIconKind::Text => IconName::FileText,
            FileIconKind::Code => IconName::FileCode,
            FileIconKind::Image => IconName::Image,
            FileIconKind::Generic => IconName::File,
        }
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
        .gap(px(SIDEBAR_EMPTY_GAP))
        .child(
            div()
                .text_size(px(SIDEBAR_EMPTY_FONT_SIZE))
                .line_height(px(SIDEBAR_EMPTY_LINE_HEIGHT))
                .text_color(palette.fg_secondary)
                .child("尚未打开文件夹"),
        )
        .child(
            div()
                .id("explorer-open-folder")
                .cursor_pointer()
                .text_size(px(SIDEBAR_EMPTY_FONT_SIZE))
                .line_height(px(SIDEBAR_EMPTY_LINE_HEIGHT))
                .text_color(palette.accent)
                .hover(|style| style.text_color(palette.fg))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.prompt_open_folder(window, cx);
                }))
                .child("打开文件夹"),
        )
}
