//! Markdown 块渲染：把块模型绘制为 gpui 元素（含活动块编辑器容器与查找高亮）。
//!
//! 纯数据类型（缓存、表格解析、块正文化）放在这里，`MarkdownView` 持有
//! `RenderCache` 与虚拟列表状态。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Editor as BaseEditor, EditorLineNumberRenderer, EditorState};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::editor::markdown_view::MarkdownView;
use crate::markdown::highlight;
use crate::markdown::inline_doc::{InlineDoc, Segment};
use crate::markdown::model::{Block, BlockId, BlockKind, dequote_source};
use crate::markdown::table::{Align, Table};
use crate::shell::*;
use crate::theme::{self, Palette};

/// 相邻引用子块是否同组（渲染时竖条贯通、组内不加重叠边距）：
/// 相邻两块都是结构化引用，且块间 gap 只有一个换行（无空行）。
pub(crate) fn compute_quote_edges(blocks: &[Block]) -> Vec<(bool, bool)> {
    let is_quote =
        |kind: &BlockKind| matches!(kind, BlockKind::Quote { .. });
    let mut starts = vec![true; blocks.len()];
    let mut ends = vec![true; blocks.len()];
    for index in 1..blocks.len() {
        let joined = is_quote(&blocks[index - 1].kind)
            && is_quote(&blocks[index].kind)
            && !blocks[index].gap.contains("\n\n")
            && blocks[index].gap.chars().all(|ch| ch == '\n');
        if joined {
            ends[index - 1] = false;
            starts[index] = false;
        }
    }
    starts.into_iter().zip(ends).collect()
}

// ---- 解析缓存 ----

pub struct CodeData {
    pub text: String,
    pub names: Vec<(Range<usize>, &'static str)>,
}

/// 兼容旧名：列对齐直接复用 `markdown::table::Align`。
pub type TableAlign = Align;

pub struct TableData {
    pub aligns: Vec<Align>,
    pub header: Vec<InlineDoc>,
    pub rows: Vec<Vec<InlineDoc>>,
}

/// 表格布局：列宽 / 每格单行文字宽 / 行高 / 总尺寸（像素）。
pub struct TableLayout {
    /// 每列宽（含左右内边距，不含列间 1px 边框）。
    pub widths: Vec<f32>,
    /// 每格单行文字宽（row-major，含表头行）。
    pub text_widths: Vec<f32>,
    /// 每行高（含上下内边距，不含行间 1px 边框）。
    pub row_heights: Vec<f32>,
    /// 表格总宽（不含外框 1px 边框）。
    pub total_width: f32,
    /// 表格总高（不含外框 1px 边框）。
    pub total_height: f32,
    /// 总宽超出内容列宽且各列已到最小宽度：整表横向滚动。
    pub scrollable: bool,
}

/// 按 BlockId + source 缓存的解析结果，源文本变化时自动失效。
#[derive(Default)]
pub struct RenderCache {
    inline: HashMap<BlockId, (String, Rc<InlineDoc>)>,
    code: HashMap<BlockId, (String, Rc<CodeData>)>,
    table: HashMap<BlockId, (String, Option<Rc<TableData>>)>,
    table_layout: HashMap<BlockId, (String, Rc<TableLayout>)>,
    image_dims: HashMap<PathBuf, Option<(f32, f32)>>,
    /// 已派发过转换请求的公式键（避免每帧重复派发轮询任务）。
    math_requested: std::collections::HashSet<crate::markdown::math::MathKey>,
}

impl RenderCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.inline.clear();
        self.code.clear();
        self.table.clear();
        self.table_layout.clear();
        self.image_dims.clear();
        self.math_requested.clear();
    }

    /// 本地图片的原始像素尺寸（只读文件头，结果按路径缓存）。
    pub fn image_dimensions(&mut self, path: &PathBuf) -> Option<(f32, f32)> {
        if let Some(cached) = self.image_dims.get(path) {
            return *cached;
        }
        let dims = image::image_dimensions(path)
            .ok()
            .map(|(width, height)| (width as f32, height as f32))
            .filter(|(width, height)| *width > 0.0 && *height > 0.0);
        self.image_dims.insert(path.clone(), dims);
        dims
    }

    pub fn inline_for(&mut self, block: &Block) -> Rc<InlineDoc> {
        if let Some((source, cached)) = self.inline.get(&block.id)
            && source == &block.source
        {
            return cached.clone();
        }
        let parsed = Rc::new(InlineDoc::parse(&block_inline_source(block), None));
        self.inline
            .insert(block.id, (block.source.clone(), parsed.clone()));
        parsed
    }

    pub fn code_for(&mut self, block: &Block) -> Rc<CodeData> {
        if let Some((source, cached)) = self.code.get(&block.id)
            && source == &block.source
        {
            return cached.clone();
        }
        let (lang, text) = match &block.kind {
            BlockKind::Code { lang, .. } => (lang.clone(), code_content(&block.source, &block.kind)),
            _ => (String::new(), block.source.clone()),
        };
        let names = highlight::highlight_names(&lang, &text);
        let data = Rc::new(CodeData { text, names });
        self.code
            .insert(block.id, (block.source.clone(), data.clone()));
        data
    }

    pub fn table_for(&mut self, block: &Block) -> Option<Rc<TableData>> {
        if let Some((source, cached)) = self.table.get(&block.id)
            && source == &block.source
        {
            return cached.clone();
        }
        let parsed = parse_table(&block.source).map(Rc::new);
        self.table
            .insert(block.id, (block.source.clone(), parsed.clone()));
        parsed
    }

    /// 表格布局（按块源码 + 活动格内容缓存，宽度与行高用文字系统实测）。
    /// `active = (row, col, 编辑器当前文本, 行内模型)`；非表格块返回 `None`。
    pub fn table_layout(
        &mut self,
        block: &Block,
        table: &TableData,
        content_width: f32,
        active: Option<(usize, usize, String, InlineDoc)>,
        palette: &'static Palette,
        window: &Window,
    ) -> Option<Rc<TableLayout>> {
        let key = match &active {
            Some((row, col, content, _)) => format!(
                "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
                block.source, row, col, content, content_width
            ),
            None => format!("{}\u{1}{}\u{1}-", block.source, content_width),
        };
        if let Some((cached_key, layout)) = self.table_layout.get(&block.id)
            && *cached_key == key
        {
            return Some(layout.clone());
        }
        let layout = Rc::new(compute_table_layout(
            table, content_width, active, palette, window,
        ));
        self.table_layout.insert(block.id, (key, layout.clone()));
        Some(layout)
    }
}

/// 表格布局计算：列宽按各格单行文字最大宽 + 内边距（最小 72px）；
/// 总宽超出内容列宽时从最宽列起收缩，全部到最小宽度仍放不下则横向滚动；
/// 行高取该行各格换行后行数的最大值（活动格按编辑器文本实测）。
fn compute_table_layout(
    table: &TableData,
    content_width: f32,
    active: Option<(usize, usize, String, InlineDoc)>,
    palette: &'static Palette,
    window: &Window,
) -> TableLayout {
    let columns = table.aligns.len().max(1);
    let rows_total = table.rows.len() + 1;
    let font_size = z(MARKDOWN_TABLE_FONT_SIZE);
    let line_height = z(MARKDOWN_TABLE_LINE_HEIGHT);
    let cell_color = |row: usize| {
        if row == 0 {
            palette.heading
        } else {
            palette.prose
        }
    };
    let cell_weight = |row: usize| {
        if row == 0 {
            FONT_WEIGHT_SEMIBOLD
        } else {
            FONT_WEIGHT_REGULAR
        }
    };
    let cell_doc = |row: usize, col: usize| -> InlineDoc {
        if row == 0 {
            table
                .header
                .get(col)
                .cloned()
                .unwrap_or_else(|| InlineDoc::parse("", None))
        } else {
            table
                .rows
                .get(row - 1)
                .and_then(|cells| cells.get(col))
                .cloned()
                .unwrap_or_else(|| InlineDoc::parse("", None))
        }
    };
    // 单行文字宽度：按渲染态字体实测（无换行，取各行最大）。
    let measure_width = |doc: &InlineDoc, weight: f32, color: Hsla| -> f32 {
        if doc.plain.is_empty() {
            return 0.0;
        }
        let runs = build_doc_text_runs(doc, weight, color, None, palette);
        match window.text_system().shape_text(
            SharedString::from(doc.plain.clone()),
            px(font_size),
            &runs,
            None,
            None,
        ) {
            Ok(lines) => lines
                .iter()
                .map(|line| line.unwrapped_layout.width.as_f32())
                .fold(0.0f32, f32::max),
            Err(_) => 0.0,
        }
    };
    let mut text_widths = Vec::with_capacity(rows_total * columns);
    for row in 0..rows_total {
        for col in 0..columns {
            let width = match &active {
                // 活动格按编辑器当前文本实测（组词期间与模型不同）。
                Some((ar, ac, content, inline)) if *ar == row && *ac == col => {
                    let weight = cell_weight(row);
                    measure_width(inline, weight, cell_color(row))
                        .max(measure_width(
                            &InlineDoc::parse(content, None),
                            weight,
                            cell_color(row),
                        ))
                }
                _ => measure_width(&cell_doc(row, col), cell_weight(row), cell_color(row)),
            };
            text_widths.push(width);
        }
    }
    // 列宽 = max(格文字宽) + 左右内边距，下限 72px。
    let mut widths = vec![z(MARKDOWN_TABLE_MIN_COL_WIDTH); columns];
    for col in 0..columns {
        let mut max = 0.0f32;
        for row in 0..rows_total {
            max = max.max(text_widths[row * columns + col]);
        }
        widths[col] = (max + z(MARKDOWN_TABLE_CELL_PADDING_X) * 2.0)
            .max(z(MARKDOWN_TABLE_MIN_COL_WIDTH));
    }
    // 可用宽度（外框左右各 1px + 列间边框）。
    let borders_x = (columns.saturating_sub(1)) as f32;
    let available = (content_width - 2.0).max(1.0) - borders_x;
    let mut scrollable = false;
    if widths.iter().sum::<f32>() > available {
        // 从最宽列起收缩到最小宽度；仍放不下则横向滚动。
        loop {
            let sum: f32 = widths.iter().sum();
            if sum <= available {
                break;
            }
            let Some(widest) = widths
                .iter()
                .enumerate()
                .filter(|(_, w)| **w > z(MARKDOWN_TABLE_MIN_COL_WIDTH) + 0.5)
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(index, _)| index)
            else {
                scrollable = true;
                break;
            };
            widths[widest] = (widths[widest] - (sum - available))
                .max(z(MARKDOWN_TABLE_MIN_COL_WIDTH));
        }
    }
    let inner_width = |col: usize| -> f32 {
        (widths[col]
            - z(MARKDOWN_TABLE_CELL_PADDING_X) * 2.0
            - if col + 1 == columns { 0.0 } else { STROKE_WIDTH })
        .max(1.0)
    };
    // 行高：各格换行行数 × 行高 + 上下内边距，行内取最大。
    let measure_rows = |doc: &InlineDoc, weight: f32, col: usize| -> usize {
        if doc.plain.is_empty() {
            return 1;
        }
        let runs = build_doc_text_runs(doc, weight, cell_color(0), None, palette);
        if runs.is_empty() {
            return 1;
        }
        match window.text_system().shape_text(
            SharedString::from(doc.plain.clone()),
            px(font_size),
            &runs,
            Some(px(inner_width(col))),
            None,
        ) {
            Ok(lines) => lines
                .iter()
                .map(|line| 1 + line.wrap_boundaries.len())
                .sum::<usize>()
                .max(1),
            Err(_) => 1,
        }
    };
    let mut row_heights = Vec::with_capacity(rows_total);
    for row in 0..rows_total {
        let mut height = 0.0f32;
        for col in 0..columns {
            let lines = match &active {
                Some((ar, ac, content, inline)) if *ar == row && *ac == col => {
                    let doc = if inline.plain == content.as_str() {
                        inline.clone()
                    } else {
                        InlineDoc::parse(content, None)
                    };
                    measure_rows(&doc, cell_weight(row), col)
                }
                _ => {
                    let doc = cell_doc(row, col);
                    measure_rows(&doc, cell_weight(row), col)
                }
            };
            height = height
                .max(lines as f32 * line_height + z(MARKDOWN_TABLE_CELL_PADDING_Y) * 2.0);
        }
        row_heights.push(height);
    }
    let total_width: f32 = widths.iter().sum::<f32>() + borders_x;
    let total_height: f32 =
        row_heights.iter().sum::<f32>() + (rows_total.saturating_sub(1)) as f32;
    TableLayout {
        widths,
        text_widths,
        row_heights,
        total_width,
        total_height,
        scrollable,
    }
}

