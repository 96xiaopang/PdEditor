//! Markdown 所见即所得视图（Typora 式隐藏标记编辑）。
//!
//! 同一时刻只有一个“活动块”用共享的 kit `EditorState` 编辑：正文类块编辑器里
//! 只装 `InlineDoc.plain`（可见文字），语法标记全部隐藏，样式按 `InlineDoc` 段着色；
//! 编辑通过 `diff_plain` / `apply_plain_edit` / `restyle` 翻译回块源码，结构修改走
//! “新全文 → 重解析 → 定位块与光标”的文本级事务。其余块保持只读渲染。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{InputEditorStyle, InputHighlighter, Undo, Redo};
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::Scrollbar;
use gpui_kit::component::menu::{PopupMenuItem, PopupMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::input::{EditorState, InputEvent};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::document::count_words;
use crate::markdown::edit::{self, EditOutcome};
use crate::markdown::inline::parse_inline;
use crate::markdown::inline_doc::{
    InlineDoc, PlainEdit, Segment, Style, StyleToggle, apply_plain_edit, clear_styles, diff_plain,
    restyle, unlink, wrap_link,
};
use crate::markdown::model::{
    Block, BlockId, BlockKind, Editable, MarkdownText, apply_edit, content_to_source_offset,
    editable_parts, source_to_content_offset,
};
use crate::markdown::render::{
    self, ActiveBlockRender, RenderCache, RenderContext, build_doc_text_runs, heading_style,
};
use crate::markdown::source::{MarkdownSourceHighlighter, SourceHighlightSpec};
use crate::markdown::table::{Align, Table};
use crate::shell::{
    DIVIDER, FONT_FAMILY_UI, FONT_WEIGHT_BOLD, FONT_WEIGHT_REGULAR,
    MARKDOWN_BOTTOM_PADDING, MARKDOWN_CODE_FONT_SIZE, MARKDOWN_CODE_LANG_GAP,
    MARKDOWN_CODE_LANG_LINE_HEIGHT, MARKDOWN_CODE_LINE_HEIGHT_PX, MARKDOWN_CODE_PADDING_X,
    MARKDOWN_CODE_PADDING_Y, MARKDOWN_CONTENT_MAX_WIDTH,
    MARKDOWN_LIST_INDENT_STEP, MARKDOWN_LIST_MARKER_COLUMN,
    MARKDOWN_LIST_MARKER_GAP, MARKDOWN_PROSE_FONT_SIZE, MARKDOWN_PROSE_LINE_HEIGHT_PX,
    MARKDOWN_QUOTE_BAR_WIDTH, MARKDOWN_QUOTE_MARGIN, MARKDOWN_QUOTE_PADDING_LEFT,
    MARKDOWN_TABLE_CELL_PADDING_X, MARKDOWN_TABLE_CELL_PADDING_Y, MARKDOWN_TABLE_FONT_SIZE,
    MARKDOWN_TABLE_LINE_HEIGHT, MARKDOWN_TABLE_MIN_COL_WIDTH, MARKDOWN_TOP_PADDING, RADIUS,
    RADIUS_SM, SPACE_SM, STROKE_WIDTH, TABLE_GRID_CELL, TABLE_GRID_GAP, TABLE_GRID_MAX,
    TABLE_TOOLBAR_BUTTON, TABLE_TOOLBAR_GAP, TABLE_TOOLBAR_ICON, TABLE_TOOLBAR_OFFSET,
    TABLE_TOOLBAR_PAD_X, TABLE_TOOLBAR_PAD_Y, z,
};
use crate::theme::{self, Palette};

/// 可见区域上下各多渲染这么多像素，滚动时减少占位抖动。
const LIST_OVERDRAW_PX: f32 = 800.0;
/// 未测量项的初始高度估计，让滚动条比例与大幅滚动在首帧就大致正确。
const LIST_HEIGHT_HINT_PX: f32 = 48.0;
/// 文档级撤销栈上限。
const UNDO_LIMIT: usize = 200;
/// 连续打字并入同一快照的时间阈值。
const TYPING_COALESCE: Duration = Duration::from_secs(1);
/// 专注模式：非活动块的不透明度。
const FOCUS_DIM_OPACITY: f32 = 0.35;
/// 专注模式变暗过渡时长。
const FOCUS_DIM_TRANSITION_SECS: f32 = 0.15;
/// 打字机模式：光标行在视口中的目标高度比例。
const TYPEWRITER_RATIO: f32 = 0.45;

/// 打字机模式：光标所在行号（按 plain 中光标前的换行数）。
/// 光标来自共享编辑器，输入后的一帧内可能与活动块 `plain` 短暂不同步；
/// 非字符边界时回退到前一个字符边界，避免多字节字符中间切串 panic。
fn typewriter_cursor_line(plain: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(plain.len());
    while cursor > 0 && !plain.is_char_boundary(cursor) {
        cursor -= 1;
    }
    plain[..cursor].matches('\n').count()
}

/// 视图事件：文档文本发生变化（保存脏标记 / 字数联动用）。
#[derive(Clone, Debug)]
pub enum MarkdownViewEvent {
    Changed,
}

impl EventEmitter<MarkdownViewEvent> for MarkdownView {}

/// 「插入表格」网格选择器浮层状态：hover 即选中范围（左上角到悬停格）。
/// `resize = true` 时为表格工具栏的「调整表格」模式，锚定在按钮下方。
#[derive(Clone, Copy, Debug)]
pub(crate) struct TableGridState {
    pub(crate) hover: (usize, usize),
    pub(crate) resize: bool,
    pub(crate) anchor: Option<Point<Pixels>>,
}

/// 上一帧列表实际构建的项数与耗时（在 render 返回后的布局阶段由闭包累加）。
#[derive(Default)]
struct FramePerf {
    items: u32,
    items_ms: f32,
}

#[derive(Clone)]
struct ActiveBlock {
    id: BlockId,
    index: usize,
    kind: BlockKind,
    prefix: String,
    suffix: String,
    height: f32,
    /// 正文类块的可见文字模型（非正文块为字面量包装）；编辑器文本即 `inline.plain`。
    /// 表格活动格时为该格行内源码的模型。
    inline: InlineDoc,
    /// 当前展开显示 Markdown 源码的链接/图片序号。
    expanded: Option<usize>,
    /// 是否段落类块（隐藏标记、按 plain 编辑）。
    prose: bool,
    /// 表格活动格（row 0 = 表头）；非表格块为 `None`。
    cell: Option<(usize, usize)>,
    last_content: String,
}

/// 无选区时按下的格式开关（下一次输入的文字带上该样式）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PendingStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub highlight: bool,
}

impl PendingStyle {
    fn is_default(&self) -> bool {
        !self.bold && !self.italic && !self.strike && !self.code && !self.highlight
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn toggles(&self) -> Vec<StyleToggle> {
        let mut out = Vec::new();
        if self.bold {
            out.push(StyleToggle::Bold);
        }
        if self.italic {
            out.push(StyleToggle::ToggleItalic);
        }
        if self.strike {
            out.push(StyleToggle::Strike);
        }
        if self.code {
            out.push(StyleToggle::Code);
        }
        if self.highlight {
            out.push(StyleToggle::Highlight);
        }
        out
    }

    pub(crate) fn label(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.bold {
            parts.push("粗体");
        }
        if self.italic {
            parts.push("斜体");
        }
        if self.strike {
            parts.push("删除线");
        }
        if self.code {
            parts.push("代码");
        }
        if self.highlight {
            parts.push("高亮");
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// 格式菜单勾选态快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FormatStatus {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub highlight: bool,
    pub link: bool,
}

/// 格式操作命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormatCommand {
    Bold,
    Italic,
    Strike,
    Code,
    Highlight,
    Link,
    ClearStyles,
}

/// 段落菜单命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParagraphCommand {
    /// 设为指定级别标题；None = 普通段落（⌘0）。
    Heading(Option<u8>),
    Promote,
    Demote,
    Quote,
    Bullet,
    Ordered,
    Task,
    CodeBlock,
    /// 任务状态：None = 切换，Some(true) = 已完成，Some(false) = 未完成。
    TaskState(Option<bool>),
    /// 列表缩进：true = 减少缩进。
    Indent(bool),
    ParagraphAbove,
    ParagraphBelow,
    Rule,
    MathBlock,
    FrontMatter,
    ResizeTable,
}

/// 段落菜单可用 / 勾选状态快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParagraphStatus {
    pub has_active_block: bool,
    pub heading_level: Option<u8>,
    pub is_plain_paragraph: bool,
    pub is_quote: bool,
    pub is_ordered_list: bool,
    pub is_unordered_list: bool,
    pub is_task_list: bool,
    pub is_code_block: bool,
    pub can_task_state: bool,
    pub can_indent: bool,
    pub can_heading_ops: bool,
    pub can_list_ops: bool,
    pub can_quote_ops: bool,
    pub can_code_ops: bool,
    pub in_table: bool,
    pub is_math_block: bool,
    pub can_math_ops: bool,
}

/// 大纲面板的一个标题项。
#[derive(Clone, Debug)]
pub(crate) struct OutlineItem {
    pub level: u8,
    pub title: String,
    pub block_id: crate::markdown::model::BlockId,
}

/// 字数统计面板的数据。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DocStats {
    pub words: usize,
    pub chars_no_space: usize,
    pub chars_with_space: usize,
    pub lines: usize,
    pub paragraphs: usize,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    block_index: Option<usize>,
    cursor_src: usize,
    /// 事务前的全文光标偏移，用于定位解析后消失的空段落。
    cursor_full: usize,
    /// 快照时活动块是零长度空段落。
    empty_block: bool,
}

struct PendingSync {
    content: String,
    selection: Range<usize>,
    soft_wrap: bool,
}

pub struct MarkdownView {
    markdown: Rc<RefCell<MarkdownText>>,
    list_state: ListState,
    /// 与块一一对应的嵌套列表层级。
    list_depths: Rc<RefCell<Vec<Option<usize>>>>,
    cache: Rc<RefCell<RenderCache>>,
    doc_dir: Option<PathBuf>,
    /// 当前悬停的链接：(行内实例 key，plain 中的字节范围)。
    hovered_link: Option<(u64, Range<usize>)>,
    word_count: usize,
    focus_handle: FocusHandle,
    last_render_at: Option<Instant>,
    perf: Rc<RefCell<FramePerf>>,

    // ---- 活动块编辑 ----
    editor: Option<Entity<EditorState>>,
    editor_change_sub: Option<Subscription>,
    editor_observe_sub: Option<Subscription>,
    _interceptor_sub: Option<Subscription>,
    active: Option<ActiveBlock>,
    highlight_spec: Option<Rc<RefCell<SourceHighlightSpec>>>,
    /// 最近一次测到的内容列宽度（由列表项 prepaint 更新）。
    layout_width: Rc<Cell<f32>>,
    /// 活动块的窗口坐标（捕获阶段滚轮转发用）。
    active_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 活动表格的窗口坐标（浮动工具栏定位用）。
    table_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 视图根的窗口坐标（浮层锚点换算到视图局部坐标用）。
    view_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    typing: Option<(Instant, BlockId)>,
    last_cursor_src: Option<(BlockId, usize)>,
    last_selection: Option<Range<usize>>,
    syncing_editor: bool,
    pending_sync: Option<PendingSync>,
    /// 最近一次组词（marked text）期间看到的高亮文本，用于组词结束/取消后恢复。
    composition_text: Option<String>,
    last_palette: Option<&'static Palette>,
    last_active_editor_at: Option<Instant>,
    pending_style: PendingStyle,
    /// 查找匹配（块 id + 该块可见文本/内容中的字节范围），由 Workbench 设置。
    find_matches: Vec<(BlockId, Range<usize>)>,
    find_current: Option<(BlockId, Range<usize>)>,
    /// 「插入表格」网格选择器浮层。
    table_grid: Option<TableGridState>,
    /// 无损全文长度缓存（与 `text_len()` 一致，逐键编辑 O(1) 更新）。
    document_len: Cell<usize>,
    /// 专注模式：非活动块变暗（会话级开关，由 Workbench 同步）。
    focus_mode: bool,
    /// 专注模式变暗过渡的起点（开始时间与起始不透明度）。
    focus_anim: Option<(Instant, f32)>,
    /// 打字机模式：光标移动/输入时把光标行滚到视口约 45% 高度。
    typewriter_mode: bool,
    /// 打字机模式：最近一次居中时的（块 id, 光标）。
    typewriter_last_cursor: Option<(BlockId, usize)>,
    /// 打字机模式：开关后待一次强制居中。
    typewriter_recenter_pending: bool,
    /// 打字机模式：实测块高缓存（列表项 prepaint 写入；未测过的块用列表同一提示值）。
    item_heights: Rc<RefCell<HashMap<usize, f32>>>,
    /// 公式实时预览防抖代数（内容变化 +1，防抖任务到期后比对）。
    math_preview_gen: u64,
}

