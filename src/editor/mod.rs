//! 编辑器接缝。
//!
//! 非 Markdown 文件继续使用 gpui-kit 的纯文本代码编辑器；Markdown 文档使用
//! `Markdown` 变体：Typora 式所见即所得视图（隐藏标记编辑）与源码模式的 kit 编辑器共存，
//! 界面其余部分只通过 `EditorHandle` 与编辑器交互。

pub mod markdown_view;
mod text_ranges;

pub(crate) use text_ranges::{line_range, paragraph_range};

use std::path::PathBuf;

use gpui_kit::component::input::{Editor, EditorState, GutterStyle};
use gpui_kit::*;

use crate::app::Workbench;
use crate::document::{Language, count_words};
use crate::markdown::model::BlockId;
use crate::editor::markdown_view::{
    DocStats, FormatCommand, FormatStatus, MarkdownView, OutlineItem, ParagraphCommand,
    ParagraphStatus,
};
use crate::shell::{EDITOR_FONT_SIZE, EDITOR_LINE_HEIGHT, z};
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Wysiwyg,
    Source,
}

#[derive(Clone)]
pub enum EditorHandle {
    /// gpui-kit 的代码编辑器（带行号与 syntect 语法高亮）。
    Plain {
        state: Entity<EditorState>,
        language: Language,
    },
    /// Markdown 文档：所见即所得视图 + 源码模式共用的 kit 编辑器状态。
    Markdown {
        view: Entity<MarkdownView>,
        source: Entity<EditorState>,
        mode: ViewMode,
    },
}

impl EditorHandle {
    pub fn plain(state: Entity<EditorState>, language: Language) -> Self {
        Self::Plain { state, language }
    }

    pub fn markdown(view: Entity<MarkdownView>, source: Entity<EditorState>) -> Self {
        Self::Markdown {
            view,
            source,
            mode: ViewMode::Wysiwyg,
        }
    }

    fn render_source_editor(state: &Entity<EditorState>, cx: &App) -> AnyElement {
        let palette = theme::palette(cx);
        Editor::new(state)
            .bordered(false)
            .p_0()
            .w_full()
            .h(relative(1.))
            .font_family(crate::shell::mono_family())
            .text_size(px(z(EDITOR_FONT_SIZE)))
            .line_height(px(z(EDITOR_LINE_HEIGHT)))
            .gutter_style(
                GutterStyle::default()
                    .with_line_number_color(palette.fg_muted)
                    .with_active_line_number_color(palette.fg_secondary),
            )
            .into_any_element()
    }