// ---- 块正文提取 ----

/// 供行内渲染 / 字数统计使用的块正文（去掉块级标记）。
pub fn block_inline_source(block: &Block) -> String {
    match &block.kind {
        BlockKind::Heading { level } => heading_content(&block.source, *level),
        BlockKind::Paragraph { indent } => paragraph_content(&block.source, *indent),
        BlockKind::ListItem { .. } => list_item_content(&block.source),
        BlockKind::Blockquote => blockquote_content(&block.source),
        BlockKind::Quote { quote_prefix, .. } => {
            dequote_source(&block.source, quote_prefix)
        }
        BlockKind::Image { alt, .. } => alt.clone(),
        BlockKind::Rule => String::new(),
        BlockKind::Math => crate::markdown::model::math_tex(&block.source),
        BlockKind::Code { .. } | BlockKind::Table | BlockKind::Raw | BlockKind::FrontMatter => {
            block.source.clone()
        }
    }
}

/// 引用子块的内层块（共享块 id，渲染缓存与激活定位沿用同一 id）。
pub(crate) fn quote_inner_block(block: &Block) -> Block {
    let (quote_prefix, inner) = block.kind.quote_info().expect("quote kind");
    Block {
        id: block.id,
        gap: String::new(),
        source: dequote_source(&block.source, quote_prefix),
        kind: inner.clone(),
    }
}

/// 所见即所得模式下的字数统计：按块取“渲染后的纯文本”。
pub fn block_plain_text(block: &Block) -> String {
    match &block.kind {
        BlockKind::Heading { level } => {
            InlineDoc::parse(&heading_content(&block.source, *level), None).plain
        }
        BlockKind::Paragraph { indent } => {
            InlineDoc::parse(&paragraph_content(&block.source, *indent), None).plain
        }
        BlockKind::ListItem { .. } => {
            InlineDoc::parse(&list_item_content(&block.source), None).plain
        }
        BlockKind::Blockquote => InlineDoc::parse(&blockquote_content(&block.source), None).plain,
        BlockKind::Quote { .. } => {
            let inner_block = quote_inner_block(block);
            block_plain_text(&inner_block)
        }
        BlockKind::Code { .. } => code_content(&block.source, &block.kind),
        BlockKind::Table => match parse_table(&block.source) {
            Some(table) => {
                let mut text = String::new();
                for cell in &table.header {
                    text.push_str(&cell.plain);
                    text.push(' ');
                }
                for row in &table.rows {
                    for cell in row {
                        text.push_str(&cell.plain);
                        text.push(' ');
                    }
                }
                text
            }
            None => String::new(),
        },
        BlockKind::Image { alt, .. } => alt.clone(),
        BlockKind::Rule => String::new(),
        // 公式块沿用代码块口径：TeX 源码计入字数与字符数。
        BlockKind::Math => crate::markdown::model::math_tex(&block.source),
        BlockKind::Raw | BlockKind::FrontMatter => block.source.clone(),
    }
}

/// 标题正文：ATX 去掉 `#` 前缀与可选的闭合 `#`，Setext 去掉下一行的下划线。
pub fn heading_content(source: &str, level: u8) -> String {
    let lines: Vec<&str> = source.split('\n').collect();
    if lines.len() > 1 {
        let last = lines.last().copied().unwrap_or("").trim();
        let setext = !last.is_empty()
            && ((last.chars().all(|ch| ch == '=') && level == 1)
                || (last.chars().all(|ch| ch == '-') && level == 2));
        if setext {
            return lines[..lines.len() - 1].join("\n");
        }
    }
    let line = lines.first().copied().unwrap_or("");
    let trimmed = line.trim_start_matches([' ', '\t']);
    let after_hashes = trimmed.trim_start_matches('#');
    let after_hashes = after_hashes
        .strip_prefix([' ', '\t'])
        .unwrap_or(after_hashes);
    let trimmed_end = after_hashes.trim_end();
    let without_closing = if trimmed_end.ends_with('#') {
        let rest = trimmed_end.trim_end_matches('#');
        if rest.is_empty() || rest.ends_with([' ', '\t']) {
            rest.trim_end()
        } else {
            trimmed_end
        }
    } else {
        trimmed_end
    };
    without_closing.trim().to_string()
}

/// 段落正文：去掉首行缩进。
pub fn paragraph_content(source: &str, _indent: usize) -> String {
    let mut lines = source.split('\n');
    let first = lines.next().unwrap_or("").trim_start_matches([' ', '\t']);
    let mut out = first.to_string();
    for line in lines {
        out.push('\n');
        out.push_str(line);
    }
    out
}

/// 列表项正文：去掉缩进、列表标记、任务标记及后续空白。
pub fn list_item_content(source: &str) -> String {
    let mut lines = source.split('\n');
    let first = lines.next().unwrap_or("");
    let mut rest = first.trim_start_matches([' ', '\t']);
    rest = strip_list_marker(rest).trim_start_matches([' ', '\t']);
    if let Some(after_task) = strip_task_marker(rest) {
        rest = after_task.trim_start_matches([' ', '\t']);
    }
    let mut out = rest.to_string();
    for line in lines {
        out.push('\n');
        out.push_str(line.trim_start_matches([' ', '\t']));
    }
    out
}

fn strip_list_marker(line: &str) -> &str {
    if let Some(rest) = line
        .strip_prefix('-')
        .or_else(|| line.strip_prefix('*'))
        .or_else(|| line.strip_prefix('+'))
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
    {
        return rest;
    }
    let digits = line.bytes().take_while(|byte| byte.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(rest) = rest
            .strip_prefix('.')
            .or_else(|| rest.strip_prefix(')'))
            && (rest.is_empty() || rest.starts_with([' ', '\t']))
        {
            return rest;
        }
    }
    line
}

fn strip_task_marker(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'['
        && bytes[2] == b']'
        && matches!(bytes[1], b' ' | b'x' | b'X')
    {
        Some(&text[3..])
    } else {
        None
    }
}