impl MarkdownView {
    pub fn new(text: &str, doc_dir: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let parse_started = Instant::now();
        let parsed = MarkdownText::parse(text);
        let count = parsed.blocks.len();
        let list_depths = Rc::new(RefCell::new(compute_list_depths(&parsed.blocks)));
        let word_count = word_count_of(&parsed.blocks);
        log::debug!(
            "markdown parse: bytes={} blocks={} in {:.2}ms",
            text.len(),
            count,
            parse_started.elapsed().as_secs_f32() * 1000.0
        );
        let list_state = ListState::new(count, ListAlignment::Top, px(LIST_OVERDRAW_PX))
            .with_uniform_item_height(px(LIST_HEIGHT_HINT_PX));
        list_state.set_scroll_handler(|event, _window, _cx| {
            log::debug!(
                "markdown scroll: visible={:?} count={}",
                event.visible_range,
                event.count
            );
        });
        let weak_view = cx.entity().downgrade();
        let interceptor_sub = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(view) = weak_view.upgrade() else {
                return;
            };
            let handled = view.update(cx, |view, cx| {
                view.handle_intercepted_key(event, window, cx)
            });
            if handled {
                cx.stop_propagation();
            }
        });
        Self {
            markdown: Rc::new(RefCell::new(parsed)),
            list_state,
            list_depths,
            cache: Rc::new(RefCell::new(RenderCache::new())),
            doc_dir,
            hovered_link: None,
            word_count,
            focus_handle: cx.focus_handle(),
            last_render_at: None,
            perf: Rc::new(RefCell::new(FramePerf::default())),
            editor: None,
            editor_change_sub: None,
            editor_observe_sub: None,
            _interceptor_sub: Some(interceptor_sub),
            active: None,
            highlight_spec: None,
            layout_width: Rc::new(Cell::new(z(MARKDOWN_CONTENT_MAX_WIDTH))),
            active_bounds: Rc::new(Cell::new(None)),
            table_bounds: Rc::new(Cell::new(None)),
            view_bounds: Rc::new(Cell::new(None)),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            typing: None,
            last_cursor_src: None,
            last_selection: None,
            syncing_editor: false,
            pending_sync: None,
            composition_text: None,
            last_palette: None,
            last_active_editor_at: None,
            pending_style: PendingStyle::default(),
            find_matches: Vec::new(),
            find_current: None,
            table_grid: None,
            document_len: Cell::new(text.len()),
            focus_mode: false,
            focus_anim: None,
            typewriter_mode: false,
            typewriter_last_cursor: None,
            typewriter_recenter_pending: false,
            item_heights: Rc::new(RefCell::new(HashMap::new())),
            math_preview_gen: 0,
        }
    }

    /// 所见即所得模式下的全文（无损拼回）。
    pub fn text(&self) -> String {
        self.markdown.borrow().to_text()
    }

    /// 按块的行内纯文本统计的字数。
    pub fn word_count(&self) -> usize {
        self.word_count
    }

    /// 无损拼回全文的字节长度（与保存时 `text()` 长度一致）。
    pub fn text_len(&self) -> usize {
        self.document_len.get()
    }

    /// 活动块的编辑器焦点句柄；没有活动块时为 None。
    pub fn active_editor_focus(&self, cx: &App) -> Option<FocusHandle> {
        if self.active.is_none() {
            return None;
        }
        self.editor
            .as_ref()
            .map(|editor| editor.read(cx).focus_handle(cx))
    }

    /// 编辑器是否持有焦点（视图根或活动块编辑器）。
    pub fn is_editor_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.is_focused(window)
            || self
                .editor
                .as_ref()
                .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window))
    }

    /// 活动块编辑器中的非空选区原文（不含块级前缀/后缀）；没有选区或没有活动块时为 None。
    pub(crate) fn selected_source(&self, cx: &App) -> Option<String> {
        self.active.as_ref()?;
        let editor = self.editor.as_ref()?;
        let state = editor.read(cx);
        if state.selected_range().is_empty() {
            return None;
        }
        let selected = state.selected_value().to_string();
        (!selected.is_empty()).then_some(selected)
    }

    /// 选中活动块的全部内容；尚无活动块时先激活首个可编辑块（空文档会建空段落）。
    pub(crate) fn select_active_block_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active.is_none() && !self.activate_first_editable(window, cx) {
            return;
        }
        let Some(active) = self.active.clone() else {
            return;
        };
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let len = editor.read(cx).value().len();
        editor.update(cx, |state, cx| {
            state.set_selected_range(0..len, cx);
            state.focus(window, cx);
        });
        self.last_selection = Some(0..len);
        if let Some(block) = self.markdown.borrow().blocks.get(active.index).cloned() {
            self.last_cursor_src = Some((active.id, content_to_source_offset(&block, 0)));
        }
        self.last_active_editor_at = Some(Instant::now());
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if self.active.is_some()
            && let Some(editor) = &self.editor
        {
            editor.update(cx, |state, cx| state.focus(window, cx));
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 外部替换全文（源码模式切换回来 / 外部修改重载）。
    pub fn set_markdown(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.document_len.set(text.len());
        let parsed = MarkdownText::parse(text);
        let count = parsed.blocks.len();
        let had_focus = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window));
        self.word_count = word_count_of(&parsed.blocks);
        *self.list_depths.borrow_mut() = compute_list_depths(&parsed.blocks);
        *self.markdown.borrow_mut() = parsed;
        self.cache.borrow_mut().clear();
        self.hovered_link = None;
        self.active = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.pending_style.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.typing = None;
        self.last_cursor_src = None;
        self.last_selection = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        if had_focus {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub fn set_doc_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.doc_dir != dir {
            self.doc_dir = dir;
            cx.notify();
        }
    }

    /// 查找栏注入的匹配范围（非当前匹配与当前匹配）。
    pub(crate) fn set_find_highlights(
        &mut self,
        matches: Vec<(BlockId, Range<usize>)>,
        current: Option<(BlockId, Range<usize>)>,
        cx: &mut Context<Self>,
    ) {
        if self.find_matches != matches || self.find_current != current {
            self.find_matches = matches;
            self.find_current = current;
            self.refresh_find_highlight_spans();
            cx.notify();
        }
    }

    /// 当前活动块的查找匹配范围（可见文字/内容字节坐标 + 底色）。
    /// 表格活动格：整块搜索文本（各格拼接）坐标换算到当前格内。
    fn current_find_spans(&self) -> Vec<(Range<usize>, Hsla)> {
        let Some(active) = &self.active else {
            return Vec::new();
        };
        let Some(palette) = self.last_palette else {
            return Vec::new();
        };
        let mut spans = Vec::new();
        let len = active.inline.plain.len();
        // 表格活动格：先算当前格 plain 在拼接文本中的偏移。
        let cell_offset = active.cell.and_then(|(row, col)| {
            let doc = self.markdown.borrow();
            let block = doc.blocks.iter().find(|block| block.id == active.id)?.clone();
            let table = Table::parse(&block.source)?;
            let mut offset = 0usize;
            for (r, c, _) in table.cells_iter() {
                if r == row && c == col {
                    return Some(offset);
                }
                offset += InlineDoc::parse(table.cell(r, c), None).plain.len() + 1;
            }
            None
        });
        let map = |range: &Range<usize>| -> Option<Range<usize>> {
            match cell_offset {
                Some(offset) => {
                    let lo = range.start.max(offset);
                    let hi = range.end.min(offset + len);
                    (hi > lo).then(|| lo - offset..hi - offset)
                }
                None => {
                    let end = range.end.min(len);
                    (range.start < len && end > range.start).then(|| range.start..end)
                }
            }
        };
        for (id, range) in &self.find_matches {
            if *id == active.id
                && let Some(local) = map(range)
            {
                spans.push((local, palette.find_match_bg));
            }
        }
        if let Some((id, range)) = &self.find_current
            && *id == active.id
            && let Some(local) = map(range)
        {
            spans.push((local, palette.find_match_current_bg));
        }
        spans
    }

    fn refresh_find_highlight_spans(&self) {
        if let Some(spec) = &self.highlight_spec {
            spec.borrow_mut().set_find_spans(self.current_find_spans());
        }
    }

    /// 列表项块的可见文字（正文 plain 或非正文内容），供查找统计使用。
    /// 表格块 = 各格 plain 以换行拼接（格序与渲染一致）。
    pub(crate) fn block_search_text(block: &Block) -> String {
        if let BlockKind::Table = block.kind
            && let Some(table) = Table::parse(&block.source)
        {
            let mut out = String::new();
            // 每格之间以换行分隔（与渲染/替换的格偏移换算一致）。
            for (row, col, _) in table.cells_iter() {
                if row > 0 || col > 0 {
                    out.push('\n');
                }
                out.push_str(&InlineDoc::parse(table.cell(row, col), None).plain);
            }
            return out;
        }
        let Some(parts) = editable_parts(block) else {
            return String::new();
        };
        if is_prose_kind(&block.kind) {
            InlineDoc::parse(&parts.content, None).plain
        } else {
            parts.content
        }
    }

    /// 待输入样式状态栏文案。
    pub(crate) fn pending_style_label(&self) -> Option<String> {
        self.pending_style.label()
    }

    /// 格式菜单勾选状态（光标/选区处的样式，含待输入样式）。
    pub(crate) fn format_status(&self, cx: &App) -> FormatStatus {
        let mut status = FormatStatus {
            bold: self.pending_style.bold,
            italic: self.pending_style.italic,
            strike: self.pending_style.strike,
            code: self.pending_style.code,
            highlight: self.pending_style.highlight,
            link: false,
        };
        let Some(active) = &self.active else {
            return status;
        };
        if !active.prose {
            return status;
        }
        let Some(editor) = &self.editor else {
            return status;
        };
        let state = editor.read(cx);
        let selection = state.selected_range();
        let inline = &active.inline;
        let ranges: Vec<(Range<usize>, &Style)> = {
            let mut out = Vec::new();
            let mut plain = 0usize;
            for segment in &inline.segments {
                if let Segment::Text { text, style, .. } = segment {
                    let start = plain;
                    plain += text.len();
                    out.push((start..plain, style));
                }
            }
            out
        };
        let non_empty: Vec<(Range<usize>, &Style)> = ranges
            .iter()
            .filter(|(range, _)| range.end > selection.start && range.start < selection.end)
            .cloned()
            .collect();
        if selection.is_empty() {
            let caret = state.cursor();
            // 光标处样式：优先匹配光标右侧文字段，否则左侧文字段。
            let picked = ranges
                .iter()
                .find(|(range, _)| range.start == caret && range.end > range.start)
                .or_else(|| {
                    ranges
                        .iter()
                        .rev()
                        .find(|(range, _)| range.end == caret && range.start < range.end)
                });
            if let Some((_, style)) = picked {
                if self.pending_style.is_default() {
                    status.bold = style.bold;
                    status.italic = style.italic;
                    status.strike = style.strike;
                    status.code = style.code;
                    status.highlight = style.highlight;
                }
                status.link = style.link.is_some() || style.image.is_some();
            }
        } else {
            status.bold = !non_empty.is_empty() && non_empty.iter().all(|(_, style)| style.bold);
            status.italic = !non_empty.is_empty() && non_empty.iter().all(|(_, style)| style.italic);
            status.strike = !non_empty.is_empty() && non_empty.iter().all(|(_, style)| style.strike);
            status.code = !non_empty.is_empty() && non_empty.iter().all(|(_, style)| style.code);
            status.highlight =
                !non_empty.is_empty() && non_empty.iter().all(|(_, style)| style.highlight);
            status.link = non_empty
                .iter()
                .any(|(_, style)| style.link.is_some() || style.image.is_some());
        }
        status
    }

    /// 由链接悬停监听调用；只有状态真正变化时返回 true 触发重绘。
    pub(crate) fn set_hovered_link(&mut self, key: u64, range: Option<Range<usize>>) -> bool {
        match range {
            Some(range) => {
                let next = Some((key, range));
                if self.hovered_link != next {
                    self.hovered_link = next;
                    true
                } else {
                    false
                }
            }
            None => {
                if self
                    .hovered_link
                    .as_ref()
                    .is_some_and(|(hover_key, _)| *hover_key == key)
                {
                    self.hovered_link = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// 活动块光标在全文中的行列（1 起始，列按字符计）。
    pub fn cursor_position(&self, cx: &App) -> (usize, usize) {
        let Some(active) = &self.active else {
            return (1, 1);
        };
        let Some(editor) = &self.editor else {
            return (1, 1);
        };
        let state = editor.read(cx);
        let content_off = state.cursor();
        let composing = state.is_composing();
        let displayed = composing.then(|| state.value().to_string());
        let doc = self.markdown.borrow();
        let Some(block) = doc.blocks.iter().find(|block| block.id == active.id) else {
            return (1, 1);
        };
        let Some(span) = doc.block_span(block.id) else {
            return (1, 1);
        };
        // 表格活动格：行 = 表格起始行 + 活动行号（表头为第 1 行），
        // 列 = 该行 `| ` 前缀字符数 + 光标在格源码中的字符偏移。
        if let Some((row, col)) = active.cell
            && let Some(table) = Table::parse(&block.source)
        {
            let (row, col) = (
                row.min(table.row_count().saturating_sub(1)),
                col.min(table.col_count().saturating_sub(1)),
            );
            let (base_line, _) = line_column_at(&doc, span.start);
            let cell_src = if composing {
                content_off.min(displayed.as_ref().map(|t| t.len()).unwrap_or(0))
            } else {
                cursor_source_offset(&active.inline, content_off.min(active.inline.plain.len()))
            };
            let cell_text = table.cell(row, col);
            let mut cut = cell_src.min(cell_text.len());
            while cut > 0 && !cell_text.is_char_boundary(cut) {
                cut -= 1;
            }
            let cell_chars = cell_text[..cut].chars().count();
            let mut prefix_chars = 1usize; // 行首 `|`
            for k in 0..col {
                let escaped = table.cell(row, k);
                prefix_chars += 1 + escaped.chars().count() + 2; // `| 内容 `
            }
            prefix_chars += 1; // 当前格前的 `|`
            return (base_line + row, prefix_chars + cell_chars);
        }
        if let Some(displayed) = displayed {
            // 组词期间模型尚未写回，按编辑器当前显示文本（含 marked text）换算行列。
            let source = apply_edit(
                &active.kind,
                &Editable {
                    prefix: active.prefix.clone(),
                    content: displayed,
                    suffix: active.suffix.clone(),
                },
            );
            let temp = Block {
                id: block.id,
                gap: String::new(),
                source,
                kind: active.kind.clone(),
            };
            let src_off = content_to_source_offset(&temp, content_off).min(temp.source.len());
            let (mut line, mut column) = line_column_at(&doc, span.start);
            for ch in temp.source[..src_off].chars() {
                if ch == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            return (line, column);
        }
        let content_src_off = cursor_source_offset(&active.inline, content_off);
        let source_off = content_to_source_offset(block, content_src_off);
        let full_off = span.start + source_off;
        line_column_at(&doc, full_off)
    }

    /// 点击任务勾选框：切换 `[ ]` / `[x]`。
    pub(crate) fn toggle_task_block(&mut self, block_id: BlockId, cx: &mut Context<Self>) {
        let outcome = {
            let doc = self.markdown.borrow();
            edit::toggle_task(&doc, block_id)
        };
        let Some(outcome) = outcome else {
            return;
        };
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        self.push_undo_snapshot(cursor_src);
        if self.active.is_some() {
            // 活动块若是被切换的任务项，前缀变化不能打断编辑内容：直接更新模型与活动信息。
            let active_id = self.active.as_ref().map(|a| a.id);
            let new_doc = outcome.markdown.clone();
            if active_id == Some(block_id)
                && let Some(index) = new_doc.block_index(block_id)
                && let Some(parts) = editable_parts(&new_doc.blocks[index])
            {
                let kind = new_doc.blocks[index].kind.clone();
                *self.markdown.borrow_mut() = new_doc;
                self.document_len.set(self.recount_document_len());
                let inline = if let Some(active) = self.active.as_mut() {
                    active.index = index;
                    active.kind = kind.clone();
                    active.prefix = parts.prefix;
                    active.suffix = parts.suffix;
                    active.inline.clone()
                } else {
                    literal_doc("")
                };
                self.word_count = word_count_of(&self.markdown.borrow().blocks);
                self.update_highlight_spec(kind, inline, cx);
                self.emit_changed(cx);
                cx.notify();
                return;
            }
        }
        self.apply_doc_only_transaction(outcome, cx);
    }

    fn apply_doc_only_transaction(&mut self, outcome: EditOutcome, cx: &mut Context<Self>) {
        let old_count = self.markdown.borrow().blocks.len();
        let old_idx = self.active.as_ref().map(|a| a.index);
        let new_count = outcome.markdown.blocks.len();
        *self.markdown.borrow_mut() = outcome.markdown;
        self.document_len.set(self.recount_document_len());
        {
            let doc = self.markdown.borrow();
            *self.list_depths.borrow_mut() = compute_list_depths(&doc.blocks);
            self.word_count = word_count_of(&doc.blocks);
        }
        if new_count != old_count {
            self.list_state
                .reset_with_uniform_height(new_count, px(LIST_HEIGHT_HINT_PX));
        } else {
            if let Some(idx) = old_idx {
                self.list_state.remeasure_items(idx..idx + 1);
            }
        }
        self.typing = None;
        self.emit_changed(cx);
        cx.notify();
    }

    fn emit_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(MarkdownViewEvent::Changed);
    }

    fn recount_document_len(&self) -> usize {
        let doc = self.markdown.borrow();
        doc.trailing.len()
            + doc
                .blocks
                .iter()
                .map(|block| block.gap.len() + block.source.len())
                .sum::<usize>()
    }

    // ---- 编辑器创建与订阅 ----

    fn ensure_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let palette = theme::palette(cx);
        let spec = self.highlight_spec.get_or_insert_with(|| {
            Rc::new(RefCell::new(SourceHighlightSpec::new(
                BlockKind::Paragraph { indent: 0 },
                palette,
            )))
        });
        let spec_for_factory = spec.clone();
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .folding(false)
                .indent_guides(false)
                .soft_wrap(true)
                .active_line_only_when_focused(true)
                .context_menu(false)
                .default_value("");
            state.set_highlighter_factory(
                Rc::new(move |_language| {
                    Some(
                        Box::new(MarkdownSourceHighlighter::new(spec_for_factory.clone()))
                            as Box<dyn InputHighlighter>,
                    )
                }),
                cx,
            );
            state.set_editor_paddings(Edges::default());
            // 整篇只有外层列表一条滚动条：活动块编辑器不画自己的滚动条。
            state.set_scrollbar_renderer(Some(Rc::new(|_, _, _| div().into_any_element())));
            state
        });
        apply_editor_style(&state, cx);
        let change_sub = cx.subscribe(&state, |view, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.on_block_content_changed(&state, cx);
            }
        });
        let observe_sub = cx.observe(&state, |view, _, cx| view.on_editor_observed(cx));
        self.editor = Some(state.clone());
        self.editor_change_sub = Some(change_sub);
        self.editor_observe_sub = Some(observe_sub);
        state
    }

    fn on_editor_observed(&mut self, cx: &mut Context<Self>) {
        if self.syncing_editor || self.pending_sync.is_some() {
            return;
        }
        let Some(editor) = &self.editor else {
            return;
        };
        let Some(active) = self.active.clone() else {
            return;
        };
        let (range, cursor, composing, value) = {
            let state = editor.read(cx);
            (
                state.selected_range(),
                state.cursor(),
                state.is_composing(),
                state.value().to_string(),
            )
        };
        if composing {
            // 组词期间模型不写回，但高亮和活动块高度必须跟随含 marked text 的当前文本。
            if self.composition_text.as_deref() != Some(value.as_str()) {
                self.composition_text = Some(value.clone());
                self.update_highlight_source(active.kind.clone(), &value, cx);
            }
            self.typing = None;
            cx.notify();
            return;
        }
        let was_composing = self.composition_text.take().is_some();
        let differs_from_model = value != active.last_content;
        if differs_from_model {
            // Change 事件尚未处理（或外部改动）：按当前文本更新高亮，等待流水线写回。
            // 不改动 `typing`：随后的 Change 处理器会自己决定是否合并连续打字。
            self.update_highlight_source(active.kind.clone(), &value, cx);
            cx.notify();
            return;
        }
        if was_composing {
            cx.notify();
        }
        if self.last_selection.as_ref() == Some(&range) {
            return;
        }
        self.last_selection = Some(range.clone());
        // 纯光标/选区变化打断连续打字合并，并清除待输入样式。
        self.typing = None;
        self.pending_style.clear();
        if active.prose || active.cell.is_some() {
            // 表格活动格与正文块一致：光标进入/离开链接时展开或收起。
            self.sync_link_for_caret(&active, cursor, &range, cx);
        } else if let Some(block) = self.markdown.borrow().blocks.iter().find(|b| b.id == active.id)
        {
            let src = content_to_source_offset(block, cursor.min(active.inline.plain.len()));
            self.last_cursor_src = Some((active.id, src));
        }
        cx.notify();
    }

    /// 光标/选区移动后按 `link_at` 展开或收起链接，并回写编辑框。
    fn sync_link_for_caret(
        &mut self,
        active: &ActiveBlock,
        cursor: usize,
        range: &Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let target = active.inline.link_at(cursor);
        if active.expanded == target {
            if active.cell.is_some() {
                // 表格格子的块源码偏移没有意义。
                self.last_cursor_src = Some((active.id, 0));
            } else if let Some(block) = self.markdown.borrow().blocks.iter().find(|b| b.id == active.id) {
                let content_off = cursor_source_offset(&active.inline, cursor.min(active.inline.plain.len()));
                self.last_cursor_src = Some((active.id, content_to_source_offset(block, content_off)));
            }
            return;
        }
        let new_inline = InlineDoc::parse(&active.inline.source, target);
        let old_range = range.clone();
        let new_range = map_range_between_docs(
            &active.inline,
            &new_inline,
            active.expanded,
            target,
            &old_range,
        );
        let new_cursor = map_offset_between_docs(
            &active.inline,
            &new_inline,
            active.expanded,
            target,
            cursor.min(active.inline.plain.len()),
        );
        let Some(block) = self.markdown.borrow().blocks.iter().find(|b| b.id == active.id).cloned()
        else {
            return;
        };
        let block = block.clone();
        self.pending_sync = Some(PendingSync {
            content: new_inline.plain.clone(),
            selection: new_range.clone(),
            soft_wrap: true,
        });
        let content_off = cursor_source_offset(&new_inline, new_cursor.min(new_inline.plain.len()));
        if let Some(a) = self.active.as_mut() {
            a.inline = new_inline.clone();
            a.expanded = target;
            a.last_content = new_inline.plain.clone();
        }
        self.last_selection = Some(new_range);
        self.last_cursor_src = if active.cell.is_some() {
            Some((active.id, 0))
        } else {
            Some((active.id, content_to_source_offset(&block, content_off)))
        };
        self.update_highlight_spec(active.kind.clone(), new_inline, cx);
        self.typing = None;
        cx.notify();
    }

    // ---- 高亮与高度 ----

    fn update_highlight_spec(
        &mut self,
        kind: BlockKind,
        inline: InlineDoc,
        cx: &mut Context<Self>,
    ) {
        let palette = theme::palette(cx);
        if let Some(spec) = &self.highlight_spec {
            let mut spec = spec.borrow_mut();
            if matches!(kind, BlockKind::Table) {
                // 表格活动格：按行内样式着色，表头行基础字重 600。
                let is_header = self
                    .active
                    .as_ref()
                    .and_then(|active| active.cell)
                    .is_some_and(|(row, _)| row == 0);
                spec.set_table_cell(inline, is_header, palette);
            } else if matches!(
                kind.innermost_kind(),
                BlockKind::Code { .. }
                    | BlockKind::Image { .. }
                    | BlockKind::Raw
                    | BlockKind::FrontMatter
            ) {
                spec.set_code(kind, &inline.plain, palette, cx);
            } else {
                spec.set_inline(kind, inline, palette);
            }
        }
        self.last_palette = Some(palette);
        self.refresh_find_highlight_spans();
    }

    /// 组词/未同步文本的高亮：按源码方式弱化标记。
    fn update_highlight_source(
        &mut self,
        kind: BlockKind,
        content: &str,
        cx: &mut Context<Self>,
    ) {
        let palette = theme::palette(cx);
        if let Some(spec) = &self.highlight_spec {
            let mut spec = spec.borrow_mut();
            if matches!(
                kind.innermost_kind(),
                BlockKind::Code { .. }
                    | BlockKind::Table
                    | BlockKind::Image { .. }
                    | BlockKind::Raw
                    | BlockKind::FrontMatter
            ) {
                spec.set_code(kind, content, palette, cx);
            } else {
                spec.set_source(kind, content, palette);
            }
        }
        self.last_palette = Some(palette);
    }

    fn active_editor_content(&self, cx: &App) -> String {
        self.editor
            .as_ref()
            .map(|editor| editor.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn compute_active_height(&self, window: &Window, cx: &App) -> f32 {
        let Some(active) = &self.active else {
            return 0.0;
        };
        let content = self.active_editor_content(cx);
        if matches!(active.kind, BlockKind::Table) {
            // 表格高度 = 各行最大格高之和（活动格按编辑器文本实测）。
            let doc = self.markdown.borrow();
            if let Some(block) = doc.blocks.get(active.index)
                && block.id == active.id
            {
                let block = block.clone();
                drop(doc);
                return self
                    .table_total_height(&block, active.cell, &content, window, cx)
                    .unwrap_or(0.0);
            }
            drop(doc);
            return 0.0;
        }
        let depth = self
            .list_depths
            .borrow()
            .get(active.index)
            .copied()
            .flatten();
        let palette = theme::palette(cx);
        let inline = if !active.prose {
            literal_doc(&content)
        } else if active.inline.plain == content {
            active.inline.clone()
        } else {
            // 组词期间编辑器里有 marked text（可能带标记），按当前文本重新解析。
            InlineDoc::parse(&content, None)
        };
        active_height_with_content(
            &active.kind,
            &active.prefix,
            &inline,
            &content,
            active.index,
            depth,
            self.layout_width.get(),
            palette,
            window,
        )
    }

    fn recalculate_active_height(&mut self, window: &Window, cx: &App) -> bool {
        let height = self.compute_active_height(window, cx);
        if let Some(active) = self.active.as_mut()
            && (active.height - height).abs() > 0.05
        {
            active.height = height;
            return true;
        }
        false
    }

    fn on_layout_width_changed(&mut self, cx: &mut Context<Self>) {
        // 宽度变化导致块高度变化时，清掉编辑器上一帧为显光标产生的内部滚动。
        if let Some(editor) = self.editor.clone() {
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(0.)), cx);
            });
        }
        cx.notify();
    }

    // ---- 激活 / 应用事务 ----

    fn activate_block(
        &mut self,
        block_id: BlockId,
        source_offset: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (index, block, parts) = {
            let doc = self.markdown.borrow();
            let Some(index) = doc.block_index(block_id) else {
                return;
            };
            let block = doc.blocks[index].clone();
            let Some(parts) = editable_parts(&block) else {
                return;
            };
            (index, block, parts)
        };
        let prose = is_prose_kind(&block.kind);
        let inline = if prose {
            InlineDoc::parse(&parts.content, None)
        } else {
            literal_doc(&parts.content)
        };
        let content_offset = source_offset
            .map(|offset| source_to_content_offset(&block, offset))
            .unwrap_or(0)
            .min(parts.content.len());
        let plain_offset = if prose {
            inline.source_to_plain(content_offset).min(inline.plain.len())
        } else {
            content_offset
        };
        self.activate_loaded(
            index,
            block,
            parts,
            inline,
            None,
            None,
            plain_offset,
            window,
            cx,
        );
        self.list_state.scroll_to_reveal_item(index);
        cx.notify();
    }

    /// 以可见文字偏移激活块（点击命中已按渲染文字换算）。
    fn activate_block_at_plain(
        &mut self,
        block_id: BlockId,
        plain_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (index, block, parts) = {
            let doc = self.markdown.borrow();
            let Some(index) = doc.block_index(block_id) else {
                return;
            };
            let block = doc.blocks[index].clone();
            let Some(parts) = editable_parts(&block) else {
                return;
            };
            (index, block, parts)
        };
        let prose = is_prose_kind(&block.kind);
        let inline = if prose {
            InlineDoc::parse(&parts.content, None)
        } else {
            literal_doc(&parts.content)
        };
        let plain_offset = plain_offset.min(inline.plain.len());
        self.activate_loaded(
            index,
            block,
            parts,
            inline,
            None,
            None,
            plain_offset,
            window,
            cx,
        );
        self.list_state.scroll_to_reveal_item(index);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_loaded(
        &mut self,
        index: usize,
        block: Block,
        parts: Editable,
        inline: InlineDoc,
        cell: Option<(usize, usize)>,
        expanded: Option<usize>,
        plain_cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_index = self.active.as_ref().map(|active| active.index);
        let editor = self.ensure_editor(window, cx);
        // 表格块不带格信息激活（块级导航 / 事务恢复路径）时归一到第一格：
        // 绝不让整块表格源码进编辑框，否则覆盖层与渲染态叠出损坏样式，输入也会写坏表格。
        let (cell, inline, plain_cursor) = if matches!(block.kind, BlockKind::Table) && cell.is_none() {
            match Table::parse(&block.source) {
                Some(table) if table.row_count() > 0 && table.col_count() > 0 => {
                    let cell_doc = InlineDoc::parse(&table.cell(0, 0).to_string(), None);
                    (Some((0, 0)), cell_doc, 0)
                }
                _ => return,
            }
        } else {
            (cell, inline, plain_cursor)
        };
        let prose = is_prose_kind(&block.kind);
        let soft_wrap = kind_wraps(&block.kind) || cell.is_some();
        let mut plain_cursor = plain_cursor.min(inline.plain.len());
        // 点击/定位落在链接或图片可见范围内：直接展开显示源码。
        let (inline, expanded) = if (prose || cell.is_some()) && expanded.is_none() {
            if let Some(k) = inline.link_at(plain_cursor) {
                let expanded_doc = InlineDoc::parse(&inline.source, Some(k));
                if expanded_doc.links().iter().any(|span| span.index == k) {
                    plain_cursor = map_offset_between_docs(&inline, &expanded_doc, None, Some(k), plain_cursor)
                        .min(expanded_doc.plain.len());
                    (expanded_doc, Some(k))
                } else {
                    (inline, expanded)
                }
            } else {
                (inline, expanded)
            }
        } else {
            (inline, expanded)
        };
        self.pending_style.clear();
        self.syncing_editor = true;
        editor.update(cx, |state, cx| {
            state.set_soft_wrap(soft_wrap, window, cx);
            state.set_value(inline.plain.clone(), window, cx);
            state.set_selected_range(plain_cursor..plain_cursor, cx);
            state.set_scroll_offset(point(px(0.), px(0.)), cx);
            state.focus(window, cx);
        });
        self.syncing_editor = false;
        let height = if matches!(block.kind, BlockKind::Table) {
            self.table_total_height(&block, cell, &inline.plain, window, cx)
                .unwrap_or(0.0)
        } else {
            active_height_with_content(
                &block.kind,
                &parts.prefix,
                &inline,
                &inline.plain,
                index,
                self.list_depths.borrow().get(index).copied().flatten(),
                self.layout_width.get(),
                theme::palette(cx),
                window,
            )
        };
        let content_off = cursor_source_offset(&inline, plain_cursor);
        self.active = Some(ActiveBlock {
            id: block.id,
            index,
            kind: block.kind.clone(),
            prefix: parts.prefix.clone(),
            suffix: parts.suffix.clone(),
            height,
            inline: inline.clone(),
            expanded,
            prose,
            cell,
            last_content: inline.plain.clone(),
        });
        self.update_highlight_spec(block.kind.clone(), inline, cx);
        self.last_selection = Some(plain_cursor..plain_cursor);
        self.last_cursor_src = if cell.is_some() {
            // 表格活动格：块源码偏移对光标没有意义，撤销快照用块开头。
            Some((block.id, 0))
        } else {
            Some((block.id, content_to_source_offset(&block, content_off)))
        };
        self.typing = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.last_active_editor_at = Some(Instant::now());
        if let Some(old) = old_index
            && old != index
        {
            self.list_state.remeasure_items(old..old + 1);
        }
        self.list_state.remeasure_items(index..index + 1);
        self.last_palette = Some(theme::palette(cx));
    }

    fn current_cursor_src(&self, cx: &App) -> Option<(BlockId, usize)> {
        let active = self.active.as_ref()?;
        let editor = self.editor.as_ref()?;
        let plain_cursor = editor.read(cx).cursor();
        let content_source_off = cursor_source_offset(&active.inline, plain_cursor);
        let doc = self.markdown.borrow();
        let block = doc.blocks.iter().find(|block| block.id == active.id)?;
        Some((block.id, content_to_source_offset(block, content_source_off)))
    }

    fn snapshot_with_cursor(&self, cursor_src: usize) -> Snapshot {
        let mut cursor_full = 0usize;
        let mut empty_block = false;
        if let Some(active) = &self.active {
            let doc = self.markdown.borrow();
            if let Some(block) = doc.blocks.get(active.index)
                && block.id == active.id
            {
                empty_block = block.source.is_empty();
                if let Some(span) = doc.block_span(active.id) {
                    cursor_full = span.start + cursor_src.min(span.len());
                }
            }
        }
        Snapshot {
            text: self.markdown.borrow().to_text(),
            block_index: self.active.as_ref().map(|active| active.index),
            cursor_src,
            cursor_full,
            empty_block,
        }
    }

    fn push_undo_snapshot(&mut self, cursor_src: usize) {
        let snapshot = self.snapshot_with_cursor(cursor_src);
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }

    fn run_transaction(
        &mut self,
        outcome: EditOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
        scroll: bool,
    ) {
        let old_count = self.markdown.borrow().blocks.len();
        let old_index = self.active.as_ref().map(|active| active.index);
        let new_count = outcome.markdown.blocks.len();
        *self.markdown.borrow_mut() = outcome.markdown;
        self.document_len.set(self.recount_document_len());
        let (target_index, target_block, target_parts) = {
            let doc = self.markdown.borrow();
            *self.list_depths.borrow_mut() = compute_list_depths(&doc.blocks);
            self.word_count = word_count_of(&doc.blocks);
            let Some(index) = doc.block_index(outcome.cursor.block) else {
                self.active = None;
                cx.notify();
                return;
            };
            let block = doc.blocks[index].clone();
            let Some(parts) = editable_parts(&block) else {
                self.active = None;
                cx.notify();
                return;
            };
            (index, block, parts)
        };
        let prose = is_prose_kind(&target_block.kind);
        let inline = if prose {
            InlineDoc::parse(&target_parts.content, None)
        } else {
            literal_doc(&target_parts.content)
        };
        let content_offset = source_to_content_offset(&target_block, outcome.cursor.offset)
            .min(target_parts.content.len());
        let plain_cursor = if prose {
            inline.source_to_plain(content_offset).min(inline.plain.len())
        } else {
            content_offset
        };
        let editor = self.ensure_editor(window, cx);
        let soft_wrap = kind_wraps(&target_block.kind);
        self.syncing_editor = true;
        editor.update(cx, |state, cx| {
            state.set_soft_wrap(soft_wrap, window, cx);
            state.set_value(inline.plain.clone(), window, cx);
            state.set_selected_range(plain_cursor..plain_cursor, cx);
            state.set_scroll_offset(point(px(0.), px(0.)), cx);
            state.focus(window, cx);
        });
        self.syncing_editor = false;
        let height = if matches!(target_block.kind, BlockKind::Table) {
            self.table_total_height(&target_block, None, &inline.plain, window, cx)
                .unwrap_or(0.0)
        } else {
            active_height_with_content(
                &target_block.kind,
                &target_parts.prefix,
                &inline,
                &inline.plain,
                target_index,
                self.list_depths
                    .borrow()
                    .get(target_index)
                    .copied()
                    .flatten(),
                self.layout_width.get(),
                theme::palette(cx),
                window,
            )
        };
        self.active = Some(ActiveBlock {
            id: target_block.id,
            index: target_index,
            kind: target_block.kind.clone(),
            prefix: target_parts.prefix.clone(),
            suffix: target_parts.suffix.clone(),
            height,
            inline: inline.clone(),
            expanded: None,
            prose,
            cell: None,
            last_content: inline.plain.clone(),
        });
        self.update_highlight_spec(target_block.kind.clone(), inline, cx);
        self.last_selection = Some(plain_cursor..plain_cursor);
        self.last_cursor_src = Some((target_block.id, outcome.cursor.offset));
        self.typing = None;
        self.pending_sync = None;
        self.last_active_editor_at = Some(Instant::now());
        self.composition_text = None;
        self.pending_style.clear();
        if new_count != old_count {
            self.list_state
                .reset_with_uniform_height(new_count, px(LIST_HEIGHT_HINT_PX));
            self.list_state.remeasure_items(target_index..target_index + 1);
        } else {
            if let Some(old) = old_index {
                self.list_state.remeasure_items(old..old + 1);
            }
            self.list_state.remeasure_items(target_index..target_index + 1);
        }
        if scroll {
            self.list_state.scroll_to_reveal_item(target_index);
        }
        self.emit_changed(cx);
        cx.notify();
    }

    fn apply_outcome(
        &mut self,
        outcome: EditOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
        scroll: bool,
    ) {
        self.run_transaction(outcome, window, cx, scroll);
    }

    fn activate_first_editable(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = {
            let doc = self.markdown.borrow();
            doc.blocks
                .iter()
                .enumerate()
                .find(|(_, block)| editable_parts(block).is_some())
                .map(|(index, block)| (index, block.id, editable_parts(block).unwrap()))
        };
        if let Some((index, block_id, _)) = target {
            self.activate_block(block_id, Some(0), window, cx);
            self.list_state.scroll_to_reveal_item(index);
            return true;
        }
        let mut doc = self.markdown.borrow().clone();
        let offset = doc.to_text().len();
        let id = doc.insert_empty_paragraph_at(offset);
        // 空文档/只有分割线时插到末尾；与上一个块之间留足空行。
        let index = doc.block_index(id).unwrap_or(0);
        if index > 0 && doc.blocks[index].gap.matches('\n').count() < 2 {
            let count = doc.blocks[index].gap.matches('\n').count();
            doc.blocks[index].gap.push_str(&"\n".repeat(2 - count));
        }
        *self.markdown.borrow_mut() = doc;
        self.document_len.set(self.recount_document_len());
        self.word_count = word_count_of(&self.markdown.borrow().blocks);
        *self.list_depths.borrow_mut() =
            compute_list_depths(&self.markdown.borrow().blocks);
        let count = self.markdown.borrow().blocks.len();
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.activate_block(id, Some(0), window, cx);
        self.list_state.scroll_to_reveal_item(index);
        true
    }

    // ---- 文本变更处理 ----

    fn on_block_content_changed(
        &mut self,
        state: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        if self.syncing_editor || self.pending_sync.is_some() {
            return;
        }
        let started = Instant::now();
        let Some(active) = self.active.clone() else {
            return;
        };
        if state.read(cx).is_composing() {
            return;
        }
        self.composition_text = None;
        let new_value = state.read(cx).value().to_string();
        if new_value == active.last_content {
            return;
        }
        let cursor_plain = state.read(cx).cursor();
        let selection_plain = state.read(cx).selected_range();
        let old_block = {
            let doc = self.markdown.borrow();
            let Some(block) = doc.blocks.get(active.index).cloned() else {
                return;
            };
            if block.id != active.id {
                // 块在别处被替换（重载/撤销）时忽略这次旧编辑器事件。
                return;
            }
            block
        };
        let old_words = block_word_count(&old_block);
        let old_source_len = old_block.source.len();
        if active.cell.is_some() {
            // 表格活动格：编辑框文本 → 格源码（换行写 <br>）→ to_source → 块源码事务。
            self.on_table_cell_changed(
                active,
                old_block,
                old_words,
                old_source_len,
                new_value,
                selection_plain,
                cx,
            );
            return;
        }

        // 1. 可见文字 → 块内容源码 → 新的可见文字模型。
        let (new_content_source, new_inline, new_expanded) = if active.prose {
            let edit = diff_plain(&active.inline.plain, &new_value);
            let mut src = apply_plain_edit(&active.inline, &edit);
            // 待输入样式：只给刚插入且原样可见的文字套上样式。
            if !edit.text.is_empty() && !self.pending_style.is_default() {
                let mut tmp = InlineDoc::parse(&src, active.expanded);
                let ins_start = edit.range.start.min(tmp.plain.len());
                let ins_end = edit
                    .range
                    .start
                    .saturating_add(edit.text.len())
                    .min(tmp.plain.len());
                if tmp.plain.get(ins_start..ins_end) == Some(edit.text.as_str()) {
                    for toggle in self.pending_style.toggles() {
                        if !range_has_toggle(&tmp, ins_start..ins_end, toggle) {
                            src = restyle(&tmp, ins_start..ins_end, toggle);
                            tmp = InlineDoc::parse(&src, active.expanded);
                        }
                    }
                }
            }
            // 原先展开的链接仍存在则保持展开；否则退回普通可见文字。
            let mut expanded = active.expanded;
            if let Some(k) = expanded {
                let parsed = InlineDoc::parse(&src, Some(k));
                if !parsed.links().iter().any(|span| span.index == k) {
                    expanded = None;
                }
            }
            let mut candidate = InlineDoc::parse(&src, expanded);
            let caret_candidate = map_plain_offset(&new_value, &candidate.plain, cursor_plain);
            // 未展开时，光标落在（新建/已有）链接的可见范围（含两端）内就展开。
            if expanded.is_none()
                && let Some(k) = candidate.link_at(caret_candidate)
            {
                let exp = InlineDoc::parse(&src, Some(k));
                if exp.links().iter().any(|span| span.index == k) {
                    candidate = exp;
                    expanded = Some(k);
                }
            }
            (src, candidate, expanded)
        } else {
            (new_value.clone(), literal_doc(&new_value), None)
        };

        let mut new_source = apply_edit(
            &active.kind,
            &Editable {
                prefix: active.prefix.clone(),
                content: new_content_source.clone(),
                suffix: active.suffix.clone(),
            },
        );
        // 公式块：修改后统一写成规范形式 `$$\n<tex>\n$$`（未修改不会走到这里）。
        if matches!(active.kind, BlockKind::Math) {
            new_source = crate::markdown::model::canonical_math_source(&new_content_source);
        }
        let new_kind = BlockKind::parse(&new_source);
        let structural = new_kind != active.kind || is_structural_source(&new_source);

        let final_plain = new_inline.plain.clone();
        let mapped_selection = map_range_plain(&new_value, &final_plain, &selection_plain);
        let mapped_cursor = map_plain_offset(&new_value, &final_plain, cursor_plain);

        let now = Instant::now();
        let typing_cont = self
            .typing
            .is_some_and(|(at, id)| id == active.id && now.duration_since(at) < TYPING_COALESCE);
        let small_edit = new_value.len().abs_diff(active.last_content.len()) <= 4;
        let is_typing = typing_cont && small_edit;
        let cursor_src_before = self
            .last_cursor_src
            .map(|(_, offset)| offset)
            .unwrap_or(0);

        if !structural {
            if !is_typing {
                self.push_undo_snapshot(cursor_src_before);
            }
            self.typing = Some((now, active.id));
            let new_words;
            {
                let mut doc = self.markdown.borrow_mut();
                // 原地修改活动块，避免每次按键按 id 线性查找整篇块列表。
                if let Some(block) = doc.blocks.get_mut(active.index)
                    && block.id == active.id
                {
                    block.kind = new_kind.clone();
                    block.source = new_source.clone();
                    new_words = block_word_count(block);
                } else {
                    doc.replace_source(active.id, new_source.clone());
                    let index = doc.block_index(active.id).unwrap();
                    new_words = block_word_count(&doc.blocks[index]);
                }
            }
            self.word_count = self.word_count + new_words - old_words.min(self.word_count);
            self.document_len.set(
                self.document_len
                    .get()
                    .saturating_sub(old_source_len)
                    .saturating_add(new_source.len()),
            );
            let sync_needed = final_plain != new_value;
            if let Some(a) = self.active.as_mut() {
                a.kind = new_kind.clone();
                a.inline = new_inline.clone();
                a.expanded = new_expanded;
                a.last_content = final_plain.clone();
            }
            self.update_highlight_spec(new_kind.clone(), new_inline.clone(), cx);
            if sync_needed {
                self.pending_sync = Some(PendingSync {
                    content: final_plain.clone(),
                    selection: mapped_selection.clone(),
                    soft_wrap: true,
                });
            }
            self.last_selection = Some(mapped_selection);
            if let Some(block) = self
                .markdown
                .borrow()
                .blocks
                .get(active.index)
                .filter(|block| block.id == active.id)
            {
                let content_off =
                    cursor_source_offset(&new_inline, mapped_cursor.min(new_inline.plain.len()));
                self.last_cursor_src = Some((active.id, content_to_source_offset(block, content_off)));
            }
            log::debug!(
                "markdown edit (in-place): block={} bytes={} in {:.2}ms",
                active.index,
                new_content_source.len(),
                started.elapsed().as_secs_f32() * 1000.0
            );
            if matches!(new_kind, BlockKind::Math) {
                self.schedule_math_preview_refresh(cx);
            }
            self.emit_changed(cx);
            cx.notify();
            return;
        }

        // 结构可能变化：新全文 → 重解析 → 定位新活动块与光标。
        if !is_typing {
            self.push_undo_snapshot(cursor_src_before);
        }
        let (span, old_text) = {
            let doc = self.markdown.borrow();
            let Some(span) = doc.block_span(active.id) else {
                return;
            };
            (span.clone(), doc.to_text())
        };
        // 光标在块源码里的位置：按“旧块前缀 + 布局转换后的内容偏移”定位，
        // 这样块类型变化（如 `*` 从列表标记变成段落正文）时不会错位。
        let cursor_content_src =
            cursor_source_offset(&new_inline, mapped_cursor.min(new_inline.plain.len()));
        let cursor_src_in_new = match active.kind {
            BlockKind::Blockquote
            | BlockKind::Quote { .. }
            | BlockKind::Code { fenced: false, .. } => {
                let temp = Block {
                    id: 0,
                    gap: String::new(),
                    source: new_source.clone(),
                    kind: active.kind.clone(),
                };
                content_to_source_offset(&temp, cursor_content_src)
            }
            _ => active.prefix.len() + cursor_content_src,
        };
        let mut new_text = String::with_capacity(old_text.len() + new_source.len());
        new_text.push_str(&old_text[..span.start]);
        new_text.push_str(&new_source);
        new_text.push_str(&old_text[span.end..]);
        let full_cursor = span.start + cursor_src_in_new;
        self.document_len.set(new_text.len());
        let old_count = self.markdown.borrow().blocks.len();
        let mut new_doc = self.markdown.borrow().clone();
        new_doc.reparse(&new_text);
        let (target_index, target_id) = match locate_block_at(&new_doc, full_cursor) {
            Some(found) => found,
            None => {
                let id = new_doc.insert_empty_paragraph_at(full_cursor);
                (new_doc.block_index(id).unwrap_or(0), id)
            }
        };
        let target_block = new_doc.blocks[target_index].clone();
        let Some(target_parts) = editable_parts(&target_block) else {
            return;
        };
        let target_span = new_doc
            .block_span(target_id)
            .unwrap_or(full_cursor..full_cursor);
        let target_src_off = full_cursor
            .saturating_sub(target_span.start)
            .min(target_span.len());
        let target_content_off = source_to_content_offset(&target_block, target_src_off)
            .min(target_parts.content.len());
        let target_prose = is_prose_kind(&target_block.kind);
        let target_inline = if target_prose {
            InlineDoc::parse(&target_parts.content, None)
        } else {
            literal_doc(&target_parts.content)
        };
        let target_plain_cursor = if target_prose {
            target_inline
                .source_to_plain(target_content_off)
                .min(target_inline.plain.len())
        } else {
            target_content_off
        };
        let new_count = new_doc.blocks.len();
        let new_words = word_count_of(&new_doc.blocks);
        let target_plain = target_inline.plain.clone();
        *self.markdown.borrow_mut() = new_doc;
        *self.list_depths.borrow_mut() =
            compute_list_depths(&self.markdown.borrow().blocks);
        self.word_count = new_words;
        self.active = Some(ActiveBlock {
            id: target_id,
            index: target_index,
            kind: target_block.kind.clone(),
            prefix: target_parts.prefix.clone(),
            suffix: target_parts.suffix.clone(),
            height: self.active.as_ref().map(|a| a.height).unwrap_or(0.0),
            inline: target_inline.clone(),
            expanded: None,
            prose: target_prose,
            cell: None,
            last_content: target_plain.clone(),
        });
        self.update_highlight_spec(target_block.kind.clone(), target_inline, cx);
        self.pending_sync = Some(PendingSync {
            content: target_plain,
            selection: target_plain_cursor..target_plain_cursor,
            soft_wrap: kind_wraps(&target_block.kind),
        });
        self.last_selection = Some(target_plain_cursor..target_plain_cursor);
        self.last_cursor_src = Some((
            target_id,
            content_to_source_offset(&target_block, target_content_off),
        ));
        self.typing = if is_typing {
            Some((now, target_id))
        } else {
            None
        };
        self.pending_style.clear();
        if new_count != old_count {
            self.list_state
                .reset_with_uniform_height(new_count, px(LIST_HEIGHT_HINT_PX));
        } else {
            self.list_state.remeasure_items(target_index..target_index + 1);
        }
        self.list_state.scroll_to_reveal_item(target_index);
        log::debug!(
            "markdown edit (reparse): old_blocks={} new_blocks={} cursor_block={} in {:.2}ms",
            old_count,
            new_count,
            target_index,
            started.elapsed().as_secs_f32() * 1000.0
        );
        if matches!(
            self.active.as_ref().map(|active| active.kind.clone()),
            Some(BlockKind::Math)
        ) {
            self.schedule_math_preview_refresh(cx);
        }
        self.emit_changed(cx);
        cx.notify();
    }

    /// 公式块实时预览防抖：内容停止变化 300ms 后重渲染一次，
    /// 渲染时才会按最新 TeX 派发转换请求。
    fn schedule_math_preview_refresh(&mut self, cx: &mut Context<Self>) {
        self.math_preview_gen += 1;
        let generation = self.math_preview_gen;
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = view.update(cx, |view, cx| {
                if view.math_preview_gen == generation {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_pending_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_sync.take() else {
            return;
        };
        let Some(editor) = &self.editor else {
            return;
        };
        let editor = editor.clone();
        self.syncing_editor = true;
        editor.update(cx, |state, cx| {
            state.set_soft_wrap(pending.soft_wrap, window, cx);
            state.set_value(pending.content.clone(), window, cx);
            state.set_selected_range(pending.selection.clone(), cx);
            state.set_scroll_offset(point(px(0.), px(0.)), cx);
        });
        self.syncing_editor = false;
        self.last_selection = Some(pending.selection);
        if let Some(active) = self.active.as_mut() {
            active.last_content = pending.content;
        }
    }

    // ---- 表格活动格编辑（Typora 式） ----

    /// (row, col) 是否是当前表格块的活动格。
    pub(crate) fn table_cell_active(&self, block_id: BlockId, row: usize, col: usize) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.id == block_id && active.cell == Some((row, col))
        })
    }

    /// 活动表格块的行列数（非表格或解析失败返回 `None`）。
    pub(crate) fn table_dims(&self, block_id: BlockId) -> Option<(usize, usize)> {
        let doc = self.markdown.borrow();
        let block = doc.blocks.iter().find(|block| block.id == block_id)?;
        let table = Table::parse(&block.source)?;
        Some((table.row_count(), table.col_count()))
    }

    /// 活动表格（当前 active 指向的表格块）解析结果。
    fn active_table(&self) -> Option<(Block, Table)> {
        let active = self.active.as_ref()?;
        let doc = self.markdown.borrow();
        let block = doc.blocks.get(active.index)?.clone();
        if block.id != active.id {
            return None;
        }
        let table = Table::parse(&block.source)?;
        Some((block, table))
    }

    /// 表格整表高度（列宽/行高按文字实测；渲染与列表项高度同步共用）。
    pub(crate) fn table_total_height(
        &self,
        block: &Block,
        cell: Option<(usize, usize)>,
        content: &str,
        window: &Window,
        cx: &App,
    ) -> Option<f32> {
        let data = self.cache.borrow_mut().table_for(block)?;
        let active = cell
            .map(|(row, col)| (row, col, content.to_string(), InlineDoc::parse(content, None)));
        let layout = self.cache.borrow_mut().table_layout(
            block,
            &data,
            self.layout_width.get(),
            active,
            theme::palette(cx),
            window,
        )?;
        Some(layout.total_height)
    }

    /// 点击坐标 → 格内 plain 字节偏移（按渲染态字体与对齐实测）。
    pub(crate) fn table_cell_plain_offset(
        &self,
        block_id: BlockId,
        row: usize,
        col: usize,
        local: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> usize {
        let palette = theme::palette(cx);
        let Some((block, table)) = (|| {
            let doc = self.markdown.borrow();
            let block = doc.blocks.iter().find(|block| block.id == block_id)?.clone();
            let table = Table::parse(&block.source)?;
            Some((block, table))
        })() else {
            return 0;
        };
        let rows = table.row_count();
        let columns = table.col_count();
        let (row, col) = (row.min(rows.saturating_sub(1)), col.min(columns.saturating_sub(1)));
        let cell_source = table.cell(row, col);
        let doc = InlineDoc::parse(cell_source, None);
        if doc.plain.is_empty() {
            return 0;
        }
        let Some(data) = self.cache.borrow_mut().table_for(&block) else {
            return 0;
        };
        let Some(layout) = self.cache.borrow_mut().table_layout(
            &block,
            &data,
            self.layout_width.get(),
            None,
            palette,
            window,
        ) else {
            return 0;
        };
        let inner = (layout
            .widths
            .get(col)
            .copied()
            .unwrap_or(z(MARKDOWN_TABLE_MIN_COL_WIDTH))
            - z(MARKDOWN_TABLE_CELL_PADDING_X) * 2.0
            - if col + 1 == columns { 0.0 } else { STROKE_WIDTH })
        .max(1.0);
        let text_width = layout
            .text_widths
            .get(row * columns + col)
            .copied()
            .unwrap_or(0.0);
        let align = table.aligns.get(col).copied().unwrap_or(Align::None);
        let origin_x = z(MARKDOWN_TABLE_CELL_PADDING_X)
            + match align {
                Align::Center => ((inner - text_width) / 2.0).max(0.0),
                Align::Right => (inner - text_width).max(0.0),
                _ => 0.0,
            };
        let weight = if row == 0 {
            crate::shell::FONT_WEIGHT_SEMIBOLD
        } else {
            crate::shell::FONT_WEIGHT_REGULAR
        };
        let color = if row == 0 { palette.heading } else { palette.prose };
        let x = local.x.as_f32() - origin_x;
        let y = local.y.as_f32() - z(MARKDOWN_TABLE_CELL_PADDING_Y);
        inline_plain_offset_for(
            &doc,
            x,
            y,
            inner,
            z(MARKDOWN_TABLE_FONT_SIZE),
            z(MARKDOWN_TABLE_LINE_HEIGHT),
            weight,
            color,
            palette,
            window,
        )
        .min(doc.plain.len())
    }

    /// 激活表格块的活动格（row 0 = 表头），光标落在 `plain_offset`。
    pub(crate) fn activate_table_cell(
        &mut self,
        block_id: BlockId,
        row: usize,
        col: usize,
        plain_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (index, block, parts) = {
            let doc = self.markdown.borrow();
            let Some(index) = doc.block_index(block_id) else {
                return;
            };
            let block = doc.blocks[index].clone();
            let Some(parts) = editable_parts(&block) else {
                return;
            };
            (index, block, parts)
        };
        if !matches!(block.kind, BlockKind::Table) {
            return;
        }
        let Some(table) = Table::parse(&block.source) else {
            return;
        };
        let (row, col) = (
            row.min(table.row_count().saturating_sub(1)),
            col.min(table.col_count().saturating_sub(1)),
        );
        let cell_source = table.cell(row, col).to_string();
        let inline = InlineDoc::parse(&cell_source, None);
        let same_cell = self
            .active
            .as_ref()
            .is_some_and(|active| active.id == block_id && active.cell == Some((row, col)));
        if same_cell {
            // 同一格内移动光标：只更新选区，不打断编辑状态。
            let offset = plain_offset.min(inline.plain.len());
            if let Some(editor) = self.editor.clone() {
                self.syncing_editor = true;
                editor.update(cx, |state, cx| {
                    state.set_selected_range(offset..offset, cx);
                });
                self.syncing_editor = false;
            }
            self.last_selection = Some(offset..offset);
            self.typing = None;
            self.pending_style.clear();
            cx.notify();
            return;
        }
        self.activate_loaded(
            index,
            block,
            parts,
            inline,
            Some((row, col)),
            None,
            plain_offset,
            window,
            cx,
        );
        self.list_state.scroll_to_reveal_item(index);
        cx.notify();
    }

    /// 表格单元格编辑写回：编辑框文本 → 格源码 → 表格源码 → 块事务。
    #[allow(clippy::too_many_arguments)]
    fn on_table_cell_changed(
        &mut self,
        active: ActiveBlock,
        old_block: Block,
        old_words: usize,
        old_source_len: usize,
        new_value: String,
        selection_plain: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let Some((row, col)) = active.cell else {
            return;
        };
        let Some(mut table) = Table::parse(&old_block.source) else {
            return;
        };
        // 与正文同一套流水线：编辑框文本（\n 按 <br> 的可见文字处理）→ diff →
        // apply_plain_edit 还原为格源码 → 待输入样式 → set_cell → to_source。
        // 格内换行写成 <br>，绝不让裸换行进入表格行。
        let converted = new_value.replace('\n', "<br>");
        let edit = diff_plain(&active.inline.plain, &converted);
        let mut new_cell_src = apply_plain_edit(&active.inline, &edit);
        // 待输入样式：只给刚插入且原样可见的文字套上样式。
        if !edit.text.is_empty() && !self.pending_style.is_default() {
            let mut tmp = InlineDoc::parse(&new_cell_src, active.expanded);
            let ins_start = edit.range.start.min(tmp.plain.len());
            let ins_end = edit
                .range
                .start
                .saturating_add(edit.text.len())
                .min(tmp.plain.len());
            if tmp.plain.get(ins_start..ins_end) == Some(edit.text.as_str()) {
                for toggle in self.pending_style.toggles() {
                    if !range_has_toggle(&tmp, ins_start..ins_end, toggle) {
                        new_cell_src = restyle(&tmp, ins_start..ins_end, toggle);
                        tmp = InlineDoc::parse(&new_cell_src, active.expanded);
                    }
                }
            }
        }
        table.set_cell(row, col, new_cell_src.clone());
        let new_source = table.to_source();
        if is_structural_source(&new_source) {
            return;
        }
        let now = Instant::now();
        let typing_cont = self
            .typing
            .is_some_and(|(at, id)| id == active.id && now.duration_since(at) < TYPING_COALESCE);
        let small_edit = new_value.len().abs_diff(active.last_content.len()) <= 4;
        let is_typing = typing_cont && small_edit;
        if !is_typing {
            let cursor_src_before =
                self.last_cursor_src.map(|(_, offset)| offset).unwrap_or(0);
            self.push_undo_snapshot(cursor_src_before);
        }
        self.typing = Some((now, active.id));
        let expanded = {
            let mut expanded = active.expanded;
            if let Some(k) = expanded {
                let probe = InlineDoc::parse(&new_cell_src, Some(k));
                if !probe.links().iter().any(|span| span.index == k) {
                    expanded = None;
                }
            }
            expanded
        };
        let new_inline = InlineDoc::parse(&new_cell_src, expanded);
        let final_plain = new_inline.plain.clone();
        let mapped_selection = map_range_plain(&converted, &final_plain, &selection_plain);
        let new_words;
        {
            let mut doc = self.markdown.borrow_mut();
            if let Some(block) = doc.blocks.get_mut(active.index)
                && block.id == active.id
            {
                block.source = new_source.clone();
                new_words = block_word_count(block);
            } else {
                doc.replace_source(active.id, new_source.clone());
                let index = doc.block_index(active.id).unwrap();
                new_words = block_word_count(&doc.blocks[index]);
            }
        }
        self.word_count = self.word_count + new_words - old_words.min(self.word_count);
        self.document_len.set(
            self.document_len
                .get()
                .saturating_sub(old_source_len)
                .saturating_add(new_source.len()),
        );
        if let Some(a) = self.active.as_mut() {
            a.inline = new_inline.clone();
            a.expanded = expanded;
            a.last_content = final_plain.clone();
        }
        self.update_highlight_spec(BlockKind::Table, new_inline.clone(), cx);
        if final_plain != new_value {
            // 打出会被转义的内容（如 `\|`）时回写编辑框并映射光标。
            self.pending_sync = Some(PendingSync {
                content: final_plain.clone(),
                selection: mapped_selection.clone(),
                soft_wrap: true,
            });
        }
        self.last_selection = Some(mapped_selection);
        self.last_cursor_src = Some((active.id, 0));
        self.list_state.remeasure_items(active.index..active.index + 1);
        log::debug!(
            "markdown table cell edit: block={} row={} col={} in {:.2}ms",
            active.index,
            row,
            col,
            started.elapsed().as_secs_f32() * 1000.0
        );
        self.emit_changed(cx);
        cx.notify();
    }

    /// 直接以新的格源码写回（格式命令 / 链接展开共用）；选区在新的 plain 坐标里。
    fn table_apply_cell(
        &mut self,
        active: &ActiveBlock,
        new_cell_src: String,
        expanded: Option<usize>,
        selection: Range<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((row, col)) = active.cell else {
            return false;
        };
        let doc = self.markdown.borrow();
        let Some(old_block) = doc
            .blocks
            .get(active.index)
            .filter(|block| block.id == active.id)
            .cloned()
        else {
            return false;
        };
        drop(doc);
        let old_words = block_word_count(&old_block);
        let old_source_len = old_block.source.len();
        let Some(mut table) = Table::parse(&old_block.source) else {
            return false;
        };
        table.set_cell(row, col, new_cell_src);
        let new_source = table.to_source();
        if is_structural_source(&new_source) {
            return false;
        }
        let new_inline = InlineDoc::parse(&table.cell(row, col), expanded);
        let new_words;
        {
            let mut doc = self.markdown.borrow_mut();
            doc.replace_source(active.id, new_source.clone());
            let index = doc.block_index(active.id).unwrap();
            new_words = block_word_count(&doc.blocks[index]);
        }
        self.word_count = self.word_count + new_words - old_words.min(self.word_count);
        self.document_len.set(
            self.document_len
                .get()
                .saturating_sub(old_source_len)
                .saturating_add(new_source.len()),
        );
        let selection = {
            let a = selection.start.min(new_inline.plain.len());
            let b = selection.end.min(new_inline.plain.len());
            floor_boundary(&new_inline.plain, a)..floor_boundary(&new_inline.plain, b)
        };
        if let Some(a) = self.active.as_mut() {
            a.inline = new_inline.clone();
            a.expanded = expanded;
            a.last_content = new_inline.plain.clone();
        }
        self.update_highlight_spec(BlockKind::Table, new_inline.clone(), cx);
        self.pending_sync = Some(PendingSync {
            content: new_inline.plain.clone(),
            selection: selection.clone(),
            soft_wrap: true,
        });
        self.last_selection = Some(selection.clone());
        self.last_cursor_src = Some((active.id, 0));
        self.typing = None;
        self.list_state.remeasure_items(active.index..active.index + 1);
        self.emit_changed(cx);
        cx.notify();
        true
    }

    /// 表格结构操作公共路径：解析 → 修改 → 一次撤销事务写回。
    fn table_structural(
        &mut self,
        op: impl FnOnce(&mut Table, &mut (usize, usize)),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((block, mut table)) = self.active_table() else {
            return false;
        };
        let (index, block_id) = (self.active.as_ref().unwrap().index, block.id);
        let mut cell = self.active.as_ref().unwrap().cell.unwrap_or((0, 0));
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        op(&mut table, &mut cell);
        let new_source = table.to_source();
        self.push_undo_snapshot(cursor_src);
        {
            let mut doc = self.markdown.borrow_mut();
            doc.replace_source(block_id, new_source);
        }
        let (rows, cols) = (table.row_count(), table.col_count());
        cell = (cell.0.min(rows - 1), cell.1.min(cols - 1));
        let count = self.markdown.borrow().blocks.len();
        *self.list_depths.borrow_mut() = compute_list_depths(&self.markdown.borrow().blocks);
        self.word_count = word_count_of(&self.markdown.borrow().blocks);
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.list_state.remeasure_items(index..index + 1);
        self.activate_table_cell(block_id, cell.0, cell.1, 0, window, cx);
        self.emit_changed(cx);
        cx.notify();
        true
    }

    pub(crate) fn table_insert_row(
        &mut self,
        row: usize,
        after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, cell| {
                let at = cell.0.min(row);
                table.insert_row(at, after);
                if !after {
                    // 上方插入：原内容下移，活动格跟随内容。
                    cell.0 += 1;
                }
            },
            window,
            cx,
        )
    }

    pub(crate) fn table_remove_row(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, cell| {
                let at = cell.0.min(row);
                if table.remove_row(at) && cell.0 > at {
                    cell.0 -= 1;
                }
            },
            window,
            cx,
        )
    }

    pub(crate) fn table_insert_col(
        &mut self,
        col: usize,
        after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, cell| {
                let at = cell.1.min(col);
                table.insert_col(at, after);
                if !after {
                    cell.1 += 1;
                }
            },
            window,
            cx,
        )
    }

    pub(crate) fn table_remove_col(
        &mut self,
        col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, cell| {
                let at = cell.1.min(col);
                if table.remove_col(at) && cell.1 > at {
                    cell.1 -= 1;
                }
            },
            window,
            cx,
        )
    }

    /// 设置活动格所在列的对齐；再次设置相同值恢复默认（`None`）。
    pub(crate) fn table_toggle_align(
        &mut self,
        align: Align,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, cell| {
                let col = cell.1;
                if table.aligns.get(col) == Some(&align) {
                    table.set_align(col, Align::None);
                } else {
                    table.set_align(col, align);
                }
            },
            window,
            cx,
        )
    }

    pub(crate) fn table_resize(
        &mut self,
        rows: usize,
        cols: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_structural(
            |table, _cell| {
                table.resize(rows, cols);
            },
            window,
            cx,
        )
    }

    /// 删除表格（留一个空段落）并激活它。
    pub(crate) fn table_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((block, _table)) = self.active_table() else {
            return false;
        };
        let (index, block_id) = (self.active.as_ref().unwrap().index, block.id);
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        self.push_undo_snapshot(cursor_src);
        self.markdown.borrow_mut().replace_source(block_id, String::new());
        self.document_len.set(self.recount_document_len());
        let count = self.markdown.borrow().blocks.len();
        *self.list_depths.borrow_mut() = compute_list_depths(&self.markdown.borrow().blocks);
        self.word_count = word_count_of(&self.markdown.borrow().blocks);
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.list_state.remeasure_items(index..index + 1);
        self.active = None;
        self.activate_block(block_id, Some(0), window, cx);
        self.emit_changed(cx);
        cx.notify();
        true
    }

    /// 单元格右键菜单：行列增删、对齐（勾选当前）、删除表格。
    pub(crate) fn build_table_cell_menu(
        &mut self,
        block_id: BlockId,
        _row: usize,
        col: usize,
        mut menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        // 右键未激活的格子先激活它：右键 mouse-down 的 defer 已排队激活，
        // 菜单打开期间不同步改元素树（否则菜单打不开）。菜单项点击时格子已激活。
        let Some((rows, cols)) = self.table_dims(block_id) else {
            return menu;
        };
        let current = {
            let doc = self.markdown.borrow();
            doc.blocks
                .iter()
                .find(|block| block.id == block_id)
                .and_then(|block| Table::parse(&block.source))
                .and_then(|table| table.aligns.get(col.min(cols.saturating_sub(1))).copied())
                .unwrap_or(Align::None)
        };
        let weak = cx.entity().downgrade();
        // 右键时格子可能未激活（菜单先弹出）：菜单项点击时先激活该格再操作。
        let item = |weak: &WeakEntity<MarkdownView>,
                    label: &'static str,
                    disabled: bool,
                    handler: Box<dyn Fn(&mut MarkdownView, &mut Window, &mut Context<MarkdownView>)>|
         -> PopupMenuItem {
            let weak = weak.clone();
            PopupMenuItem::new(label)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |view, cx| handler(view, window, cx));
                })
        };
        menu = menu.item(item(
            &weak,
            "在上方插入行",
            false,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_insert_row(usize::MAX, false, w, cx);
            }),
        ));
        menu = menu.item(item(
            &weak,
            "在下方插入行",
            false,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_insert_row(usize::MAX, true, w, cx);
            }),
        ));
        menu = menu.item(item(
            &weak,
            "删除行",
            rows <= 1,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_remove_row(usize::MAX, w, cx);
            }),
        ));
        menu = menu.separator();
        menu = menu.item(item(
            &weak,
            "在左侧插入列",
            false,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_insert_col(usize::MAX, false, w, cx);
            }),
        ));
        menu = menu.item(item(
            &weak,
            "在右侧插入列",
            false,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_insert_col(usize::MAX, true, w, cx);
            }),
        ));
        menu = menu.item(item(
            &weak,
            "删除列",
            cols <= 1,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_remove_col(usize::MAX, w, cx);
            }),
        ));
        menu = menu.separator();
        for (label, align) in [
            ("左对齐", Align::Left),
            ("中对齐", Align::Center),
            ("右对齐", Align::Right),
        ] {
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(current == align)
                    .on_click({
                        let weak = weak.clone();
                        move |_, window, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                if !view.table_cell_active(block_id, _row, col) {
                                    view.activate_table_cell(block_id, _row, col, 0, window, cx);
                                }
                                view.table_toggle_align(align, window, cx);
                            });
                        }
                    }),
            );
        }
        menu = menu.separator();
        menu = menu.item(item(
            &weak,
            "删除表格",
            false,
            Box::new(move |v, w, cx| {
                if !v.table_cell_active(block_id, _row, col) {
                    v.activate_table_cell(block_id, _row, col, 0, w, cx);
                }
                v.table_delete(w, cx);
            }),
        ));
        menu
    }

    // ---- 表格键盘导航 ----

    /// 表格活动格内的按键：Tab/Enter/方向键/Esc。
    fn handle_table_key(
        &mut self,
        key: &str,
        shift: bool,
        selection_empty: bool,
        cursor_plain: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.active.clone() else {
            return false;
        };
        let Some((row, col)) = active.cell else {
            return false;
        };
        let Some((block, table)) = self.active_table() else {
            return false;
        };
        let (rows, cols) = (table.row_count(), table.col_count());
        let cell_plain_len = |t: &Table, r: usize, c: usize| -> usize {
            InlineDoc::parse(t.cell(r, c), None).plain.len()
        };
        match key {
            "tab" => {
                if shift {
                    if row == 0 && col == 0 {
                        return true;
                    }
                    let (nr, nc) = if col == 0 { (row - 1, cols - 1) } else { (row, col - 1) };
                    let end = cell_plain_len(&table, nr, nc);
                    self.activate_table_cell(block.id, nr, nc, end, window, cx);
                } else if row + 1 == rows && col + 1 == cols {
                    // 最后一格按 Tab：追加一行并进入新行第一格。
                    return self.table_structural(
                        |t, cell| {
                            t.insert_row(t.row_count().saturating_sub(1), true);
                            cell.0 = t.row_count() - 1;
                            cell.1 = 0;
                        },
                        window,
                        cx,
                    );
                } else {
                    let (nr, nc) = if col + 1 == cols { (row + 1, 0) } else { (row, col + 1) };
                    self.activate_table_cell(block.id, nr, nc, 0, window, cx);
                }
                true
            }
            "enter" if selection_empty => {
                if shift {
                    // 格内换行：插入 \n，写回时转成 <br>。
                    if let Some(editor) = self.editor.clone() {
                        editor.update(cx, |state, cx| {
                            state.insert("\n", window, cx);
                        });
                    }
                    return true;
                }
                if row + 1 == rows {
                    // 最后一行按 Enter：追加一行并进入同列。
                    return self.table_structural(
                        |t, cell| {
                            t.insert_row(t.row_count().saturating_sub(1), true);
                            cell.0 = t.row_count() - 1;
                        },
                        window,
                        cx,
                    );
                }
                let target_len = cell_plain_len(&table, row + 1, col);
                self.activate_table_cell(
                    block.id,
                    row + 1,
                    col,
                    cursor_plain.min(target_len),
                    window,
                    cx,
                );
                true
            }
            "up" | "down" | "left" | "right" if selection_empty => {
                self.table_arrow(key, cursor_plain, window, cx)
            }
            "escape" => {
                // 离开表格：光标到表格后一个块（没有则追加空段落）。
                self.exit_table(true, window, cx)
            }
            _ => false,
        }
    }

    /// 表格活动格内的方向键：格边缘跨格，首末行/格跳出表格。
    fn table_arrow(
        &mut self,
        key: &str,
        cursor_plain: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.active.clone() else {
            return false;
        };
        let Some((row, col)) = active.cell else {
            return false;
        };
        let Some((block, table)) = self.active_table() else {
            return false;
        };
        let (rows, cols) = (table.row_count(), table.col_count());
        let content = self.active_editor_content(cx);
        let cursor = cursor_plain.min(content.len());
        let cell_plain_len = |t: &Table, r: usize, c: usize| -> usize {
            InlineDoc::parse(t.cell(r, c), None).plain.len()
        };
        match key {
            "left" => {
                if cursor > 0 {
                    return false;
                }
                if row == 0 && col == 0 {
                    return self.exit_table(false, window, cx);
                }
                let (nr, nc) = if col == 0 { (row - 1, cols - 1) } else { (row, col - 1) };
                let end = cell_plain_len(&table, nr, nc);
                self.activate_table_cell(block.id, nr, nc, end, window, cx);
                true
            }
            "right" => {
                // 展开的链接在格尾：按 → 先收起为链接样式（不跨格）。
                if cursor >= content.len() && active.expanded.is_some() {
                    let range = cursor..cursor;
                    self.sync_link_for_caret(&active, content.len().saturating_add(1), &range, cx);
                    return true;
                }
                if cursor < content.len() {
                    return false;
                }
                if row + 1 == rows && col + 1 == cols {
                    return self.exit_table(true, window, cx);
                }
                let (nr, nc) = if col + 1 == cols { (row + 1, 0) } else { (row, col + 1) };
                self.activate_table_cell(block.id, nr, nc, 0, window, cx);
                true
            }
            "up" | "down" => {
                let going_up = key == "up";
                let palette = theme::palette(cx);
                let inner = self.table_cell_inner(&block, col, palette, window);
                let metrics = BlockTextMetrics {
                    origin_x: z(MARKDOWN_TABLE_CELL_PADDING_X),
                    font_size: z(MARKDOWN_TABLE_FONT_SIZE),
                    weight: FONT_WEIGHT_REGULAR,
                    line_height: z(MARKDOWN_TABLE_LINE_HEIGHT),
                    wrap_width: Some(inner),
                };
                let visual = cursor_visual_metrics(
                    &BlockKind::Paragraph { indent: 0 },
                    &active.inline,
                    &content,
                    cursor,
                    &metrics,
                    palette,
                    window,
                );
                if going_up && visual.row != 0 {
                    return false;
                }
                if !going_up && visual.row + 1 < visual.total_rows {
                    return false;
                }
                let target_row = if going_up {
                    if row == 0 {
                        return self.exit_table(false, window, cx);
                    }
                    row - 1
                } else {
                    if row + 1 == rows {
                        return self.exit_table(true, window, cx);
                    }
                    row + 1
                };
                let target_plain = InlineDoc::parse(table.cell(target_row, col), None);
                let target_plain_off = offset_on_visual_line(
                    &BlockKind::Paragraph { indent: 0 },
                    &target_plain,
                    &target_plain.plain,
                    going_up,
                    visual.x,
                    &metrics,
                    palette,
                    window,
                );
                self.activate_table_cell(
                    block.id,
                    target_row,
                    col,
                    target_plain_off,
                    window,
                    cx,
                );
                true
            }
            _ => false,
        }
    }

    /// 某列格内文字区宽度（含边框扣减）。
    fn table_cell_inner(
        &self,
        block: &Block,
        col: usize,
        palette: &'static Palette,
        window: &Window,
    ) -> f32 {
        let Some(data) = self.cache.borrow_mut().table_for(block) else {
            return z(MARKDOWN_TABLE_MIN_COL_WIDTH);
        };
        let Some(layout) = self.cache.borrow_mut().table_layout(
            block,
            &data,
            self.layout_width.get(),
            None,
            palette,
            window,
        ) else {
            return z(MARKDOWN_TABLE_MIN_COL_WIDTH);
        };
        let width = layout
            .widths
            .get(col)
            .copied()
            .unwrap_or(z(MARKDOWN_TABLE_MIN_COL_WIDTH));
        (width - z(MARKDOWN_TABLE_CELL_PADDING_X) * 2.0).max(1.0)
    }

    /// 跳出表格：`forward` 到下一个块（没有则追加空段落），否则到上一个块末尾。
    fn exit_table(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.active.clone() else {
            return false;
        };
        let index = active.index;
        let target = {
            let doc = self.markdown.borrow();
            if forward {
                next_editable(&doc, index)
            } else {
                prev_editable(&doc, index)
            }
        };
        let Some((target_index, block)) = target else {
            if forward {
                self.insert_paragraph_after(index, window, cx);
                return true;
            }
            return true;
        };
        let parts = editable_parts(&block).unwrap_or(Editable {
            prefix: String::new(),
            content: String::new(),
            suffix: String::new(),
        });
        let offset = if forward {
            0
        } else {
            content_to_source_offset(&block, parts.content.len())
        };
        self.activate_block(block.id, Some(offset), window, cx);
        self.list_state.scroll_to_reveal_item(target_index);
        true
    }

    /// 在 `index` 块之后追加一个空段落并激活它（一次撤销事务）。
    fn insert_paragraph_after(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (new_text, insert_full) = {
            let doc = self.markdown.borrow();
            let text = doc.to_text();
            let span = doc
                .blocks
                .get(index)
                .and_then(|block| doc.block_span(block.id))
                .unwrap_or(text.len()..text.len());
            let mut out = String::with_capacity(text.len() + 2);
            out.push_str(&text[..span.end]);
            out.push_str("\n\n");
            out.push_str(&text[span.end..]);
            (out, span.end + 2)
        };
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        self.push_undo_snapshot(cursor_src);
        let new_doc = MarkdownText::parse(&new_text);
        let target = locate_block_at(&new_doc, insert_full)
            .map(|(index, _)| index)
            .unwrap_or(0);
        let target_id = new_doc.blocks.get(target).map(|block| block.id);
        *self.list_depths.borrow_mut() = compute_list_depths(&new_doc.blocks);
        self.word_count = word_count_of(&new_doc.blocks);
        let count = new_doc.blocks.len();
        *self.markdown.borrow_mut() = new_doc;
        self.document_len.set(new_text.len());
        self.active = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.typing = None;
        self.last_selection = None;
        self.last_cursor_src = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.list_state.scroll_to_reveal_item(target);
        if let Some(id) = target_id {
            self.activate_block(id, Some(0), window, cx);
        }
        self.emit_changed(cx);
        cx.notify();
    }


    // ---- 撤销 / 重做 ----

    fn handle_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(snapshot) = self.undo_stack.pop() else {
            return true;
        };
        let cursor_src = self.current_cursor_src(cx).map(|(_, offset)| offset).unwrap_or(0);
        let current = self.snapshot_with_cursor(cursor_src);
        self.redo_stack.push(current);
        self.restore_snapshot(snapshot, window, cx);
        true
    }

    fn handle_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(snapshot) = self.redo_stack.pop() else {
            return true;
        };
        let cursor_src = self.current_cursor_src(cx).map(|(_, offset)| offset).unwrap_or(0);
        let current = self.snapshot_with_cursor(cursor_src);
        self.undo_stack.push(current);
        self.restore_snapshot(snapshot, window, cx);
        true
    }

    fn restore_snapshot(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut parsed = MarkdownText::parse(&snapshot.text);
        let target_id = if let Some(index) = snapshot.block_index {
            if snapshot.empty_block {
                Some(parsed.insert_empty_paragraph_at(snapshot.cursor_full))
            } else if let Some((_, id)) = locate_block_at(&parsed, snapshot.cursor_full) {
                Some(id)
            } else if let Some(block) = parsed.blocks.get(index)
                && editable_parts(block).is_some()
                && !block.source.is_empty()
            {
                Some(block.id)
            } else {
                None
            }
        } else {
            None
        };
        let target = target_id.and_then(|id| {
            let index = parsed.block_index(id)?;
            let block = parsed.blocks[index].clone();
            let parts = editable_parts(&block)?;
            let span = parsed.block_span(id)?;
            let source_off = if snapshot.block_index == Some(index) {
                snapshot.cursor_src
            } else {
                snapshot.cursor_full.saturating_sub(span.start)
            }
            .min(block.source.len());
            Some((index, block, parts, source_off))
        });
        let count = parsed.blocks.len();
        *self.list_depths.borrow_mut() = compute_list_depths(&parsed.blocks);
        self.word_count = word_count_of(&parsed.blocks);
        *self.markdown.borrow_mut() = parsed;
        self.document_len.set(snapshot.text.len());
        self.active = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.typing = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        if let Some((index, _block, _parts, source_off)) = target {
            let target_id = self.markdown.borrow().blocks.get(index).map(|block| block.id);
            if let Some(id) = target_id {
                self.activate_block(id, Some(source_off), window, cx);
            }
            self.list_state.scroll_to_reveal_item(index);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        self.emit_changed(cx);
        cx.notify();
    }

    // ---- 按键拦截 ----

    fn editor_is_composing(&self, cx: &App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).is_composing())
    }

    fn handle_intercepted_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let editor_focused = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window));
        let view_focused = self.focus_handle.is_focused(window);
        if !editor_focused && !view_focused {
            return false;
        }
        if editor_focused && self.editor_is_composing(cx) {
            return false;
        }
        // 「插入表格」网格选择器浮层：Esc / 点击外部关闭，不依赖编辑器焦点。
        if event.keystroke.key == "escape" && self.table_grid.is_some() {
            self.table_grid = None;
            cx.notify();
            return true;
        }
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let cmd = if cx.platform_info().is_mac() {
            modifiers.platform
        } else {
            modifiers.control
        };
        let shift = modifiers.shift;
        let key = keystroke.key.as_str();
        let key_lower = key.to_ascii_lowercase();

        // 无活动块：可打印键/方向键/Enter 先激活第一个可编辑块（空文档建空段落）。
        if self.active.is_none() {
            if cmd {
                if key_lower == "z" {
                    return if shift {
                        self.handle_redo(window, cx)
                    } else {
                        self.handle_undo(window, cx)
                    };
                }
                return false;
            }
            let is_enter = key == "enter";
            let is_arrow = matches!(key, "up" | "down" | "left" | "right");
            let printable = keystroke
                .key_char
                .as_deref()
                .filter(|text| !text.is_empty() && *text != "\n" && *text != "\t");
            if !is_enter && !is_arrow && printable.is_none() {
                return false;
            }
            if !self.activate_first_editable(window, cx) {
                return false;
            }
            if is_enter {
                if let Some((block_id, src_off)) = self.current_cursor_src(cx) {
                    let outcome = {
                        let doc = self.markdown.borrow();
                        if shift {
                            edit::shift_enter(&doc, block_id, src_off)
                        } else {
                            edit::enter(&doc, block_id, src_off)
                        }
                    };
                    if let Some(outcome) = outcome {
                        self.push_undo_snapshot(src_off);
                        self.apply_outcome(outcome, window, cx, true);
                    }
                }
                return true;
            }
            if is_arrow {
                // 聚焦落到编辑器后延后重放一次，让首键方向键既激活首块又完成移动。
                let keystroke = event.keystroke.clone();
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                });
                return true;
            }
            if let Some(text) = printable {
                if let Some(editor) = self.editor.clone() {
                    let text = text.to_string();
                    editor.update(cx, |state, cx| {
                        state.insert(text, window, cx);
                    });
                }
                return true;
            }
            return false;
        }

        // ⌃⌘N 是侧边栏面板切换（⌃⌘1 大纲 / ⌃⌘3 文件树），不能当作 ⌘N 标题级别拦截。
        let pure_cmd = if cx.platform_info().is_mac() {
            !modifiers.control
        } else {
            !modifiers.platform
        };
        if cmd && pure_cmd {
            match key_lower.as_str() {
                "z" if shift => return self.handle_redo(window, cx),
                "z" => return self.handle_undo(window, cx),
                // ⌘0…⌘6 只在无 shift 时拦截标题级别；⌘⇧0（缩放复位）等
                // 带 shift 的组合键放行给工作区。
                "0" | "1" | "2" | "3" | "4" | "5" | "6" if !shift => {
                    let level = if key_lower == "0" {
                        None
                    } else {
                        key_lower.parse::<u8>().ok()
                    };
                    return self.do_set_heading(level, window, cx);
                }
                _ => return false,
            }
        }
        if modifiers.alt || modifiers.control {
            return false;
        }

        let Some((selected_range, cursor_content)) = self.editor.as_ref().map(|editor| {
            let state = editor.read(cx);
            (state.selected_range(), state.cursor())
        }) else {
            return false;
        };
        let selection_empty = selected_range.is_empty();

        // 表格活动格：Tab/Enter/方向键/Esc 由表格导航处理。
        if self.active.as_ref().is_some_and(|active| active.cell.is_some()) {
            return self.handle_table_key(key, shift, selection_empty, cursor_content, window, cx);
        }

        match key {
            "enter" if selection_empty => {
                let Some((block_id, src_off)) = self.current_cursor_src(cx) else {
                    return false;
                };
                let outcome = {
                    let doc = self.markdown.borrow();
                    if shift {
                        edit::shift_enter(&doc, block_id, src_off)
                    } else {
                        edit::enter(&doc, block_id, src_off)
                    }
                };
                if let Some(outcome) = outcome {
                    self.push_undo_snapshot(src_off);
                    self.apply_outcome(outcome, window, cx, true);
                    return true;
                }
                return false;
            }
            "backspace" if selection_empty => {
                let Some((block_id, src_off)) = self.current_cursor_src(cx) else {
                    return false;
                };
                let outcome = {
                    let doc = self.markdown.borrow();
                    edit::backspace(&doc, block_id, src_off)
                };
                if let Some(outcome) = outcome {
                    self.push_undo_snapshot(src_off);
                    self.apply_outcome(outcome, window, cx, true);
                    return true;
                }
                return false;
            }
            "tab" => {
                let is_list = matches!(
                    self.active.as_ref().map(|active| &active.kind),
                    Some(BlockKind::ListItem { .. })
                ) || self
                    .active
                    .as_ref()
                    .is_some_and(|active| {
                        matches!(active.kind, BlockKind::Quote { .. })
                            && matches!(active.kind.innermost_kind(), BlockKind::ListItem { .. })
                    });
                if !is_list {
                    return false;
                }
                let Some((block_id, src_off)) = self.current_cursor_src(cx) else {
                    return false;
                };
                let outcome = {
                    let doc = self.markdown.borrow();
                    edit::indent(&doc, block_id, src_off, shift)
                };
                if let Some(outcome) = outcome {
                    self.push_undo_snapshot(src_off);
                    self.apply_outcome(outcome, window, cx, true);
                    return true;
                }
                return false;
            }
            "up" | "down" | "left" | "right" if selection_empty => {
                return self.handle_arrow(key, cursor_content, window, cx);
            }
            _ => false,
        }
    }

    fn do_set_heading(
        &mut self,
        level: Option<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.active.clone() else {
            return false;
        };
        if !matches!(
            active.kind,
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. }
        ) && !(matches!(active.kind, BlockKind::Quote { .. })
            && matches!(
                active.kind.innermost_kind(),
                BlockKind::Paragraph { .. } | BlockKind::Heading { .. }
            )) {
            // 引用子块：标题级别操作按内层类别执行（edit 层负责加回引用前缀）。
            return true;
        }
        let Some((block_id, src_off)) = self.current_cursor_src(cx) else {
            return false;
        };
        let outcome = {
            let doc = self.markdown.borrow();
            edit::set_heading(&doc, block_id, src_off, level)
        };
        if let Some(outcome) = outcome {
            self.push_undo_snapshot(src_off);
            self.apply_outcome(outcome, window, cx, true);
        }
        true
    }

    fn handle_arrow(
        &mut self,
        key: &str,
        cursor_plain: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.active.clone() else {
            return false;
        };
        let Some(editor) = &self.editor else {
            return false;
        };
        let (selection, content) = {
            let state = editor.read(cx);
            (state.selected_range(), state.value().to_string())
        };
        if !selection.is_empty() {
            return false;
        }
        let block_index = active.index;
        let depth = self
            .list_depths
            .borrow()
            .get(block_index)
            .copied()
            .flatten();
        let palette = theme::palette(cx);
        let column_width = self.layout_width.get();
        let current_inline = if active.prose {
            if active.inline.plain == content {
                active.inline.clone()
            } else {
                InlineDoc::parse(&content, None)
            }
        } else {
            literal_doc(&content)
        };
        let prev_target = |doc: &MarkdownText, from: usize| {
            prev_editable(doc, from).map(|(index, block)| {
                let parts = editable_parts(&block).expect("editable prev block");
                (index, block, parts)
            })
        };
        let next_target = |doc: &MarkdownText, from: usize| {
            next_editable(doc, from).map(|(index, block)| {
                let parts = editable_parts(&block).expect("editable next block");
                (index, block, parts)
            })
        };
        match key {
            "left" => {
                if cursor_plain != 0 {
                    return false;
                }
                let prev = {
                    let doc = self.markdown.borrow();
                    prev_target(&doc, block_index).map(|(index, block, parts)| {
                        let target_off = content_to_source_offset(&block, parts.content.len());
                        (index, block.id, target_off)
                    })
                };
                if let Some((index, id, target_off)) = prev {
                    self.activate_block(id, Some(target_off), window, cx);
                    self.list_state.scroll_to_reveal_item(index);
                }
                true
            }
            "right" => {
                // 展开的链接在块尾：按 → 视为离开链接，收起为链接样式（不跳块）。
                if cursor_plain >= content.len() && active.prose && active.expanded.is_some() {
                    let range = cursor_plain..cursor_plain;
                    self.sync_link_for_caret(&active, content.len().saturating_add(1), &range, cx);
                    return true;
                }
                if cursor_plain < content.len() {
                    return false;
                }
                let next = {
                    let doc = self.markdown.borrow();
                    next_target(&doc, block_index).map(|(index, block, _parts)| {
                        let target_off = content_to_source_offset(&block, 0);
                        (index, block.id, target_off)
                    })
                };
                if let Some((index, id, target_off)) = next {
                    self.activate_block(id, Some(target_off), window, cx);
                    self.list_state.scroll_to_reveal_item(index);
                }
                true
            }
            "up" | "down" => {
                let current_metrics = block_text_metrics(
                    &active.kind,
                    block_index,
                    depth,
                    column_width,
                    palette,
                    window,
                );
                let visual = cursor_visual_metrics(
                    &active.kind,
                    &current_inline,
                    &content,
                    cursor_plain,
                    &current_metrics,
                    palette,
                    window,
                );
                let going_up = key == "up";
                if going_up {
                    if visual.row != 0 {
                        return false;
                    }
                } else if visual.row + 1 < visual.total_rows {
                    return false;
                }
                let target = {
                    let doc = self.markdown.borrow();
                    if going_up {
                        prev_target(&doc, block_index)
                    } else {
                        next_target(&doc, block_index)
                    }
                };
                if let Some((index, block, parts)) = target {
                    let target_depth = self
                        .list_depths
                        .borrow()
                        .get(index)
                        .copied()
                        .flatten();
                    let target_prose = is_prose_kind(&block.kind);
                    let target_inline = if target_prose {
                        InlineDoc::parse(&parts.content, None)
                    } else {
                        literal_doc(&parts.content)
                    };
                    let target_metrics = block_text_metrics(
                        &block.kind,
                        index,
                        target_depth,
                        column_width,
                        palette,
                        window,
                    );
                    let desired_x =
                        visual.x + current_metrics.origin_x - target_metrics.origin_x;
                    let target_content = if target_prose {
                        target_inline.plain.clone()
                    } else {
                        parts.content.clone()
                    };
                    let target_plain_off = offset_on_visual_line(
                        &block.kind,
                        &target_inline,
                        &target_content,
                        going_up,
                        desired_x,
                        &target_metrics,
                        palette,
                        window,
                    );
                    let target_content_src =
                        cursor_source_offset(&target_inline, target_plain_off);
                    let target_off = content_to_source_offset(&block, target_content_src);
                    self.activate_block(block.id, Some(target_off), window, cx);
                    self.list_state.scroll_to_reveal_item(index);
                }
                true
            }
            _ => false,
        }
    }

    // ---- 点击激活 ----

    fn on_block_click(
        &mut self,
        block_id: BlockId,
        local: Point<Pixels>,
        column_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (block_index, block, parts) = {
            let doc = self.markdown.borrow();
            let Some(index) = doc.block_index(block_id) else {
                return;
            };
            let block = doc.blocks[index].clone();
            let Some(parts) = editable_parts(&block) else {
                return;
            };
            (index, block, parts)
        };
        if self.active.as_ref().is_some_and(|active| active.id == block_id) {
            return;
        }
        let plain_offset = self.click_plain_offset(
            &block,
            block_index,
            local,
            column_width,
            &parts,
            cx,
            window,
        );
        self.activate_block_at_plain(block_id, plain_offset, window, cx);
        self.list_state.scroll_to_reveal_item(block_index);
    }

    fn on_blank_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.markdown.borrow().blocks.is_empty() {
            self.activate_first_editable(window, cx);
            return;
        }
        let last = {
            let doc = self.markdown.borrow();
            doc.blocks
                .iter()
                .enumerate()
                .filter(|(_, block)| editable_parts(block).is_some())
                .last()
                .map(|(index, block)| {
                    let parts = editable_parts(block).unwrap();
                    let off = content_to_source_offset(block, parts.content.len());
                    (index, block.id, off)
                })
        };
        if let Some((index, block_id, source_offset)) = last {
            self.activate_block(block_id, Some(source_offset), window, cx);
            self.list_state.scroll_to_reveal_item(index);
        } else {
            self.activate_first_editable(window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn click_plain_offset(
        &self,
        block: &Block,
        block_index: usize,
        local: Point<Pixels>,
        column_width: f32,
        parts: &Editable,
        cx: &App,
        window: &mut Window,
    ) -> usize {
        let palette = theme::palette(cx);
        match &block.kind {
            BlockKind::Table | BlockKind::Image { .. } | BlockKind::Raw | BlockKind::FrontMatter => 0,
            BlockKind::Code { lang, fenced } => {
                let margin_top = if block_index > 0 {
                    z(crate::shell::MARKDOWN_CODE_MARGIN)
                } else {
                    0.0
                };
                let label_height = if *fenced && !lang.is_empty() {
                    z(MARKDOWN_CODE_LANG_LINE_HEIGHT) + z(MARKDOWN_CODE_LANG_GAP)
                } else {
                    0.0
                };
                let origin_x = z(MARKDOWN_CODE_PADDING_X);
                let origin_y = margin_top + z(MARKDOWN_CODE_PADDING_Y) + label_height;
                let x = (local.x.as_f32() - origin_x).max(0.0);
                let y = (local.y.as_f32() - origin_y).max(0.0);
                let lines: Vec<&str> = parts.content.split('\n').collect();
                let line_index = ((y / z(MARKDOWN_CODE_LINE_HEIGHT_PX)) as usize)
                    .min(lines.len().saturating_sub(1));
                let line_start: usize = lines[..line_index].iter().map(|line| line.len() + 1).sum();
                let line = lines.get(line_index).copied().unwrap_or("");
                let line_offset = mono_line_offset(line, px(x), window, palette);
                line_start + line_offset
            }
            BlockKind::Math => {
                // 公式块按代码块方式定位（等宽 TeX 源码，无语言标签）。
                let margin_top = if block_index > 0 {
                    z(crate::shell::MARKDOWN_CODE_MARGIN)
                } else {
                    0.0
                };
                let label_height = 0.0;
                let origin_x = z(MARKDOWN_CODE_PADDING_X);
                let origin_y = margin_top + z(MARKDOWN_CODE_PADDING_Y) + label_height;
                let x = (local.x.as_f32() - origin_x).max(0.0);
                let y = (local.y.as_f32() - origin_y).max(0.0);
                let lines: Vec<&str> = parts.content.split('\n').collect();
                let line_index = ((y / z(MARKDOWN_CODE_LINE_HEIGHT_PX)) as usize)
                    .min(lines.len().saturating_sub(1));
                let line_start: usize = lines[..line_index].iter().map(|line| line.len() + 1).sum();
                let line = lines.get(line_index).copied().unwrap_or("");
                let line_offset = mono_line_offset(line, px(x), window, palette);
                line_start + line_offset
            }
            BlockKind::Quote { inner, .. } if matches!(&**inner, BlockKind::Code { .. }) => {
                // 引用里的代码块：与代码块相同的按行定位，原点加上竖条与缩进。
                let levels = block.kind.quote_levels();
                let per_level = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
                let margin_top = if block_index > 0 {
                    z(crate::shell::MARKDOWN_CODE_MARGIN)
                } else {
                    0.0
                };
                let label_height = if let BlockKind::Code { lang, fenced } = &**inner {
                    if *fenced && !lang.is_empty() {
                        z(MARKDOWN_CODE_LANG_LINE_HEIGHT) + z(MARKDOWN_CODE_LANG_GAP)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                let origin_x = levels as f32 * per_level + z(MARKDOWN_CODE_PADDING_X);
                let origin_y = margin_top + z(MARKDOWN_CODE_PADDING_Y) + label_height;
                let x = (local.x.as_f32() - origin_x).max(0.0);
                let y = (local.y.as_f32() - origin_y).max(0.0);
                let lines: Vec<&str> = parts.content.split('\n').collect();
                let line_index = ((y / z(MARKDOWN_CODE_LINE_HEIGHT_PX)) as usize)
                    .min(lines.len().saturating_sub(1));
                let line_start: usize = lines[..line_index].iter().map(|line| line.len() + 1).sum();
                let line = lines.get(line_index).copied().unwrap_or("");
                let line_offset = mono_line_offset(line, px(x), window, palette);
                line_start + line_offset
            }
            BlockKind::Paragraph { .. }
            | BlockKind::Heading { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Blockquote
            | BlockKind::Quote { .. } => {
                let doc = InlineDoc::parse(&parts.content, None);
                if doc.plain.is_empty() {
                    return 0;
                }
                let (origin_x, origin_y, wrap_width, font_size, line_height, weight, color) =
                    match &block.kind {
                        BlockKind::Paragraph { .. } => (
                            0.0,
                            0.0,
                            column_width,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                            FONT_WEIGHT_REGULAR,
                            palette.prose,
                        ),
                        BlockKind::Heading { level } => {
                            let style = heading_style(*level, palette);
                            let margin_top = if block_index > 0 {
                                style.margin_top
                            } else {
                                0.0
                            };
                            (
                                0.0,
                                margin_top,
                                column_width,
                                style.font_size,
                                style.line_height,
                                style.font_weight,
                                style.color,
                            )
                        }
                        BlockKind::ListItem {
                            indent, task, ..
                        } => {
                            let depth = self
                                .list_depths
                                .borrow()
                                .get(block_index)
                                .copied()
                                .flatten()
                                .unwrap_or(*indent / 2);
                            let x = depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                                + z(MARKDOWN_LIST_MARKER_COLUMN)
                                + z(MARKDOWN_LIST_MARKER_GAP);
                            let color = if matches!(task, Some(true)) {
                                palette.fg_muted
                            } else {
                                palette.prose
                            };
                            (
                                x,
                                0.0,
                                (column_width - x).max(1.0),
                                z(MARKDOWN_PROSE_FONT_SIZE),
                                z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                                FONT_WEIGHT_REGULAR,
                                color,
                            )
                        }
                        BlockKind::Quote { inner, .. } => {
                            // 引用子块：文字区从竖条+缩进之后开始；标题/列表
                            // 按内层排版，其余按引用段落排版（弱化色）。
                            let per_level =
                                z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
                            let x0 = block.kind.quote_levels() as f32 * per_level;
                            match &**inner {
                                BlockKind::Heading { level } => {
                                    let style = heading_style(*level, palette);
                                    let margin_top = if block_index > 0 {
                                        style.margin_top
                                    } else {
                                        0.0
                                    };
                                    (
                                        x0,
                                        margin_top,
                                        (column_width - x0).max(1.0),
                                        style.font_size,
                                        style.line_height,
                                        style.font_weight,
                                        style.color,
                                    )
                                }
                                BlockKind::ListItem { indent, task, .. } => {
                                    let depth = *indent / 2;
                                    let x = x0
                                        + depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                                        + z(MARKDOWN_LIST_MARKER_COLUMN)
                                        + z(MARKDOWN_LIST_MARKER_GAP);
                                    let color = if matches!(task, Some(true)) {
                                        palette.fg_muted
                                    } else {
                                        palette.muted_text
                                    };
                                    (
                                        x,
                                        0.0,
                                        (column_width - x).max(1.0),
                                        z(MARKDOWN_PROSE_FONT_SIZE),
                                        z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                                        FONT_WEIGHT_REGULAR,
                                        color,
                                    )
                                }
                                _ => (
                                    x0,
                                    0.0,
                                    (column_width - x0).max(1.0),
                                    z(MARKDOWN_PROSE_FONT_SIZE),
                                    z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                                    FONT_WEIGHT_REGULAR,
                                    palette.muted_text,
                                ),
                            }
                        }
                        BlockKind::Blockquote => {
                            let margin_top = if block_index > 0 {
                                z(MARKDOWN_QUOTE_MARGIN)
                            } else {
                                0.0
                            };
                            let x = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
                            (
                                x,
                                margin_top,
                                (column_width - x).max(1.0),
                                z(MARKDOWN_PROSE_FONT_SIZE),
                                z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                                FONT_WEIGHT_REGULAR,
                                palette.muted_text,
                            )
                        }
                        _ => (
                            0.0,
                            0.0,
                            column_width,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                            FONT_WEIGHT_REGULAR,
                            palette.prose,
                        ),
                    };
                inline_plain_offset_for(
                    &doc,
                    local.x.as_f32() - origin_x,
                    local.y.as_f32() - origin_y,
                    wrap_width,
                    font_size,
                    line_height,
                    weight,
                    color,
                    palette,
                    window,
                )
                .min(doc.plain.len())
            }
            BlockKind::Rule => 0,
        }
    }

    // ---- 格式操作（所见即所得） ----

    /// 执行格式命令（加粗/斜体/删除线/代码/超链接/清除样式）。
    /// 有选区改选区样式；无选区时切换“待输入样式”，下一次输入的文字带上该样式。
    pub(crate) fn apply_format_command(
        &mut self,
        command: FormatCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active.is_none() && !self.activate_first_editable(window, cx) {
            return false;
        }
        let Some(active) = self.active.clone() else {
            return false;
        };
        if !active.prose && active.cell.is_none() {
            // 代码/图片/HTML 块的编辑器里是源码：这些命令由 Workbench 走源码级包裹。
            return false;
        }
        let Some(editor) = &self.editor else {
            return false;
        };
        let (selection, cursor) = {
            let state = editor.read(cx);
            (state.selected_range(), state.cursor())
        };
        let selection = {
            let a = selection.start.min(selection.end).min(active.inline.plain.len());
            let b = selection.end.max(selection.start).min(active.inline.plain.len());
            floor_boundary(&active.inline.plain, a)..floor_boundary(&active.inline.plain, b)
        };
        let cursor = cursor.min(active.inline.plain.len());
        if command == FormatCommand::Link {
            return self.format_link(&active, selection, cursor, cx);
        }
        if command == FormatCommand::ClearStyles {
            if selection.is_empty() {
                return true;
            }
            let new_content = clear_styles(&active.inline, selection.clone());
            if new_content == active.inline.source {
                return true;
            }
            let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
            self.push_undo_snapshot(cursor_src);
            return self.update_active_inline_source(&active, new_content, cx);
        }
        let toggle = match command {
            FormatCommand::Bold => StyleToggle::Bold,
            FormatCommand::Italic => StyleToggle::ToggleItalic,
            FormatCommand::Strike => StyleToggle::Strike,
            FormatCommand::Code => StyleToggle::Code,
            FormatCommand::Highlight => StyleToggle::Highlight,
            _ => return false,
        };
        if selection.is_empty() {
            match toggle {
                StyleToggle::Bold => self.pending_style.bold = !self.pending_style.bold,
                StyleToggle::ToggleItalic => self.pending_style.italic = !self.pending_style.italic,
                StyleToggle::Strike => self.pending_style.strike = !self.pending_style.strike,
                StyleToggle::Code => self.pending_style.code = !self.pending_style.code,
                StyleToggle::Highlight => self.pending_style.highlight = !self.pending_style.highlight,
            }
            self.typing = None;
            cx.notify();
            return true;
        }
        let new_content = restyle(&active.inline, selection, toggle);
        if new_content == active.inline.source {
            return true;
        }
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        self.push_undo_snapshot(cursor_src);
        self.update_active_inline_source(&active, new_content, cx)
    }

    fn format_link(
        &mut self,
        active: &ActiveBlock,
        selection: Range<usize>,
        cursor: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let editor_value = self.active_editor_content(cx);
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        if !selection.is_empty() {
            let in_link = active.inline.links().iter().any(|span| {
                span.range.start < selection.end && selection.start < span.range.end
            });
            if in_link {
                let new_content = unlink(&active.inline, selection);
                if new_content == active.inline.source {
                    return true;
                }
                self.push_undo_snapshot(cursor_src);
                return self.update_active_inline_source(active, new_content, cx);
            }
            let new_content = wrap_link(&active.inline, selection.clone(), "");
            if new_content == active.inline.source {
                return true;
            }
            let probe = InlineDoc::parse(&new_content, None);
            let span = probe
                .links()
                .into_iter()
                .find(|span| {
                    span.range.start <= selection.start && selection.end <= span.range.end
                })
                .or_else(|| {
                    probe.link_at(selection.start).and_then(|index| {
                        probe.links().into_iter().find(|span| span.index == index)
                    })
                });
            let Some(span) = span else {
                self.push_undo_snapshot(cursor_src);
                return self.update_active_inline_source(active, new_content, cx);
            };
            let expanded = InlineDoc::parse(&new_content, Some(span.index));
            let caret = expanded
                .links()
                .into_iter()
                .find(|link| link.index == span.index)
                .map(|link| link.range.end.saturating_sub(1))
                .unwrap_or(expanded.plain.len());
            self.push_undo_snapshot(cursor_src);
            return self.apply_active_inline_doc(
                active,
                new_content,
                expanded,
                Some(span.index),
                caret..caret,
                cx,
            );
        }
        // 无选区：光标在链接内则去掉链接，否则插入 `[]()` 并展开。
        if active.inline.link_at(cursor).is_some() {
            let new_content = unlink(&active.inline, cursor..cursor);
            if new_content == active.inline.source {
                return true;
            }
            let collapsed = InlineDoc::parse(&new_content, None);
            let new_cursor = map_offset_between_docs(
                &active.inline,
                &collapsed,
                active.expanded,
                None,
                cursor,
            )
            .min(collapsed.plain.len());
            self.push_undo_snapshot(cursor_src);
            return self.apply_active_inline_doc(
                active,
                new_content,
                collapsed,
                None,
                new_cursor..new_cursor,
                cx,
            );
        }
        let edit = PlainEdit {
            range: cursor..cursor,
            text: "[]()".to_string(),
        };
        let new_content = apply_plain_edit(&active.inline, &edit);
        let probe = InlineDoc::parse(&new_content, None);
        let insert_plain = map_plain_offset(&editor_value, &probe.plain, cursor).min(probe.plain.len());
        let Some(k) = probe.link_at(insert_plain) else {
            self.push_undo_snapshot(cursor_src);
            return self.update_active_inline_source(active, new_content, cx);
        };
        let expanded = InlineDoc::parse(&new_content, Some(k));
        let selection = expanded
            .links()
            .into_iter()
            .find(|link| link.index == k)
            .map(|link| {
                // 展开的空链接形如 `[链接]()`：选中方括号里的占位文字（"链接"），
                // 输入时整体替换它（结尾的 `](` + `)` 共 3 字节）。
                let start = link.range.start.saturating_add(1);
                let end = link.range.end.saturating_sub(3).max(start);
                start.min(expanded.plain.len())..end.min(expanded.plain.len())
            })
            .unwrap_or(insert_plain..insert_plain);
        self.push_undo_snapshot(cursor_src);
        self.apply_active_inline_doc(active, new_content, expanded, Some(k), selection, cx)
    }

    fn apply_active_inline_doc(
        &mut self,
        active: &ActiveBlock,
        new_content_source: String,
        new_inline: InlineDoc,
        expanded: Option<usize>,
        selection: Range<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        // 表格活动格：内容变化写回该格源码（结构不变），其余走通用路径。
        if active.cell.is_some() {
            return self.table_apply_cell(active, new_content_source, expanded, selection, cx);
        }
        let Some(old_block) = self
            .markdown
            .borrow()
            .blocks
            .get(active.index)
            .filter(|block| block.id == active.id)
            .cloned()
        else {
            return false;
        };
        let old_words = block_word_count(&old_block);
        let new_source = apply_edit(
            &active.kind,
            &Editable {
                prefix: active.prefix.clone(),
                content: new_content_source,
                suffix: active.suffix.clone(),
            },
        );
        let new_kind = BlockKind::parse(&new_source);
        if new_kind != active.kind || is_structural_source(&new_source) {
            return false;
        }
        let new_words;
        let old_source_len = old_block.source.len();
        let new_source_len = new_source.len();
        {
            let mut doc = self.markdown.borrow_mut();
            doc.replace_source(active.id, new_source);
            let index = doc.block_index(active.id).unwrap();
            new_words = block_word_count(&doc.blocks[index]);
        }
        self.word_count = self.word_count + new_words - old_words.min(self.word_count);
        self.document_len.set(
            self.document_len
                .get()
                .saturating_sub(old_source_len)
                .saturating_add(new_source_len),
        );
        let selection = {
            let a = selection.start.min(new_inline.plain.len());
            let b = selection.end.min(new_inline.plain.len());
            floor_boundary(&new_inline.plain, a)..floor_boundary(&new_inline.plain, b)
        };
        if let Some(a) = self.active.as_mut() {
            a.kind = new_kind.clone();
            a.inline = new_inline.clone();
            a.expanded = expanded;
            a.last_content = new_inline.plain.clone();
        }
        self.update_highlight_spec(new_kind, new_inline.clone(), cx);
        self.pending_sync = Some(PendingSync {
            content: new_inline.plain.clone(),
            selection: selection.clone(),
            soft_wrap: true,
        });
        self.last_selection = Some(selection.clone());
        let cursor_plain = selection.end.min(new_inline.plain.len());
        if let Some(block) = self.markdown.borrow().blocks.iter().find(|b| b.id == active.id) {
            let content_off = cursor_source_offset(&new_inline, cursor_plain);
            self.last_cursor_src = Some((active.id, content_to_source_offset(block, content_off)));
        }
        self.typing = None;
        self.emit_changed(cx);
        cx.notify();
        true
    }

    /// 行内样式变化（文字不变或标记隐藏）：保持光标位置并同步编辑框文本。
    fn update_active_inline_source(
        &mut self,
        active: &ActiveBlock,
        new_content_source: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut expanded = active.expanded;
        if let Some(k) = expanded {
            let probe = InlineDoc::parse(&new_content_source, Some(k));
            if !probe.links().iter().any(|span| span.index == k) {
                expanded = None;
            }
        }
        let new_inline = InlineDoc::parse(&new_content_source, expanded);
        let editor_value = self.active_editor_content(cx);
        let mut selection = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).selected_range())
            .unwrap_or(0..0);
        if new_inline.plain == editor_value {
            return self.apply_active_inline_doc(
                active,
                new_content_source,
                new_inline,
                expanded,
                selection,
                cx,
            );
        }
        selection = map_range_plain(&editor_value, &new_inline.plain, &selection);
        self.apply_active_inline_doc(
            active,
            new_content_source,
            new_inline,
            expanded,
            selection,
            cx,
        )
    }

    /// 在当前块光标处插入行内图片（或没有活动块时追加图片块）。
    pub(crate) fn insert_image(
        &mut self,
        alt: &str,
        rel_path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let markup = format!("![{alt}]({rel_path})");
        if let Some(active) = self.active.clone()
            && active.prose
        {
            let Some(editor) = &self.editor else {
                return false;
            };
            let selection = editor.read(cx).selected_range();
            let editor_value = editor.read(cx).value().to_string();
            let selection = {
                let a = selection.start.min(selection.end).min(active.inline.plain.len());
                let b = selection.end.max(selection.start).min(active.inline.plain.len());
                floor_boundary(&active.inline.plain, a)..floor_boundary(&active.inline.plain, b)
            };
            let edit = PlainEdit {
                range: selection.clone(),
                text: markup,
            };
            let new_content = apply_plain_edit(&active.inline, &edit);
            let probe = InlineDoc::parse(&new_content, None);
            let insert_plain = map_plain_offset(&editor_value, &probe.plain, selection.start)
                .min(probe.plain.len());
            let caret = probe
                .links()
                .into_iter()
                .find(|span| span.range.start <= insert_plain && probe.plain.is_char_boundary(span.range.end) && span.range.end >= insert_plain)
                .filter(|span| span.image && span.range.start == insert_plain)
                .map(|span| span.range.end)
                .unwrap_or(insert_plain);
            let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
            self.push_undo_snapshot(cursor_src);
            return self.apply_active_inline_doc(
                &active,
                new_content,
                probe,
                None,
                caret..caret,
                cx,
            );
        }
        self.append_image_block(&markup, cx)
    }

    fn append_image_block(&mut self, markup: &str, cx: &mut Context<Self>) -> bool {
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        let (new_text, insert_full) = {
            let doc = self.markdown.borrow();
            let text = doc.to_text();
            if let Some(active) = &self.active
                && let Some(span) = doc.block_span(active.id)
            {
                let mut out = String::with_capacity(text.len() + markup.len() + 4);
                out.push_str(&text[..span.end]);
                out.push_str("\n\n");
                out.push_str(markup);
                out.push_str(&text[span.end..]);
                (out, span.end + 2)
            } else {
                let mut out = text.clone();
                if !out.is_empty() {
                    if out.ends_with("\n\n") {
                    } else if out.ends_with('\n') {
                        out.push('\n');
                    } else {
                        out.push_str("\n\n");
                    }
                }
                let insert_full = out.len();
                out.push_str(markup);
                out.push('\n');
                (out, insert_full)
            }
        };
        self.push_undo_snapshot(cursor_src);
        let mut new_doc = MarkdownText::parse(&new_text);
        let index = locate_block_at(&new_doc, insert_full)
            .map(|(index, _)| index)
            .unwrap_or(0);
        let _ = &mut new_doc;
        *self.list_depths.borrow_mut() = compute_list_depths(&new_doc.blocks);
        self.word_count = word_count_of(&new_doc.blocks);
        let count = new_doc.blocks.len();
        *self.markdown.borrow_mut() = new_doc;
        self.document_len.set(new_text.len());
        self.active = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.pending_style.clear();
        self.typing = None;
        self.last_selection = None;
        self.last_cursor_src = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.list_state.scroll_to_reveal_item(index);
        self.emit_changed(cx);
        cx.notify();
        true
    }

    // ---- 插入表格（网格选择器） ----

    /// 打开「插入表格」网格选择器（段落 › 表格 › 插入表格…）。
    pub(crate) fn open_insert_table_grid(&mut self, cx: &mut Context<Self>) {
        self.table_grid = Some(TableGridState {
            hover: (0, 0),
            resize: false,
            anchor: None,
        });
        cx.notify();
    }

    /// 打开「调整表格」网格选择器（表格浮动工具栏，锚定按钮下方）。
    pub(crate) fn open_resize_table_grid(
        &mut self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some((rows, cols)) = self
            .active
            .as_ref()
            .and_then(|active| self.table_dims(active.id))
        else {
            return;
        };
        // 未悬停时显示当前「行 x 列」：初始 hover 对准当前尺寸。
        self.table_grid = Some(TableGridState {
            hover: (rows.saturating_sub(1), cols.saturating_sub(1)),
            resize: true,
            anchor: Some(anchor),
        });
        cx.notify();
    }

    fn set_table_grid_hover(&mut self, cell: (usize, usize), cx: &mut Context<Self>) {
        if let Some(grid) = self.table_grid.as_mut()
            && grid.hover != cell
        {
            grid.hover = cell;
            cx.notify();
        }
    }

    fn insert_table_from_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.table_grid.take() else {
            return;
        };
        let cols = grid.hover.1.min(TABLE_GRID_MAX - 1) + 1;
        let (rows, cols) = (grid.hover.0 + 1, cols);
        if grid.resize {
            let _ = self.table_resize(rows, cols, window, cx);
            return;
        }
        let table = Table {
            aligns: vec![Align::None; cols],
            rows: vec![vec![String::new(); cols]; rows],
        };
        self.insert_table_source(&table.to_source(), window, cx);
    }

    /// 把表格源码插到当前块之后（当前块是空段落就替换它），光标进入表格块。
    fn insert_table_source(&mut self, markup: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (new_text, insert_full) = {
            let doc = self.markdown.borrow();
            let text = doc.to_text();
            if let Some(active) = &self.active
                && let Some(span) = doc.block_span(active.id)
                && let Some(block) = doc.blocks.get(active.index)
                && block.id == active.id
                && block.source.is_empty()
                && matches!(block.kind, crate::markdown::model::BlockKind::Paragraph { .. })
            {
                // 空段落：直接替换为表格。
                let mut out = String::with_capacity(text.len() + markup.len());
                out.push_str(&text[..span.start]);
                out.push_str(markup);
                out.push_str(&text[span.end..]);
                (out, span.start + 1)
            } else if let Some(active) = &self.active
                && let Some(span) = doc.block_span(active.id)
            {
                let mut out = String::with_capacity(text.len() + markup.len() + 2);
                out.push_str(&text[..span.end]);
                out.push_str("\n\n");
                out.push_str(markup);
                out.push_str(&text[span.end..]);
                (out, span.end + 2)
            } else {
                let mut out = text.clone();
                if !out.is_empty() && !out.ends_with("\n\n") {
                    if out.ends_with('\n') {
                        out.push('\n');
                    } else {
                        out.push_str("\n\n");
                    }
                }
                let insert_full = out.len() + 1;
                out.push_str(markup);
                out.push('\n');
                (out, insert_full)
            }
        };
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        self.push_undo_snapshot(cursor_src);
        let new_doc = MarkdownText::parse(&new_text);
        let index = locate_block_at(&new_doc, insert_full)
            .map(|(index, _)| index)
            .unwrap_or(0);
        let new_block_id = new_doc.blocks.get(index).map(|block| block.id);
        *self.list_depths.borrow_mut() = compute_list_depths(&new_doc.blocks);
        self.word_count = word_count_of(&new_doc.blocks);
        let count = new_doc.blocks.len();
        *self.markdown.borrow_mut() = new_doc;
        self.document_len.set(new_text.len());
        self.active = None;
        self.pending_sync = None;
        self.composition_text = None;
        self.pending_style.clear();
        self.typing = None;
        self.last_selection = None;
        self.last_cursor_src = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        self.list_state.scroll_to_reveal_item(index);
        // 光标进入表格第一格（表头首列）。
        if let Some(id) = new_block_id {
            self.activate_table_cell(id, 0, 0, 0, window, cx);
        }
        self.emit_changed(cx);
        cx.notify();
    }

    // ---- 段落菜单：块级命令 ----

    /// 执行段落菜单命令（作用在活动块上，一次撤销事务）。
    pub(crate) fn run_paragraph_command(
        &mut self,
        command: ParagraphCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match command {
            ParagraphCommand::ResizeTable => {
                // 调整表格：在表格块内打开网格选择器（调整大小模式，居中显示）。
                let dims = self
                    .active
                    .as_ref()
                    .and_then(|active| self.table_dims(active.id));
                let Some((rows, cols)) = dims else {
                    return false;
                };
                self.table_grid = Some(TableGridState {
                    hover: (rows.saturating_sub(1), cols.saturating_sub(1)),
                    resize: true,
                    anchor: None,
                });
                cx.notify();
                true
            }
            ParagraphCommand::FrontMatter => self.run_front_matter_command(window, cx),
            ParagraphCommand::TaskState(done) => self.apply_block_transaction(
                |doc, block, _| edit::set_task_state(doc, block, done),
                window,
                cx,
            ),
            ParagraphCommand::Indent(outdent) => self.apply_block_transaction(
                |doc, block, cursor| edit::indent(doc, block, cursor, outdent),
                window,
                cx,
            ),
            ParagraphCommand::ParagraphAbove => self.apply_block_transaction(
                |doc, block, _| edit::insert_paragraph(doc, block, true),
                window,
                cx,
            ),
            ParagraphCommand::ParagraphBelow => self.apply_block_transaction(
                |doc, block, _| edit::insert_paragraph(doc, block, false),
                window,
                cx,
            ),
            ParagraphCommand::Rule => {
                self.apply_block_transaction(|doc, block, _| edit::insert_rule(doc, block), window, cx)
            }
            ParagraphCommand::Heading(level) => self.apply_block_transaction(
                |doc, block, cursor| edit::set_heading(doc, block, cursor, level),
                window,
                cx,
            ),
            ParagraphCommand::Promote => self.apply_block_transaction(
                |doc, block, cursor| edit::shift_heading(doc, block, cursor, true),
                window,
                cx,
            ),
            ParagraphCommand::Demote => self.apply_block_transaction(
                |doc, block, cursor| edit::shift_heading(doc, block, cursor, false),
                window,
                cx,
            ),
            ParagraphCommand::Quote => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_quote(doc, block, cursor),
                window,
                cx,
            ),
            ParagraphCommand::Bullet => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_list(doc, block, cursor, false, false),
                window,
                cx,
            ),
            ParagraphCommand::Ordered => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_list(doc, block, cursor, true, false),
                window,
                cx,
            ),
            ParagraphCommand::Task => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_list(doc, block, cursor, false, true),
                window,
                cx,
            ),
            ParagraphCommand::CodeBlock => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_code_block(doc, block, cursor),
                window,
                cx,
            ),
            ParagraphCommand::MathBlock => self.apply_block_transaction(
                |doc, block, cursor| edit::toggle_math_block(doc, block, cursor),
                window,
                cx,
            ),
        }
    }

    /// YAML Front Matter：已有则把光标移进去，没有则插入。
    fn run_front_matter_command(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let existing = {
            let doc = self.markdown.borrow();
            doc.blocks
                .iter()
                .find(|block| matches!(block.kind, crate::markdown::model::BlockKind::FrontMatter))
                .map(|block| (block.id, block.source.len()))
        };
        if let Some((block_id, source_len)) = existing {
            // 已有：光标落到 title: 行尾（块太短时落到块内安全位置）。
            let offset = "---\ntitle: ".len().min(source_len);
            self.activate_block(block_id, Some(offset), window, cx);
            return true;
        }
        self.apply_block_transaction(
            |doc, _, _| edit::insert_front_matter(doc),
            window,
            cx,
        )
    }

    /// 通用块级事务：取活动块与光标 → 纯函数事务 → 一次撤销 → 应用。
    fn apply_block_transaction<F>(&mut self, f: F, window: &mut Window, cx: &mut Context<Self>) -> bool
    where
        F: FnOnce(&crate::markdown::model::MarkdownText, crate::markdown::model::BlockId, usize)
            -> Option<EditOutcome>,
    {
        let Some((block_id, src_off)) = self.current_cursor_src(cx) else {
            return false;
        };
        let outcome = {
            let doc = self.markdown.borrow();
            f(&doc, block_id, src_off)
        };
        let Some(outcome) = outcome else {
            return false;
        };
        self.push_undo_snapshot(src_off);
        self.apply_outcome(outcome, window, cx, true);
        true
    }

    /// 段落菜单的可用 / 勾选状态（menus.rs 置灰与打勾用）。
    pub(crate) fn paragraph_status(&self) -> ParagraphStatus {
        let mut status = ParagraphStatus::default();
        let Some(active) = self.active.as_ref() else {
            return status;
        };
        status.has_active_block = true;
        status.in_table = matches!(active.kind, crate::markdown::model::BlockKind::Table);
        match &active.kind {
            crate::markdown::model::BlockKind::Heading { level } => {
                status.heading_level = Some(*level);
            }
            crate::markdown::model::BlockKind::Paragraph { .. } => {
                status.is_plain_paragraph = true;
            }
            crate::markdown::model::BlockKind::ListItem {
                ordered, task, ..
            } => {
                status.is_task_list = task.is_some();
                status.is_ordered_list = *ordered && task.is_none();
                status.is_unordered_list = !*ordered && task.is_none();
            }
            crate::markdown::model::BlockKind::Blockquote => {
                status.is_quote = true;
            }
            crate::markdown::model::BlockKind::Quote { inner, .. } => {
                // 引用子块：菜单状态按内层类别给出，引用切换始终可用（= 取消引用）。
                status.is_quote = true;
                match &**inner {
                    crate::markdown::model::BlockKind::Heading { level } => {
                        status.heading_level = Some(*level);
                    }
                    crate::markdown::model::BlockKind::ListItem {
                        ordered, task, ..
                    } => {
                        status.is_task_list = task.is_some();
                        status.is_ordered_list = *ordered && task.is_none();
                        status.is_unordered_list = !*ordered && task.is_none();
                    }
                    _ => {
                        status.is_plain_paragraph = true;
                    }
                }
            }
            crate::markdown::model::BlockKind::Code { fenced: true, .. } => {
                status.is_code_block = true;
            }
            crate::markdown::model::BlockKind::Math => {
                status.is_math_block = true;
            }
            _ => {}
        }
        status.can_heading_ops = matches!(
            active.kind,
            crate::markdown::model::BlockKind::Paragraph { .. }
                | crate::markdown::model::BlockKind::Heading { .. }
                | crate::markdown::model::BlockKind::Blockquote
        ) || matches!(
            active.kind.innermost_kind(),
            crate::markdown::model::BlockKind::Paragraph { .. }
                | crate::markdown::model::BlockKind::Heading { .. }
        ) && matches!(active.kind, crate::markdown::model::BlockKind::Quote { .. });
        status.can_list_ops = matches!(
            active.kind,
            crate::markdown::model::BlockKind::Paragraph { .. }
                | crate::markdown::model::BlockKind::Heading { .. }
                | crate::markdown::model::BlockKind::ListItem { .. }
                | crate::markdown::model::BlockKind::Blockquote
        ) || (matches!(
            active.kind.innermost_kind(),
            crate::markdown::model::BlockKind::Paragraph { .. }
                | crate::markdown::model::BlockKind::Heading { .. }
                | crate::markdown::model::BlockKind::ListItem { .. }
        ) && matches!(active.kind, crate::markdown::model::BlockKind::Quote { .. }));
        status.can_quote_ops = status.can_list_ops;
        status.can_code_ops = status.can_list_ops
            || matches!(
                active.kind,
                crate::markdown::model::BlockKind::Code { fenced: true, .. }
            )
            || (matches!(active.kind, crate::markdown::model::BlockKind::Quote { .. })
                && !matches!(active.kind.innermost_kind(), crate::markdown::model::BlockKind::Rule | crate::markdown::model::BlockKind::Table));
        // 公式块切换：正文类块（段落/标题/列表项/引用）与公式块本身。
        status.can_math_ops = status.can_list_ops
            || matches!(active.kind, crate::markdown::model::BlockKind::Math);
        status.can_task_state = status.is_task_list;
        status.can_indent = matches!(
            active.kind,
            crate::markdown::model::BlockKind::ListItem { .. }
                | crate::markdown::model::BlockKind::Quote { .. }
        ) && matches!(
            active.kind.innermost_kind(),
            crate::markdown::model::BlockKind::ListItem { .. }
        );
        status
    }

    // ---- 大纲面板 ----

    /// 活动文档的标题大纲（一至六级，按文档顺序；引用里的标题也算）。
    pub(crate) fn outline_items(&self) -> Vec<OutlineItem> {
        let doc = self.markdown.borrow();
        doc.blocks
            .iter()
            .filter_map(|block| match &block.kind {
                crate::markdown::model::BlockKind::Heading { level } => Some(OutlineItem {
                    level: *level,
                    title: crate::markdown::render::block_plain_text(block),
                    block_id: block.id,
                }),
                crate::markdown::model::BlockKind::Quote { inner, .. }
                    if matches!(&**inner, crate::markdown::model::BlockKind::Heading { .. }) =>
                {
                    let crate::markdown::model::BlockKind::Heading { level } = &**inner else {
                        return None;
                    };
                    Some(OutlineItem {
                        level: *level,
                        title: crate::markdown::render::block_plain_text(block),
                        block_id: block.id,
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// 点击大纲项：激活标题块并把光标放到标题文字开头。
    pub(crate) fn reveal_heading(
        &mut self,
        block_id: crate::markdown::model::BlockId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (index, offset) = {
            let doc = self.markdown.borrow();
            let Some(index) = doc.block_index(block_id) else {
                return;
            };
            let Some(parts) = editable_parts(&doc.blocks[index]) else {
                return;
            };
            (index, parts.prefix.len())
        };
        self.activate_block(block_id, Some(offset), window, cx);
        self.list_state.scroll_to_reveal_item(index);
        // 延后聚焦：点击大纲行的 mouse-down 会把焦点抢回跟踪祖先，defer 覆盖它。
        if let Some(editor) = self.editor.clone() {
            let block = block_id;
            window.defer(cx, move |window, cx| {
                editor.update(cx, |state, cx| {
                    state.focus(window, cx);
                    let _ = block;
                });
            });
        }
        cx.notify();
    }

    /// 当前光标所在的标题（或其上方最近的标题；引用里的标题也算）。
    pub(crate) fn outline_current(&self) -> Option<crate::markdown::model::BlockId> {
        let index = self.active.as_ref().map(|active| active.index)?;
        let doc = self.markdown.borrow();
        (0..=index.min(doc.blocks.len().saturating_sub(1)))
            .rev()
            .find(|i| {
                matches!(
                    doc.blocks[*i].kind,
                    crate::markdown::model::BlockKind::Heading { .. }
                ) || matches!(
                    doc.blocks[*i].kind.innermost_kind(),
                    crate::markdown::model::BlockKind::Heading { .. }
                ) && matches!(
                    doc.blocks[*i].kind,
                    crate::markdown::model::BlockKind::Quote { .. }
                )
            })
            .map(|i| doc.blocks[i].id)
    }

    // ---- 字数统计 ----

    /// 所见即所得模式下的全文统计（按各块可见文字）。
    pub(crate) fn document_stats(&self) -> DocStats {
        let doc = self.markdown.borrow();
        let mut stats = DocStats::default();
        let mut first = true;
        for block in &doc.blocks {
            let plain = crate::markdown::render::block_plain_text(block);
            if !first {
                // 块间分隔换行计入含空格字符数与行数。
                stats.chars_with_space += 1;
                stats.lines += 1;
            }
            first = false;
            if matches!(block.kind, crate::markdown::model::BlockKind::Paragraph { .. }) {
                stats.paragraphs += 1;
            }
            stats.words += count_words(&plain);
            stats.chars_with_space += plain.chars().count();
            stats.chars_no_space += plain.chars().filter(|ch| !ch.is_whitespace()).count();
            stats.lines += plain.split('\n').count();
        }
        stats
    }

    // ---- 缩放联动 ----

    /// 编辑器缩放系数变化：清空渲染缓存并重新测量全部块高。
    pub(crate) fn on_editor_zoom_changed(&mut self, cx: &mut Context<Self>) {
        self.cache.borrow_mut().clear();
        let count = self.markdown.borrow().blocks.len();
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        if let Some(index) = self.active.as_ref().map(|active| active.index) {
            self.list_state.remeasure_items(index..index + 1);
        }
        cx.notify();
    }

    // ---- 专注模式 / 打字机模式 ----

    /// 同步专注模式开关；切换时从不透明度当前值向目标值做 150ms 过渡。
    pub(crate) fn set_focus_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.focus_mode == on {
            return;
        }
        let from = self.focus_dim_current();
        self.focus_mode = on;
        let to = self.focus_dim_target();
        self.focus_anim = if (from - to).abs() > f32::EPSILON {
            Some((Instant::now(), from))
        } else {
            None
        };
        cx.notify();
    }

    /// 目标不透明度：专注模式且有活动块时非活动块变暗，否则原样。
    fn focus_dim_target(&self) -> f32 {
        if self.focus_mode && self.active.is_some() {
            FOCUS_DIM_OPACITY
        } else {
            1.0
        }
    }

    /// 当前帧非活动块的不透明度（过渡中按时间插值）。
    fn focus_dim_current(&self) -> f32 {
        match self.focus_anim {
            Some((start, from)) => {
                let t = ((Instant::now() - start).as_secs_f32() / FOCUS_DIM_TRANSITION_SECS)
                    .clamp(0.0, 1.0);
                from + (self.focus_dim_target() - from) * t
            }
            None => self.focus_dim_target(),
        }
    }

    /// 同步打字机模式开关；开启时标记待重新居中（下一帧滚动）。
    pub(crate) fn set_typewriter_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.typewriter_mode == on {
            return;
        }
        self.typewriter_mode = on;
        self.typewriter_recenter_pending = true;
        cx.notify();
    }

    /// 渲染前检查：打字机模式下光标（或活动块）变化就把光标行滚到视口约 45% 高度。
    fn typewriter_tick(&mut self, cx: &mut Context<Self>) {
        if !self.typewriter_mode {
            return;
        }
        let Some(active) = &self.active else {
            self.typewriter_last_cursor = None;
            return;
        };
        let Some(editor) = &self.editor else {
            return;
        };
        let cursor = editor.read(cx).cursor();
        let key = (active.id, cursor);
        if !self.typewriter_recenter_pending && self.typewriter_last_cursor.as_ref() == Some(&key) {
            return;
        }
        self.typewriter_last_cursor = Some(key);
        self.typewriter_recenter_pending = false;
        self.typewriter_recenter(cx);
    }

    /// 把活动块里光标所在行滚到视口约 45% 高度处（夹在合法滚动范围内；
    /// 文档开头 / 结尾被边界拦下时行停在原位；软换行按逻辑行近似）。
    fn typewriter_recenter(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.active else {
            return;
        };
        let Some(editor) = &self.editor else {
            return;
        };
        if editor.read(cx).is_composing() {
            return;
        }
        let line = typewriter_cursor_line(&active.inline.plain, editor.read(cx).cursor());
        let line_px = match active.kind {
            BlockKind::Code { .. } | BlockKind::FrontMatter => MARKDOWN_CODE_LINE_HEIGHT_PX,
            BlockKind::Table => MARKDOWN_TABLE_LINE_HEIGHT,
            _ => MARKDOWN_PROSE_LINE_HEIGHT_PX,
        };
        self.typewriter_scroll_to_line(active.index, line as f32 * z(line_px), cx);
    }

    fn typewriter_scroll_to_line(
        &mut self,
        item_index: usize,
        y_in_item: f32,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::base::ScrollbarHandle as _;
        let viewport = self.list_state.viewport_bounds();
        let viewport_h = viewport.size.height.as_f32();
        if viewport_h <= 0.0 {
            return;
        }
        let Some(item_bounds) = self.list_state.bounds_for_item(item_index) else {
            // 刚激活的块当帧还没重新测量（活动块高度重算把它标回未测量）：
            // 先把它滚入视口，下一帧拿到实测边界后再精确居中。
            self.list_state.scroll_to_reveal_item(item_index);
            self.typewriter_recenter_pending = true;
            cx.notify();
            return;
        };
        let offset = self.list_state.offset();
        let scroll_top = -offset.y.as_f32();
        // 目标：光标行落在视口约 45% 高度处。窗口坐标差 = 内容坐标差（同一帧布局）。
        let desired_item_top =
            viewport.top().as_f32() + viewport_h * TYPEWRITER_RATIO - y_in_item;
        let delta = item_bounds.top().as_f32() - desired_item_top;
        let max_y = (self.list_state.content_size().height.as_f32() - viewport_h).max(0.0);
        let delta = if delta > 0.0 {
            delta.min((max_y - scroll_top).max(0.0))
        } else {
            delta.max(-scroll_top)
        };
        // 与当前位置差异极小时不滚，避免抖动与滚动事件循环。
        if delta.abs() < 2.0 {
            return;
        }
        // 把滚动差换算成列表锚点：高度用实测缓存，未实测的块用列表同一提示值，
        // 与列表自身的 y→锚点换算保持一致。
        let hint = px(LIST_HEIGHT_HINT_PX).as_f32();
        let height_of = |ix: usize, heights: &HashMap<usize, f32>| -> f32 {
            heights.get(&ix).copied().unwrap_or(hint)
        };
        let mut anchor_ix = self.list_state.logical_scroll_top().item_ix;
        let mut within = self.list_state.logical_scroll_top().offset_in_item.as_f32() + delta;
        let heights = self.item_heights.borrow();
        while within < 0.0 && anchor_ix > 0 {
            anchor_ix -= 1;
            within += height_of(anchor_ix, &heights);
        }
        let block_count = self.markdown.borrow().blocks.len();
        while within >= height_of(anchor_ix, &heights) && anchor_ix + 1 < block_count {
            within -= height_of(anchor_ix, &heights);
            anchor_ix += 1;
        }
        drop(heights);
        let within = within.clamp(0.0, hint);
        self.list_state
            .scroll_to(gpui_kit::ListOffset { item_ix: anchor_ix, offset_in_item: px(within) });
        cx.notify();
    }

    // ---- 查找匹配支持 ----

    /// 在每个块的可见文字里查找子串，返回 `(块 id, 块下标, 块内字节范围)`。
    pub(crate) fn find_matches_for(
        &self,
        query: &str,
        case_sensitive: bool,
    ) -> Vec<(BlockId, usize, Range<usize>)> {
        if query.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let doc = self.markdown.borrow();
        for (index, block) in doc.blocks.iter().enumerate() {
            let text = Self::block_search_text(block);
            for range in find_substring_ranges(&text, query, case_sensitive) {
                out.push((block.id, index, range));
            }
        }
        out
    }

    /// 跨文件搜索定位：在可见文字里找文件行 `line` 上的第 `occurrence` 处匹配并选中。
    /// 文档与磁盘有出入（未保存修改）时按行文本就近匹配；仍找不到就选最近行上的匹配。
    /// 命中的块/格定位与选中复用 `reveal_find_match` 的链路。
    pub(crate) fn reveal_line_match(
        &mut self,
        line: usize,
        occurrence: usize,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if text.is_empty() {
            return false;
        }
        let Some(matcher) = crate::search::Matcher::compile(
            text,
            crate::search::SearchOptions::default(),
        )
        .ok()
        .flatten() else {
            return false;
        };
        // (块 id, 拼接/可见文本中的字节范围, 估算的文件行号, 出现序)。
        enum Candidate {
            Table(BlockId, Range<usize>, usize, usize),
            Plain(BlockId, Range<usize>, usize, usize),
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        {
            let doc = self.markdown.borrow();
            let source = doc.to_text();
            let line_starts: Vec<usize> = std::iter::once(0)
                .chain(
                    source
                        .char_indices()
                        .filter(|(_, ch)| *ch == '\n')
                        .map(|(index, _)| index + 1),
                )
                .collect();
            let line_of = |offset: usize| -> usize {
                line_starts
                    .binary_search(&offset.min(source.len()))
                    .unwrap_or_else(|next| next.saturating_sub(1))
            };
            let mut per_line: HashMap<usize, usize> = HashMap::new();
            for block in &doc.blocks {
                let Some(span) = doc.block_span(block.id) else {
                    continue;
                };
                let block_line = line_of(span.start);
                if matches!(block.kind, BlockKind::Table) {
                    let Some(table) = Table::parse(&block.source) else {
                        continue;
                    };
                    // 与 block_search_text 相同的拼接顺序，记录每格起点以映射行号。
                    let mut concat = String::new();
                    let mut cell_starts: Vec<(usize, usize)> = Vec::new();
                    for (row, col, _) in table.cells_iter() {
                        if !concat.is_empty() {
                            concat.push('\n');
                        }
                        cell_starts.push((concat.len(), row));
                        concat.push_str(&InlineDoc::parse(table.cell(row, col), None).plain);
                    }
                    for range in matcher.find_all(&concat) {
                        let row = cell_starts
                            .iter()
                            .rev()
                            .find(|(start, _)| *start <= range.start)
                            .map(|(_, row)| *row)
                            .unwrap_or(0);
                        // 表格行号：表头在第 0 行，第 1 行是分隔行，数据行整体后移一行。
                        let file_line = block_line + row + usize::from(row > 0);
                        let seen = per_line.entry(file_line).or_insert(0);
                        candidates.push(Candidate::Table(
                            block.id,
                            range,
                            file_line,
                            *seen,
                        ));
                        *seen += 1;
                    }
                    continue;
                }
                let Some(parts) = editable_parts(block) else {
                    continue;
                };
                let prose = is_prose_kind(&block.kind);
                let collapsed = if prose {
                    InlineDoc::parse(&parts.content, None)
                } else {
                    literal_doc(&parts.content)
                };
                for range in matcher.find_all(&collapsed.plain) {
                    let content_off = if prose {
                        cursor_source_offset(&collapsed, range.start.min(collapsed.plain.len()))
                    } else {
                        range.start
                    };
                    let src_off = content_to_source_offset(block, content_off);
                    let file_line = line_of(span.start + src_off);
                    let seen = per_line.entry(file_line).or_insert(0);
                    candidates.push(Candidate::Plain(block.id, range, file_line, *seen));
                    *seen += 1;
                }
            }
        }
        // 目标：行号相同且为该行第 occurrence 处；否则按行距、出现序差就近。
        let best = candidates
            .iter()
            .enumerate()
            .min_by_key(|(_, candidate)| {
                let (file_line, seen) = match candidate {
                    Candidate::Table(_, _, line, seen) => (*line, *seen),
                    Candidate::Plain(_, _, line, seen) => (*line, *seen),
                };
                (
                    (file_line as isize - line as isize).abs(),
                    (seen as isize - occurrence as isize).abs(),
                )
            })
            .map(|(index, _)| index);
        let Some(index) = best else {
            return false;
        };
        let (block_id, range) = match &candidates[index] {
            Candidate::Table(id, range, ..) | Candidate::Plain(id, range, ..) => (*id, range.clone()),
        };
        // 校验文本取自当前缓冲，保证 reveal_find_match 的陈旧检查通过。
        let expected = {
            let doc = self.markdown.borrow();
            match doc.blocks.iter().find(|block| block.id == block_id) {
                Some(block) => Self::block_search_text(block)[range.clone()].to_string(),
                None => return false,
            }
        };
        self.reveal_find_match(block_id, range, &expected, window, cx)
    }

    /// 选中并滚动到查找匹配（激活所在块，收起展开的链接）。
    /// 表格块：先定位匹配所在格，激活该格并选中格内范围。
    /// `query` 用于校验范围处的文本仍是查找词：文档在重算前又改动时
    /// （如连续输入后的重算间隙）范围可能陈旧，直接拒绝，避免替换写错位置。
    pub(crate) fn reveal_find_match(
        &mut self,
        block_id: BlockId,
        range: Range<usize>,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let same_text = |hay: &str| {
            range.end <= hay.len()
                && hay.is_char_boundary(range.start)
                && hay.is_char_boundary(range.end)
                && (hay[range.clone()] == *query
                    || hay[range.clone()].to_lowercase() == query.to_lowercase())
        };
        let table_locate = {
            let doc = self.markdown.borrow();
            let Some(block) = doc.blocks.iter().find(|block| block.id == block_id) else {
                return false;
            };
            if !matches!(block.kind, BlockKind::Table) {
                None
            } else {
                let Some(table) = Table::parse(&block.source) else {
                    return false;
                };
                // 与查找统计同一套拼接文本，先验证范围处仍是查找词。
                let mut concatenated = String::new();
                for (row, col, _) in table.cells_iter() {
                    if row > 0 || col > 0 {
                        concatenated.push('\n');
                    }
                    concatenated.push_str(&InlineDoc::parse(table.cell(row, col), None).plain);
                }
                if !same_text(&concatenated) {
                    return false;
                }
                let mut target = None;
                let mut offset = 0usize;
                for (row, col, _) in table.cells_iter() {
                    let len = InlineDoc::parse(table.cell(row, col), None).plain.len();
                    let end = offset + len;
                    // 匹配必须完整落在单个格内。跨格说明范围与当前表格不一致，拒绝。
                    if range.start >= offset && range.start < end {
                        if range.end > end {
                            return false;
                        }
                        let lo = range.start - offset;
                        let hi = (range.end - offset).clamp(lo, len);
                        target = Some((row, col, lo, hi));
                        break;
                    }
                    offset = end + 1;
                }
                let Some((row, col, lo, hi)) = target else {
                    return false;
                };
                Some((row, col, lo, hi))
            }
        };
        if let Some((row, col, lo, hi)) = table_locate {
            self.activate_table_cell(block_id, row, col, lo, window, cx);
            let Some(editor) = self.editor.clone() else {
                return false;
            };
            self.syncing_editor = true;
            editor.update(cx, |state, cx| {
                state.set_selected_range(lo..hi, cx);
            });
            self.syncing_editor = false;
            self.last_selection = Some(lo..hi);
            self.pending_style.clear();
            self.typing = None;
            self.refresh_find_highlight_spans();
            self.list_state.scroll_to_reveal_item(
                self.active.as_ref().map(|active| active.index).unwrap_or(0),
            );
            cx.notify();
            return true;
        }
        if self.active.as_ref().map(|active| active.id) != Some(block_id) {
            self.activate_block_at_plain(block_id, range.end, window, cx);
        }
        let Some(active) = self.active.clone() else {
            return false;
        };
        if active.id != block_id {
            return false;
        }
        let Some(block) = self
            .markdown
            .borrow()
            .blocks
            .iter()
            .find(|block| block.id == block_id)
            .cloned()
        else {
            return false;
        };
        let Some(parts) = editable_parts(&block) else {
            return false;
        };
        let prose = is_prose_kind(&block.kind);
        let collapsed = if prose {
            InlineDoc::parse(&parts.content, None)
        } else {
            literal_doc(&parts.content)
        };
        // 范围处不再是查找词说明匹配已陈旧（文档刚被改动），拒绝定位。
        if !same_text(&collapsed.plain) {
            return false;
        }
        let start = floor_boundary(&collapsed.plain, range.start.min(collapsed.plain.len()));
        let end = floor_boundary(&collapsed.plain, range.end.min(collapsed.plain.len()));
        let range = start.min(end)..start.max(end);
        let editor = self.ensure_editor(window, cx);
        let needs_reset =
            active.inline.plain != collapsed.plain || active.expanded.is_some() || !active.prose;
        if needs_reset {
            self.syncing_editor = true;
            editor.update(cx, |state, cx| {
                state.set_soft_wrap(true, window, cx);
                state.set_value(collapsed.plain.clone(), window, cx);
                state.set_selected_range(range.clone(), cx);
                state.set_scroll_offset(point(px(0.), px(0.)), cx);
            });
            self.syncing_editor = false;
            if let Some(a) = self.active.as_mut() {
                a.inline = collapsed.clone();
                a.expanded = None;
                a.last_content = collapsed.plain.clone();
            }
            self.pending_sync = None;
            self.update_highlight_spec(active.kind.clone(), collapsed.clone(), cx);
        } else {
            self.syncing_editor = true;
            editor.update(cx, |state, cx| {
                state.set_selected_range(range.clone(), cx);
            });
            self.syncing_editor = false;
        }
        self.last_selection = Some(range.clone());
        self.pending_style.clear();
        self.typing = None;
        let content_off = cursor_source_offset(&collapsed, range.end);
        self.last_cursor_src = Some((block_id, content_to_source_offset(&block, content_off)));
        self.list_state.scroll_to_reveal_item(active.index);
        cx.notify();
        true
    }

    /// 全部替换（所见即所得）：原地把所有匹配替换为 `replacement`，整批一次撤销。
    pub(crate) fn replace_all_visible(
        &mut self,
        matches: &[(BlockId, Range<usize>)],
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches.is_empty() {
            return false;
        }
        let cursor_src = self.current_cursor_src(cx).map(|(_, off)| off).unwrap_or(0);
        let mut by_block: Vec<(BlockId, Vec<Range<usize>>)> = Vec::new();
        for (id, range) in matches {
            if let Some(entry) = by_block.iter_mut().find(|(entry_id, _)| entry_id == id) {
                entry.1.push(range.clone());
            } else {
                by_block.push((*id, vec![range.clone()]));
            }
        }
        let doc = self.markdown.borrow().clone();
        let old_text = doc.to_text();
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        for (block_id, mut ranges) in by_block {
            let Some(index) = doc.block_index(block_id) else {
                continue;
            };
            let block = &doc.blocks[index];
            let Some(span) = doc.block_span(block_id) else {
                continue;
            };
            // 表格块：按格定位匹配（拼接文本坐标），逐格替换后重写表格源码。
            if let BlockKind::Table = block.kind {
                let Some(mut table) = Table::parse(&block.source) else {
                    continue;
                };
                ranges.sort_by_key(|range| std::cmp::Reverse(range.start));
                let mut offset = 0usize;
                let cells: Vec<(usize, usize)> = table
                    .cells_iter()
                    .map(|(row, col, _)| (row, col))
                    .collect();
                for (row, col) in cells {
                    let cell_plain = InlineDoc::parse(table.cell(row, col), None);
                    let len = cell_plain.plain.len();
                    let cell_ranges: Vec<Range<usize>> = ranges
                        .iter()
                        .filter_map(|range| {
                            let lo = range.start.max(offset);
                            let hi = range.end.min(offset + len);
                            (hi > lo).then(|| lo - offset..hi - offset)
                        })
                        .collect();
                    let mut doc_cell = cell_plain;
                    // cell_ranges 继承整体降序：从后往前替换，前面的偏移保持有效。
                    for local in cell_ranges {
                        let new_content = apply_plain_edit(
                            &doc_cell,
                            &PlainEdit {
                                range: local,
                                text: replacement.to_string(),
                            },
                        );
                        doc_cell = InlineDoc::parse(&new_content, None);
                    }
                    table.set_cell(row, col, doc_cell.source);
                    offset += len + 1;
                }
                let new_source = table.to_source();
                if let Some(last) = replacements.iter_mut().find(|(r, _)| r.start == span.start) {
                    last.1 = new_source;
                } else {
                    replacements.push((span.clone(), new_source));
                }
                continue;
            }
            let Some(parts) = editable_parts(block) else {
                continue;
            };
            let prose = is_prose_kind(&block.kind);
            let mut content_doc = if prose {
                InlineDoc::parse(&parts.content, None)
            } else {
                literal_doc(&parts.content)
            };
            ranges.sort_by_key(|range| std::cmp::Reverse(range.start));
            for range in ranges {
                let start = floor_boundary(&content_doc.plain, range.start.min(content_doc.plain.len()));
                let end = floor_boundary(&content_doc.plain, range.end.min(content_doc.plain.len()));
                if start >= end {
                    continue;
                }
                let new_content = apply_plain_edit(
                    &content_doc,
                    &PlainEdit {
                        range: start..end,
                        text: replacement.to_string(),
                    },
                );
                content_doc = if prose {
                    InlineDoc::parse(&new_content, None)
                } else {
                    literal_doc(&new_content)
                };
                let new_source = apply_edit(
                    &block.kind,
                    &Editable {
                        prefix: parts.prefix.clone(),
                        content: new_content,
                        suffix: parts.suffix.clone(),
                    },
                );
                // 每个块只保留最终源码，这里用累计替换列表覆盖同一块的前一次。
                if let Some(last) = replacements.iter_mut().find(|(r, _)| r.start == span.start) {
                    last.1 = new_source;
                } else {
                    replacements.push((span.clone(), new_source));
                }
            }
        }
        if replacements.is_empty() {
            return false;
        }
        // 保留每个块当前的处理结果：上面按 range 逐个重建后需要整体应用一次。
        // 重新按块一次性计算，避免累计替换列表与中间源码不一致。
        replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        let mut new_text = old_text.clone();
        for (span, new_source) in &replacements {
            new_text.replace_range(span.clone(), new_source);
        }
        let old_plain_active = self.active.as_ref().map(|active| {
            (active.id, self.active_editor_content(cx), active.cell)
        });
        self.push_undo_snapshot(cursor_src);
        let mut new_doc = MarkdownText::parse(&new_text);
        *self.list_depths.borrow_mut() = compute_list_depths(&new_doc.blocks);
        self.word_count = word_count_of(&new_doc.blocks);
        let count = new_doc.blocks.len();
        self.document_len.set(new_text.len());
        *self.markdown.borrow_mut() = new_doc.clone();
        self.composition_text = None;
        self.typing = None;
        self.pending_style.clear();
        self.pending_sync = None;
        self.active = None;
        self.list_state
            .reset_with_uniform_height(count, px(LIST_HEIGHT_HINT_PX));
        let active_restore = old_plain_active.and_then(|(active_id, old_value, old_cell)| {
            let index = self.markdown.borrow().block_index(active_id)?;
            Some((index, old_value, old_cell))
        });
        if let Some((index, old_value, old_cell)) = active_restore {
            let block = self.markdown.borrow().blocks[index].clone();
            if let Some(parts) = editable_parts(&block) {
                let prose = is_prose_kind(&block.kind);
                // 表格活动格按原格恢复，编辑框只装该格可见文字，绝不让整块源码进来。
                let (cell, inline) = if matches!(block.kind, BlockKind::Table) {
                    let table = Table::parse(&block.source);
                    let target = old_cell
                        .filter(|&(row, col)| {
                            table.as_ref().is_some_and(|t| {
                                row < t.row_count() && col < t.col_count()
                            })
                        })
                        .or(Some((0, 0)));
                    match table.zip(target) {
                        Some((t, (row, col))) => {
                            (Some((row, col)), InlineDoc::parse(&t.cell(row, col), None))
                        }
                        // 表格解析失败（几乎不可能）：放弃恢复活动块，保持替换结果。
                        None => (None, literal_doc(&parts.content)),
                    }
                } else {
                    (
                        None,
                        if prose {
                            InlineDoc::parse(&parts.content, None)
                        } else {
                            literal_doc(&parts.content)
                        },
                    )
                };
                let old_cursor = self
                    .editor
                    .as_ref()
                    .map(|editor| editor.read(cx).cursor())
                    .unwrap_or(0)
                    .min(old_value.len());
                let cursor = map_plain_offset(&old_value, &inline.plain, old_cursor)
                    .min(inline.plain.len());
                let editor = self.ensure_editor(window, cx);
                let soft_wrap = kind_wraps(&block.kind) || cell.is_some();
                self.syncing_editor = true;
                editor.update(cx, |state, cx| {
                    state.set_soft_wrap(soft_wrap, window, cx);
                    state.set_value(inline.plain.clone(), window, cx);
                    state.set_selected_range(cursor..cursor, cx);
                    state.set_scroll_offset(point(px(0.), px(0.)), cx);
                });
                self.syncing_editor = false;
                let content_off = cursor_source_offset(&inline, cursor);
                self.active = Some(ActiveBlock {
                    id: block.id,
                    index,
                    kind: block.kind.clone(),
                    prefix: parts.prefix.clone(),
                    suffix: parts.suffix.clone(),
                    height: 0.0,
                    inline: inline.clone(),
                    expanded: None,
                    prose,
                    cell,
                    last_content: inline.plain.clone(),
                });
                self.update_highlight_spec(block.kind.clone(), inline, cx);
                self.last_selection = Some(cursor..cursor);
                self.last_cursor_src = if cell.is_some() {
                    Some((block.id, 0))
                } else {
                    Some((block.id, content_to_source_offset(&block, content_off)))
                };
                self.list_state.remeasure_items(index..index + 1);
            }
        }
        let _ = &mut new_doc;
        self.emit_changed(cx);
        cx.notify();
        true
    }

    /// 用编辑器当前选区直接替换为 `text`（走普通 Change 流水线）。
    pub(crate) fn replace_current_selection(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.editor.clone() else {
            return false;
        };
        editor.update(cx, |state, cx| {
            state.replace_text_in_range(None, text, window, cx);
        });
        // Change 事件是排队的：随后的重算/重新 reveal（needs_reset 路径）会按模型
        // set_value 重置编辑框，让这次替换在事件投递前被冲掉（曾导致表格单元格、
        // Front Matter 等处“替换当前”不落格）。这里立即驱动一次写回流水线；
        // 稍后到达的 Change 事件会因 new_value == last_content 而自然跳过。
        self.on_block_content_changed(&editor, cx);
        true
    }

    // ---- 渲染辅助 ----

    fn active_render_snapshot(&self) -> Option<(BlockId, Entity<EditorState>, f32, Option<(usize, usize)>)> {
        let active = self.active.as_ref()?;
        let editor = self.editor.as_ref()?;
        Some((active.id, editor.clone(), active.height, active.cell))
    }
}

fn apply_editor_style(editor: &Entity<EditorState>, cx: &mut App) {
    let palette = theme::palette(cx);
    let highlight_styles = cx.theme().highlight_theme.clone();
    editor.update(cx, |state, _| {
        state.set_editor_style(InputEditorStyle {
            foreground: palette.fg,
            muted_foreground: palette.fg_muted,
            background: palette.surface,
            border: palette.border,
            selection: palette.selection_bg,
            caret: palette.accent,
            diagnostics: Default::default(),
            highlight_styles,
            editor_invisible: None,
            editor_active_line: None,
            editor_gutter_background: None,
            fold_icon_renderer: None,
        });
    });
}

fn kind_wraps(kind: &BlockKind) -> bool {
    // 表格活动格的编辑器按格宽软换行（Typora 式），代码/公式/图片/HTML/FrontMatter 仍为源码不换行。
    // 引用子块跟随内层类别（引用里的代码块不换行）。
    !matches!(
        kind.innermost_kind(),
        BlockKind::Code { .. }
            | BlockKind::Math
            | BlockKind::Image { .. }
            | BlockKind::Raw
            | BlockKind::FrontMatter
    )
}

fn word_count_of(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| count_words(&render::block_plain_text(block)))
        .sum()
}

fn block_word_count(block: &Block) -> usize {
    count_words(&render::block_plain_text(block))
}

fn compute_list_depths(blocks: &[Block]) -> Vec<Option<usize>> {
    let mut levels: Vec<usize> = Vec::new();
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let BlockKind::ListItem { indent, .. } = &block.kind {
            while levels.last().is_some_and(|top| *indent < *top) {
                levels.pop();
            }
            let depth = match levels.last() {
                Some(top) if *top == *indent => levels.len() - 1,
                _ => {
                    levels.push(*indent);
                    levels.len() - 1
                }
            };
            out.push(Some(depth));
        } else {
            levels.clear();
            out.push(None);
        }
    }
    out
}

fn line_column_at(doc: &MarkdownText, full_offset: usize) -> (usize, usize) {
    let mut remaining = full_offset;
    let mut line = 1usize;
    let mut column = 1usize;
    let mut feed = |text: &str, remaining: &mut usize| {
        for ch in text.chars() {
            if *remaining == 0 {
                return false;
            }
            let len = ch.len_utf8();
            if len > *remaining {
                return false;
            }
            *remaining -= len;
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        true
    };
    for block in &doc.blocks {
        if !feed(&block.gap, &mut remaining) || !feed(&block.source, &mut remaining) {
            return (line, column);
        }
    }
    feed(&doc.trailing, &mut remaining);
    (line, column)
}

fn is_structural_source(source: &str) -> bool {
    let parsed = MarkdownText::parse(source);
    parsed.blocks.len() != 1
        || parsed.blocks.first().map(|block| block.source.as_str()) != Some(source)
}

fn locate_block_at(doc: &MarkdownText, offset: usize) -> Option<(usize, BlockId)> {
    let mut pos = 0usize;
    for (index, block) in doc.blocks.iter().enumerate() {
        let start = pos + block.gap.len();
        let end = start + block.source.len();
        if offset >= start && offset <= end {
            return Some((index, block.id));
        }
        pos = end;
    }
    None
}

fn prev_editable(doc: &MarkdownText, index: usize) -> Option<(usize, Block)> {
    (0..index)
        .rev()
        .find_map(|candidate| {
            let block = &doc.blocks[candidate];
            editable_parts(block).map(|_| (candidate, block.clone()))
        })
}

fn next_editable(doc: &MarkdownText, index: usize) -> Option<(usize, Block)> {
    (index + 1..doc.blocks.len()).find_map(|candidate| {
        let block = &doc.blocks[candidate];
        editable_parts(block).map(|_| (candidate, block.clone()))
    })
}

/// 段内文字是否属于“隐藏标记、按可见文字编辑”的正文类块。
/// 引用子块跟随内层类别（引用里的代码块按源码字面编辑）。
fn is_prose_kind(kind: &BlockKind) -> bool {
    match kind {
        BlockKind::Quote { inner, .. } => is_prose_kind(inner),
        _ => matches!(
            kind,
            BlockKind::Paragraph { .. }
                | BlockKind::Heading { .. }
                | BlockKind::ListItem { .. }
                | BlockKind::Blockquote
        ),
    }
}

/// 非正文块（代码/表格/图片/HTML）用字面量模型：plain 就是编辑器文本。
fn literal_doc(text: &str) -> InlineDoc {
    InlineDoc {
        source: text.to_string(),
        segments: if text.is_empty() {
            Vec::new()
        } else {
            vec![Segment::Text {
                text: text.to_string(),
                style: Style::default(),
                src: 0..text.len(),
                atomic: false,
            }]
        },
        plain: text.to_string(),
        expanded: None,
    }
}

/// 纯文本子串查找（按字符做大小写折叠，返回原文字节范围）。
pub(crate) fn find_substring_ranges(haystack: &str, needle: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let fold = |text: &str| -> Vec<(char, usize, usize)> {
        let mut out = Vec::new();
        for (start, ch) in text.char_indices() {
            let end = start + ch.len_utf8();
            if case_sensitive {
                out.push((ch, start, end));
            } else {
                for lower in ch.to_lowercase() {
                    out.push((lower, start, end));
                }
            }
        }
        out
    };
    let hay = fold(haystack);
    let needle_chars: Vec<char> = if case_sensitive {
        needle.chars().collect()
    } else {
        needle.chars().flat_map(|ch| ch.to_lowercase()).collect()
    };
    if needle_chars.is_empty() || hay.len() < needle_chars.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut index = 0usize;
    while index + needle_chars.len() <= hay.len() {
        let matched = (0..needle_chars.len()).all(|offset| hay[index + offset].0 == needle_chars[offset]);
        if matched {
            let start = hay[index].1;
            let end = hay[index + needle_chars.len() - 1].2;
            if haystack.is_char_boundary(start) && haystack.is_char_boundary(end) {
                out.push(start..end);
            }
            // 不重叠：跳过一个字符重新从该匹配起点后的下一个字符开始
            index += 1;
        } else {
            index += 1;
        }
    }
    out
}

fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 同一逻辑文本改动前后（例如标记被折叠/隐藏）的偏移映射：比较公共前后缀，
/// 落在被替换区间内时吸附到改动点。
fn map_plain_offset(from: &str, to: &str, offset: usize) -> usize {
    let from_bytes = from.as_bytes();
    let to_bytes = to.as_bytes();
    let max = from.len().min(to.len());
    let mut prefix = 0usize;
    while prefix < max && from_bytes[prefix] == to_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!from.is_char_boundary(prefix) || !to.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = max - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix
        && from_bytes[from.len() - 1 - suffix] == to_bytes[to.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!from.is_char_boundary(from.len() - suffix)
            || !to.is_char_boundary(to.len() - suffix))
    {
        suffix -= 1;
    }
    let offset = floor_boundary(from, offset).min(from.len());
    let from_changed_end = from.len() - suffix;
    let to_changed_end = to.len() - suffix;
    if offset <= prefix {
        offset
    } else if offset >= from_changed_end {
        (to_changed_end + (offset - from_changed_end)).min(to.len())
    } else {
        prefix.min(to_changed_end)
    }
}

fn map_range_plain(from: &str, to: &str, range: &Range<usize>) -> Range<usize> {
    let start = map_plain_offset(from, to, range.start);
    let end = map_plain_offset(from, to, range.end);
    if start <= end { start..end } else { end..start }
}

fn open_marker_len(image: bool) -> usize {
    if image { 2 } else { 1 }
}

/// 同一源码在展开/收起链接前后（或切换展开目标）的偏移映射。
fn map_offset_between_docs(
    old: &InlineDoc,
    new: &InlineDoc,
    old_expanded: Option<usize>,
    new_expanded: Option<usize>,
    offset: usize,
) -> usize {
    let offset = offset.min(old.plain.len());
    if old.plain == new.plain {
        return offset.min(new.plain.len());
    }
    if old.source != new.source {
        return map_plain_offset(&old.plain, &new.plain, offset);
    }
    match (old_expanded, new_expanded) {
        (None, Some(k)) => {
            let Some(span) = old.links().into_iter().find(|span| span.index == k) else {
                return map_plain_offset(&old.plain, &new.plain, offset);
            };
            let open = open_marker_len(span.image);
            let added = new.plain.len().saturating_sub(old.plain.len());
            if offset < span.range.start {
                offset.min(new.plain.len())
            } else if offset <= span.range.end {
                (offset + open).min(new.plain.len())
            } else {
                (offset + added).min(new.plain.len())
            }
        }
        (Some(k), None) => {
            let Some(span) = old.links().into_iter().find(|span| span.index == k) else {
                return map_plain_offset(&old.plain, &new.plain, offset);
            };
            let open = open_marker_len(span.image);
            let removed = old.plain.len().saturating_sub(new.plain.len());
            let close = removed.saturating_sub(open);
            let label_start = span.range.start + open;
            let label_end = span.range.end.saturating_sub(close);
            let new_label_end = label_end.saturating_sub(open);
            if offset < span.range.start {
                offset.min(new.plain.len())
            } else if offset < label_start {
                span.range.start.min(new.plain.len())
            } else if offset <= label_end {
                (offset - open).min(new.plain.len())
            } else if offset < span.range.end {
                new_label_end.min(new.plain.len())
            } else {
                offset.saturating_sub(removed).min(new.plain.len())
            }
        }
        (Some(old_k), Some(new_k)) if old_k != new_k => {
            let mid = InlineDoc::parse(&old.source, None);
            let mid_off = map_offset_between_docs(old, &mid, Some(old_k), None, offset);
            map_offset_between_docs(&mid, new, None, Some(new_k), mid_off)
        }
        _ => map_plain_offset(&old.plain, &new.plain, offset),
    }
}

fn map_range_between_docs(
    old: &InlineDoc,
    new: &InlineDoc,
    old_expanded: Option<usize>,
    new_expanded: Option<usize>,
    range: &Range<usize>,
) -> Range<usize> {
    let start = map_offset_between_docs(old, new, old_expanded, new_expanded, range.start);
    let end = map_offset_between_docs(old, new, old_expanded, new_expanded, range.end);
    if start <= end { start..end } else { end..start }
}

/// 可见文字偏移换算为内容源码偏移；位于隐藏标记边界时取标记之后（光标在样式外）。
fn cursor_source_offset(doc: &InlineDoc, plain_offset: usize) -> usize {
    if doc.plain.is_empty() {
        return 0;
    }
    let plain = floor_boundary(&doc.plain, plain_offset).min(doc.plain.len());
    if plain == 0 {
        return doc.plain_to_source(0).start.min(doc.source.len());
    }
    let range = doc.plain_to_source(plain);
    if range.start == range.end {
        range.start.min(doc.source.len())
    } else {
        range.end.min(doc.source.len())
    }
}

/// 选区覆盖的可见文字是否全部具有该样式。
fn range_has_toggle(doc: &InlineDoc, range: Range<usize>, toggle: StyleToggle) -> bool {
    let mut plain = 0usize;
    let mut any = false;
    for segment in &doc.segments {
        let Segment::Text { text, style, .. } = segment else {
            continue;
        };
        let end = plain + text.len();
        if end > range.start && plain < range.end {
            let has = match toggle {
                StyleToggle::Bold => style.bold,
                StyleToggle::ToggleItalic => style.italic,
                StyleToggle::Strike => style.strike,
                StyleToggle::Code => style.code,
                StyleToggle::Highlight => style.highlight,
            };
            if !has {
                return false;
            }
            any = true;
        }
        plain = end;
    }
    any
}

/// 活动块内文本相对内容列左缘的排版参数。
struct BlockTextMetrics {
    origin_x: f32,
    font_size: f32,
    weight: f32,
    line_height: f32,
    wrap_width: Option<f32>,
}

fn block_text_metrics(
    kind: &BlockKind,
    _block_index: usize,
    depth: Option<usize>,
    column_width: f32,
    palette: &'static Palette,
    _window: &Window,
) -> BlockTextMetrics {
    let column_width = column_width.max(1.0);
    match kind {
        BlockKind::Heading { level } => {
            let style = heading_style(*level, palette);
            BlockTextMetrics {
                origin_x: 0.0,
                font_size: style.font_size,
                weight: style.font_weight,
                line_height: style.line_height,
                wrap_width: Some(column_width),
            }
        }
        BlockKind::ListItem { .. } => {
            let depth = depth.unwrap_or(0);
            let x = depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                + z(MARKDOWN_LIST_MARKER_COLUMN)
                + z(MARKDOWN_LIST_MARKER_GAP);
            BlockTextMetrics {
                origin_x: x,
                font_size: z(MARKDOWN_PROSE_FONT_SIZE),
                weight: FONT_WEIGHT_REGULAR,
                line_height: z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                wrap_width: Some((column_width - x).max(1.0)),
            }
        }
        BlockKind::Blockquote => {
            let x = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
            BlockTextMetrics {
                origin_x: x,
                font_size: z(MARKDOWN_PROSE_FONT_SIZE),
                weight: FONT_WEIGHT_REGULAR,
                line_height: z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                wrap_width: Some((column_width - x).max(1.0)),
            }
        }
        BlockKind::Quote { inner, .. } => {
            // 每层引用多一条竖条与一级缩进；文字度量按剥引用后的内层类别。
            let per_level = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
            let levels = kind.quote_levels() as f32 * per_level;
            let inner_metrics = block_text_metrics(
                inner,
                _block_index,
                depth,
                (column_width - levels).max(1.0),
                palette,
                _window,
            );
            BlockTextMetrics {
                origin_x: levels + inner_metrics.origin_x,
                ..inner_metrics
            }
        }
        BlockKind::Code { .. }
        | BlockKind::Math
        | BlockKind::Table
        | BlockKind::Image { .. }
        | BlockKind::Raw
        | BlockKind::FrontMatter => BlockTextMetrics {
            origin_x: z(MARKDOWN_CODE_PADDING_X),
            font_size: z(MARKDOWN_CODE_FONT_SIZE),
            weight: FONT_WEIGHT_REGULAR,
            line_height: z(MARKDOWN_CODE_LINE_HEIGHT_PX),
            wrap_width: None,
        },
        BlockKind::Paragraph { .. } | BlockKind::Rule => BlockTextMetrics {
            origin_x: 0.0,
            font_size: z(MARKDOWN_PROSE_FONT_SIZE),
            weight: FONT_WEIGHT_REGULAR,
            line_height: z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
            wrap_width: Some(column_width),
        },
    }
}

/// 组词/带标记临时文本的度量 run（按源码解析弱化标记，字体统一 UI）。
fn source_measurement_runs(
    kind: &BlockKind,
    content: &str,
    weight: f32,
    palette: &'static Palette,
) -> Vec<TextRun> {
    let len = content.len();
    if len == 0 {
        return Vec::new();
    }
    let base_font = |weight: f32, style: FontStyle| Font {
        family: if is_prose_kind(kind) {
            FONT_FAMILY_UI.into()
        } else {
            crate::shell::mono_family().into()
        },
        features: Default::default(),
        fallbacks: None,
        weight: FontWeight(weight),
        style,
    };
    let make = |len: usize, weight: f32, style: FontStyle| TextRun {
        len,
        font: base_font(weight, style),
        color: palette.prose,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if !is_prose_kind(kind) {
        return vec![make(len, weight, FontStyle::Normal)];
    }
    let inline = parse_inline(content);
    let mut runs = Vec::new();
    let mut cursor = 0usize;
    let mut items: Vec<&crate::markdown::inline::InlineRun> = inline.runs.iter().collect();
    items.sort_by_key(|run| run.range.start);
    for run in items {
        let start = run.range.start.min(len);
        let end = run.range.end.min(len);
        if end <= cursor || start >= end {
            continue;
        }
        let start = start.max(cursor);
        if start > cursor {
            runs.push(make(start - cursor, weight, FontStyle::Normal));
            cursor = start;
        }
        let end = end.max(start);
        if end > start {
            let run_weight = if run.style.bold {
                weight.max(FONT_WEIGHT_BOLD)
            } else {
                weight
            };
            let style = if run.style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            };
            runs.push(make(end - start, run_weight, style));
            cursor = end;
        }
    }
    if cursor < len {
        runs.push(make(len - cursor, weight, FontStyle::Normal));
    }
    runs
}

/// 活动块编辑器的度量 run：与编辑器高亮一致（单一字体族 + 字重/斜体/底色）。
fn editor_style_runs(
    kind: &BlockKind,
    inline: &InlineDoc,
    content: &str,
    weight: f32,
    palette: &'static Palette,
) -> Vec<TextRun> {
    if inline.plain != content {
        return source_measurement_runs(kind, content, weight, palette);
    }
    let len = content.len();
    if len == 0 {
        return Vec::new();
    }
    let family: SharedString = if is_prose_kind(kind) {
        FONT_FAMILY_UI.into()
    } else {
        crate::shell::mono_family().into()
    };
    let make = |len: usize, weight: f32, style: FontStyle, bg: Option<Hsla>| TextRun {
        len,
        font: Font {
            family: family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: FontWeight(weight),
            style,
        },
        color: palette.prose,
        background_color: bg,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::new();
    for segment in &inline.segments {
        let Segment::Text { text, style, .. } = segment else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let font_weight = if style.bold {
            weight.max(FONT_WEIGHT_BOLD)
        } else {
            weight
        };
        let font_style = if style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let bg = (style.code && !style.url).then_some(palette.inline_code_bg);
        runs.push(make(text.len(), font_weight, font_style, bg));
    }
    let total: usize = runs.iter().map(|run| run.len).sum();
    if total != len {
        return source_measurement_runs(kind, content, weight, palette);
    }
    runs
}

fn shape_block_content(
    kind: &BlockKind,
    inline: &InlineDoc,
    content: &str,
    metrics: &BlockTextMetrics,
    palette: &'static Palette,
    window: &Window,
) -> Vec<WrappedLine> {
    if content.is_empty() {
        return Vec::new();
    }
    let runs = editor_style_runs(kind, inline, content, metrics.weight, palette);
    if runs.is_empty() {
        return Vec::new();
    }
    match window.text_system().shape_text(
        SharedString::from(content.to_string()),
        px(metrics.font_size),
        &runs,
        metrics.wrap_width.map(px),
        None,
    ) {
        Ok(lines) => lines.into_iter().collect(),
        Err(_) => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_paragraph_rows(
    kind: &BlockKind,
    inline: &InlineDoc,
    content: &str,
    font_size: f32,
    weight: f32,
    wrap_width: f32,
    palette: &'static Palette,
    window: &Window,
) -> usize {
    if content.is_empty() {
        return 1;
    }
    let runs = editor_style_runs(kind, inline, content, weight, palette);
    if runs.is_empty() {
        return 1;
    }
    let shaped = window.text_system().shape_text(
        SharedString::from(content.to_string()),
        px(font_size),
        &runs,
        Some(px(wrap_width.max(1.0))),
        None,
    );
    match shaped {
        Ok(lines) => lines
            .iter()
            .map(|line| 1 + line.wrap_boundaries.len())
            .sum::<usize>()
            .max(1),
        Err(_) => 1,
    }
}

#[allow(clippy::too_many_arguments)]
fn active_height_with_content(
    kind: &BlockKind,
    _prefix: &str,
    inline: &InlineDoc,
    content: &str,
    _block_index: usize,
    depth: Option<usize>,
    column_width: f32,
    palette: &'static Palette,
    window: &Window,
) -> f32 {
    // 渲染态的 StyledText 会把行高吸附到设备像素（window.pixel_snap）；活动块高度
    // 用同一取整后的行高，点击前后下方内容才不会漂移 1 物理像素。
    let snapped_line_height = |line_height: f32| window.pixel_snap(px(line_height)).as_f32();
    match kind {
        BlockKind::Code { .. }
        | BlockKind::Math
        | BlockKind::Table
        | BlockKind::Image { .. }
        | BlockKind::Raw
        | BlockKind::FrontMatter => {
            let rows = content.split('\n').count().max(1);
            rows as f32 * snapped_line_height(z(MARKDOWN_CODE_LINE_HEIGHT_PX))
        }
        BlockKind::Heading { level } => {
            let style = heading_style(*level, palette);
            let rows = measure_paragraph_rows(
                kind,
                inline,
                content,
                style.font_size,
                style.font_weight,
                column_width.max(1.0),
                palette,
                window,
            );
            rows as f32 * snapped_line_height(style.line_height)
        }
        BlockKind::ListItem { .. } => {
            let depth = depth.unwrap_or(0);
            let x = depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                + z(MARKDOWN_LIST_MARKER_COLUMN)
                + z(MARKDOWN_LIST_MARKER_GAP);
            let wrap = (column_width - x).max(1.0);
            let rows = measure_paragraph_rows(
                kind,
                inline,
                content,
                z(MARKDOWN_PROSE_FONT_SIZE),
                FONT_WEIGHT_REGULAR,
                wrap,
                palette,
                window,
            );
            rows as f32 * snapped_line_height(z(MARKDOWN_PROSE_LINE_HEIGHT_PX))
        }
        BlockKind::Blockquote => {
            let x = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
            let wrap = (column_width - x).max(1.0);
            let rows = measure_paragraph_rows(
                kind,
                inline,
                content,
                z(MARKDOWN_PROSE_FONT_SIZE),
                FONT_WEIGHT_REGULAR,
                wrap,
                palette,
                window,
            );
            rows as f32 * snapped_line_height(z(MARKDOWN_PROSE_LINE_HEIGHT_PX))
        }
        BlockKind::Quote { inner, .. } => {
            // 高度只由最内层内容决定；竖条与缩进是零高度包装。
            let per_level = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
            let levels = kind.quote_levels() as f32 * per_level;
            active_height_with_content(
                inner,
                _prefix,
                inline,
                content,
                _block_index,
                depth,
                (column_width - levels).max(1.0),
                palette,
                window,
            )
        }
        BlockKind::Paragraph { .. } => {
            let rows = measure_paragraph_rows(
                kind,
                inline,
                content,
                z(MARKDOWN_PROSE_FONT_SIZE),
                FONT_WEIGHT_REGULAR,
                column_width.max(1.0),
                palette,
                window,
            );
            rows as f32 * snapped_line_height(z(MARKDOWN_PROSE_LINE_HEIGHT_PX))
        }
        BlockKind::Rule => 0.0,
    }
    .max(0.0)
}

struct CursorVisualMetrics {
    row: usize,
    total_rows: usize,
    x: f32,
}

#[allow(clippy::too_many_arguments)]
fn cursor_visual_metrics(
    kind: &BlockKind,
    inline: &InlineDoc,
    content: &str,
    cursor_content: usize,
    metrics: &BlockTextMetrics,
    palette: &'static Palette,
    window: &Window,
) -> CursorVisualMetrics {
    if content.is_empty() {
        return CursorVisualMetrics {
            row: 0,
            total_rows: 1,
            x: 0.0,
        };
    }
    let shaped = shape_block_content(kind, inline, content, metrics, palette, window);
    if shaped.is_empty() {
        return CursorVisualMetrics {
            row: 0,
            total_rows: 1,
            x: 0.0,
        };
    }
    let total_rows: usize = shaped
        .iter()
        .map(|line| 1 + line.wrap_boundaries.len())
        .sum::<usize>()
        .max(1);
    let cursor = cursor_content.min(content.len());
    let mut line_start = 0usize;
    let mut rows_before = 0usize;
    for (index, line) in shaped.iter().enumerate() {
        let line_bytes = line.len();
        let line_end = line_start + line_bytes;
        let is_last = index + 1 == shaped.len();
        let in_line = cursor >= line_start && (cursor <= line_end || is_last);
        if in_line {
            let local = cursor.saturating_sub(line_start).min(line_bytes);
            let position = line.position_for_index(local, px(metrics.line_height));
            let local_row = position
                .map(|point| (point.y.as_f32() / metrics.line_height).round() as usize)
                .unwrap_or(0)
                .min(line.wrap_boundaries.len());
            let x = position.map(|point| point.x.as_f32()).unwrap_or(0.0).max(0.0);
            return CursorVisualMetrics {
                row: rows_before + local_row,
                total_rows,
                x,
            };
        }
        rows_before += 1 + line.wrap_boundaries.len();
        line_start = line_end + 1; // 跳过 '\n'
    }
    CursorVisualMetrics {
        row: total_rows.saturating_sub(1),
        total_rows,
        x: 0.0,
    }
}

/// 在目标块的第一行（`last = false`）或最后一行（`last = true`）按水平位置求内容偏移。
#[allow(clippy::too_many_arguments)]
fn offset_on_visual_line(
    kind: &BlockKind,
    inline: &InlineDoc,
    content: &str,
    last: bool,
    desired_x: f32,
    metrics: &BlockTextMetrics,
    palette: &'static Palette,
    window: &Window,
) -> usize {
    if content.is_empty() {
        return 0;
    }
    let shaped = shape_block_content(kind, inline, content, metrics, palette, window);
    let Some(first_line) = shaped.first() else {
        return 0;
    };
    let x = desired_x.max(0.0);
    if !last {
        return match first_line.index_for_position(point(px(x), px(0.)), px(metrics.line_height))
        {
            Ok(index) | Err(index) => index.min(first_line.len()),
        };
    }
    let Some((last_index, line)) = shaped.iter().enumerate().last() else {
        return content.len();
    };
    let line_start: usize = shaped[..last_index].iter().map(|line| line.len() + 1).sum();
    let row = line.wrap_boundaries.len();
    let y = metrics.line_height * row as f32;
    let local = match line.index_for_position(point(px(x), px(y)), px(metrics.line_height)) {
        Ok(index) | Err(index) => index.min(line.len()),
    };
    line_start + local
}

fn mono_line_offset(line: &str, x: Pixels, window: &Window, palette: &'static Palette) -> usize {
    if line.is_empty() {
        return 0;
    }
    let run = TextRun {
        len: line.len(),
        font: Font {
            family: crate::shell::mono_family().into(),
            features: Default::default(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        },
        color: palette.prose,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    match window.text_system().shape_text(
        SharedString::from(line.to_string()),
        px(z(MARKDOWN_CODE_FONT_SIZE)),
        &[run],
        None,
        None,
    ) {
        Ok(lines) => lines
            .first()
            .map(|line| {
                match line.index_for_position(point(x, px(0.)), px(z(MARKDOWN_CODE_LINE_HEIGHT_PX))) {
                    Ok(index) | Err(index) => index.min(line.len()),
                }
            })
            .unwrap_or(0),
        Err(_) => 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn inline_plain_offset_for(
    doc: &InlineDoc,
    x: f32,
    y: f32,
    wrap_width: f32,
    font_size: f32,
    line_height: f32,
    weight: f32,
    color: Hsla,
    palette: &'static Palette,
    window: &Window,
) -> usize {
    if doc.plain.is_empty() {
        return 0;
    }
    let runs = build_doc_text_runs(doc, weight, color, None, palette);
    let shaped = match window.text_system().shape_text(
        SharedString::from(doc.plain.clone()),
        px(font_size),
        &runs,
        Some(px(wrap_width.max(1.0))),
        None,
    ) {
        Ok(lines) => lines,
        Err(_) => return 0,
    };
    let mut line_top = 0.0f32;
    let mut line_start_ix = 0usize;
    let last = shaped.len().saturating_sub(1);
    for (index, line) in shaped.iter().enumerate() {
        let height = line.size(px(line_height)).height.as_f32();
        let line_bottom = line_top + height;
        if y <= line_bottom || index == last {
            let within_y = (y - line_top).max(0.0);
            let within_x = x.max(0.0);
            let offset_in_line = match line.index_for_position(
                point(px(within_x), px(within_y)),
                px(line_height),
            ) {
                Ok(offset) | Err(offset) => offset.min(line.len()),
            };
            return (line_start_ix + offset_in_line).min(doc.plain.len());
        }
        line_top = line_bottom;
        line_start_ix += line.len() + 1;
    }
    doc.plain.len()
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_started = Instant::now();
        // 处理上一帧留下的编辑器同步（结构性修改在 Change 事件里没有 Window）。
        self.apply_pending_sync(window, cx);
        // 打字机模式：光标 / 内容变化后把光标行滚到视口约 45% 高度处。
        self.typewriter_tick(cx);
        // 专注模式：非活动块不透明度（切换时按时间插值，动画期间继续要帧）。
        let dim_opacity = self.focus_dim_current();
        if self.focus_anim.is_some() {
            cx.notify();
            if self
                .focus_anim
                .is_some_and(|(start, _)| {
                    (Instant::now() - start).as_secs_f32() >= FOCUS_DIM_TRANSITION_SECS
                })
            {
                self.focus_anim = None;
            }
        }
        if let Some(editor) = self.editor.clone() {
            let offset = editor.read(cx).scroll_offset();
            if offset.x != px(0.) || offset.y != px(0.) {
                editor.update(cx, |state, cx| {
                    state.set_scroll_offset(point(px(0.), px(0.)), cx);
                });
            }
        }

        let perf = self.perf.clone();
        let previous_perf = {
            let mut perf = perf.borrow_mut();
            let previous = (perf.items, perf.items_ms);
            perf.items = 0;
            perf.items_ms = 0.0;
            previous
        };
        let palette = theme::palette(cx);
        if self.last_palette.is_some_and(|previous| !std::ptr::eq(previous, palette)) || self.last_palette.is_none() {
            if let Some(active) = self.active.clone() {
                let content = self.active_editor_content(cx);
                let inline = if active.prose {
                    if active.inline.plain == content {
                        active.inline.clone()
                    } else {
                        InlineDoc::parse(&content, None)
                    }
                } else {
                    literal_doc(&content)
                };
                self.update_highlight_spec(active.kind, inline, cx);
            }
            if let Some(editor) = &self.editor {
                apply_editor_style(editor, cx);
            }
            self.last_palette = Some(palette);
        }
        // 高度在 render 里用当前 Window 的文本系统重算，并同步列表项高度。
        if self.active.is_some() && self.recalculate_active_height(window, cx) {
            if let Some(active) = &self.active {
                self.list_state.remeasure_items(active.index..active.index + 1);
            }
        }

        let markdown = self.markdown.clone();
        let dim_opacity = dim_opacity;
        let list_depths = self.list_depths.clone();
        let cache = self.cache.clone();
        let doc_dir = self.doc_dir.clone();
        let hovered = self.hovered_link.clone();
        let weak_view = cx.entity().downgrade();
        let list_state = self.list_state.clone();
        let focus_handle = self.focus_handle.clone();
        let active_snapshot = self.active_render_snapshot();
        let layout_width = self.layout_width.clone();
        let weak_view_prepaint = cx.entity().downgrade();
        // 每帧重置活动块窗口坐标，由活动项的 prepaint 写入。
        // 工具栏用上一帧 paint 写入的表格坐标（本帧渲染时还没有新值）。
        let table_bounds_last = self.table_bounds.get();
        self.active_bounds.set(None);
        self.table_bounds.set(None);
        let active_bounds = self.active_bounds.clone();
        let table_bounds = self.table_bounds.clone();
        let view_bounds = self.view_bounds.clone();
        let item_heights = self.item_heights.clone();

        let ctx = RenderContext {
            palette,
            doc_dir,
            hovered,
            weak_view,
            cache,
            content_width: layout_width.get(),
            find_matches: self.find_matches.clone(),
            find_current: self.find_current.clone(),
            table_bounds,
            active_table_block_id: self
                .active
                .as_ref()
                .filter(|active| active.cell.is_some())
                .map(|active| active.id),
            quote_edges: Rc::new(render::compute_quote_edges(&markdown.borrow().blocks)),
        };

        // 鼠标在活动块上时 kit 编辑器会认定自己可滚动并吞掉滚轮
        // （stop_propagation，祖先列表收不到）。这里借 canvas 的 paint 回调
        // 注册捕获阶段监听：把增量转发给整篇文档列表并阻断后续分发
        // （整篇只有一条滚动条）。canvas 放在列表之前，保证捕获先于编辑器。
        let wheel_forward = active_snapshot.is_some().then(|| {
            let bounds_cell = self.active_bounds.clone();
            let list_state = self.list_state.clone();
            let view = cx.entity();
            canvas(
                |_, _, _| (),
                move |_, _, window, _cx| {
                    window.on_mouse_event(
                        move |event: &ScrollEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let Some(bounds) = bounds_cell.get() else {
                                return;
                            };
                            if !bounds.contains(&event.position) {
                                return;
                            }
                            use gpui_kit::base::ScrollbarHandle as _;
                            let delta =
                                event.delta.pixel_delta(px(z(MARKDOWN_PROSE_LINE_HEIGHT_PX)));
                            let max_y = (list_state.content_size().height
                                - list_state.viewport_bounds().size.height)
                                .max(px(0.));
                            let current = list_state.offset().y;
                            let next_y = (current + delta.y).clamp(px(0.), max_y);
                            if next_y != current {
                                // ListState 的滚动条约定：offset.y 为负值（-scroll_top）。
                                list_state.set_offset(point(px(0.), -next_y));
                                let _ = view.update(cx, |_, cx| cx.notify());
                            }
                            cx.stop_propagation();
                        },
                    );
                },
            )
            .absolute()
            .size(px(0.))
        });

        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(palette.surface)
            .key_context("MarkdownView")
            .track_focus(&focus_handle)
            .on_prepaint({
                let view_bounds = view_bounds.clone();
                move |bound: Bounds<Pixels>, _window: &mut Window, _cx: &mut App| {
                    view_bounds.set(Some(bound));
                }
            })
            .capture_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.editor_is_composing(cx) {
                    return;
                }
                this.handle_undo(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Redo, window, cx| {
                if this.editor_is_composing(cx) {
                    return;
                }
                this.handle_redo(window, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    // 阻止根节点的 track_focus 在本监听之后把焦点抢回视图根。
                    window.prevent_default();
                    this.on_blank_click(window, cx);
                }),
            )
            .children(wheel_forward)
            .child(
                {
                    let perf = perf.clone();
                    list(list_state.clone(), move |index, window, cx| {
                        let Some(block) = markdown.borrow().blocks.get(index).cloned() else {
                            return div().into_any_element();
                        };
                        let item_started = Instant::now();
                        let depth = list_depths.borrow().get(index).copied().flatten();
                        let is_active = active_snapshot
                            .as_ref()
                            .is_some_and(|(id, _, _, _)| *id == block.id);
                        let rendered = if is_active {
                            let (_, editor, height, cell) =
                                active_snapshot.as_ref().expect("active snapshot exists");
                            render::render_active_block(
                                &block,
                                index,
                                depth,
                                &ActiveBlockRender {
                                    editor,
                                    height: *height,
                                    cell: *cell,
                                },
                                &ctx,
                                window,
                                cx,
                            )
                        } else {
                            render::render_block(&block, index, depth, &ctx, window, cx)
                        };
                        {
                            let mut perf = perf.borrow_mut();
                            perf.items_ms += item_started.elapsed().as_secs_f32() * 1000.0;
                            perf.items += 1;
                        }
                        let block_id = block.id;
                        let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
                        let bounds_prepaint = bounds.clone();
                        let bounds_click = bounds.clone();
                        let weak_click = ctx.weak_view.clone();
                        let weak_prepaint = weak_view_prepaint.clone();
                        let layout_width_for_prepaint = layout_width.clone();
                        let active_bounds_for_prepaint = active_bounds.clone();
                        let is_active_for_prepaint = is_active;
                        let inner = div().w_full().max_w(px(z(MARKDOWN_CONTENT_MAX_WIDTH))).child(rendered);
                        let inner = if is_active {
                            inner.on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                        } else {
                            inner
                                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                    if window.modifiers().secondary(cx) {
                                        return;
                                    }
                                    let Some(bound) = bounds_click.get() else {
                                        return;
                                    };
                                    let local = point(
                                        event.position.x - bound.origin.x,
                                        event.position.y - bound.origin.y,
                                    );
                                    let width = bound.size.width.as_f32();
                                    if let Some(view) = weak_click.upgrade() {
                                        view.update(cx, |view, cx| {
                                            view.on_block_click(
                                                block_id, local, width, window, cx,
                                            );
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                        };
                        let item_heights_for_prepaint = item_heights.clone();
                        let inner = inner
                            .on_prepaint(move |bound, window, cx| {
                                bounds_prepaint.set(Some(bound));
                                item_heights_for_prepaint
                                    .borrow_mut()
                                    .insert(index, bound.size.height.as_f32());
                                if is_active_for_prepaint {
                                    active_bounds_for_prepaint.set(Some(bound));
                                }
                                let width = bound.size.width.as_f32();
                                if (width - layout_width_for_prepaint.get()).abs() > 0.5
                                    && width > 1.0
                                {
                                    layout_width_for_prepaint.set(width);
                                    if let Some(view) = weak_prepaint.upgrade() {
                                        window.defer(cx, move |_window, cx| {
                                            let _ = view.update(cx, |view, cx| {
                                                view.on_layout_width_changed(cx);
                                            });
                                        });
                                    }
                                }
                            });
                        // 专注模式：非活动块变暗；活动块保持原样（逐像素不变）。
                        let item = div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .when(dim_opacity < 1.0 && !is_active, |this| {
                                this.opacity(dim_opacity)
                            })
                            .child(inner);
                        item.into_any_element()
                    })
                }
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .pt(px(z(MARKDOWN_TOP_PADDING)))
                .pb(px(z(MARKDOWN_BOTTOM_PADDING))),
            )
            .child(Scrollbar::vertical(&list_state).id("markdown-scrollbar"));

        let build_ms = render_started.elapsed().as_secs_f32() * 1000.0;
        let gap_ms = self.last_render_at.map(|at| at.elapsed().as_secs_f32() * 1000.0);
        self.last_render_at = Some(Instant::now());
        log::debug!(
            "markdown frame: prev_items={} prev_items_ms={:.2} build_ms={:.2} gap_ms={}",
            previous_perf.0,
            previous_perf.1,
            build_ms,
            gap_ms
                .map(|gap| format!("{gap:.1}"))
                .unwrap_or_else(|| "n/a".to_string())
        );

        let root = if self.table_grid.is_some() {
            root.child(self.render_table_grid_overlay(palette, cx))
        } else {
            root
        };
        let root = if let Some(toolbar) =
            self.render_table_toolbar(table_bounds_last, palette, cx)
        {
            root.child(toolbar)
        } else {
            root
        };

        root
    }
}

impl MarkdownView {
    /// 「插入表格」网格选择器浮层：居中 10×10 网格，悬停从左上角高亮，
    /// 显示「行 x 列」；点击插入，点击外部或 Esc 关闭。
    fn render_table_grid_overlay(
        &self,
        palette: &'static Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let grid = self.table_grid.unwrap_or(TableGridState {
            hover: (0, 0),
            resize: false,
            anchor: None,
        });
        let mut rows = Vec::with_capacity(TABLE_GRID_MAX);
        for r in 0..TABLE_GRID_MAX {
            let mut cells = Vec::with_capacity(TABLE_GRID_MAX);
            for c in 0..TABLE_GRID_MAX {
                let highlighted = r <= grid.hover.0 && c <= grid.hover.1;
                cells.push(
                    div()
                        .id(("table-grid-cell", r * TABLE_GRID_MAX + c))
                        .size(px(TABLE_GRID_CELL))
                        .flex_shrink_0()
                        .rounded(px(2.0))
                        .cursor_pointer()
                        .map(|cell| {
                            if highlighted {
                                cell.bg(palette.selected_bg)
                                    .border(px(STROKE_WIDTH))
                                    .border_color(palette.accent)
                            } else {
                                cell.bg(palette.hover_bg)
                                    .border(px(STROKE_WIDTH))
                                    .border_color(palette.border)
                            }
                        })
                        .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                            this.set_table_grid_hover((r, c), cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                this.insert_table_from_grid(window, cx);
                            }),
                        ),
                );
            }
            rows.push(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(TABLE_GRID_GAP))
                    .children(cells),
            );
        }
        // 「调整表格」锚定在工具栏按钮下方；插入模式居中。
        let panel = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_SM))
            .p(px(SPACE_SM * 2.0))
            .bg(palette.elevated)
            .border(px(DIVIDER))
            .border_color(palette.border)
            .rounded(px(RADIUS))
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(palette.fg_secondary)
                    .child(format!(
                        "行 {} × 列 {}",
                        grid.hover.0 + 1,
                        grid.hover.1.min(TABLE_GRID_MAX - 1) + 1
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(TABLE_GRID_GAP))
                    .children(rows),
            );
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
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            this.table_grid = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            this.table_grid = None;
                            cx.notify();
                        }),
                    ),
            )
            .child(if let Some(anchor) = grid.anchor {
                // 锚点是窗口坐标，浮层位于视图根内，需要换算成视图局部坐标。
                let local = match self.view_bounds.get() {
                    Some(origin_bounds) => point(
                        anchor.x - origin_bounds.origin.x,
                        anchor.y - origin_bounds.origin.y,
                    ),
                    None => anchor,
                };
                div().absolute().left(local.x).top(local.y).child(panel)
            } else {
                div()
                    .absolute()
                    .top(px(120.0))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(panel)
            })
    }

    /// 表格浮动工具栏：出现在活动表格左上方（deferred，不挤压布局）。
    /// 调整表格（网格选择器）+ 左/中/右对齐（作用于活动列，当前对齐高亮）。
    fn render_table_toolbar(
        &self,
        bounds: Option<Bounds<Pixels>>,
        palette: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let bounds = bounds?;
        let active = self.active.as_ref()?;
        let cell = active.cell?;
        let (_, cols) = self.table_dims(active.id)?;
        let current = self
            .active_table()
            .and_then(|(_, table)| {
                table
                    .aligns
                    .get(cell.1.min(cols.saturating_sub(1)))
                    .copied()
            })
            .unwrap_or(Align::None);
        let toolbar_height =
            TABLE_TOOLBAR_BUTTON + TABLE_TOOLBAR_PAD_Y * 2.0 + DIVIDER * 2.0;
        let x = bounds.origin.x;
        let y = (bounds.origin.y - px(toolbar_height) - px(TABLE_TOOLBAR_OFFSET)).max(px(0.));
        let weak = cx.entity().downgrade();
        let button = |id: &'static str,
                      icon: IconName,
                      tooltip: &'static str,
                      selected: bool,
                      on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>|
         -> AnyElement {
            let icon_color = if selected { palette.accent } else { palette.fg_secondary };
            div()
                .id(id)
                .group(id)
                .size(px(TABLE_TOOLBAR_BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .cursor_pointer()
                .when(selected, |this| this.bg(palette.selected_bg))
                .when(!selected, |this| {
                    this.hover(|style| style.bg(palette.hover_bg))
                })
                .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .child(
                    svg()
                        .path(icon.path())
                        .size(px(TABLE_TOOLBAR_ICON))
                        .text_color(icon_color)
                        .when(!selected, |this| {
                            this.group_hover(id, |style| style.text_color(palette.fg))
                        }),
                )
                .into_any_element()
        };
        // 网格按钮：prepaint 记录按钮位置，点击时把选择器锚到按钮下方。
        let grid_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let grid_bounds_pre = grid_bounds.clone();
        let weak_grid = weak.clone();
        let grid_button = div()
            .id("table-toolbar-resize")
            .group("table-toolbar-resize")
            .relative()
            .size(px(TABLE_TOOLBAR_BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover_bg))
            .tooltip(|window, cx| Tooltip::new("调整表格").build(window, cx))
            .on_prepaint(move |bound, _window, _cx| {
                grid_bounds_pre.set(Some(bound));
            })
            .on_click(move |_event, _window, cx| {
                let Some(anchor) = grid_bounds.get().map(|bound| point(bound.origin.x, bound.bottom()))
                else {
                    return;
                };
                let _ = weak_grid.update(cx, |view, cx| {
                    view.open_resize_table_grid(anchor, cx);
                });
            })
            .child(
                svg()
                    .path(IconName::Grid3x3.path())
                    .size(px(TABLE_TOOLBAR_ICON))
                    .text_color(palette.fg_secondary)
                    .group_hover("table-toolbar-resize", |style| style.text_color(palette.fg)),
            )
            .into_any_element();
        let weak = weak.clone();
        let align_click = |align: Align| {
            let weak = weak.clone();
            move |_event: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |view, cx| {
                    view.table_toggle_align(align, window, cx);
                });
            }
        };
        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(TABLE_TOOLBAR_GAP))
            .py(px(TABLE_TOOLBAR_PAD_Y))
            .px(px(TABLE_TOOLBAR_PAD_X))
            .bg(palette.elevated)
            .border(px(DIVIDER))
            .border_color(palette.border)
            .rounded(px(RADIUS))
            // 点击按钮不要触发根节点的空白点击（会离开表格）。
            .on_mouse_down(MouseButton::Left, |_, _, cx: &mut App| {
                cx.stop_propagation();
            })
            .child(grid_button)
            .child(button(
                "table-toolbar-left",
                IconName::TextAlignStart,
                "左对齐",
                current == Align::Left,
                Box::new(align_click(Align::Left)),
            ))
            .child(button(
                "table-toolbar-center",
                IconName::TextAlignCenter,
                "中对齐",
                current == Align::Center,
                Box::new(align_click(Align::Center)),
            ))
            .child(button(
                "table-toolbar-right",
                IconName::TextAlignEnd,
                "右对齐",
                current == Align::Right,
                Box::new(align_click(Align::Right)),
            ));
        Some(
            deferred(
                anchored()
                    .position(point(x, y))
                    .anchor(Anchor::TopLeft)
                    .child(bar),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{FormatCommand, Segment, compute_list_depths, typewriter_cursor_line};
    use crate::markdown::model::{MarkdownText, editable_parts};
    use gpui_kit::{Entity, EntityInputHandler as _};

    #[test]
    fn typewriter_cursor_line_is_boundary_safe() {
        // 共享编辑器光标与活动块 plain 短暂不同步时（输入多字节字符的一帧），
        // 光标偏移可能落在多字节字符中间；必须回退到前一个字符边界而不是 panic。
        let plain = "这是第一段文字";
        assert_eq!(typewriter_cursor_line(plain, 0), 0);
        assert_eq!(typewriter_cursor_line(plain, plain.len()), 0);
        // 字节 13 落在 '段'(12..15) 中间。
        assert_eq!(typewriter_cursor_line(plain, 13), 0);
        // 多行：光标在第二行中间（第三行行首字节往回退）。
        let multi = "一行\n二行\n三行";
        assert_eq!(typewriter_cursor_line(multi, multi.len()), 2);
        let second_line_mid = "一行\n".len() + 2; // '二'(3..6) 中间取 4
        assert_eq!(typewriter_cursor_line(multi, second_line_mid), 1);
        // 越界光标夹到 plain 末尾。
        assert_eq!(typewriter_cursor_line(multi, 10_000), 2);
    }

    #[gpui_kit::test]
    fn typewriter_tick_with_stale_plain_cursor_does_not_panic(cx: &mut gpui_kit::TestAppContext) {
        use crate::editor::markdown_view::MarkdownView;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx, crate::theme::ThemeMode::Light);
        });
        let (view, cx) = cx.add_window_view(|_, cx| MarkdownView::new("这是第一段文字", None, cx));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        let editor = view
            .read_with(cx, |view, _| view.editor.clone())
            .expect("editor created on activation");
        // 模拟生产中的失步帧：编辑器光标指向自身文本的合法边界，
        // 但 active.inline.plain 还是旧快照（字节 1 落在 '这'(0..3) 中间）。
        editor.update(cx, |state, cx| {
            state.set_selections(vec![(1..1, false)], cx);
        });
        view.update(cx, |view, cx| {
            view.set_typewriter_mode(true, cx);
            if let Some(active) = view.active.as_mut() {
                active.inline.plain = "这中文".to_string();
            }
            view.typewriter_tick(cx);
        });
        // 不 panic 即通过。
    }

    #[gpui_kit::test]
    fn ime_composition_height_highlight_and_single_undo(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{EntityInputHandler, InputPreference, Keystroke, KeystrokeEvent};
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx, crate::theme::ThemeMode::Light);
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::editor::markdown_view::MarkdownView::new("你好", None, cx)
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let editor = view
            .read_with(cx, |view, _| view.editor.clone())
            .expect("editor created on activation");
        let initial_height = view.read_with(cx, |view, _| view.active.as_ref().unwrap().height);
        let initial_version = view.read_with(cx, |view, _| {
            view.highlight_spec.as_ref().unwrap().borrow().version
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), "你好");

        // 组词文本超过一行：模型不写回，但高度、高亮与重绘必须跟随 marked text。
        let composed = format!("**粗体**{}", "拼".repeat(100));
        let caret = composed.encode_utf16().count();
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(
                    None,
                    &composed,
                    Some(caret..caret),
                    window,
                    cx,
                );
            });
        });
        assert!(
            view.read_with(cx, |view, cx| {
                view.editor.as_ref().unwrap().read(cx).is_composing()
            })
        );
        assert_eq!(view.read_with(cx, |view, _| view.text()), "你好");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let composed_height = view.read_with(cx, |view, _| view.active.as_ref().unwrap().height);
        assert!(
            composed_height > initial_height,
            "composed height {composed_height} should exceed {initial_height}"
        );
        view.read_with(cx, |view, _| {
            let spec = view.highlight_spec.as_ref().unwrap().borrow();
            assert!(spec.version > initial_version);
            assert!(
                spec.inline_runs
                    .iter()
                    .any(|run| run.style.bold && run.text == "粗体")
            );
            assert_eq!(
                view.composition_text.as_deref(),
                Some(format!("{composed}你好").as_str())
            );
        });
        // 组词期间 Enter / ⌘Z / 方向键不拦截。
        for key in ["enter", "cmd-z", "up"] {
            let event = KeystrokeEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                input_preference: InputPreference::KeyBindings,
                action: None,
                context_stack: Vec::new(),
            };
            let handled = cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.handle_intercepted_key(&event, window, cx)
                })
            });
            assert!(!handled, "{key} should not be intercepted while composing");
        }

        // 上屏：整次组词写回为一个事务，字数与模型更新，撤销只需一步。
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(None, &composed, window, cx);
            });
        });
        let expected = format!("{composed}你好");
        assert_eq!(view.read_with(cx, |view, _| view.text()), expected);
        assert_eq!(view.read_with(cx, |view, _| view.word_count()), 104);
        assert_eq!(view.read_with(cx, |view, _| view.undo_stack.len()), 1);
        assert!(view.read_with(cx, |view, _| view.composition_text.is_none()));

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handle_undo(window, cx);
            });
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), "你好");
        assert_eq!(view.read_with(cx, |view, _| view.undo_stack.len()), 0);
        assert_eq!(view.read_with(cx, |view, _| view.redo_stack.len()), 1);
        assert_eq!(
            view.read_with(cx, |view, _| view.active.as_ref().unwrap().height),
            initial_height
        );
        assert_eq!(
            view.read_with(cx, |view, cx| view.cursor_position(cx)),
            (1, 1)
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handle_redo(window, cx);
            });
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), expected);
    }

    fn view_fixture<'a>(
        text: &str,
        cx: &'a mut gpui_kit::TestAppContext,
    ) -> (
        gpui_kit::Entity<crate::editor::markdown_view::MarkdownView>,
        &'a mut gpui_kit::VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx, crate::theme::ThemeMode::Light);
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::editor::markdown_view::MarkdownView::new(text, None, cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        (view, cx)
    }

    fn activate_plain(
        view: &gpui_kit::Entity<crate::editor::markdown_view::MarkdownView>,
        cx: &mut gpui_kit::VisualTestContext,
        offset: usize,
    ) {
        let block_id = view.read_with(cx, |view, _| {
            view.markdown.borrow().blocks.first().map(|block| block.id)
        });
        if let Some(block_id) = block_id {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.activate_block_at_plain(block_id, offset, window, cx);
                });
            });
        }
    }

    fn type_text(
        view: &gpui_kit::Entity<crate::editor::markdown_view::MarkdownView>,
        cx: &mut gpui_kit::VisualTestContext,
        text: &str,
    ) {
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone()).unwrap();
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(None, text, window, cx);
            });
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn typing_markdown_hides_marks_and_caret_sits_after_style(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = view_fixture("", cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        type_text(&view, cx, "**粗体**");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "**粗体**");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "粗体");
        view.read_with(cx, |view, _| {
            let active = view.active.as_ref().unwrap();
            assert_eq!(active.inline.plain, "粗体");
            assert!(active.inline.segments.iter().any(|segment| matches!(
                segment,
                Segment::Text { text, style, .. } if text == "粗体" && style.bold
            )));
        });
        // 闭合标记隐藏后光标在粗体文字之后、标记之外：继续输入不带粗体。
        type_text(&view, cx, "尾");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "**粗体**尾");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "粗体尾");
        view.read_with(cx, |view, _| {
            let active = view.active.as_ref().unwrap();
            let tail_bold = active.inline.segments.iter().any(|segment| matches!(
                segment,
                Segment::Text { text, style, .. } if text.contains('尾') && style.bold
            ));
            assert!(!tail_bold, "继续输入的文字不应加粗");
        });
    }

    #[gpui_kit::test]
    fn italic_and_code_typed_char_by_char(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = view_fixture("", cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        // 单独的 `*` 保留为可见字符，补上闭合 `*` 后隐藏标记成为斜体。
        type_text(&view, cx, "*");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "*");
        type_text(&view, cx, "a");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "*a");
        type_text(&view, cx, "*");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "*a*");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "a");
        view.read_with(cx, |view, _| {
            assert!(view.active.as_ref().unwrap().inline.segments.iter().any(|segment| matches!(
                segment,
                Segment::Text { text, style, .. } if text == "a" && style.italic
            )));
        });
        type_text(&view, cx, "b");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "*a*b");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "ab");

    }

    #[gpui_kit::test]
    fn code_typed_char_by_char_hides_backticks(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = view_fixture("", cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        for chunk in ["`", "x", "`"] {
            type_text(&view, cx, chunk);
        }
        assert_eq!(view.read_with(cx, |view, _| view.text()), "`x`");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "x");
        type_text(&view, cx, "y");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "`x`y");
    }

    #[gpui_kit::test]
    fn link_expands_while_typing_and_collapses_on_arrow_or_move(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, cx) = view_fixture("", cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_first_editable(window, cx);
            });
        });
        type_text(&view, cx, "[文字](https://x.test)");
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "[文字](https://x.test)");
        view.read_with(cx, |view, _| {
            assert_eq!(view.active.as_ref().unwrap().expanded, Some(0));
        });
        // 块尾按 → 收起为链接样式，模型源码不变。
        let content_len = view.read_with(cx, |view, _| {
            view.active.as_ref().unwrap().inline.plain.len()
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.handle_arrow("right", content_len, window, cx));
            });
            window.draw(cx).clear(cx);
        });
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "文字");
        assert_eq!(view.read_with(cx, |view, _| view.text()), "[文字](https://x.test)");
        view.read_with(cx, |view, _| {
            assert_eq!(view.active.as_ref().unwrap().expanded, None);
        });
        // 点击/定位落在链接可见范围（含两端）内：重新展开并保持源码文本。
        let link_range = view.read_with(cx, |view, _| {
            view.active.as_ref().unwrap().inline.links()[0].range.clone()
        });
        activate_plain(&view, cx, link_range.end);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let editor_value = view
            .read_with(cx, |view, cx| view.editor.as_ref().unwrap().read(cx).value().to_string());
        assert_eq!(editor_value, "[文字](https://x.test)");
        view.read_with(cx, |view, _| {
            assert_eq!(view.active.as_ref().unwrap().expanded, Some(0));
        });
    }

    #[gpui_kit::test]
    fn format_commands_restyle_pending_and_clear(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = view_fixture("粗体测试", cx);
        activate_plain(&view, cx, 0);
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone()).unwrap();
            editor.update(cx, |state, cx| state.set_selected_range(0.."粗体".len(), cx));
            view.update(cx, |view, cx| {
                assert!(view.apply_format_command(FormatCommand::Bold, window, cx));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), "**粗体**测试");
        // 无选区切待输入样式；下一次输入带该样式，光标移动后清除。
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone()).unwrap();
            editor.update(cx, |state, cx| state.set_selected_range(0..0, cx));
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.apply_format_command(FormatCommand::Bold, window, cx));
            });
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.pending_style_label().as_deref(), Some("粗体"));
        });
        type_text(&view, cx, "abc");
        let text = view.read_with(cx, |view, _| view.text());
        // 前面已有 `**粗体**`，新输入的 abc 与它相邻，合并为一段粗体。
        assert_eq!(text, "**abc粗体**测试");
        view.read_with(cx, |view, _| {
            assert!(view.active.as_ref().unwrap().inline.segments.iter().any(|segment| matches!(
                segment,
                Segment::Text { text, style, .. } if text.starts_with("abc") && style.bold
            )));
        });
        // ⌘\ 清除选区全部样式
        let (view, cx) = view_fixture("前 **粗** 与 `码` 后", cx);
        activate_plain(&view, cx, 0);
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone()).unwrap();
            let plain = view.read_with(cx, |view, _| view.active.as_ref().unwrap().inline.plain.clone());
            let start = plain.find("粗").unwrap();
            let end = plain.find(" 后").unwrap();
            editor.update(cx, |state, cx| state.set_selected_range(start..end, cx));
            view.update(cx, |view, cx| {
                assert!(view.apply_format_command(FormatCommand::ClearStyles, window, cx));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), "前 粗 与 码 后");
    }

    #[gpui_kit::test]
    fn replace_all_visible_is_single_undo(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = view_fixture("苹果 香蕉 苹果\n\n第二段 苹果", cx);
        let matches = view.read_with(cx, |view, _| view.find_matches_for("苹果", true));
        assert_eq!(matches.len(), 3);
        let edits: Vec<(u64, std::ops::Range<usize>)> = matches
            .iter()
            .map(|(id, _, range)| (*id, range.clone()))
            .collect();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.replace_all_visible(&edits, "梨", window, cx));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "梨 香蕉 梨\n\n第二段 梨"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handle_undo(window, cx);
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "苹果 香蕉 苹果\n\n第二段 苹果"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handle_redo(window, cx);
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "梨 香蕉 梨\n\n第二段 梨"
        );
    }

    /// 表格单元格内「替换当前」：reveal_find_match 激活所在格并选中，
    /// replace_current_selection 必须把替换写进该格（app.rs replace_current 的同一路径）。
    /// 每次替换前重新计算匹配，对应真实应用的查找循环。
    #[gpui_kit::test]
    fn replace_current_in_table_cell_commits(cx: &mut gpui_kit::TestAppContext) {
        let source = "段落一 苹果\n\n| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |";
        let (view, cx) = view_fixture(source, cx);
        activate_plain(&view, cx, 0);
        for (nth, expect_before, expect_after) in [
            (0, "表头苹果", "表头梨"),
            (1, "格内苹果", "格内梨"),
            (2, "又一个苹果", "又一个梨"),
        ] {
            let (block_id, range) = view.read_with(cx, |view, _| {
                let table_id = view.markdown.borrow().blocks.last().unwrap().id;
                view.find_matches_for("苹果", true)
                    .into_iter()
                    .filter(|(id, _, _)| *id == table_id)
                    .next()
                    .map(|(id, _, range)| (id, range))
                    .expect("表格内应有匹配")
            });
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    assert!(view.reveal_find_match(block_id, range, "苹果", window, cx));
                    assert!(view.replace_current_selection("梨", window, cx));
                });
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let text = view.read_with(cx, |view, _| view.text());
            assert!(
                text.contains(expect_after) && !text.contains(expect_before),
                "第 {nth} 个匹配替换后应含 {expect_after} 不含 {expect_before}，实际：{text}"
            );
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "段落一 苹果\n\n| 表头梨 | 第二列   |\n| ---    | ---      |\n| 格内梨 | 又一个梨 |",
        );
        // ⌘Z 一步还原最后一处替换。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.handle_undo(window, cx));
            window.draw(cx).clear(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.text())
                .contains("又一个苹果"),
            "一步撤销应还原最后一次单元格替换"
        );
    }

    /// 「替换当前」在非表格块（Front Matter / 段落 / 代码块）上也要落位。
    #[gpui_kit::test]
    fn replace_current_in_non_table_blocks_commits(cx: &mut gpui_kit::TestAppContext) {
        let source = "---\ntitle: 苹果笔记\n---\n\n段落 苹果\n\n```text\n代码 苹果\n```";
        let (view, cx) = view_fixture(source, cx);
        for expect in ["title: 梨笔记", "段落 梨", "代码 梨"] {
            let (block_id, range) = view.read_with(cx, |view, _| {
                view.find_matches_for("苹果", true)
                    .into_iter()
                    .find(|(id, _, range)| {
                        let doc = view.markdown.borrow();
                        let block = doc.blocks.iter().find(|b| b.id == *id).unwrap();
                        let text =
                            crate::editor::markdown_view::MarkdownView::block_search_text(block);
                        let start = text.find("苹果").unwrap();
                        range.start == start
                    })
                    .map(|(id, _, range)| (id, range))
                    .expect("应有匹配")
            });
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    assert!(
                        view.reveal_find_match(block_id, range, "苹果", window, cx),
                        "reveal {expect} 应成功"
                    );
                    assert!(view.replace_current_selection("梨", window, cx));
                });
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let text = view.read_with(cx, |view, _| view.text());
            assert!(text.contains(expect), "替换后应含 {expect}，实际：{text}");
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "---\ntitle: 梨笔记\n---\n\n段落 梨\n\n```text\n代码 梨\n```",
        );
    }

    /// 匹配范围与当前表格不一致（文档在查找后又被改动）时，reveal 必须拒绝，
    /// 替换流程不得把文本写进错误的格或错误的位置。
    #[gpui_kit::test]
    fn reveal_find_match_rejects_stale_table_range(cx: &mut gpui_kit::TestAppContext) {
        let source = "段落一 苹果\n\n| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |";
        let (view, cx) = view_fixture(source, cx);
        // 以初始表格计算格内匹配范围。
        let matches = view.read_with(cx, |view, _| view.find_matches_for("苹果", true));
        // 随后改动表头格（长度变化，使后续格的拼接偏移全部失效）。
        let table_id = view.read_with(cx, |view, _| view.markdown.borrow().blocks.last().unwrap().id);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_table_cell(table_id, 0, 0, 4, window, cx);
            });
            let editor = view.read_with(cx, |view, _| view.editor.clone().unwrap());
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(None, "梨", window, cx)
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        // 陈旧范围（指向原"格内苹果"）现在落在别的位置，必须被拒绝。
        let stale = matches
            .iter()
            .rev()
            .find(|(id, _, _)| *id == table_id)
            .cloned()
            .expect("表格内应有匹配");
        let revealed = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.reveal_find_match(stale.0, stale.2.clone(), "苹果", window, cx)
            })
        });
        assert!(
            !revealed,
            "陈旧的表格匹配范围应拒绝 reveal，避免替换错位"
        );
    }

    /// 块级导航/事务恢复把表格当整块激活时，必须归一到第一格，
    /// 编辑框内容是该格可见文字而不是整块源码。
    #[gpui_kit::test]
    fn activate_block_on_table_lands_in_first_cell(cx: &mut gpui_kit::TestAppContext) {
        let source = "# 标题\n\n| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |";
        let (view, cx) = view_fixture(source, cx);
        let table_id = view.read_with(cx, |view, _| view.markdown.borrow().blocks.last().unwrap().id);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_block(table_id, None, window, cx)
            });
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |view, cx| {
            let active = view.active.as_ref().expect("表格应被激活");
            assert_eq!(active.cell, Some((0, 0)), "整块激活表格应落到第一格");
            let editor = view.editor.as_ref().unwrap();
            assert_eq!(editor.read(cx).value(), "表头苹果");
        });
        // 该状态下输入走单元格管线，写回后表格结构不破坏。
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone().unwrap());
            editor.update(cx, |state, cx| {
                let len = state.value().len();
                state.set_selected_range(len..len, cx);
                state.replace_text_in_range(None, "梨", window, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "# 标题\n\n| 表头苹果梨 | 第二列     |\n| ---        | ---        |\n| 格内苹果   | 又一个苹果 |",
        );
    }

    /// 全部替换：活动块是表格单元格时按原格恢复，整批一次撤销/重做。
    #[gpui_kit::test]
    fn replace_all_visible_keeps_active_table_cell_and_single_undo(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let source = "段落 苹果\n\n| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |";
        let (view, cx) = view_fixture(source, cx);
        let (table_id, _range) = view.read_with(cx, |view, _| {
            let table_id = view.markdown.borrow().blocks.last().unwrap().id;
            let range = view
                .find_matches_for("苹果", true)
                .into_iter()
                .find(|(id, _, _)| *id == table_id)
                .map(|(id, _, range)| (id, range))
                .expect("表格内应有匹配");
            (table_id, range)
        });
        // 先激活第二行第一格，再全部替换。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_table_cell(table_id, 1, 0, 0, window, cx)
            });
            window.draw(cx).clear(cx);
        });
        let edits: Vec<(u64, std::ops::Range<usize>)> = view.read_with(cx, |view, _| {
            view.find_matches_for("苹果", true)
                .into_iter()
                .map(|(id, _, range)| (id, range))
                .collect()
        });
        assert_eq!(edits.len(), 4, "段落+三格共 4 处");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.replace_all_visible(&edits, "梨", window, cx));
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "段落 梨\n\n| 表头梨 | 第二列   |\n| ---    | ---      |\n| 格内梨 | 又一个梨 |",
        );
        // 活动格保持为原格，编辑框里是该格新文本。
        view.read_with(cx, |view, cx| {
            let active = view.active.as_ref().expect("活动格应保持");
            assert_eq!(active.cell, Some((1, 0)), "全部替换后应保持原格激活");
            let editor = view.editor.as_ref().unwrap();
            assert_eq!(editor.read(cx).value(), "格内梨");
        });
        // 一次 ⌘Z 还原整批。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.handle_undo(window, cx));
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            source,
            "一次撤销应还原全部替换"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.handle_redo(window, cx));
            window.draw(cx).clear(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.text())
                .contains("又一个梨"),
            "重做应再次完成整批替换"
        );
    }

    /// 全部替换覆盖所有块类型：段落、标题、列表、引用、任务、行内代码、
    /// 围栏代码块、Front Matter、表格（含表头）。
    #[gpui_kit::test]
    fn replace_all_visible_covers_all_block_types_single_undo(cx: &mut gpui_kit::TestAppContext) {
        let source = "---\ntitle: 苹果笔记\n---\n\n# 苹果指南\n\n段落 苹果\n\n- 列表 苹果\n\n> 引用 苹果\n\n- [ ] 任务 苹果\n\n`苹果 = 1`\n\n```text\n代码 苹果\n```\n\n| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |";
        let (view, cx) = view_fixture(source, cx);
        let edits: Vec<(u64, std::ops::Range<usize>)> = view.read_with(cx, |view, _| {
            view.find_matches_for("苹果", true)
                .into_iter()
                .map(|(id, _, range)| (id, range))
                .collect()
        });
        assert_eq!(
            edits.len(),
            11,
            "11 处匹配（FM/标题/段落/列表/引用/任务/行内代码/代码块/表头/两格）"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.replace_all_visible(&edits, "梨", window, cx));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "---\ntitle: 梨笔记\n---\n\n# 梨指南\n\n段落 梨\n\n- 列表 梨\n\n> 引用 梨\n\n- [ ] 任务 梨\n\n`梨 = 1`\n\n```text\n代码 梨\n```\n\n| 表头梨 | 第二列   |\n| ---    | ---      |\n| 格内梨 | 又一个梨 |",
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.handle_undo(window, cx));
            window.draw(cx).clear(cx);
        });
        assert_eq!(view.read_with(cx, |view, _| view.text()), source);
    }

    /// 替换文本边界情况：空文本（删除）、含 `|`（格内转义 `\|`）、
    /// 含 Markdown 字符（按字面插入，不产生意外格式）。
    #[gpui_kit::test]
    fn replace_edge_texts_in_table_cell(cx: &mut gpui_kit::TestAppContext) {
        // 空替换 = 删除匹配。
        let (view, cx) = view_fixture(
            "| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |",
            cx,
        );
        replace_first_table_match(&view, cx, "苹果", "");
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            "| 表头     | 第二列     |\n| ---      | ---        |\n| 格内苹果 | 又一个苹果 |",
        );

        // 替换文本含 `|`：写进格子必须转义为 `\|`，表格仍是两列。
        let (view, cx) = view_fixture(
            "| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |",
            cx,
        );
        replace_first_table_match(&view, cx, "苹果", "a|b");
        let text = view.read_with(cx, |view, _| view.text());
        assert!(text.contains("表头a\\|b"), "竖线应转义：{text}");
        view.read_with(cx, |view, _| {
            let block = view.markdown.borrow().blocks.first().unwrap().clone();
            let table = crate::markdown::table::Table::parse(&block.source).unwrap();
            assert_eq!(table.col_count(), 2, "转义后的竖线不得拆列");
            // 解析后的单元格保存字面竖线，写出时统一转义。
            assert_eq!(table.cell(0, 0), "表头a|b");
        });

        // 替换文本含 Markdown 字符：与手工键入同一套内联解析——
        // 不成对的 * _ [ 按字面保留；成对反引号形成代码样式（与键入一致）；
        // 无论哪种都不破坏表格列结构。
        let (view, cx) = view_fixture(
            "| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |",
            cx,
        );
        replace_first_table_match(&view, cx, "苹果", "*_ [x");
        view.read_with(cx, |view, _| {
            let block = view.markdown.borrow().blocks.first().unwrap().clone();
            let plain = crate::editor::markdown_view::MarkdownView::block_search_text(&block);
            assert!(
                plain.starts_with("表头*_ [x"),
                "不成对的 Markdown 字符应按字面插入：{plain}"
            );
            let table = crate::markdown::table::Table::parse(&block.source).unwrap();
            assert_eq!(table.col_count(), 2);
        });
        // 成对反引号：与键入一致形成行内代码，格式变化是定义行为而非意外。
        let (view, cx) = view_fixture(
            "| 表头苹果 | 第二列 |\n| --- | --- |\n| 格内苹果 | 又一个苹果 |",
            cx,
        );
        replace_first_table_match(&view, cx, "苹果", "`码`");
        view.read_with(cx, |view, _| {
            let block = view.markdown.borrow().blocks.first().unwrap().clone();
            let plain = crate::editor::markdown_view::MarkdownView::block_search_text(&block);
            assert!(plain.contains("表头码"), "plain 应含可见文字：{plain}");
            let table = crate::markdown::table::Table::parse(&block.source).unwrap();
            assert_eq!(table.col_count(), 2);
            let doc = crate::markdown::inline_doc::InlineDoc::parse(table.cell(0, 0), None);
            assert!(
                doc.segments.iter().any(|segment| matches!(
                    segment,
                    Segment::Text { style, .. } if style.code
                )),
                "成对反引号应形成代码样式"
            );
        });
    }

    /// 辅助：在表格第一个格的匹配上执行一次替换当前。
    fn replace_first_table_match(
        view: &Entity<crate::editor::markdown_view::MarkdownView>,
        cx: &mut gpui_kit::VisualTestContext,
        query: &str,
        replacement: &str,
    ) {
        let (block_id, range) = view.read_with(cx, |view, _| {
            let table_id = view.markdown.borrow().blocks.first().unwrap().id;
            view.find_matches_for(query, true)
                .into_iter()
                .find(|(id, _, _)| *id == table_id)
                .map(|(id, _, range)| (id, range))
                .expect("表格内应有匹配")
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.reveal_find_match(block_id, range, "苹果", window, cx));
                assert!(view.replace_current_selection(replacement, window, cx));
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn arrow_cross_block_keeps_column_and_handles_code_boundaries(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx, crate::theme::ThemeMode::Light);
        });
        let source = "上一段\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\nabcdefghij\n\nabcdefghij\n\n## abcdef";
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::editor::markdown_view::MarkdownView::new(source, None, cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let ids: Vec<u64> = view.read_with(cx, |view, _| {
            view.markdown.borrow().blocks.iter().map(|block| block.id).collect()
        });
        assert_eq!(ids.len(), 5);
        let activate = |view: &Entity<crate::editor::markdown_view::MarkdownView>,
                        cx: &mut gpui_kit::VisualTestContext,
                        id: u64,
                        offset: usize| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.activate_block(id, Some(offset), window, cx);
                });
            });
        };
        let cursor = |view: &Entity<crate::editor::markdown_view::MarkdownView>,
                      cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, cx| {
                view.editor.as_ref().unwrap().read(cx).cursor()
            })
        };
        let arrow = |view: &Entity<crate::editor::markdown_view::MarkdownView>,
                     cx: &mut gpui_kit::VisualTestContext,
                     key: &str,
                     cursor: usize| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.handle_arrow(key, cursor, window, cx))
            })
        };
        let active_index = |view: &Entity<crate::editor::markdown_view::MarkdownView>,
                            cx: &gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| view.active.as_ref().map(|active| active.index))
        };

        // 同宽同样式两段：↓ 跨块后停留在相同列（同为字符偏移 5）。
        activate(&view, cx, ids[2], 5);
        assert_eq!(cursor(&view, cx), 5);
        assert!(arrow(&view, cx, "down", 5));
        assert_eq!(active_index(&view, cx), Some(3));
        assert_eq!(cursor(&view, cx), 5);
        assert!(arrow(&view, cx, "up", 5));
        assert_eq!(active_index(&view, cx), Some(2));
        assert_eq!(cursor(&view, cx), 5);

        // 代码块：首行 ↑ 跳上一块，末行 ↓ 跳下一块，左右在 content 边界跳出。
        let code_id = ids[1];
        let code_content_len = view.read_with(cx, |view, _| {
            let doc = view.markdown.borrow();
            let block = doc.blocks.iter().find(|block| block.id == code_id).unwrap();
            editable_parts(block).unwrap().content.len()
        });
        activate(&view, cx, code_id, 0);
        assert!(arrow(&view, cx, "left", 0));
        assert_eq!(active_index(&view, cx), Some(0));
        let prev_end = view.read_with(cx, |view, _| {
            let doc = view.markdown.borrow();
            editable_parts(&doc.blocks[0]).unwrap().content.len()
        });
        assert_eq!(cursor(&view, cx), prev_end);

        activate(&view, cx, code_id, code_content_len);
        assert!(arrow(&view, cx, "right", code_content_len));
        assert_eq!(active_index(&view, cx), Some(2));
        assert_eq!(cursor(&view, cx), 0);

        // 代码块内：首行 ↑ 跳出，次行 ↑ 不拦截；末行 ↓ 跳出，首行 ↓ 不拦截。
        activate(&view, cx, code_id, 0);
        assert!(arrow(&view, cx, "up", 0));
        assert_eq!(active_index(&view, cx), Some(0));

        let second_line = view.read_with(cx, |view, _| {
            let doc = view.markdown.borrow();
            let block = doc.blocks.iter().find(|block| block.id == code_id).unwrap();
            editable_parts(block).unwrap().content.find('\n').unwrap() + 1
        });
        activate(&view, cx, code_id, second_line);
        assert!(!arrow(&view, cx, "up", second_line));
        assert_eq!(active_index(&view, cx), Some(1));
        activate(&view, cx, code_id, 0);
        assert!(!arrow(&view, cx, "down", 0));
        assert_eq!(active_index(&view, cx), Some(1));

        activate(&view, cx, code_id, code_content_len);
        assert!(arrow(&view, cx, "down", code_content_len));
        assert_eq!(active_index(&view, cx), Some(2));
        assert!(cursor(&view, cx) > 0);

        // 标题标记已隐藏：从标题首行 ↑ 回到正文时按左边距归零，落在列 0。
        activate(&view, cx, ids[4], 0);
        assert!(arrow(&view, cx, "up", 0));
        assert_eq!(active_index(&view, cx), Some(3));
        assert_eq!(cursor(&view, cx), 0);
    }

    #[test]
    fn list_depths_track_nesting_and_reset() {
        let parsed = MarkdownText::parse(
            "- 一\n  - 二\n    - 三\n- 四\n\n段落\n\n1. 一\n   1. 嵌套\n2. 二\n",
        );
        let depths = compute_list_depths(&parsed.blocks);
        assert_eq!(
            depths,
            vec![
                Some(0),
                Some(1),
                Some(2),
                Some(0),
                None,
                Some(0),
                Some(1),
                Some(0),
            ]
        );
    }

    #[test]
    fn structural_source_detection() {
        assert!(!super::is_structural_source("普通段落"));
        assert!(!super::is_structural_source("- 列表项"));
        assert!(!super::is_structural_source("> 引用"));
        assert!(super::is_structural_source("第一段\n\n第二段"));
        assert!(super::is_structural_source("## 标题\n正文"));
        assert!(super::is_structural_source(""));
    }
}