    /// 铺满编辑区。
    pub fn render(&self, _window: &mut Window, cx: &mut Context<Workbench>) -> AnyElement {
        match self {
            EditorHandle::Plain { state, .. } => Self::render_source_editor(state, cx),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.clone().into_any_element(),
                ViewMode::Source => Self::render_source_editor(source, cx),
            },
        }
    }

    /// 全文长度（不拼整篇文本的快速路径）。
    pub fn text_len(&self, cx: &App) -> usize {
        match self {
            EditorHandle::Plain { state, .. } => state.read(cx).value().len(),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).text_len(),
                ViewMode::Source => source.read(cx).value().len(),
            },
        }
    }

    /// 保存时取全文。
    pub fn text(&self, cx: &App) -> String {
        match self {
            EditorHandle::Plain { state, .. } => state.read(cx).value().to_string(),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).text(),
                ViewMode::Source => source.read(cx).value().to_string(),
            },
        }
    }

    /// 字数：所见即所得模式按块的行内纯文本统计，源码模式统计源文本。
    pub fn word_count(&self, cx: &App) -> usize {
        match self {
            EditorHandle::Plain { state, .. } => count_words(&state.read(cx).value()),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).word_count(),
                ViewMode::Source => count_words(&source.read(cx).value()),
            },
        }
    }

    /// 光标位置（行、列），1 起始，给状态栏；所见即所得按可见文字换算到源码行列。
    pub fn cursor_position(&self, cx: &App) -> (usize, usize) {
        match self {
            EditorHandle::Plain { state, .. } => {
                let position = state.read(cx).cursor_position();
                (position.line as usize + 1, position.character as usize + 1)
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).cursor_position(cx),
                ViewMode::Source => {
                    let position = source.read(cx).cursor_position();
                    (position.line as usize + 1, position.character as usize + 1)
                }
            },
        }
    }

    pub fn language_name(&self) -> &'static str {
        match self {
            EditorHandle::Plain { language, .. } => language.display,
            EditorHandle::Markdown { .. } => "Markdown",
        }
    }

    /// Markdown 文档当前的视图模式；非 Markdown 文档为 `None`。
    pub fn view_mode(&self) -> Option<ViewMode> {
        match self {
            EditorHandle::Plain { .. } => None,
            EditorHandle::Markdown { mode, .. } => Some(*mode),
        }
    }

    /// 当前编辑视图的焦点句柄，用于编辑区右键菜单把动作派发给聚焦的编辑器。
    pub fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match self {
            EditorHandle::Plain { state, .. } => Some(state.read(cx).focus_handle(cx)),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).active_editor_focus(cx),
                ViewMode::Source => Some(source.read(cx).focus_handle(cx)),
            },
        }
    }

    /// 接缝方法：把焦点移给编辑器当前视图。
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            EditorHandle::Plain { state, .. } => {
                state.update(cx, |state, cx| state.focus(window, cx));
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => {
                    view.update(cx, |view, cx| view.focus(window, cx));
                }
                ViewMode::Source => {
                    source.update(cx, |state, cx| state.focus(window, cx));
                }
            },
        }
    }

    /// 底层状态实体，供 Workbench 订阅变更事件与观察光标移动。
    pub fn state(&self) -> Entity<EditorState> {
        match self {
            EditorHandle::Plain { state, .. } => state.clone(),
            EditorHandle::Markdown { source, .. } => source.clone(),
        }
    }

    /// Markdown 文档的所见即所得视图实体（供 Workbench 订阅变更/光标）。
    pub fn markdown_view(&self) -> Option<Entity<MarkdownView>> {
        match self {
            EditorHandle::Markdown { view, .. } => Some(view.clone()),
            EditorHandle::Plain { .. } => None,
        }
    }

    /// 另存为改变扩展名后切换高亮语言；Markdown 接缝保存为非 Markdown 时退回纯文本。
    pub fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut App) {
        match self {
            EditorHandle::Plain {
                state,
                language: current,
            } => {
                state.update(cx, |state, cx| state.set_highlighter(language.id, cx));
                if language.id == "markdown" {
                    // 另存为 Markdown 扩展名：切换到所见即所得接缝。
                    let text = state.read(cx).value().to_string();
                    let view = cx.new(|cx| MarkdownView::new(&text, None, cx));
                    let source = state.clone();
                    *self = EditorHandle::Markdown {
                        view,
                        source,
                        mode: ViewMode::Wysiwyg,
                    };
                } else {
                    *current = language;
                }
            }
            EditorHandle::Markdown { source, view, mode } => {
                source.update(cx, |state, cx| state.set_highlighter(language.id, cx));
                if language.id != "markdown" {
                    // 所见即所得模式下的源码态可能落后于当前正文，退回纯文本前先同步。
                    if matches!(mode, ViewMode::Wysiwyg) {
                        let text = view.read(cx).text();
                        source.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                    let state = source.clone();
                    *self = EditorHandle::Plain { state, language };
                }
            }
        }
    }

    /// 切换所见即所得 / 源码模式；非 Markdown 文档返回 false。
    pub fn toggle_mode(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let EditorHandle::Markdown {
            view,
            source,
            mode,
        } = self
        else {
            return false;
        };
        match *mode {
            ViewMode::Wysiwyg => {
                let text = view.read(cx).text();
                source.update(cx, |state, cx| state.set_value(text, window, cx));
                *mode = ViewMode::Source;
                source.update(cx, |state, cx| state.focus(window, cx));
            }
            ViewMode::Source => {
                let text = source.read(cx).value().to_string();
                view.update(cx, |view, cx| view.set_markdown(&text, window, cx));
                *mode = ViewMode::Wysiwyg;
                view.update(cx, |view, cx| {
                    view.focus(window, cx);
                    cx.notify();
                });
            }
        }
        true
    }

    /// 更新 Markdown 文档所在目录（另存为后解析图片相对路径用）。
    pub fn set_doc_dir(&self, dir: Option<PathBuf>, cx: &mut App) {
        if let EditorHandle::Markdown { view, .. } = self {
            view.update(cx, |view, cx| view.set_doc_dir(dir, cx));
        }
    }

    /// 会话恢复：尽力恢复光标（行、列，1 起始）。源码 / 纯文本直接定位；
    /// 所见即所得的块编辑是共享编辑器，暂不恢复光标。
    pub fn restore_cursor(&self, line: usize, column: usize, window: &mut Window, cx: &mut App) {
        fn restore_in_state(
            state: &Entity<EditorState>,
            line: usize,
            column: usize,
            window: &mut Window,
            cx: &mut App,
        ) {
            state.update(cx, |state, cx| {
                let text = state.value().to_string();
                let offset = offset_of_line_col(&text, line, column);
                state.set_selected_range(offset..offset, cx);
                state.focus(window, cx);
            });
        }
        match self {
            EditorHandle::Plain { state, .. } => restore_in_state(state, line, column, window, cx),
            EditorHandle::Markdown { source, mode, .. } => {
                if matches!(mode, ViewMode::Source) {
                    restore_in_state(source, line, column, window, cx);
                }
            }
        }
    }

    // ---- 原生菜单：复制、选择与焦点 ----

    /// 当前编辑器焦点是否位于编辑器内部（含 Markdown 所见即所得视图根焦点）。
    pub fn is_editor_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            EditorHandle::Plain { state, .. } => {
                state.read(cx).focus_handle(cx).is_focused(window)
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => view.read(cx).is_editor_focused(window, cx),
                ViewMode::Source => source.read(cx).focus_handle(cx).is_focused(window),
            },
        }
    }

    /// 当前编辑器的选区原文（无选区时取整篇文档，Markdown 所见即所得取活动块选区或全文）。
    fn raw_selection_or_all(&self, cx: &App) -> String {
        match self {
            EditorHandle::Plain { state, .. } => selection_or_value(state, cx),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Source => selection_or_value(source, cx),
                ViewMode::Wysiwyg => view
                    .read(cx)
                    .selected_source(cx)
                    .unwrap_or_else(|| view.read(cx).text()),
            },
        }
    }

    /// 复制为纯文本：去掉 Markdown 标记后的可见文字；纯文本编辑器里返回选区原文。
    pub fn copy_as_plain_text(&self, cx: &App) -> String {
        match self {
            EditorHandle::Plain { state, .. } => selection_or_value(state, cx),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Source => match selection_or_empty(source, cx) {
                    Some(selected) => crate::export::inline_plain_text(&selected),
                    None => crate::export::plain_text(&source.read(cx).value()),
                },
                ViewMode::Wysiwyg => match view.read(cx).selected_source(cx) {
                    Some(selected) => crate::export::inline_plain_text(&selected),
                    None => crate::export::plain_text(&view.read(cx).text()),
                },
            },
        }
    }

    /// 复制为 Markdown：源码原文（选区或全文）；纯文本编辑器里返回选区原文。
    pub fn copy_as_markdown(&self, cx: &App) -> String {
        self.raw_selection_or_all(cx)
    }

    /// 复制为 HTML 片段（不带样式）；纯文本编辑器里返回选区原文。
    pub fn copy_as_html(&self, cx: &App) -> String {
        match self {
            EditorHandle::Plain { state, .. } => selection_or_value(state, cx),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Source => match selection_or_empty(source, cx) {
                    Some(selected) => crate::export::html_fragment(&selected),
                    None => crate::export::html_fragment(&source.read(cx).value()),
                },
                ViewMode::Wysiwyg => match view.read(cx).selected_source(cx) {
                    Some(selected) => crate::export::html_fragment(&selected),
                    None => crate::export::html_fragment(&view.read(cx).text()),
                },
            },
        }
    }

    /// 后台测试模式：当前选区原文（无选区 / 空选区返回 None）。
    pub fn selection_text(&self, cx: &App) -> Option<String> {
        match self {
            EditorHandle::Plain { state, .. } => selection_or_empty(state, cx),
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Source => selection_or_empty(source, cx),
                ViewMode::Wysiwyg => view.read(cx).selected_source(cx),
            },
        }
    }

    /// 后台测试模式：把文本贴入编辑器（替换当前选区或插到光标处）。
    /// ⌘V / ⌘X 的隔离剪贴板路径用；与真实粘贴同一条写回管线。
    pub fn paste_text(&self, text: &str, window: &mut Window, cx: &mut App) -> bool {
        match self {
            EditorHandle::Plain { state, .. } => {
                state.update(cx, |state, cx| {
                    state.replace_text_in_range(None, text, window, cx);
                });
                true
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Source => {
                    source.update(cx, |state, cx| {
                        state.replace_text_in_range(None, text, window, cx);
                    });
                    true
                }
                ViewMode::Wysiwyg => view.update(cx, |view, cx| {
                    view.replace_current_selection(text, window, cx)
                }),
            },
        }
    }

    /// 选中当前段落：Markdown 所见即所得下选中活动块全部内容；源码/纯文本选中当前段落。
    pub fn select_paragraph(&self, window: &mut Window, cx: &mut App) {
        match self {
            EditorHandle::Plain { state, .. } | EditorHandle::Markdown { source: state, mode: ViewMode::Source, .. } => {
                select_with(state, paragraph_range, window, cx);
            }
            EditorHandle::Markdown { view, mode: ViewMode::Wysiwyg, .. } => {
                view.update(cx, |view, cx| view.select_active_block_content(window, cx));
            }
        }
    }

    /// 选中当前行：Markdown 所见即所得下等同选中段落；源码/纯文本选中光标所在逻辑行。
    pub fn select_line(&self, window: &mut Window, cx: &mut App) {
        match self {
            EditorHandle::Plain { state, .. } | EditorHandle::Markdown { source: state, mode: ViewMode::Source, .. } => {
                select_with(state, line_range, window, cx);
            }
            EditorHandle::Markdown { view, mode: ViewMode::Wysiwyg, .. } => {
                view.update(cx, |view, cx| view.select_active_block_content(window, cx));
            }
        }
    }

    // ---- 格式命令与图片插入 ----

    /// 待输入样式状态栏文案（仅所见即所得正文块）。
    pub fn pending_style_label(&self, cx: &App) -> Option<String> {
        match self {
            EditorHandle::Markdown { view, mode: ViewMode::Wysiwyg, .. } => {
                view.read(cx).pending_style_label()
            }
            _ => None,
        }
    }

    /// 格式菜单勾选态；仅所见即所得下按光标处样式返回，其余模式全不勾选。
    pub fn format_status(&self, cx: &App) -> FormatStatus {
        match self {
            EditorHandle::Markdown { view, mode: ViewMode::Wysiwyg, .. } => {
                view.read(cx).format_status(cx)
            }
            _ => FormatStatus::default(),
        }
    }

    /// 执行格式命令：所见即所得走隐藏标记引擎，源码/纯文本按源码级标记包裹选区。
    pub fn apply_format_command(
        &mut self,
        command: FormatCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match self {
            EditorHandle::Plain { state, .. } => {
                source_format_command(state, command, window, cx)
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => {
                    view.update(cx, |view, cx| view.apply_format_command(command, window, cx))
                }
                ViewMode::Source => source_format_command(source, command, window, cx),
            },
        }
    }

    /// 段落菜单可用 / 勾选状态（仅所见即所得）。
    pub fn paragraph_status(&self, cx: &App) -> ParagraphStatus {
        match self {
            EditorHandle::Markdown {
                view,
                mode: ViewMode::Wysiwyg,
                ..
            } => view.read(cx).paragraph_status(),
            _ => ParagraphStatus::default(),
        }
    }

    /// 执行段落菜单命令（仅所见即所得；返回是否已应用）。
    pub fn run_paragraph_command(
        &mut self,
        command: ParagraphCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match self {
            EditorHandle::Markdown {
                view,
                mode: ViewMode::Wysiwyg,
                ..
            } => view.update(cx, |view, cx| view.run_paragraph_command(command, window, cx)),
            _ => false,
        }
    }

    /// 大纲面板：标题列表与当前标题（仅所见即所得；其它模式返回 None）。
    pub fn outline(&self, cx: &App) -> Option<(Vec<OutlineItem>, Option<BlockId>)> {
        match self {
            EditorHandle::Markdown {
                view,
                mode: ViewMode::Wysiwyg,
                ..
            } => {
                let view = view.read(cx);
                Some((view.outline_items(), view.outline_current()))
            }
            _ => None,
        }
    }

    /// 字数统计面板的数据（所有编辑器类型都提供）。
    pub fn document_stats(&self, cx: &App) -> DocStats {
        match self {
            EditorHandle::Markdown { view, mode, .. } => match mode {
                ViewMode::Wysiwyg => view.read(cx).document_stats(),
                ViewMode::Source => plain_stats(&source_text(self, cx)),
            },
            EditorHandle::Plain { .. } => plain_stats(&source_text(self, cx)),
        }
    }

    /// 缩放系数变化后重置 Markdown 渲染缓存（仅所见即所得视图需要）。
    pub fn on_editor_zoom_changed(&self, cx: &mut App) {
        if let EditorHandle::Markdown { view, .. } = self {
            view.update(cx, |view, cx| view.on_editor_zoom_changed(cx));
        }
    }

    /// 插入图片 Markdown（所见即所得在光标处行内插入，源码/纯文本插入选区）。
    pub fn insert_image(
        &mut self,
        alt: &str,
        rel_path: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match self {
            EditorHandle::Plain { state, .. } => {
                let markup = format!("![{alt}]({rel_path})");
                source_insert_text(state, &markup, window, cx)
            }
            EditorHandle::Markdown { view, source, mode } => match mode {
                ViewMode::Wysiwyg => {
                    view.update(cx, |view, cx| view.insert_image(alt, rel_path, window, cx))
                }
                ViewMode::Source => {
                    let markup = format!("![{alt}]({rel_path})");
                    source_insert_text(source, &markup, window, cx)
                }
            },
        }
    }

    /// 外部修改后整篇替换（静默，不触发 Change 事件）。
    pub fn reset_text(&self, text: String, window: &mut Window, cx: &mut App) {
        match self {
            EditorHandle::Plain { state, .. } => {
                state.update(cx, |state, cx| state.set_value(text, window, cx));
            }
            EditorHandle::Markdown { view, source, .. } => {
                source.update(cx, |state, cx| {
                    state.set_value(text.clone(), window, cx);
                });
                view.update(cx, |view, cx| view.set_markdown(&text, window, cx));
            }
        }
    }
}