/// 引用正文：逐行去掉 `>` 前缀后合并渲染。
pub fn blockquote_content(source: &str) -> String {
    source
        .split('\n')
        .map(strip_quote_prefix)
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_quote_prefix(line: &str) -> &str {
    let trimmed = line.trim_start_matches(' ');
    if let Some(rest) = trimmed.strip_prefix('>') {
        rest.strip_prefix(' ').unwrap_or(rest)
    } else {
        line
    }
}

/// 代码块正文：围栏块去掉首尾围栏与围栏缩进，缩进块去掉 4 列缩进。
pub fn code_content(source: &str, kind: &BlockKind) -> String {
    let fenced = matches!(
        kind,
        BlockKind::Code {
            fenced: true,
            ..
        }
    );
    if !fenced {
        if matches!(
            kind,
            BlockKind::Code {
                fenced: false,
                ..
            }
        ) {
            return source
                .split('\n')
                .map(|line| strip_indent_columns(line, 4))
                .collect::<Vec<_>>()
                .join("\n");
        }
        return source.to_string();
    }

    let lines: Vec<&str> = source.split('\n').collect();
    if lines.is_empty() {
        return String::new();
    }
    let opening = lines[0];
    let opening_indent = leading_spaces(opening);
    let opening_trimmed = &opening[opening_indent..];
    let fence_char = opening_trimmed.chars().next().unwrap_or('`');
    let fence_len = opening_trimmed
        .chars()
        .take_while(|ch| *ch == fence_char)
        .count();
    let mut end = lines.len();
    if lines.len() >= 2 {
        let last = lines[lines.len() - 1];
        let last_trimmed = last.trim_start_matches(' ');
        let closing_len = last_trimmed
            .chars()
            .take_while(|ch| *ch == fence_char)
            .count();
        if closing_len >= fence_len
            && last_trimmed[closing_len..].chars().all(char::is_whitespace)
        {
            end -= 1;
        }
    }
    lines[1..end]
        .iter()
        .map(|line| strip_indent_columns(line, opening_indent))
        .collect::<Vec<_>>()
        .join("\n")
}

fn leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

fn strip_indent_columns(line: &str, columns: usize) -> &str {
    let mut removed = 0usize;
    let mut index = 0usize;
    for (offset, ch) in line.char_indices() {
        let width = match ch {
            ' ' => 1,
            '\t' => 4 - (removed % 4),
            _ => break,
        };
        if removed + width > columns {
            break;
        }
        removed += width;
        index = offset + ch.len_utf8();
    }
    &line[index..]
}

/// 解析表格源文本（复用 `markdown::table` 的纯函数模型）。
/// 非法表格返回 `None`。
pub fn parse_table(source: &str) -> Option<TableData> {
    let table = Table::parse(source)?;
    let columns = table.col_count();
    let mut rows = table.rows.iter();
    let header = rows
        .next()?
        .iter()
        .take(columns)
        .map(|cell| InlineDoc::parse(cell, None))
        .collect::<Vec<_>>();
    let rows = rows
        .map(|row| {
            row.iter()
                .take(columns)
                .map(|cell| InlineDoc::parse(cell, None))
                .collect::<Vec<_>>()
        })
        .collect();
    Some(TableData {
        aligns: table.aligns,
        header,
        rows,
    })
}

// ---- 渲染上下文与入口 ----

pub struct RenderContext {
    pub palette: &'static Palette,
    pub doc_dir: Option<PathBuf>,
    pub hovered: Option<(u64, Range<usize>)>,
    pub weak_view: WeakEntity<MarkdownView>,
    pub cache: Rc<RefCell<RenderCache>>,
    /// 本帧内容列宽度（用于图片按列宽收缩）。
    pub content_width: f32,
    /// 查找匹配高亮：块 id + 该块可见文字范围。
    pub find_matches: Vec<(BlockId, Range<usize>)>,
    pub find_current: Option<(BlockId, Range<usize>)>,
    /// 活动表格的窗口坐标（浮动工具栏定位用）。
    pub table_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 活动表格块 id（活动格右键菜单构建用）。
    pub active_table_block_id: Option<BlockId>,
    /// 每个块是否处于引用组的首/尾位置（竖条贯通与边距用）。
    pub quote_edges: Rc<Vec<(bool, bool)>>,
}

const INLINE_KEY_STRIDE: u64 = 1 << 20;

fn inline_key(block_id: BlockId) -> u64 {
    block_id.wrapping_mul(INLINE_KEY_STRIDE)
}

pub fn render_block(
    block: &Block,
    index: usize,
    list_depth: Option<usize>,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    match &block.kind {
        BlockKind::Heading { level } => {
            let style = heading_style(*level, palette);
            let inline = ctx.cache.borrow_mut().inline_for(block);
            let mut root = block_outer(index, style.margin_top, style.margin_bottom).child(
                render_inline_block(
                    Some(block.id),
                    inline_key(block.id),
                    &inline,
                    style.font_size,
                    style.line_height,
                    style.font_weight,
                    style.color,
                    ctx,
                    window,
                    cx,
                ),
            );
            if let Some(gap) = style.rule_gap {
                root = root.child(
                    div()
                        .w_full()
                        .h(px(STROKE_WIDTH))
                        .mt(px(gap))
                        .bg(palette.border),
                );
            }
            root.into_any_element()
        }
        BlockKind::Paragraph { .. } => {
            let inline = ctx.cache.borrow_mut().inline_for(block);
            block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN))
                .child(render_inline_block(
                    Some(block.id),
                    inline_key(block.id),
                    &inline,
                    z(MARKDOWN_PROSE_FONT_SIZE),
                    z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                    FONT_WEIGHT_REGULAR,
                    palette.prose,
                    ctx,
                    window,
                    cx,
                ))
                .into_any_element()
        }
        BlockKind::ListItem {
            ordered,
            number,
            indent,
            task,
        } => {
            let depth = list_depth.unwrap_or_else(|| *indent / 2);
            let line_height = z(MARKDOWN_PROSE_LINE_HEIGHT_PX);
            let checked = matches!(task, Some(true));
            let color = if checked {
                palette.fg_muted
            } else {
                palette.prose
            };
            let inline = ctx.cache.borrow_mut().inline_for(block);
            let marker = render_list_marker(
                block.id,
                depth,
                *ordered,
                *number,
                *task,
                palette,
                ctx,
            );
            let marker_align = if task.is_none() && *ordered {
                div().justify_end()
            } else {
                div().justify_center()
            };
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(z(MARKDOWN_LIST_MARKER_GAP)))
                .pl(px(depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)))
                .child(
                    marker_align
                        .w(px(z(MARKDOWN_LIST_MARKER_COLUMN)))
                        .flex_shrink_0()
                        .h(px(line_height))
                        .flex()
                        .items_center()
                        .child(marker),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(render_inline_block(
                            Some(block.id),
                            inline_key(block.id),
                            &inline,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            line_height,
                            FONT_WEIGHT_REGULAR,
                            color,
                            ctx,
                            window,
                            cx,
                        )),
                );
            block_outer(index, 0., z(MARKDOWN_LIST_ITEM_GAP))
                .child(row)
                .into_any_element()
        }
        BlockKind::Blockquote => {
            let inline = ctx.cache.borrow_mut().inline_for(block);
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(z(MARKDOWN_QUOTE_BAR_WIDTH)))
                        .flex_shrink_0()
                        .bg(palette.quote_border)
                        .rounded(px(z(MARKDOWN_QUOTE_BAR_RADIUS))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .pl(px(z(MARKDOWN_QUOTE_PADDING_LEFT)))
                        .child(render_inline_block(
                            Some(block.id),
                            inline_key(block.id),
                            &inline,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                            FONT_WEIGHT_REGULAR,
                            palette.muted_text,
                            ctx,
                            window,
                            cx,
                        )),
                );
            block_outer(
                index,
                z(MARKDOWN_QUOTE_MARGIN),
                z(MARKDOWN_QUOTE_MARGIN),
            )
            .child(row)
            .into_any_element()
        }
        BlockKind::Quote { level, .. } => {
            // 引用子块：外侧竖条属于容器（每层一条竖条 + 一级缩进），内层按
            // 结构类别渲染；同组相邻子块竖条贯通（首尾才有圆角与外边距）。
            let inner_block = quote_inner_block(block);
            let (group_start, group_end) = ctx
                .quote_edges
                .get(index)
                .copied()
                .unwrap_or((true, true));
            let standalone = group_start && group_end;
            let mut row = render_quote_body(&inner_block, index, ctx, window, cx);
            for depth in 0..*level {
                row = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(quote_bar(palette, standalone && depth + 1 == *level))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .pl(px(z(MARKDOWN_QUOTE_PADDING_LEFT)))
                            .child(row),
                    )
                    .into_any_element();
            }
            block_outer(
                index,
                (group_start && index > 0)
                    .then_some(z(MARKDOWN_QUOTE_MARGIN))
                    .unwrap_or(0.),
                group_end.then_some(z(MARKDOWN_QUOTE_MARGIN)).unwrap_or(0.),
            )
            .child(row)
            .into_any_element()
        }
        BlockKind::Code { lang, fenced } => {
            let data = ctx.cache.borrow_mut().code_for(block);
            let label = if *fenced && !lang.is_empty() {
                Some(lang.clone())
            } else {
                None
            };
            let code = render_code_text(&data, palette, cx, window);
            block_outer(
                index,
                z(MARKDOWN_CODE_MARGIN),
                z(MARKDOWN_CODE_MARGIN),
            )
            .child(code_block_frame(label, code, palette))
            .into_any_element()
        }
        BlockKind::Math => {
            render_math_block(block, index, ctx, window, cx)
        }
        BlockKind::Raw => {
            let data = Rc::new(CodeData {
                text: block.source.clone(),
                names: Vec::new(),
            });
            let code = render_code_text(&data, palette, cx, window);
            block_outer(
                index,
                z(MARKDOWN_CODE_MARGIN),
                z(MARKDOWN_CODE_MARGIN),
            )
            .child(code_block_frame(Some("HTML".to_string()), code, palette))
            .into_any_element()
        }
        BlockKind::FrontMatter => {
            let data = Rc::new(CodeData {
                text: block.source.clone(),
                names: Vec::new(),
            });
            let code = render_code_text(&data, palette, cx, window);
            block_outer(index, 0., z(MARKDOWN_CODE_MARGIN))
                .child(code_block_frame(Some("YAML".to_string()), code, palette))
                .into_any_element()
        }
        BlockKind::Table => {
            // 先取出 Option 再 match：借用守卫不能横跨渲染（渲染内部还会再借缓存）。
            let table = ctx.cache.borrow_mut().table_for(block);
            match table {
                Some(table) => {
                    let el = render_table(block, &table, ctx, window, cx);
                    block_outer(
                        index,
                        z(MARKDOWN_TABLE_MARGIN),
                        z(MARKDOWN_TABLE_MARGIN),
                    )
                    .child(el)
                    .into_any_element()
                }
                None => {
                    let inline = ctx.cache.borrow_mut().inline_for(block);
                    block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN))
                        .child(render_inline_block(
                            Some(block.id),
                            inline_key(block.id),
                            &inline,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                            FONT_WEIGHT_REGULAR,
                            palette.prose,
                            ctx,
                            window,
                            cx,
                        ))
                        .into_any_element()
                }
            }
        }
        BlockKind::Rule => block_outer(index, z(MARKDOWN_RULE_MARGIN), z(MARKDOWN_RULE_MARGIN))
            .child(div().w_full().h(px(STROKE_WIDTH)).bg(palette.quote_border))
            .into_any_element(),
        BlockKind::Image { src, alt } => {
            render_image_block(block, index, src, alt, ctx, window, cx)
        }
    }
}

fn block_outer(index: usize, margin_top: f32, margin_bottom: f32) -> Div {
    let mut outer = div().w_full().flex().flex_col();
    if index > 0 && margin_top > 0.0 {
        outer = outer.mt(px(margin_top));
    }
    if margin_bottom > 0.0 {
        outer = outer.mb(px(margin_bottom));
    }
    outer
}

/// 引用竖条：属于引用容器而不是子块，同组相邻子块的竖条首尾贯通
/// （只有独立竖条带圆角）。
fn quote_bar(palette: &'static Palette, standalone: bool) -> Div {
    let mut bar = div()
        .w(px(z(MARKDOWN_QUOTE_BAR_WIDTH)))
        .flex_shrink_0()
        .bg(palette.quote_border);
    if standalone {
        bar = bar.rounded(px(z(MARKDOWN_QUOTE_BAR_RADIUS)));
    }
    bar
}

/// 引用子块的内层渲染：段落/列表沿用引用的弱化文字色，
/// 标题/代码/表格/分割线/嵌套引用复用外层对应的块渲染。
fn render_quote_body(
    inner_block: &Block,
    index: usize,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    match &inner_block.kind {
        BlockKind::Paragraph { .. } => {
            let inline = ctx.cache.borrow_mut().inline_for(inner_block);
            block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN))
                .child(render_inline_block(
                    Some(inner_block.id),
                    inline_key(inner_block.id),
                    &inline,
                    z(MARKDOWN_PROSE_FONT_SIZE),
                    z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                    FONT_WEIGHT_REGULAR,
                    palette.muted_text,
                    ctx,
                    window,
                    cx,
                ))
                .into_any_element()
        }
        BlockKind::ListItem {
            ordered,
            number,
            indent,
            task,
        } => {
            let depth = *indent / 2;
            let line_height = z(MARKDOWN_PROSE_LINE_HEIGHT_PX);
            let checked = matches!(task, Some(true));
            let color = if checked {
                palette.fg_muted
            } else {
                palette.muted_text
            };
            let inline = ctx.cache.borrow_mut().inline_for(inner_block);
            let marker = render_list_marker(
                inner_block.id,
                depth,
                *ordered,
                *number,
                *task,
                palette,
                ctx,
            );
            let marker_align = if task.is_none() && *ordered {
                div().justify_end()
            } else {
                div().justify_center()
            };
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(z(MARKDOWN_LIST_MARKER_GAP)))
                .pl(px(depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)))
                .child(
                    marker_align
                        .w(px(z(MARKDOWN_LIST_MARKER_COLUMN)))
                        .flex_shrink_0()
                        .h(px(line_height))
                        .flex()
                        .items_center()
                        .child(marker),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(render_inline_block(
                            Some(inner_block.id),
                            inline_key(inner_block.id),
                            &inline,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            line_height,
                            FONT_WEIGHT_REGULAR,
                            color,
                            ctx,
                            window,
                            cx,
                        )),
                );
            block_outer(index, 0., z(MARKDOWN_LIST_ITEM_GAP))
                .child(row)
                .into_any_element()
        }
        _ => render_block(inner_block, index, None, ctx, window, cx),
    }
}
pub(crate) struct HeadingMetrics {
    pub font_size: f32,
    pub line_height: f32,
    pub font_weight: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub rule_gap: Option<f32>,
    pub color: Hsla,
}

