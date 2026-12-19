//! 活动块编辑器的高亮器。
//!
//! 所见即所得下编辑器里装的是块的可见文字（`InlineDoc.plain`），高亮直接按
//! `InlineDoc` 的 Text 段（plain 字节范围）给样式，标记不出现在编辑器里。
//! 组词期间编辑器文本含 marked text（可能带 Markdown 标记），退回按源码
//! 解析的弱化着色；代码块沿用 syntect 语义名的主题样式。

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::input::{FoldRange, InputEdit, InputHighlighter, Rope};
use gpui_kit::{
    App, Context, FontStyle, FontWeight, HighlightStyle, Hsla, SharedString, StrikethroughStyle,
    Window, px,
};

use crate::markdown::highlight;
use crate::markdown::inline::{InlineRun, parse_inline};
use crate::markdown::inline_doc::{InlineDoc, Segment, Style};
use crate::markdown::model::BlockKind;
use crate::shell::{
    FONT_WEIGHT_BOLD, FONT_WEIGHT_REGULAR, MARKDOWN_H1_FONT_WEIGHT, MARKDOWN_H2_FONT_WEIGHT,
    STROKE_WIDTH,
};
use crate::theme::{self, Palette};

#[derive(Clone, Debug)]
pub enum HighlightContent {
    /// 所见即所得：按 `InlineDoc` 的可见文字段着色。
    Inline(InlineDoc),
    /// 组词中含 Markdown 标记的临时文本 / 旧源码着色：解析器标记弱化。
    Source,
}

/// 与活动块共享的高亮参数；光标移动/内容变化时由视图更新。
pub struct SourceHighlightSpec {
    pub palette: &'static Palette,
    pub kind: BlockKind,
    pub content: HighlightContent,
    /// 源码兜底/组词文本的 run（保持旧字段供诊断与测试）。
    pub inline_runs: Vec<InlineRun>,
    pub code_spans: Vec<(Range<usize>, HighlightStyle)>,
    /// 查找匹配底色：编辑器文本（plain/content）字节范围 + 背景色。
    pub find_spans: Vec<(Range<usize>, Hsla)>,
    /// 基础字重覆盖（表格表头活动格为 600，与渲染态一致）。
    pub weight_override: Option<f32>,
    pub version: u64,
}

impl SourceHighlightSpec {
    pub fn new(kind: BlockKind, palette: &'static Palette) -> Self {
        Self {
            palette,
            kind,
            content: HighlightContent::Source,
            inline_runs: Vec::new(),
            code_spans: Vec::new(),
            find_spans: Vec::new(),
            weight_override: None,
            version: 1,
        }
    }

    /// 更新查找匹配底色范围（块内可见文字/内容字节坐标）。
    pub fn set_find_spans(&mut self, spans: Vec<(Range<usize>, Hsla)>) {
        if self.find_spans != spans {
            self.find_spans = spans;
            self.version = self.version.wrapping_add(1);
        }
    }

    /// 所见即所得：直接采用块的 `InlineDoc`（plain 与编辑器文本一致）。
    pub fn set_inline(&mut self, kind: BlockKind, doc: InlineDoc, palette: &'static Palette) {
        self.kind = kind;
        self.content = HighlightContent::Inline(doc);
        self.inline_runs.clear();
        self.code_spans.clear();
        self.weight_override = None;
        self.palette = palette;
        self.version = self.version.wrapping_add(1);
    }

    /// 表格活动格：按行内样式着色，表头行基础字重 600。
    pub fn set_table_cell(&mut self, doc: InlineDoc, is_header: bool, palette: &'static Palette) {
        self.kind = BlockKind::Table;
        self.content = HighlightContent::Inline(doc);
        self.inline_runs.clear();
        self.code_spans.clear();
        self.weight_override = is_header.then_some(crate::shell::FONT_WEIGHT_SEMIBOLD);
        self.palette = palette;
        self.version = self.version.wrapping_add(1);
    }