/// 纯文本 / 源码全文。
fn source_text(handle: &EditorHandle, cx: &App) -> String {
    match handle {
        EditorHandle::Plain { state, .. } => state.read(cx).value().to_string(),
        EditorHandle::Markdown { source, .. } => source.read(cx).value().to_string(),
    }
}

/// 行列（1 起始）→ 字节偏移；越界行夹到末行末尾、越界列夹到行尾。
fn offset_of_line_col(text: &str, line: usize, column: usize) -> usize {
    let target_line = line.saturating_sub(1);
    let mut offset = 0usize;
    for (index, line_text) in text.split('\n').enumerate() {
        if index == target_line {
            let chars = line_text.chars().count();
            let col = column.saturating_sub(1).min(chars);
            return offset + line_text.chars().take(col).map(char::len_utf8).sum::<usize>();
        }
        offset += line_text.len() + 1;
    }
    text.len()
}

#[cfg(test)]
mod cursor_offset_tests {
    use super::offset_of_line_col;

    #[test]
    fn offset_of_line_col_basic_and_clamping() {
        let text = "ab\ncd中文\nef";
        assert_eq!(offset_of_line_col(text, 1, 1), 0);
        assert_eq!(offset_of_line_col(text, 1, 3), 2);
        assert_eq!(offset_of_line_col(text, 2, 1), 3);
        // 中文字符按字符数计。
        assert_eq!(offset_of_line_col(text, 2, 3), 5);
        assert_eq!(offset_of_line_col(text, 2, 5), 11);
        assert_eq!(offset_of_line_col(text, 3, 1), 12);
        // 越界：夹到文末 / 行尾。
        assert_eq!(offset_of_line_col(text, 9, 1), 14);
        assert_eq!(offset_of_line_col(text, 2, 99), 11);
    }
}