pub(crate) fn heading_style(level: u8, palette: &'static Palette) -> HeadingMetrics {
    match level {
        1 => HeadingMetrics {
            font_size: z(MARKDOWN_H1_FONT_SIZE),
            line_height: z(MARKDOWN_H1_LINE_HEIGHT),
            font_weight: MARKDOWN_H1_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H1_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H1_MARGIN_BOTTOM),
            rule_gap: Some(z(MARKDOWN_H1_RULE_GAP)),
            color: palette.heading,
        },
        2 => HeadingMetrics {
            font_size: z(MARKDOWN_H2_FONT_SIZE),
            line_height: z(MARKDOWN_H2_LINE_HEIGHT),
            font_weight: MARKDOWN_H2_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H2_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H2_MARGIN_BOTTOM),
            rule_gap: Some(z(MARKDOWN_H2_RULE_GAP)),
            color: palette.heading,
        },
        3 => HeadingMetrics {
            font_size: z(MARKDOWN_H3_FONT_SIZE),
            line_height: z(MARKDOWN_H3_LINE_HEIGHT),
            font_weight: MARKDOWN_H3_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H3_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H3_MARGIN_BOTTOM),
            rule_gap: None,
            color: palette.heading,
        },
        4 => HeadingMetrics {
            font_size: z(MARKDOWN_H4_FONT_SIZE),
            line_height: z(MARKDOWN_H4_LINE_HEIGHT),
            font_weight: MARKDOWN_H4_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H4_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H4_MARGIN_BOTTOM),
            rule_gap: None,
            color: palette.heading,
        },
        5 => HeadingMetrics {
            font_size: z(MARKDOWN_H5_FONT_SIZE),
            line_height: z(MARKDOWN_H5_LINE_HEIGHT),
            font_weight: MARKDOWN_H5_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H5_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H5_MARGIN_BOTTOM),
            rule_gap: None,
            color: palette.heading,
        },
        _ => HeadingMetrics {
            font_size: z(MARKDOWN_H6_FONT_SIZE),
            line_height: z(MARKDOWN_H6_LINE_HEIGHT),
            font_weight: MARKDOWN_H6_FONT_WEIGHT,
            margin_top: z(MARKDOWN_H6_MARGIN_TOP),
            margin_bottom: z(MARKDOWN_H6_MARGIN_BOTTOM),
            rule_gap: None,
            color: palette.fg_secondary,
        },
    }
}

fn render_list_marker(
    block_id: BlockId,
    depth: usize,
    ordered: bool,
    number: Option<u64>,
    task: Option<bool>,
    palette: &'static Palette,
    ctx: &RenderContext,
) -> AnyElement {
    match task {
        Some(checked) => task_marker(block_id, checked, palette, ctx),
        None if ordered => {
            let label = format!("{}.", number.unwrap_or(1));
            div()
                .text_size(px(z(MARKDOWN_PROSE_FONT_SIZE)))
                .line_height(px(z(MARKDOWN_PROSE_LINE_HEIGHT_PX)))
                .text_color(palette.list_marker)
                .child(label)
                .into_any_element()
        }
        None => {
            let bullet = ["•", "◦", "▪"][depth % 3];
            div()
                .text_size(px(z(MARKDOWN_PROSE_FONT_SIZE)))
                .line_height(px(z(MARKDOWN_PROSE_LINE_HEIGHT_PX)))
                .text_color(palette.list_marker)
                .child(bullet)
                .into_any_element()
        }
    }
}

fn task_marker(
    block_id: BlockId,
    checked: bool,
    palette: &'static Palette,
    ctx: &RenderContext,
) -> AnyElement {
    let weak_view = ctx.weak_view.clone();
    div()
        .id(("task-checkbox", block_id as usize))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
            cx.stop_propagation();
            if let Some(view) = weak_view.upgrade() {
                view.update(cx, |view, cx| view.toggle_task_block(block_id, cx));
            }
        })
        .child(task_checkbox(checked, palette))
        .into_any_element()
}

fn task_checkbox(checked: bool, palette: &'static Palette) -> AnyElement {
    let mut box_el = div()
        .size(px(z(MARKDOWN_TASK_BOX_SIZE)))
        .rounded(px(z(MARKDOWN_TASK_BOX_RADIUS)))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    if checked {
        box_el = box_el.bg(palette.accent).child(
            svg()
                .path(IconName::Check.path())
                .size(px(z(MARKDOWN_TASK_CHECK_ICON_SIZE)))
                .text_color(palette.check_mark),
        );
    } else {
        box_el = box_el
            .border(px(STROKE_WIDTH))
            .border_color(palette.fg_muted);
    }
    box_el.into_any_element()
}

// ---- 公式块渲染 ----

/// 公式块：就绪显示居中的矢量公式（主题色、随缩放矢量重排），TeX 报错时
/// 用错误色显示源码并悬停提示；转换中 / 引擎不可用时显示源码（无损回退）。
fn render_math_block(
    block: &Block,
    index: usize,
    ctx: &RenderContext,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let tex = crate::markdown::model::math_tex(&block.source);
    let font_px = z(MARKDOWN_PROSE_FONT_SIZE);
    let key = crate::markdown::math::MathKey::new(tex.clone(), true, font_px);
    let status = crate::markdown::math::status_for(&key, cx);
    if matches!(status, crate::markdown::math::MathStatus::Pending)
        && ctx
            .cache
            .borrow_mut()
            .math_requested
            .insert(key.clone())
    {
        crate::markdown::math::request_and_refresh(key, ctx.weak_view.clone(), cx);
    }
    let body = match &status {
        crate::markdown::math::MathStatus::Ready(svg) => math_svg_element(
            svg,
            ctx.content_width,
            palette.prose,
        ),
        crate::markdown::math::MathStatus::Pending => math_source_text(
            inline_key(block.id),
            &tex,
            palette.prose,
            None,
        ),
        crate::markdown::math::MathStatus::Failed(reason) => {
            let message = reason.clone();
            math_source_text(inline_key(block.id), &tex, palette.error, Some(message))
        }
    };
    block_outer(
        index,
        z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN),
        z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN),
    )
    .child(body)
    .into_any_element()
}

/// 居中的 SVG 公式：宽度超过内容列宽时等比缩小到列宽。
pub(crate) fn math_svg_element(
    math_svg: &crate::markdown::math::MathSvg,
    available_width: f32,
    color: Hsla,
) -> AnyElement {
    let mut width = math_svg.width;
    let mut height = math_svg.height;
    let max = available_width.max(1.0);
    if width > max && width > 0.0 {
        let scale = max / width;
        width = max;
        height *= scale;
    }
    div()
        .w_full()
        .flex()
        .justify_center()
        .py(px(2.0))
        .overflow_hidden()
        .child(
            svg()
                .data(math_svg.svg.as_bytes())
                .w(px(width.max(1.0)))
                .h(px(height.max(1.0)))
                .text_color(color),
        )
        .into_any_element()
}

/// 源码占位（转换中 / 报错 / 引擎不可用）。`error` 提供悬停提示文案。
fn math_source_text(
    hover_key: u64,
    tex: &str,
    color: Hsla,
    error: Option<String>,
) -> AnyElement {
    let styled = StyledText::new(SharedString::from(tex.to_string()));
    let mut element = div()
        .id(("math-src", hover_key as usize))
        .w_full()
        .flex()
        .justify_center()
        .py(px(2.0))
        .text_size(px(z(MARKDOWN_CODE_FONT_SIZE)))
        .font_family(crate::shell::mono_family())
        .line_height(px(z(MARKDOWN_CODE_LINE_HEIGHT_PX)))
        .text_color(color)
        .cursor_text()
        .child(styled);
    if let Some(message) = error {
        element = element.tooltip(move |window, cx| {
            Tooltip::new(message.clone()).build(window, cx)
        });
    }
    element.into_any_element()
}

fn code_block_frame(label: Option<String>, code: AnyElement, palette: &'static Palette) -> AnyElement {
    let mut frame = div()
        .w_full()
        .flex()
        .flex_col()
        .cursor_text()
        .bg(palette.code_bg)
        .rounded(px(RADIUS))
        .overflow_hidden()
        .px(px(z(MARKDOWN_CODE_PADDING_X)))
        .py(px(z(MARKDOWN_CODE_PADDING_Y)));
    if let Some(label) = label {
        frame = frame.child(
            div()
                .w_full()
                .flex()
                .justify_end()
                .mb(px(z(MARKDOWN_CODE_LANG_GAP)))
                .child(
                    div()
                        .text_size(px(z(MARKDOWN_CODE_LANG_FONT_SIZE)))
                        .line_height(px(z(MARKDOWN_CODE_LANG_LINE_HEIGHT)))
                        .text_color(palette.fg_muted)
                        .child(label),
                ),
        );
    }
    frame.child(code).into_any_element()
}

fn render_code_text(
    data: &CodeData,
    palette: &'static Palette,
    cx: &App,
    _window: &mut Window,
) -> AnyElement {
    let text = data.text.clone();
    let runs = code_runs(data, palette, cx);
    let styled = StyledText::new(SharedString::from(text)).with_runs(runs);
    div()
        .w_full()
        .text_size(px(z(MARKDOWN_CODE_FONT_SIZE)))
        .font_family(crate::shell::mono_family())
        .line_height(px(z(MARKDOWN_CODE_LINE_HEIGHT_PX)))
        .text_color(palette.prose)
        .child(styled)
        .into_any_element()
}