#[cfg(test)]
mod table_tests {
    use super::MarkdownView;
    use gpui_kit::EntityInputHandler as _;

    fn table_fixture<'a>(
        cx: &'a mut gpui_kit::TestAppContext,
    ) -> (
        gpui_kit::Entity<MarkdownView>,
        &'a mut gpui_kit::VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx, crate::theme::ThemeMode::Light);
        });
        let source = "| 名称 | 数量 |\n| --- | ---: |\n| 苹果 | 3 |\n\n下一段\n";
        let (view, cx) = cx.add_window_view(|_, cx| MarkdownView::new(source, None, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        (view, cx)
    }

    fn activate_cell(
        view: &gpui_kit::Entity<MarkdownView>,
        cx: &mut gpui_kit::VisualTestContext,
        row: usize,
        col: usize,
    ) -> u64 {
        let id = view.read_with(cx, |view, _| {
            view.markdown
                .borrow()
                .blocks
                .iter()
                .find(|block| matches!(block.kind, crate::markdown::model::BlockKind::Table))
                .map(|block| block.id)
                .unwrap()
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.activate_table_cell(id, row, col, 0, window, cx);
            });
        });
        id
    }

    fn type_text(
        view: &gpui_kit::Entity<MarkdownView>,
        cx: &mut gpui_kit::VisualTestContext,
        text: &str,
    ) {
        cx.update(|window, cx| {
            let editor = view.read_with(cx, |view, _| view.editor.clone()).unwrap();
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(None, text, window, cx);
            });
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn cell_typing_writes_back_and_tab_moves(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = table_fixture(cx);
        activate_cell(&view, cx, 1, 0);
        type_text(&view, cx, "梨");
        // 写回是规范对齐的表格源码（格内文字变了，分隔行不变）。
        let text = view.read_with(cx, |view, _| view.text());
        assert!(
            text.contains("| 梨苹果 |"),
            "cell text should be written back: {text}"
        );
        // Tab 移到下一格（同一行）。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.handle_table_key("tab", false, true, 1, window, cx));
            });
        });
        view.read_with(cx, |view, _| {
            let active = view.active.as_ref().unwrap();
            assert_eq!(active.cell, Some((1, 1)));
        });
        // Enter 移到下一行同列；最后一行 Enter 追加一行。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.handle_table_key("enter", false, true, 1, window, cx));
            });
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.active.as_ref().unwrap().cell, Some((2, 1)));
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.handle_table_key("enter", false, true, 1, window, cx));
            });
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.active.as_ref().unwrap().cell, Some((3, 1)));
            assert_eq!(
                view.text(),
                "| 名称   | 数量 |\n| ---    | ---: |\n| 梨苹果 |    3 |\n|        |      |\n|        |      |\n\n下一段\n"
            );
        });
    }

    #[gpui_kit::test]
    fn shift_enter_writes_br_and_pending_bold_applies(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = table_fixture(cx);
        activate_cell(&view, cx, 1, 0);
        // 无选区 ⌘B → 待输入粗体，下一次输入带上样式。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.apply_format_command(super::FormatCommand::Bold, window, cx));
            });
        });
        type_text(&view, cx, "梨");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.handle_table_key("enter", true, true, 1, window, cx));
            });
        });
        type_text(&view, cx, "二行");
        let text = view.read_with(cx, |view, _| view.text());
        assert!(
            text.contains("| **梨**<br>二行苹果 |"),
            "pending bold and <br> should be written: {text}"
        );
    }

    #[gpui_kit::test]
    fn table_search_text_joins_cells_and_align_toggles(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = table_fixture(cx);
        // 查找文本 = 各格 plain 按换行拼接。
        view.read_with(cx, |view, _| {
            let doc = view.markdown.borrow();
            let block = doc
                .blocks
                .iter()
                .find(|block| matches!(block.kind, crate::markdown::model::BlockKind::Table))
                .unwrap();
            assert_eq!(
                MarkdownView::block_search_text(block),
                "名称\n数量\n苹果\n3"
            );
        });
        // 对齐切换：设置后再点一次恢复默认。
        let id = activate_cell(&view, cx, 0, 1);
        let ret = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.table_toggle_align(crate::markdown::table::Align::Center, window, cx)
            })
        });
        assert!(ret, "toggle align should apply");
        assert!(
            view.read_with(cx, |view, _| view.text()).contains(":---:"),
            "center align should be set"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.table_toggle_align(crate::markdown::table::Align::Center, window, cx));
            });
        });
        // 再次点击同一对齐恢复默认（None）。
        let text = view.read_with(cx, |view, _| view.text());
        assert!(!text.contains(":---:"), "center align should reset: {text}");
        assert!(text.contains("| --- "), "separator back to default: {text}");
        let _ = id;
    }
}