/// 源文本统计（纯文本 / 源码模式）。
fn plain_stats(text: &str) -> DocStats {
    DocStats {
        words: count_words(text),
        chars_no_space: text.chars().filter(|ch| !ch.is_whitespace()).count(),
        chars_with_space: text.chars().count(),
        lines: text.split('\n').count(),
        paragraphs: text
            .split("\n\n")
            .filter(|para| !para.trim().is_empty())
            .count(),
    }
}

fn selection_or_empty(state: &Entity<EditorState>, cx: &App) -> Option<String> {
    let state = state.read(cx);
    if state.selected_range().is_empty() {
        return None;
    }
    let selected = state.selected_value().to_string();
    (!selected.is_empty()).then_some(selected)
}

fn selection_or_value(state: &Entity<EditorState>, cx: &App) -> String {
    selection_or_empty(state, cx).unwrap_or_else(|| state.read(cx).value().to_string())
}

fn select_with(
    state: &Entity<EditorState>,
    range_fn: fn(&str, usize) -> std::ops::Range<usize>,
    window: &mut Window,
    cx: &mut App,
) {
    state.update(cx, |state, cx| {
        let text = state.value().to_string();
        let range = range_fn(&text, state.cursor());
        state.set_selected_range(range, cx);
        state.focus(window, cx);
    });
}