fn code_runs(data: &CodeData, palette: &'static Palette, cx: &App) -> Vec<TextRun> {
    let text = &data.text;
    let base_font = Font {
        family: crate::shell::mono_family().into(),
        features: Default::default(),
        fallbacks: None,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    };
    let base_run = |len: usize| TextRun {
        len,
        font: base_font.clone(),
        color: palette.prose,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if text.is_empty() {
        return Vec::new();
    }

    let mut runs: Vec<TextRun> = Vec::new();
    let mut cursor = 0usize;
    for (range, name) in &data.names {
        let start = range.start.max(cursor).min(text.len());
        let end = range.end.min(text.len()).max(start);
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if start > cursor {
            runs.push(base_run(start - cursor));
        }
        if end > start {
            let style = theme::highlight_style(cx, name).unwrap_or_default();
            runs.push(TextRun {
                len: end - start,
                font: Font {
                    family: base_font.family.clone(),
                    features: base_font.features.clone(),
                    fallbacks: None,
                    weight: style.font_weight.unwrap_or(FontWeight::NORMAL),
                    style: style.font_style.unwrap_or(FontStyle::Normal),
                },
                color: style.color.unwrap_or(palette.prose),
                background_color: style.background_color,
                underline: style.underline,
                strikethrough: style.strikethrough,
            });
        }
        cursor = end;
    }
    if cursor < text.len() {
        runs.push(base_run(text.len() - cursor));
    }
    let total: usize = runs.iter().map(|run| run.len).sum();
    if total != text.len() {
        // 高亮区间异常时退回整段基础样式，避免 StyledText 断言失败。
        return vec![base_run(text.len())];
    }
    runs
}

fn render_table(
    block: &Block,
    table: &TableData,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let layout = ctx
        .cache
        .borrow_mut()
        .table_layout(block, table, ctx.content_width, None, ctx.palette, window)
        .expect("table layout");
    render_table_inner(block, table, &layout, None, None, ctx, window, cx)
}

/// 表格内部渲染（渲染态与活动格共用）：`active` 给出活动格与共享编辑器，
/// 活动格位置挂 kit 编辑器，其余格照常渲染（行内样式、链接 ⌘+点击）。
#[allow(clippy::too_many_arguments)]
fn render_table_inner(
    block: &Block,
    table: &TableData,
    layout: &TableLayout,
    active: Option<(usize, usize)>,
    editor: Option<&Entity<EditorState>>,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let columns = table.aligns.len().max(1);
    let total_rows = 1 + table.rows.len();
    let palette = ctx.palette;
    let find_block = find_highlights_block(ctx, block.id);
    // 各格 plain 在整块搜索文本（按换行拼接）中的偏移。
    let plains = table_cells_plain(table);
    let mut offsets = Vec::with_capacity(plains.len());
    let mut acc = 0usize;
    for (_, _, plain) in &plains {
        offsets.push(acc);
        acc += plain.len() + 1;
    }
    let mut rows = Vec::with_capacity(total_rows);

    for row_index in 0..total_rows {
        let is_header = row_index == 0;
        let mut cells = Vec::with_capacity(columns);
        for col in 0..columns {
            let hover_key = inline_key(block.id)
                + row_index as u64 * columns as u64
                + col as u64
                + 1;
            let align = table.aligns.get(col).copied().unwrap_or(Align::None);
            let width = layout
                .widths
                .get(col)
                .copied()
                .unwrap_or(z(MARKDOWN_TABLE_MIN_COL_WIDTH));
            let row_height = layout.row_heights.get(row_index).copied().unwrap_or(
                z(MARKDOWN_TABLE_LINE_HEIGHT) + z(MARKDOWN_TABLE_CELL_PADDING_Y) * 2.0,
            );
            let cell_doc = if is_header {
                table.header.get(col).cloned()
            } else {
                table
                    .rows
                    .get(row_index - 1)
                    .and_then(|r| r.get(col))
                    .cloned()
            }
            .unwrap_or_else(|| InlineDoc::parse("", None));
            if let Some((ar, ac)) = active
                && ar == row_index
                && ac == col
                && let Some(editor) = editor
            {
                cells.push(table_active_cell(
                    &cell_doc,
                    editor,
                    layout,
                    align,
                    width,
                    col + 1 == columns,
                    is_header,
                    row_index,
                    col,
                    hover_key,
                    ctx,
                ));
                continue;
            }
            // 该格内的查找匹配：整块搜索文本坐标 → 格内 plain 坐标。
            let idx = row_index * columns + col;
            let cell_plain_len = plains
                .get(idx)
                .map(|(_, _, plain)| plain.len())
                .unwrap_or(0);
            let offset = offsets.get(idx).copied().unwrap_or(0);
            let find: Vec<(Range<usize>, Hsla)> = find_block
                .iter()
                .filter_map(|(range, bg)| {
                    let lo = range.start.max(offset);
                    let hi = range.end.min(offset + cell_plain_len);
                    (hi > lo).then(|| (lo - offset..hi - offset, *bg))
                })
                .collect();
            cells.push(table_cell(
                hover_key,
                &cell_doc,
                align,
                width,
                row_height,
                col + 1 == columns,
                is_header,
                find,
                block.id,
                row_index,
                col,
                ctx,
                window,
                cx,
            ));
        }
        let is_last_row = row_index + 1 == total_rows;
        rows.push(
            div()
                .flex()
                .flex_row()
                .when(!is_last_row, |row| {
                    row.border_b(px(STROKE_WIDTH)).border_color(palette.border)
                })
                .children(cells),
        );
    }

    let rows_container = div().flex().flex_col().children(rows);
    if layout.scrollable {
        // 放不下时整表横向滚动；纵向仍不出现块内滚动条。
        div()
            .id(("table-scroll", block.id as usize))
            .w_full()
            .overflow_hidden()
            .overflow_x_scroll()
            .border(px(STROKE_WIDTH))
            .border_color(palette.border)
            .rounded(px(RADIUS))
            .child(rows_container)
            .into_any_element()
    } else {
        div()
            .w(px(layout.total_width))
            .flex()
            .flex_col()
            .overflow_hidden()
            .border(px(STROKE_WIDTH))
            .border_color(palette.border)
            .rounded(px(RADIUS))
            .child(rows_container)
            .into_any_element()
    }
}

/// 表格各格 plain（row-major，含表头）。
fn table_cells_plain(table: &TableData) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for (col, doc) in table.header.iter().enumerate() {
        out.push((0, col, doc.plain.clone()));
    }
    for (row, cells) in table.rows.iter().enumerate() {
        for (col, doc) in cells.iter().enumerate() {
            out.push((row + 1, col, doc.plain.clone()));
        }
    }
    out
}

/// 单元格渲染态（非活动格）。
#[allow(clippy::too_many_arguments)]
fn table_cell(
    hover_key: u64,
    inline: &InlineDoc,
    align: TableAlign,
    width: f32,
    row_height: f32,
    is_last_column: bool,
    is_header: bool,
    find: Vec<(Range<usize>, Hsla)>,
    block_id: BlockId,
    row: usize,
    col: usize,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let text_align = match align {
        Align::Left | Align::None => TextAlign::Left,
        Align::Center => TextAlign::Center,
        Align::Right => TextAlign::Right,
    };
    let color = if is_header {
        palette.heading
    } else {
        palette.prose
    };
    let weight = if is_header { FONT_WEIGHT_SEMIBOLD } else { FONT_WEIGHT_REGULAR };
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let bounds_pre = bounds.clone();
    let bounds_click = bounds.clone();
    let bounds_menu = bounds.clone();
    let weak_click = ctx.weak_view.clone();
    let weak_menu_down = ctx.weak_view.clone();
    let weak_menu_popup = ctx.weak_view.clone();
    let content = render_inline_block_with_find(
        hover_key,
        inline,
        z(MARKDOWN_TABLE_FONT_SIZE),
        z(MARKDOWN_TABLE_LINE_HEIGHT),
        weight,
        color,
        &find,
        ctx,
        window,
        cx,
    );
    // 稳定 id：右键菜单状态跨激活切换保留；右键未激活的格子先激活它。
    div()
        .id(("table-cell", hover_key as usize))
        .w(px(width))
        .flex_shrink_0()
        .min_h(px(row_height))
        .px(px(z(MARKDOWN_TABLE_CELL_PADDING_X)))
        .py(px(z(MARKDOWN_TABLE_CELL_PADDING_Y)))
        .when(!is_last_column, |cell| {
            cell.border_r(px(STROKE_WIDTH)).border_color(palette.border)
        })
        .text_align(text_align)
        .cursor_text()
        .on_prepaint(move |bound, _window, _cx| {
            bounds_pre.set(Some(bound));
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if window.modifiers().secondary(cx) {
                return;
            }
            activate_cell_from_click(
                Some(block_id),
                row,
                col,
                &bounds_click,
                event,
                false,
                weak_click.clone(),
                window,
                cx,
            );
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            activate_cell_from_click(
                Some(block_id),
                row,
                col,
                &bounds_menu,
                event,
                true,
                weak_menu_down.clone(),
                window,
                cx,
            );
        })
        .context_menu(move |menu, window, cx| match weak_menu_popup.upgrade() {
            Some(entity) => entity.update(cx, |view, cx| {
                view.build_table_cell_menu(block_id, row, col, menu, window, cx)
            }),
            None => menu,
        })
        .child(content)
        .into_any_element()
}

/// 从点击事件换算格内 plain 偏移并激活该格。
#[allow(clippy::too_many_arguments)]
fn activate_cell_from_click(
    block_id: Option<BlockId>,
    row: usize,
    col: usize,
    bounds: &Rc<Cell<Option<Bounds<Pixels>>>>,
    event: &MouseDownEvent,
    keep_propagation: bool,
    weak_view: WeakEntity<MarkdownView>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(block_id) = block_id else {
        return;
    };
    let Some(view) = weak_view.upgrade() else {
        return;
    };
    if keep_propagation {
        // 右键：不同步改元素树，菜单先弹出；激活交给菜单项点击时兜底。
        return;
    }
    let is_active = view.read(cx).table_cell_active(block_id, row, col);
    if is_active {
        // 活动格内的点击交给编辑器自己移动光标。
        return;
    }
    let Some(bound) = bounds.get() else {
        return;
    };
    let local = point(
        (event.position.x - bound.origin.x).max(px(0.)),
        (event.position.y - bound.origin.y).max(px(0.)),
    );
    view.update(cx, |view, cx| {
        let offset = view.table_cell_plain_offset(block_id, row, col, local, window, cx);
        view.activate_table_cell(block_id, row, col, offset, window, cx);
    });
    cx.stop_propagation();
}