    /// 源码/组词兜底：按原始文本解析并弱化标记。
    pub fn set_source(&mut self, kind: BlockKind, content: &str, palette: &'static Palette) {
        self.kind = kind;
        self.inline_runs = match self.kind.innermost_kind() {
            BlockKind::Paragraph { .. }
            | BlockKind::Heading { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Blockquote => parse_inline(content).runs,
            _ => Vec::new(),
        };
        self.content = HighlightContent::Source;
        self.code_spans.clear();
        self.palette = palette;
        self.version = self.version.wrapping_add(1);
    }

    /// 代码块（含 Raw/Table/Image 的源码编辑）：沿用 syntect 语义高亮。
    pub fn set_code(
        &mut self,
        kind: BlockKind,
        content: &str,
        palette: &'static Palette,
        cx: &App,
    ) {
        self.kind = kind;
        self.inline_runs.clear();
        self.content = HighlightContent::Source;
        self.code_spans = match self.kind.innermost_kind() {
            BlockKind::Code { lang, .. } => highlight::highlight_names(lang, content)
                .into_iter()
                .filter_map(|(range, name)| {
                    theme::highlight_style(cx, name).map(|style| (range, style))
                })
                .collect(),
            _ => Vec::new(),
        };
        self.palette = palette;
        self.version = self.version.wrapping_add(1);
    }
}

pub fn heading_weight(level: u8) -> f32 {
    match level {
        1 => MARKDOWN_H1_FONT_WEIGHT,
        2 => MARKDOWN_H2_FONT_WEIGHT,
        _ => 600.0,
    }
}

fn base_color(kind: &BlockKind, palette: &Palette) -> Hsla {
    match kind {
        BlockKind::Heading { level } => match level {
            1..=5 => palette.heading,
            _ => palette.fg_secondary,
        },
        BlockKind::ListItem {
            task: Some(true), ..
        } => palette.fg_muted,
        BlockKind::Blockquote => palette.muted_text,
        // 引用子块：段落与列表沿用引用弱化色，标题保持标题色。
        BlockKind::Quote { .. } => match kind.innermost_kind() {
            BlockKind::Heading { .. } => base_color(kind.innermost_kind(), palette),
            BlockKind::Code { .. } | BlockKind::Table => palette.prose,
            _ => palette.muted_text,
        },
        _ => palette.prose,
    }
}

fn base_weight(kind: &BlockKind) -> f32 {
    match kind {
        BlockKind::Heading { level } => heading_weight(*level),
        BlockKind::Quote { .. } => base_weight(kind.innermost_kind()),
        _ => FONT_WEIGHT_REGULAR,
    }
}

fn marker_style(palette: &Palette) -> HighlightStyle {
    HighlightStyle {
        color: Some(palette.fg_muted),
        ..Default::default()
    }
}

fn base_style(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        ..Default::default()
    }
}

/// 与只读渲染的 `build_doc_text_runs` 保持同一套配色/字重/装饰规则。
fn doc_segment_style(
    style: &Style,
    kind: &BlockKind,
    palette: &'static Palette,
    weight_override: Option<f32>,
) -> HighlightStyle {
    let base_color = base_color(kind, palette);
    let weight = weight_override.unwrap_or_else(|| base_weight(kind));
    let font_weight = style
        .bold
        .then_some(FontWeight(weight.max(FONT_WEIGHT_BOLD)));
    let font_style = style.italic.then_some(FontStyle::Italic);
    let run_color = if style.url {
        palette.fg_muted
    } else if style.link.is_some() || style.image.is_some() {
        palette.link
    } else if style.code {
        palette.prose
    } else {
        base_color
    };
    HighlightStyle {
        color: Some(run_color),
        font_weight,
        font_style,
        background_color: (style.code && !style.url).then_some(palette.inline_code_bg),
        underline: None,
        strikethrough: style.strike.then_some(StrikethroughStyle {
            thickness: px(STROKE_WIDTH),
            color: Some(palette.fg_muted),
        }),
        fade_out: None,
    }
}

fn source_run_style(
    style: &crate::markdown::inline::InlineStyle,
    kind: &BlockKind,
    palette: &'static Palette,
) -> HighlightStyle {
    let base_color = base_color(kind, palette);
    let weight = base_weight(kind);
    HighlightStyle {
        color: Some(if style.link.is_some() {
            palette.link
        } else if style.code {
            palette.prose
        } else {
            base_color
        }),
        font_weight: style.bold.then_some(FontWeight(weight.max(FONT_WEIGHT_BOLD))),
        font_style: style.italic.then_some(FontStyle::Italic),
        background_color: style.code.then_some(palette.inline_code_bg),
        underline: None,
        strikethrough: style.strike.then_some(StrikethroughStyle {
            thickness: px(STROKE_WIDTH),
            color: Some(palette.fg_muted),
        }),
        fade_out: None,
    }
}

fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn ceil_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

/// 按查找范围切分覆盖段并改写背景色（后面的 `find_spans` 优先级高于前面的）。
fn apply_find_background(
    coverage: Vec<(Range<usize>, HighlightStyle)>,
    find: &[(Range<usize>, Hsla)],
    len: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if find.is_empty() {
        return coverage;
    }
    let mut boundaries: Vec<usize> = vec![0, len];
    for (range, _) in &coverage {
        boundaries.push(range.start.min(len));
        boundaries.push(range.end.min(len));
    }
    for (range, _) in find {
        boundaries.push(range.start.min(len));
        boundaries.push(range.end.min(len));
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut out = Vec::new();
    for pair in boundaries.windows(2) {
        let lo = pair[0];
        let hi = pair[1];
        if hi <= lo {
            continue;
        }
        let Some((_, mut style)) = coverage
            .iter()
            .find(|(range, _)| range.start <= lo && hi <= range.end)
            .cloned()
        else {
            continue;
        };
        if let Some((_, bg)) = find
            .iter()
            .rev()
            .find(|(range, _)| range.start <= lo && hi <= range.end)
        {
            style.background_color = Some(*bg);
        }
        out.push((lo..hi, style));
    }
    out
}

fn build_coverage(spec: &SourceHighlightSpec, text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let palette = spec.palette;
    let len = text.len();
    let coverage = match spec.kind.innermost_kind() {
        BlockKind::Paragraph { .. }
        | BlockKind::Heading { .. }
        | BlockKind::ListItem { .. }
        | BlockKind::Blockquote
        | BlockKind::Table => {
            if let HighlightContent::Inline(doc) = &spec.content
                && doc.plain == text
            {
                let mut out = Vec::with_capacity(doc.segments.len());
                let mut plain = 0usize;
                for segment in &doc.segments {
                    if let Segment::Text { text, style, .. } = segment {
                        let end = plain + text.len();
                        if end > plain {
                            out.push((
                                plain..end,
                                doc_segment_style(
                                    style,
                                    &spec.kind,
                                    palette,
                                    spec.weight_override,
                                ),
                            ));
                            plain = end;
                        }
                    }
                }
                if plain == len {
                    return apply_find_background(out, &spec.find_spans, len);
                }
            }
            // 组词文本或源码兜底：标记弱化、文字按解析样式着色。
            let mut runs: Vec<&InlineRun> = spec.inline_runs.iter().collect();
            runs.sort_by_key(|run| run.range.start);
            let marker = marker_style(palette);
            let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
            let mut cursor = 0usize;
            for run in runs {
                let start = floor_boundary(text, run.range.start);
                let end = floor_boundary(text, run.range.end);
                if end <= cursor || start >= end {
                    continue;
                }
                let start = start.max(cursor);
                if start > cursor {
                    out.push((cursor..start, marker.clone()));
                }
                let end = end.max(start);
                if end > start {
                    out.push((start..end, source_run_style(&run.style, &spec.kind, palette)));
                    cursor = end;
                }
            }
            if cursor < len {
                out.push((cursor..len, marker));
            }
            out
        }
        BlockKind::Code { .. } => {
            let base = base_style(palette.prose);
            let mut spans: Vec<&(Range<usize>, HighlightStyle)> = spec.code_spans.iter().collect();
            spans.sort_by_key(|(range, _)| range.start);
            let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
            let mut cursor = 0usize;
            for (range, style) in spans {
                let start = floor_boundary(text, range.start);
                let end = floor_boundary(text, range.end);
                if end <= cursor || start >= end {
                    continue;
                }
                let start = start.max(cursor);
                if start > cursor {
                    out.push((cursor..start, base.clone()));
                }
                let end = end.max(start);
                if end > start {
                    out.push((start..end, style.clone()));
                    cursor = end;
                }
            }
            if cursor < len {
                out.push((cursor..len, base));
            }
            out
        }
        _ => {
            if len > 0 {
                vec![(0..len, base_style(palette.prose))]
            } else {
                Vec::new()
            }
        }
    };
    apply_find_background(coverage, &spec.find_spans, len)
}

pub struct MarkdownSourceHighlighter {
    spec: Rc<RefCell<SourceHighlightSpec>>,
    text: String,
    cache: RefCell<Option<(u64, String, Vec<(Range<usize>, HighlightStyle)>)>>,
}

impl MarkdownSourceHighlighter {
    pub fn new(spec: Rc<RefCell<SourceHighlightSpec>>) -> Self {
        Self {
            spec,
            text: String::new(),
            cache: RefCell::new(None),
        }
    }
}

impl InputHighlighter for MarkdownSourceHighlighter {
    fn language(&self) -> SharedString {
        "markdown-block".into()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<gpui_kit::component::input::EditorState>,
    ) {
        self.text = text.to_string();
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _resolver: &dyn gpui_kit::base::input::HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let spec = self.spec.borrow();
        let text = &self.text;
        let len = text.len();
        let range_start = ceil_boundary(text, range.start.min(len));
        let range_end = floor_boundary(text, range.end.min(len));
        if range_start >= range_end {
            return Vec::new();
        }
        let mut cache = self.cache.borrow_mut();
        let rebuild = match cache.as_ref() {
            Some((version, cached_text, _)) => {
                *version != spec.version || cached_text != text
            }
            None => true,
        };
        if rebuild {
            let coverage = build_coverage(&spec, text);
            *cache = Some((spec.version, text.clone(), coverage));
        }
        let (_, _, coverage) = cache.as_ref().expect("coverage built");
        let fallback = base_style(base_color(&spec.kind, spec.palette));
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut cursor = range_start;
        for (seg, style) in coverage {
            if seg.end <= range_start {
                continue;
            }
            if seg.start >= range_end {
                break;
            }
            let start = seg.start.max(cursor);
            let end = seg.end.min(range_end);
            if start > cursor {
                out.push((cursor..start, fallback.clone()));
                cursor = start;
            }
            if end > cursor {
                out.push((cursor..end, style.clone()));
                cursor = end;
            }
        }
        if cursor < range_end {
            out.push((cursor..range_end, fallback));
        }
        out
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::LIGHT;

    fn spec_inline(kind: BlockKind, source: &str, expanded: Option<usize>) -> SourceHighlightSpec {
        let mut spec = SourceHighlightSpec::new(kind.clone(), &LIGHT);
        spec.set_inline(kind, InlineDoc::parse(source, expanded), &LIGHT);
        spec
    }

    fn highlighter(spec: SourceHighlightSpec, text: &str) -> MarkdownSourceHighlighter {
        MarkdownSourceHighlighter {
            spec: Rc::new(RefCell::new(spec)),
            text: text.to_string(),
            cache: RefCell::new(None),
        }
    }

    fn assert_continuous(styles: &[(Range<usize>, HighlightStyle)], len: usize) {
        let mut cursor = 0usize;
        for (range, _) in styles {
            assert_eq!(range.start, cursor, "coverage must be continuous");
            assert!(range.end > range.start);
            cursor = range.end;
        }
        assert_eq!(cursor, len);
    }

    #[test]
    fn prose_plain_styles_match_render_runs() {
        let doc = InlineDoc::parse("前 **粗体** `码` 后", None);
        let spec = spec_inline(BlockKind::Paragraph { indent: 0 }, "前 **粗体** `码` 后", None);
        let highlighter = highlighter(spec, &doc.plain);
        let styles = highlighter.styles(&(0..doc.plain.len()), &DummyResolver);
        assert_continuous(&styles, doc.plain.len());
        let style_at = |offset: usize| {
            styles
                .iter()
                .find(|(range, _)| range.contains(&offset))
                .map(|(_, style)| style.clone())
                .expect("offset covered")
        };
        // 标记已不在 plain 中
        assert_eq!(doc.plain, "前 粗体 码 后");
        assert_eq!(style_at(0).color, Some(LIGHT.prose));
        let bold = style_at(doc.plain.find("粗").unwrap());
        assert_eq!(bold.color, Some(LIGHT.prose));
        assert_eq!(bold.font_weight, Some(FontWeight(650.0)));
        let code = style_at(doc.plain.find('码').unwrap());
        assert_eq!(code.background_color, Some(LIGHT.inline_code_bg));
    }

    #[test]
    fn heading_quote_link_and_expanded_url_styles() {
        // 标题块的行内源码不含 `## ` 前缀（编辑器内容口径）；引用里的
        // `# 标题` 等字面块标记才按可见文字处理（见 inline_doc 中性化）。
        let doc = InlineDoc::parse("标题 [链](u) 尾", None);
        assert_eq!(doc.plain, "标题 链 尾");
        let heading = spec_inline(BlockKind::Heading { level: 2 }, "标题 [链](u) 尾", None);
        let styles = highlighter(heading, &doc.plain).styles(&(0..doc.plain.len()), &DummyResolver);
        let base = styles[0].1.clone();
        assert_eq!(base.color, Some(LIGHT.heading));
        let link = styles
            .iter()
            .find(|(range, style)| range.start <= doc.plain.find('链').unwrap() && style.color == Some(LIGHT.link))
            .expect("link run");
        assert!(link.0.contains(&doc.plain.find('链').unwrap()));

        let quote = spec_inline(BlockKind::Blockquote, "引用 `码`", None);
        let qdoc = InlineDoc::parse("引用 `码`", None);
        let qstyles = highlighter(quote, &qdoc.plain).styles(&(0..qdoc.plain.len()), &DummyResolver);
        assert_eq!(qstyles[0].1.color, Some(LIGHT.muted_text));

        // 展开的链接源码：fg_muted，无 code 底色
        let source = "[文字](https://x.test)";
        let expanded = InlineDoc::parse(source, Some(0));
        let spec = spec_inline(BlockKind::Paragraph { indent: 0 }, source, Some(0));
        let styles =
            highlighter(spec, &expanded.plain).styles(&(0..expanded.plain.len()), &DummyResolver);
        let url = styles
            .iter()
            .find(|(range, _)| range.start == 0)
            .expect("open marker run");
        assert_eq!(url.1.color, Some(LIGHT.fg_muted));
        assert_eq!(url.1.background_color, None);
    }

    #[test]
    fn source_fallback_markers_muted_and_code_spans() {
        let content = "a **粗** b";
        let mut spec = SourceHighlightSpec::new(BlockKind::Paragraph { indent: 0 }, &LIGHT);
        spec.set_source(BlockKind::Paragraph { indent: 0 }, content, &LIGHT);
        let source_highlighter = highlighter(spec, content);
        let styles = source_highlighter.styles(&(0..content.len()), &DummyResolver);
        assert_continuous(&styles, content.len());
        let style_at = |offset: usize| {
            styles
                .iter()
                .find(|(range, _)| range.contains(&offset))
                .map(|(_, style)| style.clone())
                .expect("offset covered")
        };
        assert_eq!(style_at(2).color, Some(LIGHT.fg_muted));
        let bold = style_at(content.find('粗').unwrap());
        assert_eq!(bold.color, Some(LIGHT.prose));
        assert_eq!(bold.font_weight, Some(FontWeight(650.0)));

        let code = "fn main() {}";
        let mut spec = SourceHighlightSpec::new(
            BlockKind::Code {
                lang: "rust".into(),
                fenced: true,
            },
            &LIGHT,
        );
        spec.set_source(
            BlockKind::Code {
                lang: "rust".into(),
                fenced: true,
            },
            code,
            &LIGHT,
        );
        let mut style = HighlightStyle::default();
        style.color = Some(LIGHT.syntax.keyword);
        spec.code_spans = vec![(0..2, style)];
        let code_highlighter = highlighter(spec, code);
        let styles = code_highlighter.styles(&(3..7), &DummyResolver);
        assert_eq!(styles[0].0.start, 3);
        assert_eq!(styles.last().unwrap().0.end, 7);
        let mut cursor = 3;
        for (range, _) in &styles {
            assert_eq!(range.start, cursor);
            cursor = range.end;
        }
    }

    struct DummyResolver;
    impl gpui_kit::base::input::HighlightStyleResolver for DummyResolver {
        fn style(&self, _: &str) -> Option<HighlightStyle> {
            None
        }
    }
}