fn editor_bounds(value: &str, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let mut a = range.start.min(range.end).min(value.len());
    let mut b = range.end.max(range.start).min(value.len());
    while a > 0 && !value.is_char_boundary(a) {
        a -= 1;
    }
    while b > a && !value.is_char_boundary(b) {
        b -= 1;
    }
    a..b
}

/// 在 kit 编辑器里按选区替换：先选中 `select`，用 `text` 替换，再把光标放到 `post`。
fn replace_in_editor(
    state: &Entity<EditorState>,
    select: std::ops::Range<usize>,
    text: &str,
    post: std::ops::Range<usize>,
    window: &mut Window,
    cx: &mut App,
) {
    state.update(cx, |editor, cx| {
        editor.set_selected_range(select, cx);
        editor.replace_text_in_range(None, text, window, cx);
        editor.set_selected_range(post, cx);
    });
}

fn source_insert_text(
    state: &Entity<EditorState>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let (value, range) = {
        let editor = state.read(cx);
        (editor.value().to_string(), editor.selected_range())
    };
    let bounds = editor_bounds(&value, range);
    let end = bounds.start + text.len();
    replace_in_editor(state, bounds, text, end..end, window, cx);
    true
}

/// 源码模式/纯文本编辑器里的源码级格式操作：把选区包上 Markdown 标记。
fn source_format_command(
    state: &Entity<EditorState>,
    command: FormatCommand,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let (value, range) = {
        let editor = state.read(cx);
        (editor.value().to_string(), editor.selected_range())
    };
    let bounds = editor_bounds(&value, range);
    let (a, b) = (bounds.start, bounds.end);
    let selected = value[a..b].to_string();
    match command {
        FormatCommand::ClearStyles => true,
        FormatCommand::Link => {
            if a == b {
                replace_in_editor(state, a..a, "[]()", a + 1..a + 1, window, cx);
            } else {
                let text = format!("[{selected}]()");
                let caret = a + selected.len() + 3;
                replace_in_editor(state, a..b, &text, caret..caret, window, cx);
            }
            true
        }
        FormatCommand::Bold
        | FormatCommand::Italic
        | FormatCommand::Strike
        | FormatCommand::Code
        | FormatCommand::Highlight => {
            let marker = match command {
                FormatCommand::Bold => "**",
                FormatCommand::Italic => "*",
                FormatCommand::Strike => "~~",
                FormatCommand::Code => "`",
                FormatCommand::Highlight => "==",
                _ => unreachable!(),
            };
            let len = marker.len();
            if a == b {
                let wrapped = a >= len
                    && a + len <= value.len()
                    && value.is_char_boundary(a - len)
                    && value.is_char_boundary(a + len)
                    && &value[a - len..a] == marker
                    && &value[a..a + len] == marker;
                if wrapped {
                    replace_in_editor(
                        state,
                        a - len..a + len,
                        "",
                        a - len..a - len,
                        window,
                        cx,
                    );
                } else {
                    let text = format!("{marker}{marker}");
                    replace_in_editor(state, a..a, &text, a + len..a + len, window, cx);
                }
                return true;
            }
            let surrounded = a >= len
                && b + len <= value.len()
                && value.is_char_boundary(a - len)
                && value.is_char_boundary(b + len)
                && &value[a - len..a] == marker
                && &value[b..b + len] == marker;
            let inside = b >= a + 2 * len
                && value.is_char_boundary(a + len)
                && value.is_char_boundary(b - len)
                && &value[a..a + len] == marker
                && &value[b - len..b] == marker;
            if surrounded {
                replace_in_editor(
                    state,
                    a - len..b + len,
                    &selected,
                    a - len..b - len,
                    window,
                    cx,
                );
            } else if inside {
                let inner = value[a + len..b - len].to_string();
                replace_in_editor(state, a..b, &inner, a..b - 2 * len, window, cx);
            } else {
                let text = format!("{marker}{selected}{marker}");
                replace_in_editor(
                    state,
                    a..b,
                    &text,
                    a + len..b + len,
                    window,
                    cx,
                );
            }
            true
        }
    }
}