/// 活动格编辑器（单元格内直接编辑）。
#[allow(clippy::too_many_arguments)]
fn table_active_cell(
    cell_doc: &InlineDoc,
    editor: &Entity<EditorState>,
    layout: &TableLayout,
    align: TableAlign,
    width: f32,
    is_last_column: bool,
    is_header: bool,
    row: usize,
    col: usize,
    hover_key: u64,
    ctx: &RenderContext,
) -> AnyElement {
    let palette = ctx.palette;
    let inner = (width
        - z(MARKDOWN_TABLE_CELL_PADDING_X) * 2.0
        - if is_last_column { 0.0 } else { STROKE_WIDTH })
    .max(1.0);
    let text_width = layout
        .text_widths
        .get(row * layout.widths.len().max(1) + col)
        .copied()
        .unwrap_or(0.0)
        .max(1.0);
    let single_line = !cell_doc.plain.contains('\n') && text_width <= inner;
    let content_height = layout
        .row_heights
        .get(row)
        .copied()
        .unwrap_or(z(MARKDOWN_TABLE_LINE_HEIGHT))
        - z(MARKDOWN_TABLE_CELL_PADDING_Y) * 2.0;
    let weight = if is_header {
        FONT_WEIGHT_SEMIBOLD
    } else {
        FONT_WEIGHT_REGULAR
    };
    // kit 软换行宽 = 元素宽 − 10px（RIGHT_MARGIN），与正文活动块同一补偿；
    // 居中/靠右且单行时按文字实宽装编辑器，用 margin 补偿让文字与渲染态逐像素一致。
    let (element_width, margin_left, margin_right) = match align {
        Align::Center if single_line => (
            (text_width + MARKDOWN_EDITOR_WRAP_SLACK).min(inner + MARKDOWN_EDITOR_WRAP_SLACK),
            ((text_width + MARKDOWN_EDITOR_WRAP_SLACK).min(inner + MARKDOWN_EDITOR_WRAP_SLACK)
                - text_width)
                .max(MARKDOWN_EDITOR_WRAP_SLACK),
            0.0,
        ),
        Align::Right if single_line => (
            (text_width + MARKDOWN_EDITOR_WRAP_SLACK).min(inner + MARKDOWN_EDITOR_WRAP_SLACK),
            0.0,
            -MARKDOWN_EDITOR_WRAP_SLACK,
        ),
        _ => (inner + MARKDOWN_EDITOR_WRAP_SLACK, 0.0, 0.0),
    };
    let editor_el = div()
        .w(px(element_width.max(1.0)))
        .flex_shrink_0()
        .h(px(content_height + MARKDOWN_EDITOR_SCROLL_SLACK))
        .mb(px(-MARKDOWN_EDITOR_SCROLL_SLACK))
        .when(margin_left > 0.0, |el| el.ml(px(margin_left)))
        .when(margin_right < 0.0, |el| el.mr(px(margin_right)))
        .font_family(FONT_FAMILY_UI)
        .text_size(px(z(MARKDOWN_TABLE_FONT_SIZE)))
        .line_height(px(z(MARKDOWN_TABLE_LINE_HEIGHT)))
        .font_weight(FontWeight(weight))
        .child(BaseEditor::new(editor).with_line_number_renderer(ZeroGutter));
    let justify = match align {
        Align::Center => div().flex_1().min_w(px(0.)).flex().justify_center(),
        Align::Right => div().flex_1().min_w(px(0.)).flex().justify_end(),
        _ => div().flex_1().min_w(px(0.)),
    };
    // 与非活动格相同的稳定 id：单元格菜单打开期间激活切换不会丢菜单状态。
    let weak_menu = ctx.weak_view.clone();
    let block_id = ctx.active_table_block_id;
    let right_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let right_bounds_pre = right_bounds.clone();
    let weak_right = ctx.weak_view.clone();
    let row_outer = row;
    let col_outer = col;
    div()
        .id(("table-cell", hover_key as usize))
        .w(px(width))
        .flex_shrink_0()
        .min_h(px(
            layout
                .row_heights
                .get(row)
                .copied()
                .unwrap_or(z(MARKDOWN_TABLE_LINE_HEIGHT) + z(MARKDOWN_TABLE_CELL_PADDING_Y) * 2.0),
        ))
        .px(px(z(MARKDOWN_TABLE_CELL_PADDING_X)))
        .py(px(z(MARKDOWN_TABLE_CELL_PADDING_Y)))
        .when(!is_last_column, |cell| {
            cell.border_r(px(STROKE_WIDTH)).border_color(palette.border)
        })
        .flex()
        .flex_row()
        .on_prepaint(move |bound, _window, _cx| {
            right_bounds_pre.set(Some(bound));
        })
        .on_mouse_down(MouseButton::Right, move |_event, _window, _cx| {
            // 活动格上的右键：无需激活，交给 context_menu 打开菜单。
            let _ = (block_id, row_outer, col_outer, &weak_right, &right_bounds);
        })
        .context_menu(move |menu, window, cx| match weak_menu.upgrade() {
            Some(entity) => entity.update(cx, |view, cx| {
                view.build_table_cell_menu(block_id.unwrap_or(0), row_outer, col_outer, menu, window, cx)
            }),
            None => menu,
        })
        .child(justify.child(editor_el))
        .into_any_element()
}

/// 活动块渲染参数。
pub struct ActiveBlockRender<'a> {
    pub editor: &'a Entity<EditorState>,
    /// 编辑器内容区高度（已按行数 × 行高算好）。
    pub height: f32,
    /// 表格活动格（row 0 = 表头）；非表格块为 `None`。
    pub cell: Option<(usize, usize)>,
}

/// 不占宽度的行号渲染器（活动块不需要行号，也避免默认 6px gutter 留白）。
struct ZeroGutter;

impl EditorLineNumberRenderer for ZeroGutter {
    fn measure_line_numbers(
        &self,
        _digit_count: usize,
        _body_style: &TextStyle,
        _window: &Window,
    ) -> (Pixels, Pixels) {
        (px(0.), px(0.))
    }

    fn shape_line_number(
        &self,
        _number: usize,
        _is_active: bool,
        body_style: &TextStyle,
        window: &Window,
        _cx: &App,
    ) -> ShapedLine {
        window.text_system().shape_line(
            SharedString::from(""),
            body_style.font_size.to_pixels(window.rem_size()),
            &[],
            None,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn active_editor(
    editor: &Entity<EditorState>,
    height: f32,
    width: f32,
    family: &'static str,
    font_size: f32,
    line_height: f32,
    font_weight: f32,
) -> AnyElement {
    // 显式加宽编辑器元素（+WRAP_SLACK）：kit 软换行固定减 RIGHT_MARGIN(10px)，
    // 不加宽时激活块每行比渲染态少放一个汉字。高度加少量冗余：内容与元素等高
    // （或只差亚像素）时 kit 会认定“可滚动”并吞掉滚轮（stop_propagation），
    // 冗余让它判定无溢出、把滚轮冒泡到文档列表；负 margin-bottom 抵消占位，
    // 活动块前后的布局与渲染态逐像素一致。
    div()
        .w(px(width.max(1.0)))
        .flex_shrink_0()
        .h(px(height + MARKDOWN_EDITOR_SCROLL_SLACK))
        .mb(px(-MARKDOWN_EDITOR_SCROLL_SLACK))
        .font_family(family)
        .text_size(px(font_size))
        .line_height(px(line_height))
        .font_weight(FontWeight(font_weight))
        .child(BaseEditor::new(editor).with_line_number_renderer(ZeroGutter))
        .into_any_element()
}

/// 活动块编辑器的元素宽度：各容器实际可用宽 + kit 换行余量补偿。
fn editor_wrap_width(available: f32) -> f32 {
    available + MARKDOWN_EDITOR_WRAP_SLACK
}

/// 渲染处于编辑状态的活动块：装饰与渲染态保持一致，正文换成 kit 编辑器。
pub fn render_active_block(
    block: &Block,
    index: usize,
    list_depth: Option<usize>,
    active: &ActiveBlockRender<'_>,
    ctx: &RenderContext,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let column = ctx.content_width.max(1.0);
    match &block.kind {
        BlockKind::Paragraph { .. } => block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN))
            .child(active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column),
                FONT_FAMILY_UI,
                z(MARKDOWN_PROSE_FONT_SIZE),
                z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            ))
            .into_any_element(),
        BlockKind::Heading { level } => {
            let style = heading_style(*level, palette);
            let row = div().w_full().flex().flex_row().items_start().child(
                div().flex_1().min_w(px(0.)).child(active_editor(
                    active.editor,
                    active.height,
                    editor_wrap_width(column),
                    FONT_FAMILY_UI,
                    style.font_size,
                    style.line_height,
                    style.font_weight,
                )),
            );
            let mut root = block_outer(index, style.margin_top, style.margin_bottom).child(row);
            if let Some(gap) = style.rule_gap {
                root = root.child(
                    div()
                        .w_full()
                        .h(px(STROKE_WIDTH))
                        .mt(px(gap))
                        .bg(palette.border),
                );
            }
            root.into_any_element()
        }
        BlockKind::ListItem {
            ordered,
            number,
            indent,
            task,
        } => {
            let depth = list_depth.unwrap_or_else(|| *indent / 2);
            let cell = column
                - depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                - z(MARKDOWN_LIST_MARKER_COLUMN)
                - z(MARKDOWN_LIST_MARKER_GAP);
            let marker = render_list_marker(
                block.id,
                depth,
                *ordered,
                *number,
                *task,
                palette,
                ctx,
            );
            let marker_align = if task.is_none() && *ordered {
                div().justify_end()
            } else {
                div().justify_center()
            };
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(z(MARKDOWN_LIST_MARKER_GAP)))
                .pl(px(depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)))
                .child(
                    marker_align
                        .w(px(z(MARKDOWN_LIST_MARKER_COLUMN)))
                        .flex_shrink_0()
                        .h(px(z(MARKDOWN_PROSE_LINE_HEIGHT_PX)))
                        .flex()
                        .items_center()
                        .child(marker),
                )
                .child(
                    div().flex_1().min_w(px(0.)).child(active_editor(
                        active.editor,
                        active.height,
                        editor_wrap_width(cell.max(1.0)),
                        FONT_FAMILY_UI,
                        z(MARKDOWN_PROSE_FONT_SIZE),
                        z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                        FONT_WEIGHT_REGULAR,
                    )),
                );
            block_outer(index, 0., z(MARKDOWN_LIST_ITEM_GAP))
                .child(row)
                .into_any_element()
        }
        BlockKind::Blockquote => {
            let cell = column - z(MARKDOWN_QUOTE_BAR_WIDTH) - z(MARKDOWN_QUOTE_PADDING_LEFT);
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(z(MARKDOWN_QUOTE_BAR_WIDTH)))
                        .flex_shrink_0()
                        .bg(palette.quote_border)
                        .rounded(px(z(MARKDOWN_QUOTE_BAR_RADIUS))),
                )
                .child(
                    div().flex_1().min_w(px(0.)).pl(px(z(MARKDOWN_QUOTE_PADDING_LEFT))).child(
                        active_editor(
                            active.editor,
                            active.height,
                            editor_wrap_width(cell.max(1.0)),
                            FONT_FAMILY_UI,
                            z(MARKDOWN_PROSE_FONT_SIZE),
                            z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                            FONT_WEIGHT_REGULAR,
                        ),
                    ),
                );
            block_outer(index, z(MARKDOWN_QUOTE_MARGIN), z(MARKDOWN_QUOTE_MARGIN))
                .child(row)
                .into_any_element()
        }
        BlockKind::Quote { .. } => {
            // 活动引用子块：竖条与其它子块不动，正文换成编辑器；嵌套层级
            // 每层一条竖条与一级缩进，活动高度只装最内层内容。
            let inner_block = quote_inner_block(block);
            let (group_start, group_end) = ctx
                .quote_edges
                .get(index)
                .copied()
                .unwrap_or((true, true));
            let standalone = group_start && group_end;
            let total_levels = block.kind.quote_levels();
            let mut row = render_quote_active_body(
                &inner_block,
                index,
                total_levels,
                active,
                ctx,
                _window,
                cx,
            );
            for depth in 0..total_levels {
                row = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(quote_bar(palette, standalone && depth + 1 == total_levels))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .pl(px(z(MARKDOWN_QUOTE_PADDING_LEFT)))
                            .child(row),
                    )
                    .into_any_element();
            }
            block_outer(
                index,
                (group_start && index > 0)
                    .then_some(z(MARKDOWN_QUOTE_MARGIN))
                    .unwrap_or(0.),
                group_end.then_some(z(MARKDOWN_QUOTE_MARGIN)).unwrap_or(0.),
            )
            .child(row)
            .into_any_element()
        }
        BlockKind::Code { lang, fenced } => {
            let label = if *fenced && !lang.is_empty() {
                Some(lang.clone())
            } else {
                None
            };
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column - z(MARKDOWN_CODE_PADDING_X) * 2.0),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            block_outer(index, z(MARKDOWN_CODE_MARGIN), z(MARKDOWN_CODE_MARGIN))
                .child(code_block_frame(label, editor, palette))
                .into_any_element()
        }
        BlockKind::Raw => {
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column - z(MARKDOWN_CODE_PADDING_X) * 2.0),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            block_outer(index, z(MARKDOWN_CODE_MARGIN), z(MARKDOWN_CODE_MARGIN))
                .child(code_block_frame(Some("HTML".to_string()), editor, palette))
                .into_any_element()
        }
        BlockKind::FrontMatter => {
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column - z(MARKDOWN_CODE_PADDING_X) * 2.0),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            block_outer(index, 0., z(MARKDOWN_CODE_MARGIN))
                .child(code_block_frame(Some("YAML".to_string()), editor, palette))
                .into_any_element()
        }
        BlockKind::Math => {
            // 激活的公式块：编辑框里是 TeX 源码（`$$` 定界符隐藏），下方
            // 实时预览渲染结果（防抖后请求转换，未就绪先不显示预览）。
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column - z(MARKDOWN_CODE_PADDING_X) * 2.0),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            let tex = crate::markdown::model::math_tex(&block.source);
            let font_px = z(MARKDOWN_PROSE_FONT_SIZE);
            let key = crate::markdown::math::MathKey::new(tex, true, font_px);
            let status = crate::markdown::math::status_for(&key, cx);
            if matches!(status, crate::markdown::math::MathStatus::Pending)
                && ctx.cache.borrow_mut().math_requested.insert(key.clone())
            {
                crate::markdown::math::request_and_refresh(key, ctx.weak_view.clone(), cx);
            }
            let preview = match &status {
                crate::markdown::math::MathStatus::Ready(svg) => {
                    math_svg_element(svg, ctx.content_width, palette.prose)
                }
                _ => div().into_any_element(),
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(z(MARKDOWN_IMAGE_CAPTION_GAP)))
                .child(
                    div()
                        .w_full()
                        .rounded(px(RADIUS))
                        .bg(palette.code_bg)
                        .px(px(z(MARKDOWN_CODE_PADDING_X)))
                        .py(px(z(MARKDOWN_CODE_PADDING_Y)))
                        .child(editor),
                )
                .child(preview)
                .into_any_element()
        }
        BlockKind::Table => {
            // Typora 式原地编辑：整表照常渲染，活动格内挂共享 kit 编辑器。
            let Some(table) = ctx.cache.borrow_mut().table_for(block) else {
                return render_block(block, index, list_depth, ctx, _window, cx);
            };
            let editor_value = active.editor.read(cx).value().to_string();
            let cell = active.cell.unwrap_or((0, 0));
            let inline = InlineDoc::parse(&editor_value, None);
            let layout = ctx
                .cache
                .borrow_mut()
                .table_layout(
                    block,
                    &table,
                    ctx.content_width,
                    Some((cell.0, cell.1, editor_value, inline)),
                    ctx.palette,
                    _window,
                )
                .expect("table layout");
            let inner = render_table_inner(
                block,
                &table,
                &layout,
                Some(cell),
                Some(active.editor),
                ctx,
                _window,
                cx,
            );
            let bounds_cell = ctx.table_bounds.clone();
            div()
                .on_prepaint(move |bound, _window, _cx| {
                    bounds_cell.set(Some(bound));
                })
                .child(inner)
                .into_any_element()
        }
        BlockKind::Image { src, alt } => {
            // 激活的独立图片块：图片仍显示在上方，下方用可见源码编辑 `![alt](url)`。
            let image = render_image_block(block, index, src, alt, ctx, _window, cx);
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(column - z(MARKDOWN_CODE_PADDING_X) * 2.0),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(z(MARKDOWN_IMAGE_CAPTION_GAP)))
                .child(image)
                .child(
                    div()
                        .w_full()
                        .rounded(px(RADIUS))
                        .bg(palette.code_bg)
                        .px(px(z(MARKDOWN_CODE_PADDING_X)))
                        .py(px(z(MARKDOWN_CODE_PADDING_Y)))
                        .child(editor),
                )
                .into_any_element()
        }
        BlockKind::Rule => render_block(block, index, list_depth, ctx, _window, cx),
    }
}

/// 活动引用子块的内层渲染：`levels` 是外层引用层级（决定可用宽度与竖条数），
/// 其余类别按对应块的活动布局排版。
#[allow(clippy::too_many_arguments)]
fn render_quote_active_body(
    inner_block: &Block,
    index: usize,
    levels: usize,
    active: &ActiveBlockRender<'_>,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let column = ctx.content_width.max(1.0);
    let per_level = z(MARKDOWN_QUOTE_BAR_WIDTH) + z(MARKDOWN_QUOTE_PADDING_LEFT);
    let levels = levels
        + if matches!(inner_block.kind, BlockKind::Quote { .. }) {
            inner_block.kind.quote_levels()
        } else {
            0
        };
    let inner_block = if let BlockKind::Quote { .. } = &inner_block.kind {
        quote_inner_block(inner_block)
    } else {
        inner_block.clone()
    };
    match &inner_block.kind {
        BlockKind::Paragraph { .. } => block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN))
            .child(active_editor(
                active.editor,
                active.height,
                editor_wrap_width((column - levels as f32 * per_level).max(1.0)),
                FONT_FAMILY_UI,
                z(MARKDOWN_PROSE_FONT_SIZE),
                z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            ))
            .into_any_element(),
        BlockKind::Heading { level } => {
            let style = heading_style(*level, palette);
            let row = div().w_full().flex().flex_row().items_start().child(
                div().flex_1().min_w(px(0.)).child(active_editor(
                    active.editor,
                    active.height,
                    editor_wrap_width((column - levels as f32 * per_level).max(1.0)),
                    FONT_FAMILY_UI,
                    style.font_size,
                    style.line_height,
                    style.font_weight,
                )),
            );
            let mut root = block_outer(index, style.margin_top, style.margin_bottom).child(row);
            if let Some(gap) = style.rule_gap {
                root = root.child(
                    div()
                        .w_full()
                        .h(px(STROKE_WIDTH))
                        .mt(px(gap))
                        .bg(palette.border),
                );
            }
            root.into_any_element()
        }
        BlockKind::ListItem {
            ordered,
            number,
            indent,
            task,
        } => {
            let depth = *indent / 2;
            let cell = column
                - levels as f32 * per_level
                - depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)
                - z(MARKDOWN_LIST_MARKER_COLUMN)
                - z(MARKDOWN_LIST_MARKER_GAP);
            let marker = render_list_marker(
                inner_block.id,
                depth,
                *ordered,
                *number,
                *task,
                palette,
                ctx,
            );
            let marker_align = if task.is_none() && *ordered {
                div().justify_end()
            } else {
                div().justify_center()
            };
            let row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(z(MARKDOWN_LIST_MARKER_GAP)))
                .pl(px(depth as f32 * z(MARKDOWN_LIST_INDENT_STEP)))
                .child(
                    marker_align
                        .w(px(z(MARKDOWN_LIST_MARKER_COLUMN)))
                        .flex_shrink_0()
                        .h(px(z(MARKDOWN_PROSE_LINE_HEIGHT_PX)))
                        .flex()
                        .items_center()
                        .child(marker),
                )
                .child(
                    div().flex_1().min_w(px(0.)).child(active_editor(
                        active.editor,
                        active.height,
                        editor_wrap_width(cell.max(1.0)),
                        FONT_FAMILY_UI,
                        z(MARKDOWN_PROSE_FONT_SIZE),
                        z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                        FONT_WEIGHT_REGULAR,
                    )),
                );
            block_outer(index, 0., z(MARKDOWN_LIST_ITEM_GAP))
                .child(row)
                .into_any_element()
        }
        BlockKind::Code { lang, fenced } => {
            let label = if *fenced && !lang.is_empty() {
                Some(lang.clone())
            } else {
                None
            };
            let editor = active_editor(
                active.editor,
                active.height,
                editor_wrap_width(
                    (column - levels as f32 * per_level - z(MARKDOWN_CODE_PADDING_X) * 2.0)
                        .max(1.0),
                ),
                crate::shell::mono_family(),
                z(MARKDOWN_CODE_FONT_SIZE),
                z(MARKDOWN_CODE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
            );
            block_outer(index, z(MARKDOWN_CODE_MARGIN), z(MARKDOWN_CODE_MARGIN))
                .child(code_block_frame(label, editor, palette))
                .into_any_element()
        }
        _ => render_block(&inner_block, index, None, ctx, window, cx),
    }
}

fn render_image_block(
    block: &Block,
    index: usize,
    src: &str,
    alt: &str,
    ctx: &RenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let outer = block_outer(
        index,
        z(MARKDOWN_IMAGE_MARGIN_TOP),
        z(MARKDOWN_IMAGE_MARGIN_BOTTOM),
    );
    let is_remote = src.starts_with("http://") || src.starts_with("https://");
    if is_remote {
        let inline = synthetic_link(format!("图片：{src}"), src.to_string());
        let root = block_outer(index, 0., z(MARKDOWN_PARAGRAPH_BOTTOM_MARGIN)).child(
            render_inline_block(
                Some(block.id),
                inline_key(block.id),
                &inline,
                z(MARKDOWN_PROSE_FONT_SIZE),
                z(MARKDOWN_PROSE_LINE_HEIGHT_PX),
                FONT_WEIGHT_REGULAR,
                palette.prose,
                ctx,
                window,
                cx,
            ),
        );
        return root.into_any_element();
    }

    let src_path = PathBuf::from(src);
    let path = if src_path.is_absolute() {
        src_path
    } else if let Some(dir) = &ctx.doc_dir {
        dir.join(src)
    } else {
        src_path
    };
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| src.to_string());
    let max_width = ctx
        .content_width
        .clamp(1.0, z(MARKDOWN_CONTENT_MAX_WIDTH));
    let dims = ctx.cache.borrow_mut().image_dimensions(&path);
    let placeholder_palette = palette;
    let placeholder = move || {
        div()
            .w_full()
            .h(px(z(MARKDOWN_IMAGE_PLACEHOLDER_HEIGHT)))
            .rounded(px(RADIUS))
            .border(px(STROKE_WIDTH))
            .border_color(placeholder_palette.border)
            .bg(placeholder_palette.code_bg)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(z(MARKDOWN_IMAGE_PLACEHOLDER_FONT_SIZE)))
            .line_height(px(z(MARKDOWN_IMAGE_PLACEHOLDER_LINE_HEIGHT)))
            .text_color(placeholder_palette.fg_muted)
            .child(format!("无法加载图片：{filename}"))
            .into_any_element()
    };

    let mut image = img(path)
        .id(("md-image", block.id as usize))
        .rounded(px(RADIUS))
        .with_fallback(placeholder);
    image = match dims {
        // 已知原始尺寸时显式定宽，高度由图片自身比例决定：窄窗口等比缩小且不放大。
        Some((width, _height)) => image.w(px(width.min(max_width))),
        None => image.max_w(px(max_width)),
    };
    let image = image.into_any_element();
    let mut root = outer.child(image);
    if !alt.is_empty() {
        root = root.child(
            div()
                .w_full()
                .mt(px(z(MARKDOWN_IMAGE_CAPTION_GAP)))
                .flex()
                .justify_center()
                .child(
                    div()
                        .cursor_text()
                        .text_size(px(z(MARKDOWN_IMAGE_CAPTION_FONT_SIZE)))
                        .line_height(px(z(MARKDOWN_IMAGE_CAPTION_LINE_HEIGHT)))
                        .text_color(palette.fg_muted)
                        .child(alt.to_string()),
                ),
        );
    }
    root.into_any_element()
}

fn synthetic_link(text: String, url: String) -> InlineDoc {
    InlineDoc::synthetic_link(text, url)
}

#[allow(clippy::too_many_arguments)]
fn render_inline_block(
    block_id: Option<BlockId>,
    hover_key: u64,
    inline: &InlineDoc,
    font_size: f32,
    line_height: f32,
    weight: f32,
    color: Hsla,
    ctx: &RenderContext,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let find = find_highlights(ctx, block_id);
    render_inline_block_with_find(
        hover_key, inline, font_size, line_height, weight, color, &find, ctx, _window, _cx,
    )
}

/// 带显式查找匹配底色的行内渲染（表格单元格按格内坐标传入）。
#[allow(clippy::too_many_arguments)]
fn render_inline_block_with_find(
    hover_key: u64,
    inline: &InlineDoc,
    font_size: f32,
    line_height: f32,
    weight: f32,
    color: Hsla,
    find: &[(Range<usize>, Hsla)],
    ctx: &RenderContext,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    if inline.plain.is_empty() {
        return div()
            .w_full()
            .h(px(line_height))
            .cursor_text()
            .into_any_element();
    }

    let hovered_range = ctx
        .hovered
        .as_ref()
        .filter(|(key, _)| *key == hover_key)
        .map(|(_, range)| range);
    let runs = build_doc_text_runs_with_find(
        inline,
        weight,
        color,
        hovered_range,
        find,
        palette,
    );
    let styled = StyledText::new(SharedString::from(inline.plain.clone())).with_runs(runs);

    let links = inline.links();
    let inner: AnyElement = if links.is_empty() {
        styled.into_any_element()
    } else {
        let ranges: Vec<Range<usize>> = links.iter().map(|link| link.range.clone()).collect();
        let click_urls: Vec<String> = links.iter().map(|link| link.url.clone()).collect();
        let interactive = InteractiveText::new(("md-link", hover_key as usize), styled)
            .on_click(ranges.clone(), move |index, window, cx| {
                // 只在按住平台主修饰键（macOS ⌘）时响应点击，避免误触打开链接。
                if !window.modifiers().secondary(cx) {
                    return;
                }
                if let Some(url) = click_urls.get(index) {
                    cx.open_url(url);
                }
            })
            .on_hover({
                let weak_view = ctx.weak_view.clone();
                let ranges = ranges.clone();
                move |hovered: Option<usize>, _event: MouseMoveEvent, _window: &mut Window, cx: &mut App| {
                    let next = hovered
                        .and_then(|index| ranges.iter().find(|range| range.contains(&index)).cloned());
                    if let Some(view) = weak_view.upgrade() {
                        view.update(cx, |view, cx| {
                            if view.set_hovered_link(hover_key, next) {
                                cx.notify();
                            }
                        });
                    }
                }
            })
            .tooltip({
                let links = links.clone();
                move |index, window, cx| {
                    links
                        .iter()
                        .find(|link| link.range.contains(&index))
                        .map(|link| Tooltip::new(link.url.clone()).build(window, cx))
                }
            });
        interactive.into_any_element()
    };

    div()
        .w_full()
        .text_size(px(font_size))
        .font_family(FONT_FAMILY_UI)
        .line_height(px(line_height))
        .text_color(color)
        .cursor_text()
        .child(inner)
        .into_any_element()
}

fn find_highlights(ctx: &RenderContext, block_id: Option<BlockId>) -> Vec<(Range<usize>, Hsla)> {
    let Some(block_id) = block_id else {
        return Vec::new();
    };
    find_highlights_block(ctx, block_id)
}

/// 指定块的查找匹配底色（块搜索文本坐标）。
pub(crate) fn find_highlights_block(
    ctx: &RenderContext,
    block_id: BlockId,
) -> Vec<(Range<usize>, Hsla)> {
    let palette = ctx.palette;
    let mut out = Vec::new();
    for (id, range) in &ctx.find_matches {
        if *id == block_id {
            out.push((range.clone(), palette.find_match_bg));
        }
    }
    if let Some((id, range)) = &ctx.find_current
        && *id == block_id
    {
        out.push((range.clone(), palette.find_match_current_bg));
    }
    out
}

pub(crate) fn build_doc_text_runs(
    inline: &InlineDoc,
    weight: f32,
    color: Hsla,
    hovered: Option<&Range<usize>>,
    palette: &'static Palette,
) -> Vec<TextRun> {
    build_doc_text_runs_with_find(inline, weight, color, hovered, &[], palette)
}

pub(crate) fn build_doc_text_runs_with_find(
    inline: &InlineDoc,
    weight: f32,
    color: Hsla,
    hovered: Option<&Range<usize>>,
    find: &[(Range<usize>, Hsla)],
    palette: &'static Palette,
) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::with_capacity(inline.segments.len() + find.len() * 2);
    let mut plain_offset = 0usize;

    let push_piece = |runs: &mut Vec<TextRun>,
                      start: usize,
                      end: usize,
                      style: &crate::markdown::inline_doc::Style,
                      weight: f32,
                      color: Hsla| {
        if end <= start {
            return;
        }
        let is_hovered = hovered.is_some_and(|range| range.start < end && start < range.end);
        let find_bg = find
            .iter()
            .rev()
            .find(|(range, _)| range.start < end && start < range.end)
            .map(|(_, bg)| *bg);
        let font_weight = if style.bold {
            FontWeight(weight.max(FONT_WEIGHT_BOLD))
        } else {
            FontWeight(weight)
        };
        let font_style = if style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        // 渲染态行内代码用等宽字体 + inline_code_bg；活动块编辑器受 kit 高亮器
        // 限制仍是 UI 字体（已知差异）。链接展开的地址片段同为等宽。
        let family: SharedString = if style.url || style.code {
            crate::shell::mono_family().into()
        } else {
            FONT_FAMILY_UI.into()
        };
        let run_color = if style.url {
            palette.fg_muted
        } else if style.link.is_some() || style.image.is_some() {
            palette.link
        } else if style.code {
            palette.prose
        } else {
            color
        };
        // 高亮底色与查找匹配底色共用一个槽位：高亮样式优先级低于查找匹配。
        let highlight_bg = style.highlight.then_some(palette.highlight_bg);
        let underline = if is_hovered && (style.link.is_some() || style.image.is_some() || style.url)
        {
            Some(UnderlineStyle {
                thickness: px(STROKE_WIDTH),
                color: Some(palette.link),
                wavy: false,
            })
        } else {
            None
        };
        runs.push(TextRun {
            len: end - start,
            font: Font {
                family,
                features: Default::default(),
                fallbacks: None,
                weight: font_weight,
                style: font_style,
            },
            color: run_color,
            background_color: find_bg.or(highlight_bg).or((style.code && !style.url)
                .then_some(palette.inline_code_bg)),
            underline,
            strikethrough: style.strike.then_some(StrikethroughStyle {
                thickness: px(STROKE_WIDTH),
                color: Some(palette.fg_muted),
            }),
        });
    };

    for segment in &inline.segments {
        let Segment::Text { text, style, .. } = segment else {
            continue;
        };
        let start = plain_offset;
        let end = plain_offset + text.len();
        let mut boundaries: Vec<usize> = vec![start, end];
        for (range, _) in find {
            let lo = range.start.max(start).min(end);
            let hi = range.end.max(start).min(end);
            if hi > lo {
                boundaries.push(lo);
                boundaries.push(hi);
            }
        }
        if let Some(range) = hovered {
            let lo = range.start.max(start).min(end);
            let hi = range.end.max(start).min(end);
            if hi > lo {
                boundaries.push(lo);
                boundaries.push(hi);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        for pair in boundaries.windows(2) {
            let lo = pair[0].max(start);
            let hi = pair[1].min(end);
            if hi > lo && inline.plain.is_char_boundary(lo) && inline.plain.is_char_boundary(hi) {
                push_piece(&mut runs, lo, hi, style, weight, color);
            }
        }
        plain_offset = end;
    }
    let total: usize = runs.iter().map(|run| run.len).sum();
    if total != inline.plain.len() {
        runs.clear();
        runs.push(TextRun {
            len: inline.plain.len(),
            font: Font {
                family: FONT_FAMILY_UI.into(),
                features: Default::default(),
                fallbacks: None,
                weight: FontWeight(weight),
                style: FontStyle::Normal,
            },
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::{
        blockquote_content, code_content, heading_content, list_item_content, parse_table,
        TableAlign,
    };
    use crate::markdown::model::BlockKind;

    #[test]
    fn heading_content_variants() {
        assert_eq!(heading_content("# 标题", 1), "标题");
        assert_eq!(heading_content("## 标题 ##", 2), "标题");
        assert_eq!(heading_content("##  标题  ", 2), "标题");
        assert_eq!(heading_content("一级\n=====", 1), "一级");
        assert_eq!(heading_content("二级\n---", 2), "二级");
        assert_eq!(heading_content("# 含 # 号", 1), "含 # 号");
    }

    #[test]
    fn list_item_content_variants() {
        assert_eq!(list_item_content("- 项目"), "项目");
        assert_eq!(list_item_content("  - 项目"), "项目");
        assert_eq!(list_item_content("12. 序号"), "序号");
        assert_eq!(list_item_content("- [x] 完成"), "完成");
        assert_eq!(list_item_content("- [ ] 未完成"), "未完成");
        assert_eq!(list_item_content("- 第一行\n  续行"), "第一行\n续行");
        assert_eq!(list_item_content("-"), "");
    }

    #[test]
    fn blockquote_content_variants() {
        assert_eq!(blockquote_content("> 第一行\n> 第二行"), "第一行\n第二行");
        assert_eq!(blockquote_content("> 引用\n懒续行"), "引用\n懒续行");
        assert_eq!(blockquote_content(">"), "");
        assert_eq!(blockquote_content("> a\n>\n> b"), "a\n\nb");
    }

    #[test]
    fn code_content_variants() {
        let fenced = BlockKind::Code {
            lang: "rust".into(),
            fenced: true,
        };
        assert_eq!(
            code_content("```rust\nfn main() {\n}\n```", &fenced),
            "fn main() {\n}"
        );
        assert_eq!(
            code_content("```\nunclosed\n", &BlockKind::Code {
                lang: String::new(),
                fenced: true,
            }),
            "unclosed\n"
        );
        assert_eq!(
            code_content(
                "    let a = 1;\n    let b = 2;",
                &BlockKind::Code {
                    lang: String::new(),
                    fenced: false,
                }
            ),
            "let a = 1;\nlet b = 2;"
        );
    }

    #[test]
    fn table_parsing_variants() {
        let table = parse_table("| 左 | 中 | 右 |\n| :-- | :-: | --: |\n| 1 | 2 | 3 |\n")
            .expect("valid table");
        assert_eq!(
            table.aligns,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(table.header.len(), 3);
        assert_eq!(table.header[0].plain, "左");
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.rows[0][2].plain, "3");

        let escaped = parse_table("| a \\| b | c |\n|---|---|\n| 1 | 2 |\n").expect("valid table");
        assert_eq!(escaped.header[0].plain, "a | b");

        assert!(parse_table("| a | b |\n| not delimiter |\n").is_none());
    }
}
