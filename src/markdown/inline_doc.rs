//! 行内“可见文字 + 隐藏标记”模型与编辑翻译引擎。
//!
//! 编辑器显示的是 `plain`（所有 `Text` 段文字依次拼接），隐藏的 Markdown 语法
//! 标记在 `segments` 里以 `Mark` 段保留，保证段按源码字节无缝覆盖、可原样还原。
//! 对可见文字的编辑由 `apply_plain_edit` / `restyle` 翻译回块内源码：
//! 它们只负责生成新源码，不做语义校验——源码即真相，调用方会重新解析新源码，
//! 由 CommonMark 规则决定最终样式。

// 引擎的编辑 API（apply_plain_edit / restyle / 偏移换算）已由测试覆盖，
// 编辑框接入是下一步任务，此处统一允许未调用告警。
#![allow(dead_code)]

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

use crate::markdown::model::options;

/// 行内文字样式。`url = true` 表示链接展开后显示的括号/地址源码片段。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// 高亮 `==x==`（分隔符隐藏、文字带高亮底色）。
    pub highlight: bool,
    pub link: Option<String>,
    pub image: Option<String>,
    pub url: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    /// 可见文字：`text` 是屏幕上显示的内容；`src` 是它在块内源码里的字节范围。
    /// `atomic = true` 表示 `text` 与源码不是逐字对应（如硬换行、`&amp;`、占位），
    /// 编辑时只能整体替换或删除。
    Text {
        text: String,
        style: Style,
        src: Range<usize>,
        atomic: bool,
    },
    /// 不可见的语法标记。
    Mark { text: String, src: Range<usize> },
}

/// 一个链接或图片在 `plain` 中的可见范围与目标。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LinkSpan {
    pub index: usize,
    pub range: Range<usize>,
    pub url: String,
    pub image: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineDoc {
    pub source: String,
    pub segments: Vec<Segment>,
    pub plain: String,
    pub expanded: Option<usize>,
}

/// 一段可见文字在 `plain` 中的范围与源码定位信息。
#[derive(Clone, Debug)]
struct TextInfo {
    plain: Range<usize>,
    src: Range<usize>,
    text: String,
    style: Style,
    atomic: bool,
    /// 该文本段前导语法（包括包裹它的开启标记）在源码中的起点。
    open_start: usize,
    /// 该文本段尾随语法（包括包裹它的闭合标记）在源码中的终点。
    close_end: usize,
    /// 段首紧邻未配对转义反斜杠（如 `\*` 的 `\`）：重建片段时必须原样保留。
    escape_adjacent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SegmentMeta {
    open_start: usize,
    close_end: usize,
}

#[derive(Clone, Debug)]
struct LinkInfo {
    index: usize,
    image: bool,
    url: String,
    tag_start: usize,
    tag_end: usize,
    open_range: Range<usize>,
    close_range: Range<usize>,
}

#[derive(Clone, Debug)]
struct Token {
    src: Range<usize>,
    text: String,
    style: Style,
    atomic: bool,
    open_start: usize,
    close_end: usize,
}

#[derive(Clone, Debug)]
struct ActiveTag {
    start: usize,
    end: usize,
    first: Option<usize>,
    last: Option<usize>,
}

#[derive(Clone, Debug)]
struct FinishedTag {
    start: usize,
    end: usize,
    first: Option<usize>,
    last: Option<usize>,
}

#[derive(Clone, Debug)]
struct OpenRuntimeLink {
    info_index: usize,
    plain_start: Option<usize>,
    plain_end: usize,
    content_tokens: usize,
}

struct Builder {
    tokens: Vec<Token>,
    plain_len: usize,
    active_tags: Vec<ActiveTag>,
    finished_tags: Vec<FinishedTag>,
    open_links: Vec<OpenRuntimeLink>,
    link_counter: usize,
    bold: usize,
    italic: usize,
    strike: usize,
    link_stack: Vec<String>,
    image_stack: Vec<String>,
    link_spans: Vec<LinkSpan>,
    last_visible_char: Option<char>,
}

impl Builder {
    fn current_style(&self, code: bool) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            highlight: false,
            link: self.link_stack.last().cloned(),
            image: self.image_stack.last().cloned(),
            url: false,
        }
    }

    fn marker_style(&self) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code: false,
            highlight: false,
            link: None,
            image: None,
            url: true,
        }
    }

    fn push_tag(&mut self, start: usize, end: usize) {
        self.active_tags.push(ActiveTag {
            start,
            end,
            first: None,
            last: None,
        });
    }

    fn pop_tag(&mut self) {
        if let Some(tag) = self.active_tags.pop() {
            self.finished_tags.push(FinishedTag {
                start: tag.start,
                end: tag.end,
                first: tag.first,
                last: tag.last,
            });
        }
    }

    /// `marker` 为 true 的段是展开标记，计入可见范围但不计入“是否有子内容”。
    fn emit(&mut self, src: Range<usize>, text: String, style: Style, atomic: bool, marker: bool) {
        if text.is_empty() {
            return;
        }
        let idx = self.tokens.len();
        let plen = text.len();
        let ps = self.plain_len;
        let pe = ps + plen;
        self.last_visible_char = text.chars().last();
        self.tokens.push(Token {
            src: src.clone(),
            text,
            style,
            atomic,
            open_start: src.start,
            close_end: src.end,
        });
        for tag in &mut self.active_tags {
            if tag.first.is_none() {
                tag.first = Some(idx);
            }
            tag.last = Some(idx);
        }
        for link in &mut self.open_links {
            if link.plain_start.is_none() {
                link.plain_start = Some(ps);
            }
            link.plain_end = pe;
            if !marker {
                link.content_tokens += 1;
            }
        }
        self.plain_len = pe;
    }
}

/// 解析块内行内源码。`expanded` 为要展开显示源码的链接/图片序号（从 0 开始）。
///
/// 块正文本应是纯行内内容，但列表项正文里的字面 `* `、引用里的 `- 列表`、
/// `# 标题` 等会被整篇解析当成块级语法。这些嵌套容器结构的标记按隐藏段
/// 处理：渲染态不显示，编辑由边界语义（open_start/close_end 覆盖隐藏段）
/// 保证不丢字。只有当隐藏会让全部内容不可见（字面 `---` 分割线、空围栏、
/// 空标题、无文字的 HTML 块）时，才把列 0 的块标记中性化成等长无害字符，
/// 让标记保持可见、可编辑、可还原。
pub fn parse(source: &str, expanded: Option<usize>) -> InlineDoc {
    let (doc, _, _, _) = parse_canonical(source, expanded);
    // 单个 `*`（或纯 `*`/`_` 串）会被解析器当成空强调而吞掉；按可见原文处理，
    // 否则输入斜体起始标记时内容会立刻消失。
    if doc.plain.is_empty()
        && !source.is_empty()
        && source.bytes().all(|byte| matches!(byte, b'*' | b'_'))
    {
        return InlineDoc {
            source: source.to_string(),
            segments: vec![Segment::Text {
                text: source.to_string(),
                style: Style::default(),
                src: 0..source.len(),
                atomic: false,
            }],
            plain: source.to_string(),
            expanded,
        };
    }
    doc
}

/// 与 `parse` 一致的完整解析（供 meta / links / unlink 复用，保证口径相同）。
fn parse_canonical(
    source: &str,
    expanded: Option<usize>,
) -> (InlineDoc, Vec<SegmentMeta>, Vec<LinkSpan>, Vec<LinkInfo>) {
    let (doc, meta, links, infos, has_block) = parse_full(source, source, expanded);
    // 高亮 `==x==`：pulldown 不认识 `==`，解析后按可见文字扫描配对，
    // 分隔符转成隐藏标记、内容带上高亮样式（段与源码仍无缝覆盖）。
    let (doc, meta) = apply_highlight_marks(doc, meta);
    // 嵌套容器结构（引用里的列表/标题/围栏/引用、列表项正文的字面列表
    // 标记）不中性化：块标记作为隐藏段保留，渲染态不显示；meta 与解析
    // 一致，块首/块尾插入由 open_start/close_end 边界语义落在标记之后。
    // 只有隐藏会让内容完全不可见（plain 为空：字面 `---`、空围栏等）
    // 时才中性化成可见文字，避免出现无法编辑的空白块。
    if !has_block || !doc.plain.is_empty() {
        return (doc, meta, links, infos);
    }
    if let Some(neutralized) = neutralize_block_markers(source) {
        let (doc2, meta2, links2, infos2, has_block2) =
            parse_full(&neutralized, source, expanded);
        if !has_block2 && !doc2.plain.is_empty() {
            let (doc2, meta2) = apply_highlight_marks(doc2, meta2);
            return (doc2, meta2, links2, infos2);
        }
    }
    (doc, meta, links, infos)
}

/// 高亮 `==x==` 后处理：pulldown 不解析 `==`，解析后按可见文字扫描配对，
/// 分隔符转成隐藏标记段、中间文字带上 `highlight` 样式。扫描单元 = 连续的
/// 可见文字段（pulldown 会把 `$` 等潜在分隔符拆成独立段，转义反斜杠也是
/// 独立隐藏段），配对可以跨段、转义反斜杠与代码段（代码内容里的 `==`
/// 不参与扫描）；只有非转义反斜杠的隐藏标记截断单元。分隔符在源码里
/// 必须是字面 `==` 且前面没有奇数个转义反斜杠。段序列仍无缝覆盖源码，`plain` 按新段重建；
/// 片段的 meta 只覆盖自身源码范围与紧邻的 `==` 标记（外层包裹标记只在
/// 真的越出文字段范围时并入），避免部分重建吞掉段内未选中的文字。
fn apply_highlight_marks(
    mut doc: InlineDoc,
    mut meta: Vec<SegmentMeta>,
) -> (InlineDoc, Vec<SegmentMeta>) {
    if !doc.source.contains("==") {
        return (doc, meta);
    }
    let source = doc.source.clone();

    // 第一遍：跨段扫描配对，记录每段内的切分点（段内文字偏移）。
    #[derive(Clone, Copy, PartialEq)]
    enum CutKind {
        Open,
        Close,
    }
    let mut cuts: Vec<Vec<(usize, CutKind)>> = vec![Vec::new(); doc.segments.len()];
    let mut pair_count = 0usize;
    // 单元内未闭合的开启 `==`：记录（段下标，段内偏移，源码位置）。
    let mut open: Option<(usize, usize, usize)> = None;
    for (seg_index, segment) in doc.segments.iter().enumerate() {
        match segment {
            Segment::Text {
                text, style, src, atomic,
            } => {
                // 代码/原子/地址段的文字与源码不对位或不应参与配对：跳过
                // 扫描但不断开单元（`==a \`b\` c==` 的配对跨过代码段）。
                if *atomic || style.code || style.url {
                    continue;
                }
                let bytes = text.as_bytes();
                let mut index = 0usize;
                while index + 2 <= bytes.len() {
                    if &bytes[index..index + 2] != b"==" {
                        index += 1;
                        continue;
                    }
                    let src_start = src.start + index;
                    if source.get(src_start..src_start + 2) != Some("==")
                        || backslash_run_is_odd(&source, src_start)
                    {
                        index += 1;
                        continue;
                    }
                    match open {
                        None => open = Some((seg_index, index, src_start)),
                        Some((open_seg, open_off, open_src)) => {
                            // 空内容不配对（保持 open，与既有口径一致）。
                            if src_start > open_src + 2 {
                                cuts[open_seg].push((open_off, CutKind::Open));
                                cuts[seg_index].push((index, CutKind::Close));
                                pair_count += 1;
                                open = None;
                            }
                        }
                    }
                    index += 2;
                }
            }
            Segment::Mark { text, src } => {
                // 转义反斜杠与代码围栏反引号不截断单元（配对跨过代码段，
                // 代码内容里的 `==` 不参与扫描）；其它隐藏标记截断。
                if !(text == "\\" && src.len() == 1) && !text.chars().all(|ch| ch == '`') {
                    open = None;
                }
            }
        }
    }
    if pair_count == 0 {
        return (doc, meta);
    }
    for seg_cuts in &mut cuts {
        seg_cuts.sort_by_key(|(offset, _)| *offset);
    }

    // 第二遍：按切分点重建段序列。内容片段带 `highlight` 样式；meta 只
    // 覆盖片段自身源码范围与紧邻的 `==` 标记，外层包裹标记（meta 越出
    // 文字段范围的部分）仅在真实存在时并入首/末片段。
    let mut segments = Vec::with_capacity(doc.segments.len() + pair_count * 2);
    let mut new_meta = Vec::with_capacity(meta.len() + pair_count * 2);
    let mut plain = String::with_capacity(doc.plain.len());
    let take_meta = std::mem::take(&mut meta);
    for (seg_index, (segment, segment_meta)) in std::mem::take(&mut doc.segments)
        .into_iter()
        .zip(take_meta)
        .enumerate()
    {
        let seg_cuts = &cuts[seg_index];
        let Segment::Text {
            text, style, src, atomic,
        } = segment
        else {
            plain.push_str(match &segment {
                Segment::Mark { .. } => "",
                Segment::Text { text, .. } => text,
            });
            segments.push(segment);
            new_meta.push(segment_meta);
            continue;
        };
        if atomic || style.code || style.url || seg_cuts.is_empty() {
            plain.push_str(&text);
            segments.push(Segment::Text {
                text,
                style,
                src,
                atomic,
            });
            new_meta.push(segment_meta);
            continue;
        }
        // 段首片段是否并入外层开标记；段尾片段是否并入外层闭标记。
        let outer_open = (segment_meta.open_start < src.start).then_some(segment_meta.open_start);
        let outer_close = (segment_meta.close_end > src.end).then_some(segment_meta.close_end);
        let mut cursor = 0usize;
        // 当前是否处于某个配对的内容中（跨段时开启在更早的段）。
        let mut in_content = false;
        let mut content_open_meta: Option<usize> = None;
        for &(offset, kind) in seg_cuts {
            match kind {
                CutKind::Open => {
                    if offset > cursor {
                        let piece = text[cursor..offset].to_string();
                        plain.push_str(&piece);
                        segments.push(Segment::Text {
                            text: piece,
                            style: style.clone(),
                            src: src.start + cursor..src.start + offset,
                            atomic: false,
                        });
                        new_meta.push(SegmentMeta {
                            open_start: if cursor == 0 {
                                outer_open.unwrap_or(src.start)
                            } else {
                                src.start + cursor
                            },
                            close_end: src.start + offset,
                        });
                    }
                    let open_src = src.start + offset..src.start + offset + 2;
                    segments.push(Segment::Mark {
                        text: source[open_src.clone()].to_string(),
                        src: open_src,
                    });
                    new_meta.push(SegmentMeta::default());
                    cursor = offset + 2;
                    in_content = true;
                    content_open_meta = Some(src.start + offset);
                }
                CutKind::Close => {
                    if offset > cursor {
                        let piece = text[cursor..offset].to_string();
                        plain.push_str(&piece);
                        let mut inner = style.clone();
                        inner.highlight = true;
                        segments.push(Segment::Text {
                            text: piece,
                            style: inner,
                            src: src.start + cursor..src.start + offset,
                            atomic: false,
                        });
                        // 首片段并入外层开标记（真实越出时）；本段内开启的
                        // 配对还要并入自己的 `==` 标记。
                        let own_open = if cursor == 0 && !in_content {
                            src.start
                        } else {
                            content_open_meta.unwrap_or(src.start + cursor)
                        };
                        let open_start = outer_open.map_or(own_open, |o| o.min(own_open));
                        let close_end = outer_close
                            .map(|end| end.max(src.start + offset + 2))
                            .unwrap_or(src.start + offset + 2);
                        new_meta.push(SegmentMeta {
                            open_start,
                            close_end,
                        });
                    }
                    let close_src = src.start + offset..src.start + offset + 2;
                    segments.push(Segment::Mark {
                        text: source[close_src.clone()].to_string(),
                        src: close_src,
                    });
                    new_meta.push(SegmentMeta::default());
                    cursor = offset + 2;
                    in_content = false;
                    content_open_meta = None;
                }
            }
        }
        if cursor < text.len() {
            let piece = text[cursor..].to_string();
            plain.push_str(&piece);
            let mut piece_style = style.clone();
            if in_content {
                piece_style.highlight = true;
            }
            segments.push(Segment::Text {
                text: piece,
                style: piece_style,
                src: src.start + cursor..src.end,
                atomic: false,
            });
            // 段尾片段并入外层闭标记（真实越出时）；开启未闭合的内容片段
            // 的 meta 不覆盖其它段里的闭分隔符（重建时配对会自然重找）。
            new_meta.push(SegmentMeta {
                open_start: if cursor == 0 && !in_content {
                    outer_open.unwrap_or(src.start)
                } else {
                    content_open_meta.unwrap_or(src.start + cursor)
                },
                close_end: outer_close.unwrap_or(src.end),
            });
        }
    }
    doc.segments = segments;
    doc.plain = plain;
    (doc, new_meta)
}

/// `pos` 之前紧邻的反斜杠是否为奇数个（转义上下文）。
fn backslash_run_is_odd(source: &str, pos: usize) -> bool {
    let bytes = source.as_bytes();
    let mut index = pos.min(bytes.len());
    let mut run = 0usize;
    while index > 0 && bytes[index - 1] == b'\\' {
        run += 1;
        index -= 1;
    }
    run % 2 == 1
}

/// 内容解析为代码块（如缩进围栏未被中性化时）：包裹/样式操作只会以
/// 字面形式出现在代码文字里，不产生链接语义。
pub fn parses_to_code_block(source: &str) -> bool {
    for (event, _) in Parser::new_ext(source, options()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => return true,
            Event::Start(Tag::Paragraph) => return false,
            _ => {}
        }
    }
    false
}

/// 内容完全不产生解析事件（如链接引用定义行）：编辑器按字面原文显示，
/// 行内样式操作会以字面形式插入标记，可见文字随之变化（属正常编辑）。
pub fn parses_to_no_events(source: &str) -> bool {
    Parser::new_ext(source, options()).into_offset_iter().next().is_none()
        && !source.trim().is_empty()
}

/// 内容解析出现块级语法事件（列表/标题/代码块/引用/表格/HTML 块/分割线等）
/// 时为 true：说明内容不是纯行内，需要中性化列 0 块标记。
fn has_block_events(events: &[(Event<'_>, Range<usize>)]) -> bool {
    events.iter().any(|(event, _)| match event {
        Event::Start(
            Tag::List(_)
            | Tag::Item
            | Tag::Heading { .. }
            | Tag::CodeBlock(_)
            | Tag::BlockQuote(_)
            | Tag::Table(_)
            | Tag::HtmlBlock
            | Tag::MetadataBlock(_),
        ) => true,
        Event::Rule => true,
        _ => false,
    })
}

/// 把列 0 的块级标记替换成等长的 `z`，让解析保持行内语义；显示文字仍取
/// 原文切片，因此 `z` 不会出现在可见文字里。返回 `None` 表示无需替换。
fn neutralize_block_markers(source: &str) -> Option<String> {
    let mut edits: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0usize;
    for line in source.split('\n') {
        let bytes = line.as_bytes();
        let mut span: Option<(usize, usize)> = None;
        if bytes.first() == Some(&b'#') {
            let mut end = 0usize;
            while end < bytes.len() && bytes[end] == b'#' {
                end += 1;
            }
            if end <= 6 && (end == bytes.len() || matches!(bytes[end], b' ' | b'\t')) {
                span = Some((0, end));
            }
        } else if matches!(bytes.first(), Some(b'-') | Some(b'+') | Some(b'*')) {
            if bytes.len() == 1 || matches!(bytes[1], b' ' | b'\t') {
                span = Some((0, 1));
            }
        } else if bytes.first().is_some_and(|byte| byte.is_ascii_digit()) {
            let mut end = 0usize;
            while end < bytes.len() && bytes[end].is_ascii_digit() && end < 9 {
                end += 1;
            }
            if end < bytes.len()
                && matches!(bytes[end], b'.' | b')')
                && (end + 1 == bytes.len() || matches!(bytes[end + 1], b' ' | b'\t'))
            {
                span = Some((0, end + 1));
            }
        } else if bytes.first() == Some(&b'>') {
            span = Some((0, 1));
        } else if matches!(bytes.first(), Some(b'`') | Some(b'~')) {
            let first = bytes[0];
            let mut end = 0usize;
            while end < bytes.len() && bytes[end] == first {
                end += 1;
            }
            if end >= 3 {
                span = Some((0, end));
            }
        } else if bytes.first() == Some(&b'<') && looks_like_html_block(line) {
            span = Some((0, 1));
        }
        if span.is_none() {
            // setext 下划线 / 主题分割线：整行只由标记字符与空白组成。
            let mut has_marker = false;
            let mut only_marker = true;
            for &byte in bytes {
                match byte {
                    b' ' | b'\t' => {}
                    b'-' | b'=' | b'*' | b'_' => has_marker = true,
                    _ => {
                        only_marker = false;
                        break;
                    }
                }
            }
            if only_marker && has_marker {
                span = Some((0, bytes.len()));
            }
        }
        if let Some((start, end)) = span {
            edits.push((offset + start, offset + end));
        }
        offset += line.len() + 1;
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = source.to_string();
    for (start, end) in edits {
        // 等长替换，后续偏移不变。
        out.replace_range(start..end, &"z".repeat(end - start));
    }
    Some(out)
}

/// 列 0 的 `<` 是否会开始 HTML 块（自动链接与未知行内标签不算）。
fn looks_like_html_block(line: &str) -> bool {
    let rest = line[1..].trim_start();
    if rest.starts_with("!--")
        || rest.starts_with("![CDATA[")
        || rest.starts_with('?')
        || rest.starts_with("!D")
        || rest.starts_with("!d")
    {
        return true;
    }
    let name_end = rest
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .unwrap_or(rest.len());
    let name = rest[..name_end].trim_start_matches('/').to_ascii_lowercase();
    matches!(
        name.as_str(),
        "address"
            | "article"
            | "aside"
            | "base"
            | "basefont"
            | "blockquote"
            | "body"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "legend"
            | "li"
            | "main"
            | "menu"
            | "menuitem"
            | "nav"
            | "ol"
            | "p"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn parse_full(
    parsed: &str,
    display: &str,
    expanded: Option<usize>,
) -> (InlineDoc, Vec<SegmentMeta>, Vec<LinkSpan>, Vec<LinkInfo>, bool) {
    let events: Vec<(Event<'_>, Range<usize>)> =
        Parser::new_ext(parsed, options()).into_offset_iter().collect();
    let has_block = has_block_events(&events);

    // 第一遍：确定每个链接/图片标签的源码范围以及展开标记的切分点。
    let mut infos: Vec<LinkInfo> = Vec::new();
    struct OpenLink {
        info: usize,
        first_child: Option<usize>,
        last_child_end: usize,
    }
    let mut open: Vec<OpenLink> = Vec::new();
    for (event, range) in &events {
        match event {
            Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) => {
                for frame in &mut open {
                    if frame.first_child.is_none() {
                        frame.first_child = Some(range.start);
                    }
                    frame.last_child_end = frame.last_child_end.max(range.end);
                }
                let (image, url) = match event {
                    Event::Start(Tag::Link { dest_url, .. }) => (false, dest_url.to_string()),
                    Event::Start(Tag::Image { dest_url, .. }) => (true, dest_url.to_string()),
                    _ => unreachable!(),
                };
                let index = infos.len();
                infos.push(LinkInfo {
                    index,
                    image,
                    url,
                    tag_start: range.start,
                    tag_end: range.end,
                    open_range: range.start..range.start,
                    close_range: range.start..range.start,
                });
                open.push(OpenLink {
                    info: index,
                    first_child: None,
                    last_child_end: range.start,
                });
            }
            Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
                if let Some(frame) = open.pop() {
                    let info = &mut infos[frame.info];
                    if let Some(first_child) = frame.first_child {
                        let first = first_child.clamp(info.tag_start, info.tag_end);
                        let last = frame.last_child_end.clamp(first, info.tag_end);
                        info.open_range = info.tag_start..first;
                        info.close_range = last..info.tag_end;
                    } else {
                    // 没有子事件（空链接/空图片）：在标签范围里按 `](` 切分。
                    let slice = &display[info.tag_start..info.tag_end];
                        if let Some(pos) = slice.find("](") {
                            let split = info.tag_start + pos;
                            info.open_range = info.tag_start..split;
                            info.close_range = split..info.tag_end;
                        } else {
                            info.open_range = info.tag_start..info.tag_start;
                            info.close_range = info.tag_start..info.tag_end;
                        }
                    }
                }
                for frame in &mut open {
                    if frame.first_child.is_none() {
                        frame.first_child = Some(range.start);
                    }
                    frame.last_child_end = frame.last_child_end.max(range.end);
                }
            }
            _ => {
                for frame in &mut open {
                    if frame.first_child.is_none() {
                        frame.first_child = Some(range.start);
                    }
                    frame.last_child_end = frame.last_child_end.max(range.end);
                }
            }
        }
    }

    let link_spans = vec![LinkSpan::default(); infos.len()];
    let mut builder = Builder {
        tokens: Vec::new(),
        plain_len: 0,
        active_tags: Vec::new(),
        finished_tags: Vec::new(),
        open_links: Vec::new(),
        link_counter: 0,
        bold: 0,
        italic: 0,
        strike: 0,
        link_stack: Vec::new(),
        image_stack: Vec::new(),
        link_spans,
        last_visible_char: None,
    };

    // 第二遍：把事件翻译成可见文字/标记 token。
    // 围栏代码块：记录进入时的 token 数，结束时把内容末尾的换行从
    // 可见文字挪进尾随隐藏段——否则块尾插入会落在 `\n` 与闭合围栏
    // 之间，破坏围栏闭合（``` 泄漏成可见文字）。
    let mut code_tokens_before: Option<(usize, bool)> = None;
    for (event_index, (event, range)) in events.iter().enumerate() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                code_tokens_before =
                    Some((builder.tokens.len(), matches!(kind, CodeBlockKind::Fenced(_))));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((tokens_before, fenced)) = code_tokens_before.take()
                    && fenced
                    && builder.tokens.len() > tokens_before
                    && let Some(token) = builder.tokens.last_mut()
                    && token.text.ends_with('\n')
                    && display
                        .get(token.src.end..range.end)
                        .is_some_and(|tail| tail.bytes().next().is_some_and(|byte| byte == b'`' || byte == b'~'))
                {
                    token.src.end -= 1;
                    token.text.pop();
                    token.close_end = token.close_end.min(token.src.end);
                    builder.plain_len -= 1;
                    builder.last_visible_char = token.text.chars().last();
                }
            }
            Event::Start(Tag::Strong) => {
                builder.bold += 1;
                builder.push_tag(range.start, range.end);
            }
            Event::End(TagEnd::Strong) => {
                builder.bold = builder.bold.saturating_sub(1);
                builder.pop_tag();
            }
            Event::Start(Tag::Emphasis) => {
                builder.italic += 1;
                builder.push_tag(range.start, range.end);
            }
            Event::End(TagEnd::Emphasis) => {
                builder.italic = builder.italic.saturating_sub(1);
                builder.pop_tag();
            }
            Event::Start(Tag::Strikethrough) => {
                builder.strike += 1;
                builder.push_tag(range.start, range.end);
            }
            Event::End(TagEnd::Strikethrough) => {
                builder.strike = builder.strike.saturating_sub(1);
                builder.pop_tag();
            }
            Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) => {
                let info_index = builder.link_counter;
                builder.link_counter += 1;
                let Some(info) = infos.get(info_index).cloned() else {
                    continue;
                };
                builder.push_tag(range.start, range.end);
                builder.open_links.push(OpenRuntimeLink {
                    info_index,
                    plain_start: None,
                    plain_end: builder.plain_len,
                    content_tokens: 0,
                });
                if info.image {
                    builder.image_stack.push(info.url.clone());
                } else {
                    builder.link_stack.push(info.url.clone());
                }
                if expanded == Some(info.index) && info.open_range.end > info.open_range.start {
                    let marker_range = info.open_range.clone();
                    let text = display[marker_range.clone()].to_string();
                    let atomic = parsed[marker_range.clone()] != text;
                    let style = builder.marker_style();
                    builder.emit(marker_range, text, style, atomic, true);
                }
            }
            Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
                let Some(top) = builder.open_links.last() else {
                    continue;
                };
                let info_index = top.info_index;
                let content_tokens = top.content_tokens;
                let Some(info) = infos.get(info_index).cloned() else {
                    continue;
                };
                let is_expanded = expanded == Some(info.index);
                if content_tokens == 0 {
                    let text = if info.image {
                        image_placeholder(&info.url)
                    } else if info.url.is_empty() {
                        "链接".to_string()
                    } else {
                        info.url.clone()
                    };
                    let style = builder.current_style(false);
                    let src = if is_expanded {
                        let start = info.open_range.end.clamp(info.tag_start, info.tag_end);
                        let end = info.close_range.start.clamp(start, info.tag_end);
                        start..end
                    } else {
                        info.tag_start..info.tag_end
                    };
                    builder.emit(src, text, style, true, false);
                }
                if is_expanded && info.close_range.end > info.close_range.start {
                    let marker_range = info.close_range.clone();
                    let text = display[marker_range.clone()].to_string();
                    let atomic = parsed[marker_range.clone()] != text;
                    let style = builder.marker_style();
                    builder.emit(marker_range, text, style, atomic, true);
                }
                if info.image {
                    builder.image_stack.pop();
                } else {
                    builder.link_stack.pop();
                }
                builder.pop_tag();
                let runtime = builder.open_links.pop();
                if let Some(runtime) = runtime {
                    let start = runtime.plain_start.unwrap_or(runtime.plain_end);
                    builder.link_spans[info.index] = LinkSpan {
                        index: info.index,
                        range: start..runtime.plain_end,
                        url: info.url.clone(),
                        image: info.image,
                    };
                }
            }
            Event::Text(text) => {
                let style = builder.current_style(false);
                // 中性化区域的解析文字（z…）与原文不同：按原文显示且可编辑；
                // 实体等解码差异保持解码文字并标记为原子段。
                let display_slice = display.get(range.clone()).unwrap_or(text.as_ref());
                let parsed_slice = parsed.get(range.clone()).unwrap_or(text.as_ref());
                let (emit_text, atomic) = if text.as_ref() == parsed_slice {
                    if parsed_slice == display_slice {
                        (text.to_string(), false)
                    } else {
                        (display_slice.to_string(), false)
                    }
                } else {
                    (text.to_string(), display_slice != text.as_ref())
                };
                builder.emit(range.clone(), emit_text, style, atomic, false);
            }
            Event::Code(text) => {
                let style = builder.current_style(true);
                let (inner, atomic) = code_inner(display, range, text.as_ref());
                builder.push_tag(range.start, range.end);
                builder.emit(inner, text.to_string(), style, atomic, false);
                builder.pop_tag();
            }
            Event::SoftBreak => {
                let prev_cjk = builder.last_visible_char.is_some_and(is_cjk);
                let next_cjk = next_visible_char(&events, event_index).is_some_and(is_cjk);
                if !(prev_cjk || next_cjk) {
                    let style = builder.current_style(false);
                    builder.emit(range.clone(), " ".to_string(), style, true, false);
                }
            }
            Event::HardBreak => {
                let style = builder.current_style(false);
                builder.emit(range.clone(), "\n".to_string(), style, true, false);
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                if is_br_tag(html) {
                    let style = builder.current_style(false);
                    builder.emit(range.clone(), "\n".to_string(), style, true, false);
                }
            }
            Event::FootnoteReference(label) => {
                let text = display
                    .get(range.clone())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("[^{label}]"));
                let style = builder.current_style(false);
                builder.emit(range.clone(), text, style, true, false);
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                let style = builder.current_style(false);
                let text = text.to_string();
                let atomic = display.get(range.clone()) != Some(text.as_str());
                builder.emit(range.clone(), text, style, atomic, false);
            }
            _ => {}
        }
    }

    // 链接引用定义等语法在单独解析时完全不产生事件；兜底显示原文，避免整块空白。
    if builder.tokens.is_empty() && events.is_empty() && !display.trim().is_empty() {
        let style = Style::default();
        builder.emit(0..display.len(), display.to_string(), style, false, false);
    }

    let mut tokens = builder.tokens;
    for tag in &builder.finished_tags {
        if let Some(first) = tag.first
            && let Some(token) = tokens.get_mut(first)
        {
            token.open_start = token.open_start.min(tag.start);
        }
        if let Some(last) = tag.last
            && let Some(token) = tokens.get_mut(last)
        {
            token.close_end = token.close_end.max(tag.end);
        }
    }
    tokens.sort_by_key(|token| token.src.start);

    let mut segments = Vec::with_capacity(tokens.len() * 2 + 1);
    let mut meta: Vec<SegmentMeta> = Vec::with_capacity(tokens.len() * 2 + 1);
    let mut plain = String::with_capacity(builder.plain_len);
    let mut cursor = 0usize;
    for token in tokens {
        if token.src.start < cursor {
            // 同一位置可容纳零长度占位；其余重叠属于异常，忽略避免破坏覆盖。
            if token.src.end <= cursor || token.src.start != cursor {
                continue;
            }
        }
        if token.src.start > cursor {
            let mark_text = &display[cursor..token.src.start];
            if !mark_text.is_empty() {
                segments.push(Segment::Mark {
                    text: mark_text.to_string(),
                    src: cursor..token.src.start,
                });
                meta.push(SegmentMeta::default());
            }
            cursor = token.src.start;
        }
        let src = token.src.clone();
        plain.push_str(&token.text);
        segments.push(Segment::Text {
            text: token.text,
            style: token.style,
            src: src.clone(),
            atomic: token.atomic,
        });
        meta.push(SegmentMeta {
            open_start: token.open_start,
            close_end: token.close_end,
        });
        cursor = cursor.max(src.end);
    }
    if cursor < display.len() {
        segments.push(Segment::Mark {
            text: display[cursor..].to_string(),
            src: cursor..display.len(),
        });
        meta.push(SegmentMeta::default());
    }

    // 片段末尾的硬换行（行尾两个空格 + 换行）在 CommonMark 里会被解析器裁掉，
    // 但所见即所得编辑（Shift+Enter 在块尾换行）需要它作为可见换行保留下来。
    let trailing_mark = match segments.last() {
        Some(Segment::Mark { src, .. }) if src.end == display.len() => Some(src.start),
        _ => None,
    };
    if let Some(mark_start) = trailing_mark {
        let mut units: Vec<Range<usize>> = Vec::new();
        let mut pos = display.len();
        while pos > 0 && display.as_bytes()[pos - 1] == b'\n' {
            let before = pos - 1;
            let mut sp = before;
            while sp > 0 && display.as_bytes()[sp - 1] == b' ' {
                sp -= 1;
            }
            if before - sp < 2 || sp < mark_start {
                break;
            }
            units.push(sp..pos);
            pos = sp;
            if pos > 0 && display.as_bytes()[pos - 1] != b'\n' {
                break;
            }
        }
        if !units.is_empty() {
            units.reverse();
            let first_unit_start = units[0].start;
            let last_index = segments.len() - 1;
            if first_unit_start > mark_start {
                let keep = display[mark_start..first_unit_start].to_string();
                if let Segment::Mark { src, text } = &mut segments[last_index] {
                    *src = mark_start..first_unit_start;
                    *text = keep;
                }
            } else {
                segments.pop();
                meta.pop();
            }
            for unit in units {
                segments.push(Segment::Text {
                    text: "\n".to_string(),
                    style: Style::default(),
                    src: unit,
                    atomic: true,
                });
                meta.push(SegmentMeta::default());
                plain.push('\n');
            }
        }
    }
    let doc = InlineDoc {
        source: display.to_string(),
        segments,
        plain,
        expanded,
    };
    (doc, meta, builder.link_spans, infos, has_block)
}

/// 行内代码的事件范围包含反引号；剥掉两端反引号得到真正的可见文字源码范围。
fn code_inner(source: &str, range: &Range<usize>, text: &str) -> (Range<usize>, bool) {
    let slice = source.get(range.clone()).unwrap_or("");
    let open = slice.bytes().take_while(|byte| *byte == b'`').count();
    let close = slice.bytes().rev().take_while(|byte| *byte == b'`').count();
    let inner = if open > 0 && close > 0 && open + close <= slice.len() {
        range.start + open..range.end - close
    } else {
        range.clone()
    };
    let atomic = source.get(inner.clone()) != Some(text);
    (inner, atomic)
}

fn next_visible_char(events: &[(Event<'_>, Range<usize>)], index: usize) -> Option<char> {
    for (event, _) in events.iter().skip(index + 1) {
        match event {
            Event::Text(text) | Event::Code(text) if !text.is_empty() => {
                return text.chars().next();
            }
            Event::HardBreak => return Some('\n'),
            Event::InlineHtml(html) | Event::Html(html) if is_br_tag(html) => return Some('\n'),
            _ => {}
        }
    }
    None
}

fn is_br_tag(html: &str) -> bool {
    let inner = html
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or("");
    let trimmed = inner.trim();
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed).trim_end();
    trimmed.eq_ignore_ascii_case("br")
}

fn is_cjk(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x1100..=0x11FF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

fn image_placeholder(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let filename = path.rsplit('/').next().unwrap_or("");
    if filename.is_empty() {
        return "图片".to_string();
    }
    percent_decode(filename).unwrap_or_else(|| "图片".to_string())
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_value(bytes[index + 1])?;
            let lo = hex_value(bytes[index + 2])?;
            out.push(hi * 16 + lo);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl InlineDoc {
    pub fn parse(source: &str, expanded: Option<usize>) -> InlineDoc {
        parse(source, expanded)
    }

    /// 源码字节偏移换算为 plain 字节偏移。
    pub fn source_to_plain(&self, src_offset: usize) -> usize {
        let mut plain = 0usize;
        for segment in &self.segments {
            let (src, text_len) = match segment {
                Segment::Mark { src, .. } => (src, 0usize),
                Segment::Text { src, text, .. } => (src, text.len()),
            };
            if src_offset <= src.start {
                return plain;
            }
            if src_offset >= src.end {
                plain += text_len;
                continue;
            }
            return match segment {
                Segment::Mark { .. } => plain,
                Segment::Text { text, .. } => {
                    let delta = (src_offset - src.start).min(text.len());
                    plain + floor_boundary(text, delta)
                }
            };
        }
        plain
    }

    /// plain 字节偏移换算为源码范围：唯一对应时为点范围，落在标记边界时给出
    /// 包含相邻隐藏标记的模糊源码区间。
    pub fn plain_to_source(&self, plain_offset: usize) -> Range<usize> {
        let infos = text_infos_with(self, &meta_for(self));
        let p = floor_boundary(&self.plain, plain_offset);
        for info in &infos {
            if info.plain.start < p && p < info.plain.end {
                if info.atomic {
                    return info.src.clone();
                }
                let pos = info.src.start + (p - info.plain.start);
                return pos..pos;
            }
        }
        let left = infos
            .iter()
            .rev()
            .find(|info| info.plain.end == p && info.plain.start < info.plain.end);
        let right = infos
            .iter()
            .find(|info| info.plain.start == p && info.plain.start < info.plain.end);
        match (left, right) {
            (Some(left), Some(right)) => {
                let start = left.src.end.min(right.src.end);
                let end = right.src.start.max(start);
                start..end
            }
            (Some(left), None) => left.src.end..self.source.len(),
            (None, Some(right)) => 0..right.src.start,
            (None, None) => {
                if self.source.is_empty() {
                    0..0
                } else {
                    0..self.source.len()
                }
            }
        }
    }

    /// 每个链接/图片在 plain 中的可见范围（展开时包含两端标记）。
    pub fn links(&self) -> Vec<LinkSpan> {
        let has_link = self.segments.iter().any(|segment| {
            matches!(
                segment,
                Segment::Text { style, .. }
                    if style.link.is_some() || style.image.is_some() || style.url
            )
        });
        if !has_link {
            return Vec::new();
        }
        let (parsed, _, links, _) = parse_canonical(&self.source, self.expanded);
        if parsed.segments == self.segments && parsed.plain == self.plain {
            links
        } else {
            fallback_links(self)
        }
    }

    /// 光标位置（含链接范围两端）处的链接/图片序号。
    pub fn link_at(&self, plain_offset: usize) -> Option<usize> {
        self.links()
            .into_iter()
            .find(|link| plain_offset >= link.range.start && plain_offset <= link.range.end)
            .map(|link| link.index)
    }

    /// plain 位置所在的 Text 段下标及是否严格在文字内部。
    pub fn text_segment_at(&self, plain_offset: usize) -> Option<(usize, bool)> {
        let mut plain = 0usize;
        let mut right_boundary = None;
        let mut left_boundary = None;
        for (index, segment) in self.segments.iter().enumerate() {
            if let Segment::Text { text, .. } = segment {
                let len = text.len();
                if plain_offset > plain && plain_offset < plain + len {
                    return Some((index, true));
                }
                if plain_offset == plain {
                    right_boundary.get_or_insert((index, false));
                }
                if plain_offset == plain + len {
                    left_boundary = Some((index, false));
                }
                plain += len;
            }
        }
        right_boundary.or(left_boundary)
    }

    /// 只读渲染用的合成链接（远程图片块）：`text` 整体是一个指向 `url` 的链接。
    pub(crate) fn synthetic_link(text: String, url: String) -> InlineDoc {
        let len = text.len();
        let style = Style {
            link: Some(url.clone()),
            ..Default::default()
        };
        InlineDoc {
            source: text.clone(),
            segments: vec![Segment::Text {
                text: text.clone(),
                style,
                src: 0..len,
                atomic: false,
            }],
            plain: text,
            expanded: None,
        }
    }
}

fn fallback_links(doc: &InlineDoc) -> Vec<LinkSpan> {
    let mut spans: Vec<LinkSpan> = Vec::new();
    let mut plain = 0usize;
    let mut current: Option<(usize, usize, String, bool)> = None;
    for segment in &doc.segments {
        let Segment::Text { text, style, .. } = segment else {
            continue;
        };
        let start = plain;
        let end = plain + text.len();
        plain = end;
        let link = if let Some(url) = &style.image {
            Some((url.clone(), true))
        } else if let Some(url) = &style.link {
            Some((url.clone(), false))
        } else {
            None
        };
        match (&mut current, link) {
            (Some(cur), Some((url, image))) if cur.2 == url && cur.3 == image && cur.1 == start => {
                cur.1 = end;
            }
            (_, link) => {
                if let Some(cur) = current.take() {
                    let index = spans.len();
                    spans.push(LinkSpan {
                        index,
                        range: cur.0..cur.1,
                        url: cur.2,
                        image: cur.3,
                    });
                }
                if let Some((url, image)) = link {
                    current = Some((start, end, url, image));
                }
            }
        }
    }
    if let Some(cur) = current {
        let index = spans.len();
        spans.push(LinkSpan {
            index,
            range: cur.0..cur.1,
            url: cur.2,
            image: cur.3,
        });
    }
    spans
}

fn text_infos_with(doc: &InlineDoc, meta: &[SegmentMeta]) -> Vec<TextInfo> {
    let mut infos = Vec::new();
    let mut plain = 0usize;
    let bytes = doc.source.as_bytes();
    for (index, segment) in doc.segments.iter().enumerate() {
        if let Segment::Text {
            text,
            style,
            src,
            atomic,
        } = segment
        {
            let len = text.len();
            let info_meta = meta.get(index).cloned().unwrap_or(SegmentMeta {
                open_start: src.start,
                close_end: src.end,
            });
            // 段首紧邻未配对反斜杠时把它并入前导范围：重建片段、边界插入
            // 都不能把它丢掉（丢了会改变转义语义）或让新文字被转义。
            let mut open_start = info_meta.open_start.min(src.start);
            let mut escape_adjacent = false;
            if open_start > 0 && open_start <= bytes.len() && bytes[open_start - 1] == b'\\' {
                let mut run = 0usize;
                let mut scan = open_start;
                while scan > 0 && bytes[scan - 1] == b'\\' {
                    run += 1;
                    scan -= 1;
                }
                if run % 2 == 1 {
                    escape_adjacent = true;
                    open_start = scan;
                }
            }
            infos.push(TextInfo {
                plain: plain..plain + len,
                src: src.clone(),
                text: text.clone(),
                style: style.clone(),
                atomic: *atomic,
                open_start,
                close_end: info_meta.close_end.max(src.end),
                escape_adjacent,
            });
            plain += len;
        }
    }
    infos
}

fn meta_for(doc: &InlineDoc) -> Vec<SegmentMeta> {
    let (parsed, meta, _, _) = parse_canonical(&doc.source, doc.expanded);
    if parsed.segments == doc.segments && parsed.plain == doc.plain {
        meta
    } else {
        heuristic_meta(doc)
    }
}

fn heuristic_meta(doc: &InlineDoc) -> Vec<SegmentMeta> {
    let mut meta = vec![SegmentMeta::default(); doc.segments.len()];
    for index in 0..doc.segments.len() {
        if let Segment::Text { src, .. } = &doc.segments[index] {
            let mut open_start = src.start;
            let mut close_end = src.end;
            if index > 0
                && let Segment::Mark { src: mark, .. } = &doc.segments[index - 1]
            {
                open_start = open_start.min(mark.start);
            }
            if index + 1 < doc.segments.len()
                && let Segment::Mark { src: mark, .. } = &doc.segments[index + 1]
            {
                close_end = close_end.max(mark.end);
            }
            meta[index] = SegmentMeta {
                open_start,
                close_end,
            };
        }
    }
    meta
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainEdit {
    pub range: Range<usize>,
    pub text: String,
}

/// 由编辑框旧/新纯文本求最小替换区间；只在字符边界上取不重叠公共前后缀。
pub fn diff_plain(old: &str, new: &str) -> PlainEdit {
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let mut prefix = 0usize;
    let max_prefix = old_bytes.len().min(new_bytes.len());
    while prefix < max_prefix && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = max_prefix - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix))
    {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    PlainEdit {
        range: prefix..old_end,
        text: new[prefix..new_end].to_string(),
    }
}

fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn left_text_at(infos: &[TextInfo], offset: usize) -> Option<&TextInfo> {
    infos
        .iter()
        .rev()
        .find(|info| info.plain.start < offset && offset <= info.plain.end)
}

fn right_text_at(infos: &[TextInfo], offset: usize) -> Option<&TextInfo> {
    infos
        .iter()
        .find(|info| info.plain.start <= offset && offset < info.plain.end)
}

fn code_ticks_before(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut index = pos.min(bytes.len());
    let mut count = 0usize;
    while index > 0 && bytes[index - 1] == b'`' {
        index -= 1;
        count += 1;
    }
    count.max(1)
}

fn open_markers(style: &Style, code_ticks: usize) -> String {
    let mut out = String::new();
    if style.link.is_some() {
        out.push('[');
    }
    if style.image.is_some() {
        out.push_str("![");
    }
    if style.bold {
        out.push_str("**");
    }
    if style.italic {
        out.push('*');
    }
    if style.strike {
        out.push_str("~~");
    }
    if style.code {
        out.push_str(&"`".repeat(code_ticks.max(1)));
    }
    if style.highlight {
        out.push_str("==");
    }
    out
}

fn close_markers(style: &Style, code_ticks: usize) -> String {
    let mut out = String::new();
    if style.highlight {
        out.push_str("==");
    }
    if style.code {
        out.push_str(&"`".repeat(code_ticks.max(1)));
    }
    if style.strike {
        out.push_str("~~");
    }
    if style.italic {
        out.push('*');
    }
    if style.bold {
        out.push_str("**");
    }
    if let Some(url) = &style.image {
        out.push_str("](");
        out.push_str(url);
        out.push(')');
    }
    if let Some(url) = &style.link {
        out.push_str("](");
        out.push_str(url);
        out.push(')');
    }
    out
}

/// 链接目标地址写出：含空格/括号时用 `<…>` 包裹，避免解析断开。
fn format_link_destination(url: &str) -> String {
    if url.contains([' ', '(', ')']) && !url.contains('>') {
        format!("<{url}>")
    } else {
        url.to_string()
    }
}

fn has_wrapper(style: &Style) -> bool {
    style.bold
        || style.italic
        || style.strike
        || style.code
        || style.highlight
        || style.link.is_some()
        || style.image.is_some()
}

fn code_span(core: &str) -> String {
    let mut max_run = 0usize;
    let mut run = 0usize;
    for byte in core.bytes() {
        if byte == b'`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat(max_run + 1);
    let all_spaces = core.bytes().all(|byte| byte == b' ');
    let needs_pad = (core.starts_with('`') || core.ends_with('`')
        || (!all_spaces && core.starts_with(' ') && core.ends_with(' ')))
        && !core.is_empty();
    if needs_pad {
        format!("{ticks} {core} {ticks}")
    } else {
        format!("{ticks}{core}{ticks}")
    }
}

/// 用规范标记包裹文字；首尾空白移到标记外面（否则 CommonMark 不认）。
fn split_trailing_ws(text: &str) -> (&str, &str) {
    match text.char_indices().rev().find(|(_, ch)| !ch.is_whitespace()) {
        Some((index, ch)) => {
            let end = index + ch.len_utf8();
            (&text[..end], &text[end..])
        }
        None => ("", text),
    }
}

/// 受保护片段的原样源码范围：带前导转义反斜杠或被语法标记覆盖（行内
/// 代码的反引号、链接包裹）时，把覆盖范围整体包含进来，避免重建丢标记。
fn raw_bounds(info: &TextInfo) -> Range<usize> {
    if info.escape_adjacent || info.open_start < info.src.start {
        info.open_start..info.close_end.max(info.src.end)
    } else {
        info.src.clone()
    }
}

/// 转义核心文字里的 Markdown 标记字符，保证包裹后重新解析的可见文字不变
/// （片段文字都是可见纯文本，不含真正的标记语法）。
fn escape_inline_literals(core: &str) -> String {
    let mut out = String::with_capacity(core.len() + 8);
    for ch in core.chars() {
        match ch {
            // `<` 与反引号转义后不再被解析为行内 HTML/代码跨度；
            // `#`/`>` 等避免行首块语法；`$` 避免与正文里其它 `$` 配成公式
            //（启用 ENABLE_MATH 后插入标记可能改变 `$` 的配对关系）。
            '\\' | '*' | '_' | '~' | '[' | ']' | '`' | '<' | '#' | '>' | '=' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// 转义可见片段里的所有行内标记字符（片段都是解码后的可见文字）。
/// `from_code` 时代码段里的 `&`/`<` 是字面文字，失去代码保护后需要
/// 实体转义才能保持同样的可见文字。
fn escape_visible_literals(text: &str, from_code: bool) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' if from_code => out.push_str("&amp;"),
            '<' if from_code => out.push_str("&lt;"),
            // 重建后位于行首的这些字符会成为块级语法（标题/列表/引用/
            // 分割线/setext），统一转义保持字面（行中位置不影响可见文字）。
            '\\' | '*' | '_' | '~' | '[' | ']' | '`' | '<' | '#' | '-' | '>' | '+' | '=' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// 链接标签的 `$` 处理：启用公式语法后，标签内外的 `$` 可能借链接标记
/// 重新配对改变可见文字。转义后的标签若与原标签可见文字一致就采用
/// （阻断跨标记配对）；不一致（原标签里是公式）时保留原样——公式内容
/// 在标签内仍按公式解析，可见文字不变。
fn math_safe_label(raw_label: &str, escaped_label: &str) -> String {
    // 在括号转义的基础上再转义未转义的 `$`；只有可见文字不变的变体才采用。
    let candidate = escape_unescaped_dollars(escaped_label);
    if candidate == raw_label {
        return raw_label.to_string();
    }
    let raw_plain = InlineDoc::parse(raw_label, None).plain;
    let escaped_plain = InlineDoc::parse(&candidate, None).plain;
    if raw_plain == escaped_plain {
        candidate
    } else {
        raw_label.to_string()
    }
}

/// 转义未转义的 `$`（保留原有转义）；悬空转义补一个反斜杠，
/// 避免它转义新加的 `]`。
fn escape_unescaped_dollars(label: &str) -> String {
    let mut out = String::with_capacity(label.len() + 4);
    let mut escaped = false;
    for ch in label.chars() {
        let is_escape = ch == '\\' && !escaped;
        if !escaped && ch == '$' {
            out.push('\\');
        }
        out.push(ch);
        escaped = is_escape;
    }
    if escaped {
        out.push('\\');
    }
    out
}

/// 链接标签里的字面方括号转义：只转义未转义的 `[`/`]`（保留原文已有转义）。
/// 末尾的未配对反斜杠（悬空转义）补一个反斜杠，避免它转义新加的 `]`。
fn escape_label_brackets(label: &str) -> String {
    // 未配对（奇数个）的反引号才转义：成对的反引号在标签里仍是代码跨度，
    // 实体不解码，可见文字不变。
    let mut tick_run = 0usize;
    let mut escaped = false;
    for ch in label.chars() {
        let is_escape = ch == '\\' && !escaped;
        if !escaped && ch == '`' {
            tick_run += 1;
        }
        escaped = is_escape;
    }
    let escape_ticks = tick_run % 2 == 1;
    let mut out = String::with_capacity(label.len() + 4);
    let mut escaped = false;
    let bytes = label.as_bytes();
    for (offset, ch) in label.char_indices() {
        let is_escape = ch == '\\' && !escaped;
        // `<br>` 仍是换行语义，不转义；其余 `<` 转义成字面文字。
        let is_br = ch == '<'
            && bytes[offset..]
                .iter()
                .position(|&byte| byte == b'>')
                .and_then(|end| label.get(offset..offset + end + 1))
                .is_some_and(is_br_tag);
        if !escaped
            && (matches!(ch, '[' | ']')
                || (escape_ticks && ch == '`')
                || (ch == '<' && !is_br))
        {
            out.push('\\');
        }
        out.push(ch);
        escaped = is_escape;
    }
    if escaped {
        out.push('\\');
    }
    out
}

/// `wrap_style` 的纯文本变体：核心文字按可见字面转义后再包裹。
fn wrap_style_plain(text: &str, style: &Style) -> String {
    if !has_wrapper(style) || text.is_empty() {
        return text.to_string();
    }
    // 先按 wrap_style 的规则分离首尾空白，只转义核心。
    let Some((core_start, _)) = text.char_indices().find(|(_, ch)| !ch.is_whitespace()) else {
        return text.to_string();
    };
    let Some((last_index, last_char)) =
        text.char_indices().rev().find(|(_, ch)| !ch.is_whitespace())
    else {
        return text.to_string();
    };
    let core_end = last_index + last_char.len_utf8();
    let mut owned = String::with_capacity(text.len() + 8);
    owned.push_str(&text[..core_start]);
    owned.push_str(&escape_inline_literals(&text[core_start..core_end]));
    owned.push_str(&text[core_end..]);
    wrap_style(&owned, style)
}

fn wrap_style(text: &str, style: &Style) -> String {
    if text.is_empty() || !has_wrapper(style) {
        return text.to_string();
    }
    let Some((core_start, _)) = text
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
    else {
        return text.to_string();
    };
    let Some((last_index, last_char)) = text.char_indices().rev().find(|(_, ch)| !ch.is_whitespace())
    else {
        return text.to_string();
    };
    let core_end = last_index + last_char.len_utf8();
    let leading = &text[..core_start];
    let trailing = &text[core_end..];
    let core = &text[core_start..core_end];
    let mut body = if style.code {
        code_span(core)
    } else {
        core.to_string()
    };
    if style.highlight {
        body = format!("=={body}==");
    }
    if style.strike {
        body = format!("~~{body}~~");
    }
    if style.italic {
        body = format!("*{body}*");
    }
    if style.bold {
        body = format!("**{body}**");
    }
    if let Some(url) = &style.image {
        body = format!("![{body}]({})", format_link_destination(url));
    }
    if let Some(url) = &style.link {
        body = format!("[{body}]({})", format_link_destination(url));
    }
    let mut out = String::with_capacity(leading.len() + body.len() + trailing.len());
    out.push_str(leading);
    out.push_str(&body);
    out.push_str(trailing);
    out
}

/// 原子段的文字在源码里逐字对应时的内容偏移：段文字相对 `src.start` 的
/// 字节数（公式内容：定界符长度的一半）。不可对应（实体、硬换行等）时
/// 返回 `None`。
fn atomic_content_offset(source: &str, info: &TextInfo) -> Option<usize> {
    if !info.atomic || info.src.end < info.src.start {
        return None;
    }
    let total = info.src.end - info.src.start;
    if total < info.text.len() {
        return None;
    }
    let offset = (total - info.text.len()) / 2;
    if info.text.len() + offset * 2 != total {
        return None;
    }
    source
        .get(info.src.start + offset..info.src.end - offset)
        .is_some_and(|slice| slice == info.text.as_str())
        .then_some(offset)
}

pub fn apply_plain_edit(doc: &InlineDoc, edit: &PlainEdit) -> String {
    let source = &doc.source;
    let mut a = floor_boundary(&doc.plain, edit.range.start);
    let mut b = floor_boundary(&doc.plain, edit.range.end);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let meta = meta_for(doc);
    let infos = text_infos_with(doc, &meta);

    // 原子吸附：落在 atomic 段内部时扩展到整个段。例外：段文字与源码
    // 逐字对应（公式内容）且编辑完全落在段内时，直接映射到内容范围——
    // 吸附会把整段公式替换成输入的文字。
    for info in &infos {
        if !info.atomic {
            continue;
        }
        let mappable = atomic_content_offset(source, info).is_some();
        if a > info.plain.start && a < info.plain.end {
            if !(mappable && b <= info.plain.end) {
                a = info.plain.start;
            }
        }
        if b > info.plain.start && b < info.plain.end {
            if !(mappable && a >= info.plain.start) {
                b = info.plain.end;
            }
        }
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }

    // 期望可见文字 = 原 plain 在吸附后范围上做同样编辑（供配对稳定化）。
    let expected_plain = format!(
        "{}{}{}",
        &doc.plain[..a.min(doc.plain.len())],
        edit.text,
        &doc.plain[b.min(doc.plain.len())..]
    );

    let x_left = left_text_at(&infos, a);
    let y_right = right_text_at(&infos, b);

    // 同段特例：起点在该文字段内，且终点不越过该段末尾。原子段里只有
    // 与源码逐字对应的公式内容可走此路（按内容偏移映射，定界符不参与
    // 偏移计算；内容起点的插入/删除也直接落在定界符之后）。
    let mut same_segment: Option<(&TextInfo, usize)> = None;
    if let Some(x) = x_left {
        let inside = x.plain.start < a && a < x.plain.end;
        let mappable_at_start = a == x.plain.start
            && x.atomic
            && atomic_content_offset(source, x).is_some();
        if (inside || mappable_at_start)
            && b <= x.plain.end
            && (b > a || b < x.plain.end || mappable_at_start)
        {
            let offset = if x.atomic {
                atomic_content_offset(source, x)
            } else {
                Some(0)
            };
            if let Some(offset) = offset {
                same_segment = Some((x, offset));
            }
        }
    }
    if same_segment.is_none()
        && let Some(y) = y_right
        && a == y.plain.start
        && y.atomic
        && b <= y.plain.end
        && let Some(offset) = atomic_content_offset(source, y)
    {
        // 编辑起点恰在可与源码对应的原子段（公式内容）起点：直接在内容
        // 范围内替换，避免吸附把整段公式换成输入的文字。
        same_segment = Some((y, offset));
    }
    if let Some((x, content_offset)) = same_segment {
        if x.style.code && edit.text.contains('`') {
            // 插入反引号会破坏原代码跨度，重建整个代码跨度并换用更长的反引号串。
            let byte_a = a - x.plain.start;
            let byte_b = b - x.plain.start;
            let mut combined = String::with_capacity(x.text.len() + edit.text.len());
            combined.push_str(&x.text[..byte_a]);
            combined.push_str(&edit.text);
            combined.push_str(&x.text[byte_b..]);
            let mut out = String::with_capacity(source.len() + 16);
            out.push_str(&source[..x.open_start]);
            out.push_str(&wrap_style(&combined, &x.style));
            out.push_str(&source[x.close_end.min(source.len())..]);
            return stabilize_pairing(&expected_plain, &out);
        }
        let off_a = x.src.start + content_offset + (a - x.plain.start);
        let off_b = if !x.atomic && b == x.plain.end {
            x.src.end
        } else {
            x.src.start + content_offset + (b - x.plain.start)
        };
        let mut out = String::with_capacity(source.len() + edit.text.len());
        out.push_str(&source[..off_a]);
        out.push_str(&edit.text);
        out.push_str(&source[off_b..]);
        return stabilize_pairing(&expected_plain, &out);
    }

    let x_strict = x_left.is_some_and(|x| x.plain.start < a && a < x.plain.end);
    let insertion_style = if x_strict {
        x_left.expect("left text exists").style.clone()
    } else {
        Style::default()
    };

    // a 恰在某个文字段起点且编辑终点仍落在段内：左侧保留该段的开标记，
    // 右侧不再重开（抑制 y_start）。否则重组装会丢掉开头标记或把它重排到
    // 插入文字之后（如 `` `苹果 = 1` `` 内替换首字符曾得到 `梨` = 1``）。
    let keep_right_open = (!x_strict)
        && right_text_at(&infos, a).is_some_and(|y| {
            a == y.plain.start && y.plain.start < b && b < y.plain.end
        });
    let left_end = if x_strict {
        let x = x_left.expect("left text exists");
        x.src.start + (a - x.plain.start)
    } else if keep_right_open {
        right_text_at(&infos, a)
            .map(|y| y.src.start)
            .unwrap_or(0)
            .min(source.len())
    } else {
        // a == 0 也走通用边界：块开头常隐藏着缩进空白、HTML 标记等
        // 前导段（如 "  第二段"、"  <b>x</b>"），插入必须落在它们之后，
        // 否则这些隐藏文字会被丢弃。
        let boundary = if let Some(right) = right_text_at(&infos, a) {
            right.open_start
        } else if let Some(left) = left_text_at(&infos, a) {
            left.close_end
        } else {
            0
        };
        boundary.min(source.len())
    };

    let mut x_close = x_strict;
    let mut y_start = false;
    let mut right_start = source.len();
    if let Some(y) = y_right {
        if y.plain.start < b && b < y.plain.end {
            right_start = if y.atomic {
                y.src.end
            } else {
                y.src.start + (b - y.plain.start)
            };
            y_start = true;
        } else if b == y.plain.start {
            right_start = y.open_start.min(source.len());
        } else if b == y.plain.end {
            // 删除/替换恰好到本段末尾：从本段源码之后续接，保留其后
            // 的关闭标记；不能落到 source.len()，否则段后的隐藏标记丢失。
            right_start = y.src.end.min(source.len());
        }
    }
    if keep_right_open {
        y_start = false;
    }

    let mut direct_text = false;
    if let (Some(x), Some(y)) = (x_left, y_right) {
        if edit.text.is_empty() {
            if x.style == y.style {
                x_close = false;
                y_start = false;
            }
        } else if x.style == y.style && x.style == insertion_style {
            x_close = false;
            y_start = false;
            direct_text = true;
        }
    }

    // 无右侧文字段（在末尾编辑）时保留尾部隐藏标记（`</span>`、行内
    // HTML 标签等）：插入从 left_end 之后重写；末尾删除从最后一个文字
    // 段的源码终点续接，标记不会被拼回或丢弃。
    let right_raw = if y_right.is_some() {
        &source[right_start..]
    } else if edit.text.is_empty() {
        match infos.iter().rev().find(|info| info.plain.start < b && b <= info.plain.end) {
            Some(x) => {
                let tail_start = if b == x.plain.end {
                    x.close_end
                } else {
                    x.src.start + (b - x.plain.start)
                };
                &source[tail_start.min(source.len())..]
            }
            None => &source[right_start..],
        }
    } else {
        // 插入/替换到达块尾：只保留「最后一个被编辑覆盖的文字段」之后的
        // 隐藏标记（如 `</span>`、行内代码反引号、行内 HTML）；编辑范围内
        // 的文字不能重复拼回。close_end 含语法标记覆盖的终点。
        let mut tail_start = left_end.min(source.len());
        if let Some(last) = infos
            .iter()
            .filter(|info| info.plain.end <= b)
            .max_by_key(|info| info.plain.end)
        {
            tail_start = tail_start.max(last.close_end.min(source.len()));
        }
        &source[tail_start..]
    };


    // 跨出简单行内代码且插入含反引号文字时，重建整个代码跨度。
    if x_strict
        && !direct_text
        && !edit.text.is_empty()
        && let Some(x) = x_left
        && x.style.code
        && edit.text.contains('`')
    {
        let byte_a = a - x.plain.start;
        let mut combined = String::with_capacity(x.text.len() + edit.text.len());
        combined.push_str(&x.text[..byte_a]);
        combined.push_str(&edit.text);
        let mut out = String::with_capacity(source.len() + 16);
        out.push_str(&source[..x.open_start.min(source.len())]);
        out.push_str(&wrap_style(&combined, &x.style));
        if y_start
            && let Some(y) = y_right
        {
            let ticks = code_ticks_before(source, y.src.start);
            out.push_str(&open_markers(&y.style, ticks));
        }
        out.push_str(right_raw);
        return out;
    }

    let mut out = String::with_capacity(source.len() + edit.text.len() + 16);
    out.push_str(&source[..left_end]);
    if x_strict && !direct_text {
        let Some(x) = x_left else {
            unreachable!("x_strict implies x_left");
        };
        let ticks = code_ticks_before(source, x.src.start);
        let close = if x_close {
            close_markers(&x.style, ticks)
        } else {
            String::new()
        };
        if edit.text.is_empty() {
            out.push_str(&close);
        } else if x_close {
            let (body, trailing) = split_trailing_ws(&edit.text);
            if body.is_empty() {
                out.push_str(&close);
                out.push_str(&edit.text);
            } else {
                out.push_str(body);
                out.push_str(&close);
                out.push_str(trailing);
            }
        } else {
            out.push_str(&edit.text);
        }
    } else {
        if x_close
            && let Some(x) = x_left
        {
            let ticks = code_ticks_before(source, x.src.start);
            out.push_str(&close_markers(&x.style, ticks));
        }
        if !edit.text.is_empty() {
            if direct_text {
                out.push_str(&edit.text);
            } else {
                out.push_str(&wrap_style_plain(&edit.text, &insertion_style));
            }
        }
    }
    if y_start
        && let Some(y) = y_right
    {
        let ticks = code_ticks_before(source, y.src.start);
        let mut style = y.style.clone();
        if x_left.is_some_and(|x| x.style.url) {
            // 展开链接的 `[` 已经在左侧可见片段中，不再重复生成链接包裹。
            style.link = None;
            style.image = None;
        }
        out.push_str(&open_markers(&style, ticks));
    }
    out.push_str(right_raw);
    stabilize_pairing(&expected_plain, &out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleToggle {
    Bold,
    ToggleItalic,
    Strike,
    Code,
    Highlight,
}

fn has_toggle(style: &Style, toggle: StyleToggle) -> bool {
    match toggle {
        StyleToggle::Bold => style.bold,
        StyleToggle::ToggleItalic => style.italic,
        StyleToggle::Strike => style.strike,
        StyleToggle::Code => style.code,
        StyleToggle::Highlight => style.highlight,
    }
}

fn set_toggle(style: &Style, toggle: StyleToggle, value: bool) -> Style {
    let mut out = style.clone();
    match toggle {
        StyleToggle::Bold => out.bold = value,
        StyleToggle::ToggleItalic => out.italic = value,
        StyleToggle::Strike => out.strike = value,
        StyleToggle::Code => out.code = value,
        StyleToggle::Highlight => out.highlight = value,
    }
    out
}

/// 重建输出后修正 `$` / `==` 因上下文变化出现的新配对：新配对会把分隔符
/// 当成公式/高亮语法藏起来，属于用户可见的文字变化。以「重解析可见文字
/// 与期望一致」为验收，逐个尝试转义新配对的开启分隔符（数学事件的开启
/// `$`、高亮配对的开启 `==`；转义只加反斜杠、不删字节）；每次转义以
/// 「与期望的公共前缀变长」为准，失败则放弃并返回原输出。
fn stabilize_pairing(expected_plain: &str, out: &str) -> String {
    if InlineDoc::parse(out, None).plain == expected_plain {
        return out.to_string();
    }
    let mut current = out.to_string();
    for _ in 0..24 {
        let parsed = InlineDoc::parse(&current, None);
        if parsed.plain == expected_plain {
            return current;
        }
        let before = common_prefix_len(&parsed.plain, expected_plain);
        let mut improved = false;
        for pos in pairing_delimiters(&current) {
            if backslash_run_is_odd(&current, pos) {
                continue;
            }
            let mut trial = String::with_capacity(current.len() + 1);
            trial.push_str(&current[..pos]);
            trial.push('\\');
            trial.push_str(&current[pos..]);
            let trial_plain = InlineDoc::parse(&trial, None).plain;
            if common_prefix_len(&trial_plain, expected_plain) > before {
                current = trial;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }
    if InlineDoc::parse(&current, None).plain == expected_plain {
        current
    } else {
        out.to_string()
    }
}

/// 输出里可能构成新配对的开启分隔符源码位置：数学事件范围的开启 `$`
/// 与高亮配对的隐藏 `==` 标记，左起排序。
fn pairing_delimiters(source: &str) -> Vec<usize> {
    let mut out: Vec<usize> = Parser::new_ext(source, options())
        .into_offset_iter()
        .filter(|(event, _)| matches!(event, Event::InlineMath(_) | Event::DisplayMath(_)))
        .map(|(_, range)| range.start)
        .collect();
    let parsed = InlineDoc::parse(source, None);
    for segment in &parsed.segments {
        if let Segment::Mark { text, src } = segment
            && text == "=="
        {
            out.push(src.start);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.bytes()
        .zip(b.bytes())
        .take_while(|(x, y)| x == y)
        .count()
}

pub fn restyle(doc: &InlineDoc, range: Range<usize>, toggle: StyleToggle) -> String {
    if doc.plain.is_empty() {
        return doc.source.clone();
    }
    let mut a = floor_boundary(&doc.plain, range.start);
    let mut b = floor_boundary(&doc.plain, range.end);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if a >= b {
        return doc.source.clone();
    }
    let meta = meta_for(doc);
    let infos = text_infos_with(doc, &meta);

    // 不可修改的段若被选区截断，扩展到整段，保证其源码原样保留。
    // 代码切换时行内代码是可编辑对象，只有多行/去空格的原子代码段保持原样；
    // 但选区切进行内代码内部时也要吸附到整段（截断重建会改变实体解码）。
    // 段首带转义反斜杠的段同样原样保留（重建会丢反斜杠）。
    let protected = |info: &TextInfo| {
        info.atomic
            || info.escape_adjacent
            || info.style.url
            || (info.style.code && toggle != StyleToggle::Code)
    };
    for info in &infos {
        let snap = protected(info) || (info.style.code && toggle == StyleToggle::Code);
        if snap {
            if a > info.plain.start && a < info.plain.end {
                a = info.plain.start;
            }
            if b > info.plain.start && b < info.plain.end {
                b = info.plain.end;
            }
        }
    }
    if a >= b {
        return doc.source.clone();
    }

    let eligible = |info: &TextInfo| {
        !protected(info) && info.plain.end > a && info.plain.start < b
    };
    let has_eligible = infos.iter().any(eligible);
    if !has_eligible {
        return doc.source.clone();
    }
    let remove = infos
        .iter()
        .filter(|info| eligible(info))
        .all(|info| has_toggle(&info.style, toggle));

    let selected_indices: Vec<usize> = infos
        .iter()
        .enumerate()
        .filter(|(_, info)| info.plain.end > a && info.plain.start < b)
        .map(|(index, _)| index)
        .collect();
    let Some(&first_selected) = selected_indices.first() else {
        return doc.source.clone();
    };
    let last_selected = *selected_indices.last().expect("non-empty");

    #[derive(Clone)]
    enum PieceKind {
        Regular,
        Rendered(String),
    }
    #[derive(Clone)]
    struct Piece {
        text: String,
        style: Style,
        kind: PieceKind,
    }

    let mut pieces: Vec<Piece> = Vec::new();
    for info in &infos[first_selected..=last_selected] {
        let overlap_lo = a.max(info.plain.start);
        let overlap_hi = b.min(info.plain.end);
        if overlap_lo >= overlap_hi {
            continue;
        }
        let special = protected(info);
        if special {
            // 选区已扩展到整段；原样保留（代码段忽略粗/斜/删切换）。
            if info.style.code {
                let style = info.style.clone();
                pieces.push(Piece {
                    text: info.text.clone(),
                    style,
                    kind: PieceKind::Regular,
                });
            } else {
                let raw = doc
                    .source
                    .get(raw_bounds(info))
                    .unwrap_or("")
                    .to_string();
                pieces.push(Piece {
                    text: String::new(),
                    style: info.style.clone(),
                    kind: PieceKind::Rendered(raw),
                });
            }
            continue;
        }
        let byte_lo = overlap_lo - info.plain.start;
        let byte_hi = overlap_hi - info.plain.start;
        if info.plain.start < overlap_lo {
            let prefix_text = info.text[..byte_lo].to_string();
            if !prefix_text.is_empty() {
                pieces.push(Piece {
                    text: prefix_text,
                    style: info.style.clone(),
                    kind: PieceKind::Regular,
                });
            }
        }
        let desired = set_toggle(&info.style, toggle, !remove);
        let raw = &info.text[byte_lo..byte_hi];
        let core_text = if info.style.code && !desired.code {
            escape_visible_literals(raw, true)
        } else if info.style.code {
            raw.to_string()
        } else {
            escape_visible_literals(raw, false)
        };
        pieces.push(Piece {
            text: core_text,
            style: desired,
            kind: PieceKind::Regular,
        });
        if overlap_hi < info.plain.end {
            let suffix_text = info.text[byte_hi..].to_string();
            if !suffix_text.is_empty() {
                pieces.push(Piece {
                    text: suffix_text,
                    style: info.style.clone(),
                    kind: PieceKind::Regular,
                });
            }
        }
    }

    // 相邻同结果样式的普通片段合并，避免 `**a****b**` 这类相邻重复。
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        if let Some(last) = merged.last_mut()
            && matches!(piece.kind, PieceKind::Regular)
            && matches!(last.kind, PieceKind::Regular)
            && last.style == piece.style
        {
            last.text.push_str(&piece.text);
            continue;
        }
        merged.push(piece);
    }

    // 向两侧扩展相邻同一样式的普通段，让选区外的同款文字一起合并。
    let regular_eligible = |info: &TextInfo| !protected(info);
    let mut first_included = first_selected;
    while first_included > 0 {
        let candidate = &infos[first_included - 1];
        let Some(first_piece) = merged.first() else {
            break;
        };
        if regular_eligible(candidate)
            && matches!(first_piece.kind, PieceKind::Regular)
            && candidate.style == first_piece.style
            && candidate.plain.end == infos[first_included].plain.start
        {
            merged.insert(
                0,
                Piece {
                    text: candidate.text.clone(),
                    style: candidate.style.clone(),
                    kind: PieceKind::Regular,
                },
            );
            first_included -= 1;
        } else {
            break;
        }
    }
    // 扩张后再次合并头部相邻同款片段。
    if merged.len() >= 2
        && matches!(merged[0].kind, PieceKind::Regular)
        && matches!(merged[1].kind, PieceKind::Regular)
        && merged[0].style == merged[1].style
    {
        let second = merged.remove(1);
        merged[0].text.push_str(&second.text);
    }
    let mut last_included = last_selected;
    while last_included + 1 < infos.len() {
        let candidate = &infos[last_included + 1];
        let Some(last_piece) = merged.last() else {
            break;
        };
        if regular_eligible(candidate)
            && matches!(last_piece.kind, PieceKind::Regular)
            && candidate.style == last_piece.style
            && candidate.plain.start == infos[last_included].plain.end
        {
            merged.push(Piece {
                text: candidate.text.clone(),
                style: candidate.style.clone(),
                kind: PieceKind::Regular,
            });
            last_included += 1;
            if merged.len() >= 2 {
                let tail = merged.remove(merged.len() - 1);
                let prev = merged.last_mut().expect("prev piece exists");
                if matches!(prev.kind, PieceKind::Regular)
                    && matches!(tail.kind, PieceKind::Regular)
                    && prev.style == tail.style
                {
                    prev.text.push_str(&tail.text);
                } else {
                    merged.push(tail);
                }
            }
        } else {
            break;
        }
    }

    let region_start = infos[first_included].open_start.min(doc.source.len());
    let region_end = infos[last_included].close_end.min(doc.source.len());
    let region_start = region_start.min(region_end);


    let mut out = String::with_capacity(doc.source.len() + 32);
    out.push_str(&doc.source[..region_start]);
    // 全部片段同属一个链接/图片时，把链接包裹提到最外层只生成一次，
    // 避免选中链接内部分文字格式化时拆成多个链接。
    let shared_outer = merged.first().and_then(|first| {
        let link = first.style.link.clone();
        let image = first.style.image.clone();
        if link.is_none() && image.is_none() {
            return None;
        }
        let all_regular = merged.iter().all(|piece| {
            matches!(piece.kind, PieceKind::Regular)
                && piece.style.link == link
                && piece.style.image == image
        });
        all_regular.then_some((link, image))
    });
    if let Some((link, image)) = shared_outer {
        let mut inner = String::new();
        for piece in &merged {
            let mut inner_style = piece.style.clone();
            inner_style.link = None;
            inner_style.image = None;
            inner_style.url = false;
            inner.push_str(&wrap_style(&piece.text, &inner_style));
        }
        let outer_style = Style {
            link,
            image,
            ..Default::default()
        };
        out.push_str(&wrap_style(&inner, &outer_style));
    } else {
        for piece in merged {
            match piece.kind {
                PieceKind::Regular => out.push_str(&wrap_style(&piece.text, &piece.style)),
                PieceKind::Rendered(raw) => out.push_str(&raw),
            }
        }
    }
    out.push_str(&doc.source[region_end..]);
    stabilize_pairing(&doc.plain, &out)
}

/// 一次 PlainEdit 后，把旧 plain 上的选区映射到新 plain 上（按前后缀不变长度）。
fn map_range_after_edit(old_plain: &str, new_plain: &str, edit: &PlainEdit) -> Range<usize> {
    let prefix = edit.range.start.min(old_plain.len());
    let old_suffix = old_plain.len().saturating_sub(edit.range.end);
    let new_suffix = new_plain.len().saturating_sub(prefix + edit.text.len()).min(old_suffix);
    let start = prefix.min(new_plain.len().saturating_sub(new_suffix));
    let end = new_plain.len() - new_suffix;
    start.min(end)..end
}

/// 去除选区内的全部行内样式（保留文字，源码里被选中的样式标记一并去掉）。
pub fn clear_styles(doc: &InlineDoc, range: Range<usize>) -> String {
    if doc.plain.is_empty() {
        return doc.source.clone();
    }
    let mut a = floor_boundary(&doc.plain, range.start);
    let mut b = floor_boundary(&doc.plain, range.end);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if a >= b {
        return doc.source.clone();
    }
    // 选区与链接/图片相交时先走 unlink（它的标记删除范围处理转义、
    // 空链接占位等边界），再对结果清理剩余样式。
    let has_link = doc
        .segments
        .iter()
        .any(|segment| matches!(segment, Segment::Text { style, .. } if style.link.is_some() || style.image.is_some()));
    if has_link {
        let unlinked = unlink(doc, a..b);
        if unlinked != doc.source {
            let doc2 = InlineDoc::parse(&unlinked, doc.expanded);
            if doc2.plain == doc.plain {
                let shifted = PlainEdit { range: a..b, text: String::new() };
                let new_range = map_range_after_edit(&doc.plain, &doc2.plain, &shifted);
                return clear_styles(&doc2, new_range);
            }
            return doc.source.clone();
        }
    }
    let meta = meta_for(doc);
    let infos = text_infos_with(doc, &meta);
    for info in &infos {
        // 代码段被截断时吸附到整段：部分去除代码样式会改变实体的解码。
        let snap = info.atomic || info.style.url || info.style.code;
        if snap {
            if a > info.plain.start && a < info.plain.end {
                a = info.plain.start;
            }
            if b > info.plain.start && b < info.plain.end {
                b = info.plain.end;
            }
        }
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let selected_indices: Vec<usize> = infos
        .iter()
        .enumerate()
        .filter(|(_, info)| info.plain.end > a && info.plain.start < b)
        .map(|(index, _)| index)
        .collect();
    let Some(&first_selected) = selected_indices.first() else {
        return doc.source.clone();
    };
    let last_selected = *selected_indices.last().expect("non-empty");

    #[derive(Clone)]
    enum PieceKind {
        Regular,
        Rendered(String),
    }
    #[derive(Clone)]
    struct Piece {
        text: String,
        style: Style,
        kind: PieceKind,
    }
    let mut pieces: Vec<Piece> = Vec::new();
    for info in &infos[first_selected..=last_selected] {
        let lo = a.max(info.plain.start);
        let hi = b.min(info.plain.end);
        if lo >= hi {
            continue;
        }
        if info.atomic || info.style.url || info.escape_adjacent {
            let raw = doc
                .source
                .get(raw_bounds(info))
                .unwrap_or("")
                .to_string();
            pieces.push(Piece {
                text: String::new(),
                style: info.style.clone(),
                kind: PieceKind::Rendered(raw),
            });
            continue;
        }
        let byte_lo = lo - info.plain.start;
        let byte_hi = hi - info.plain.start;
        if info.plain.start < lo {
            let prefix_text = info.text[..byte_lo].to_string();
            if !prefix_text.is_empty() {
                pieces.push(Piece {
                    text: prefix_text,
                    style: info.style.clone(),
                    kind: PieceKind::Regular,
                });
            }
        }
        let core_text = escape_visible_literals(&info.text[byte_lo..byte_hi], info.style.code);
        pieces.push(Piece {
            text: core_text,
            style: Style::default(),
            kind: PieceKind::Regular,
        });
        if hi < info.plain.end {
            let suffix_text = info.text[byte_hi..].to_string();
            if !suffix_text.is_empty() {
                pieces.push(Piece {
                    text: suffix_text,
                    style: info.style.clone(),
                    kind: PieceKind::Regular,
                });
            }
        }
    }
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        if let Some(last) = merged.last_mut()
            && matches!(piece.kind, PieceKind::Regular)
            && matches!(last.kind, PieceKind::Regular)
            && last.style == piece.style
        {
            last.text.push_str(&piece.text);
            continue;
        }
        merged.push(piece);
    }
    let region_start = infos[first_selected].open_start.min(doc.source.len());
    let region_end = infos[last_selected].close_end.min(doc.source.len());
    let region_start = region_start.min(region_end);
    let mut out = String::with_capacity(doc.source.len() + 16);
    out.push_str(&doc.source[..region_start]);
    for piece in merged {
        match piece.kind {
            PieceKind::Regular => out.push_str(&wrap_style(&piece.text, &piece.style)),
            PieceKind::Rendered(raw) => out.push_str(&raw),
        }
    }
    out.push_str(&doc.source[region_end..]);
    stabilize_pairing(&doc.plain, &out)
}

/// 给选区包上链接 `[选区](url)`，保留选区内部已有行内样式。
pub fn wrap_link(doc: &InlineDoc, range: Range<usize>, url: &str) -> String {
    let mut a = floor_boundary(&doc.plain, range.start);
    let mut b = floor_boundary(&doc.plain, range.end);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if a >= b {
        return doc.source.clone();
    }
    let meta = meta_for(doc);
    let infos = text_infos_with(doc, &meta);
    // 原子/链接/代码段不可截断：选区落在其中时扩展到整段，避免把自动链接、
    // 实体、链接文字、行内代码包出一半语法导致可见文字改变。
    let protected = |info: &TextInfo| {
        info.atomic
            || info.style.url
            || info.style.code
            || info.style.link.is_some()
            || info.style.image.is_some()
    };
    for info in &infos {
        if protected(info) {
            if a > info.plain.start && a < info.plain.end {
                a = info.plain.start;
            }
            if b > info.plain.start && b < info.plain.end {
                b = info.plain.end;
            }
        }
    }
    if a >= b {
        return doc.source.clone();
    }
    let overlap: Vec<&TextInfo> = infos
        .iter()
        .filter(|info| info.plain.end > a && info.plain.start < b)
        .collect();
    let Some(first) = overlap.first() else {
        return doc.source.clone();
    };
    // 选区与已有链接/图片相交时不再嵌套包裹（调用方按 README 语义改走取消链接）。
    if overlap
        .iter()
        .any(|info| info.style.link.is_some() || info.style.image.is_some())
    {
        return doc.source.clone();
    }
    let Some(last) = overlap.last() else {
        return doc.source.clone();
    };
    let mut start_src = if a <= first.plain.start {
        first.open_start
    } else if first.atomic {
        first.src.start
    } else {
        first.src.start + (a - first.plain.start)
    };
    let mut end_src = if b >= last.plain.end {
        last.close_end
    } else if last.atomic {
        last.src.end
    } else {
        last.src.start + (b - last.plain.start)
    };
    // 标签边界不能落在转义反斜杠与被转义字符之间：开头处于转义上下文
    // （前导反斜杠为奇数个）时把整段反斜杠包进标签，结尾同理延伸到被
    // 转义字符之后，否则原文的 `\` 会转义新加的 `[`/`]`。
    let bytes = doc.source.as_bytes();
    let mut run = 0usize;
    let mut index = start_src.min(bytes.len());
    while index > 0 && bytes[index - 1] == b'\\' {
        run += 1;
        index -= 1;
    }
    if run % 2 == 1 {
        start_src = index;
    }
    let mut run = 0usize;
    let mut index = end_src.min(bytes.len());
    while index > 0 && bytes[index - 1] == b'\\' {
        run += 1;
        index -= 1;
    }
    if run % 2 == 1 && end_src < doc.source.len() {
        end_src += doc.source[end_src..].chars().next().map_or(1, char::len_utf8);
    }
    // 标签边界切在高亮内容中间时延伸到整个配对（含 `==` 标记），否则
    // 配对被拆开、分隔符变成可见文字。
    for _ in 0..4 {
        let mut changed = false;
        for info in &infos {
            if !info.style.highlight {
                continue;
            }
            if start_src > info.src.start && start_src < info.src.end {
                start_src = info.open_start.min(start_src);
                changed = true;
            }
            if end_src > info.src.start && end_src < info.src.end {
                end_src = info.close_end.max(end_src);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let start_src = start_src.min(doc.source.len());
    let end_src = end_src.clamp(start_src, doc.source.len());
    if !doc.source.is_char_boundary(start_src) || !doc.source.is_char_boundary(end_src) {
        return doc.source.clone();
    }
    // 标签范围里若夹着隐藏的 HTML 标记（如 `<b>`/`</b>`），包裹会把它们
    // 变成可见文字：保持原文不动（调用方按普通文字处理）。
    for segment in &doc.segments {
        if let Segment::Mark { text, src } = segment
            && text.contains('<')
            && src.start >= start_src
            && src.end <= end_src
        {
            return doc.source.clone();
        }
    }
    // 缩进代码语境（段首全空白隐藏段）里的包裹仍会落在代码内，链接
    // 无法生效只会以字面出现；内容含空行（多段落列表项）时跨块包裹
    // 会改变内部块结构；奇数个反引号的标签会与段外文字配对：
    // 都保持原文不动。
    if matches!(doc.segments.first(), Some(Segment::Mark { text, .. })
        if !text.is_empty() && text.chars().all(char::is_whitespace))
        || doc.source.contains("\n\n")
        || parses_to_code_block(&doc.source)
    {
        return doc.source.clone();
    }
    {
        let label_raw = &doc.source[start_src..end_src];
        let mut escaped = false;
        let mut ticks = 0usize;
        for ch in label_raw.chars() {
            let is_escape = ch == '\\' && !escaped;
            if !escaped && ch == '`' {
                ticks += 1;
            }
            escaped = is_escape;
        }
        if ticks > 0 {
            // 标签内外都有反引号时，包裹后的配对关系会跨越链接标记改变：
            // 只有标签内成对且段外没有反引号时才保持包裹。
            let mut escaped = false;
            let mut outside = 0usize;
            for (offset, ch) in doc.source.char_indices() {
                let is_escape = ch == '\\' && !escaped;
                if !escaped && ch == '`' && (offset < start_src || offset >= end_src) {
                    outside += 1;
                }
                escaped = is_escape;
            }
            if outside > 0 || ticks % 2 == 1 {
                return doc.source.clone();
            }
        }
    }
    let label = math_safe_label(&doc.source[start_src..end_src], &escape_label_brackets(
        &doc.source[start_src..end_src],
    ));
    // 紧邻标签起点的可见 `!` 与新加的 `[` 会构成图片语法：转义 `!` 保住字面。
    let bang_escape = start_src > 0
        && doc.source[..start_src].ends_with('!')
        && !backslash_run_is_odd(&doc.source, start_src - 1)
        && doc.segments.iter().any(|segment| {
            matches!(segment, Segment::Text { src, atomic: false, .. }
                if src.contains(&(start_src - 1)))
        });
    let mut out = String::with_capacity(doc.source.len() + url.len() + label.len() + 4);
    if bang_escape {
        out.push_str(&doc.source[..start_src - 1]);
        out.push_str("\\!");
    } else {
        out.push_str(&doc.source[..start_src]);
    }
    out.push('[');
    out.push_str(&label);
    out.push_str("](");
    out.push_str(url);
    out.push(')');
    out.push_str(&doc.source[end_src..]);
    stabilize_pairing(&doc.plain, &out)
}

/// 去掉与选区相交的链接/图片语法（保留其可见文字）；选区为空时处理光标所在的链接。
pub fn unlink(doc: &InlineDoc, range: Range<usize>) -> String {
    let (parsed, _, spans, infos) = parse_canonical(&doc.source, doc.expanded);
    if parsed.plain != doc.plain || parsed.segments != doc.segments {
        return doc.source.clone();
    }
    let mut a = floor_boundary(&doc.plain, range.start);
    let mut b = floor_boundary(&doc.plain, range.end);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let affected: Vec<usize> = spans
        .iter()
        .filter(|span| {
            if a == b {
                a >= span.range.start && a <= span.range.end
            } else {
                span.range.start < b && a < span.range.end
            }
        })
        .map(|span| span.index)
        .collect();
    if affected.is_empty() {
        return doc.source.clone();
    }
    let mut removals: Vec<(Range<usize>, String)> = Vec::new();
    for span in &spans {
        if !affected.contains(&span.index) {
            continue;
        }
        let Some(info) = infos.get(span.index) else {
            continue;
        };
        // 空链接/空图片的可见文字是合成的 URL 占位：取消链接后把它
        // 写成字面文字，而不是随标记一起删除。
        let placeholder_only =
            info.close_range.start <= info.open_range.end && info.tag_start < info.tag_end;
        if placeholder_only {
            let text = if span.image {
                let path = span.url.split(['?', '#']).next().unwrap_or(&span.url);
                let filename = path.rsplit('/').next().unwrap_or("图片");
                if filename.is_empty() {
                    "图片".to_string()
                } else {
                    filename.to_string()
                }
            } else if span.url.is_empty() {
                "链接".to_string()
            } else {
                span.url.clone()
            };
            removals.push((
                info.tag_start..info.tag_end,
                escape_visible_literals(&text, false),
            ));
            continue;
        }
        if info.open_range.end > info.open_range.start {
            removals.push((info.open_range.clone(), String::new()));
        }
        if info.close_range.end > info.close_range.start {
            removals.push((info.close_range.clone(), String::new()));
        }
    }
    if removals.is_empty() {
        return doc.source.clone();
    }
    removals.sort_by_key(|(removal, _)| removal.start);
    let mut out = String::with_capacity(doc.source.len());
    let mut cursor = 0usize;
    for (removal, replacement) in removals {
        let start = removal.start.max(cursor).min(doc.source.len());
        let end = removal.end.max(start).min(doc.source.len());
        if start > cursor {
            out.push_str(&doc.source[cursor..start]);
        }
        out.push_str(&replacement);
        cursor = end;
    }
    if cursor < doc.source.len() {
        out.push_str(&doc.source[cursor..]);
    }
    stabilize_pairing(&doc.plain, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined_plain(doc: &InlineDoc) -> String {
        let mut out = String::new();
        for segment in &doc.segments {
            if let Segment::Text { text, .. } = segment {
                out.push_str(text);
            }
        }
        out
    }

    fn assert_cover(doc: &InlineDoc) {
        let mut cursor = 0usize;
        for segment in &doc.segments {
            let src = match segment {
                Segment::Mark { src, .. } | Segment::Text { src, .. } => src,
            };
            assert_eq!(src.start, cursor, "gap/overlap at {src:?}");
            assert!(src.end >= src.start);
            match segment {
                Segment::Mark { text, src } => {
                    assert_eq!(text, &doc.source[src.clone()]);
                }
                Segment::Text { .. } => {}
            }
            cursor = src.end;
        }
        assert_eq!(cursor, doc.source.len());
        assert_eq!(joined_plain(doc), doc.plain);
    }

    fn texts(doc: &InlineDoc) -> Vec<(&str, &Style, bool)> {
        doc.segments
            .iter()
            .filter_map(|segment| match segment {
                Segment::Text {
                    text, style, atomic, ..
                } => Some((text.as_str(), style, *atomic)),
                _ => None,
            })
            .collect()
    }

    // ---- 高亮 ==x== ----

    fn style_of(doc: &InlineDoc, needle: &str) -> Style {
        doc.segments
            .iter()
            .find_map(|segment| match segment {
                Segment::Text { text, style, .. } if text == needle => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no segment {needle}"))
    }

    #[test]
    fn highlight_parse_and_cover() {
        let doc = InlineDoc::parse("前 ==高亮== 后", None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "前 高亮 后");
        assert!(style_of(&doc, "高亮").highlight);
        assert!(!style_of(&doc, "前 ").highlight);
        // 转义的 \=\= 不构成高亮；空内容不构成高亮；代码里的 == 不高亮。
        let doc = InlineDoc::parse("\\=\\= 不高亮", None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "== 不高亮");
        let doc = InlineDoc::parse("==== 空内容", None);
        assert_eq!(doc.plain, "==== 空内容");
        let doc = InlineDoc::parse("`==x==` 代码", None);
        assert_eq!(doc.plain, "==x== 代码");
        assert!(!style_of(&doc, "==x==").highlight);
        // 加粗里的高亮（样式叠加）
        let doc = InlineDoc::parse("**==粗高亮==**", None);
        assert_cover(&doc);
        let style = style_of(&doc, "粗高亮");
        assert!(style.highlight && style.bold);
    }

    #[test]
    fn highlight_restyle_and_clear() {
        // 加高亮
        let doc = InlineDoc::parse("选我 去高亮", None);
        let out = restyle(&doc, 0..6, StyleToggle::Highlight);
        assert_eq!(InlineDoc::parse(&out, None).plain, doc.plain);
        assert_eq!(out, "==选我== 去高亮");
        // 去高亮（“选我”= 6 字节）
        let doc = InlineDoc::parse("==选我== 去高亮", None);
        let out = restyle(&doc, 0..6, StyleToggle::Highlight);
        assert_eq!(InlineDoc::parse(&out, None).plain, doc.plain);
        assert_eq!(out, "选我 去高亮");
        // 跨标记边界选区：整体去掉
        let doc = InlineDoc::parse("==选我== 去高亮", None);
        let out = clear_styles(&doc, 0..16);
        assert_eq!(out, "选我 去高亮");
        // 加粗与高亮叠加后清除（“粗高”= 6 字节；清除范围为整个样式段）
        let doc = InlineDoc::parse("**==粗高==** 亮", None);
        let out = clear_styles(&doc, 0..8);
        assert_eq!(InlineDoc::parse(&out, None).plain, "粗高 亮", "{out:?}");
        assert!(
            !InlineDoc::parse(&out, None)
                .segments
                .iter()
                .any(|segment| matches!(segment,
                    Segment::Text { style, .. } if style.highlight || style.bold)),
            "{out:?}"
        );
        // 待输入样式开关状态查询
        assert!(has_toggle(&style_of(&InlineDoc::parse("==x==", None), "x"), StyleToggle::Highlight));
    }

    #[test]
    fn highlight_survives_plain_edit() {
        // 在高亮文字中间输入：新文字带高亮样式、字节无损
        let doc = InlineDoc::parse("==高亮== 文字", None);
        let out = apply_plain_edit(&doc, &PlainEdit { range: 3..3, text: "中间".into() });
        let doc2 = InlineDoc::parse(&out, None);
        assert_cover(&doc2);
        assert_eq!(doc2.plain, "高中间亮 文字");
        assert!(style_of(&doc2, "高中间亮").highlight);
    }

    #[test]
    fn long_sample_covers_source_and_plain() {
        let source = "前 **粗体 *斜体* ~~删~~ `码` [链接](https://x.test \"标题\") ![图片](a/b.png) <span>x</span> &amp; 尾**";
        let doc = InlineDoc::parse(source, None);
        assert_cover(&doc);
        assert_eq!(
            doc.plain,
            "前 粗体 斜体 删 码 链接 图片 x & 尾"
        );
    }

    #[test]
    fn nested_styles_and_escapes_and_html() {
        let doc = InlineDoc::parse("**粗 *斜* ~~删~~** \\*不是斜体\\* <span>x</span> &amp;", None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "粗 斜 删 *不是斜体* x &");
        let infos = texts(&doc);
        let find = |needle: &str| {
            infos
                .iter()
                .find(|(text, _, _)| *text == needle)
                .map(|(_, style, _)| (*style).clone())
                .unwrap_or_else(|| panic!("no text {needle}"))
        };
        assert!(find("删").bold && find("删").strike);
        assert!(find("斜").bold && find("斜").italic);
        assert!(!find("*不是斜体").italic);
        assert!(find("x").bold == false);
        assert_cover(&InlineDoc::parse("<span></span>", None));
        assert_eq!(InlineDoc::parse("<span></span>", None).plain, "");
    }

    #[test]
    fn soft_and_hard_breaks() {
        let cjk = InlineDoc::parse("中文\n中文", None);
        assert_eq!(cjk.plain, "中文中文");
        assert_cover(&cjk);

        let ascii = InlineDoc::parse("foo\nbar", None);
        assert_eq!(ascii.plain, "foo bar");
        let space = ascii
            .segments
            .iter()
            .find_map(|s| match s {
                Segment::Text { text, atomic, .. } if text == " " => Some(*atomic),
                _ => None,
            })
            .expect("softbreak space");
        assert!(space);
        assert_cover(&ascii);

        for (source, expected) in [
            ("中文\nabc", "中文abc"),
            ("abc\n中文", "abc中文"),
            ("abc\nabc", "abc abc"),
        ] {
            let doc = InlineDoc::parse(source, None);
            assert_eq!(doc.plain, expected, "source {source:?}");
            assert_cover(&doc);
        }

        for source in ["第一行  \n第二行", "第一行\\\n第二行", "a<br>b", "a<br/>b", "a<br />b"] {
            let doc = InlineDoc::parse(source, None);
            assert!(doc.plain.contains('\n'), "source {source:?} plain {:?}", doc.plain);
            let newline = doc.segments.iter().find_map(|s| match s {
                Segment::Text { text, atomic, .. } if text == "\n" => Some(*atomic),
                _ => None,
            });
            assert_eq!(newline, Some(true), "source {source:?}");
            assert_cover(&doc);
        }
    }

    #[test]
    fn links_and_images_fold_and_expand() {
        let source = "前 [文字](https://x.test) 中 ![alt](assets/a.png) 后";
        let doc = InlineDoc::parse(source, None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "前 文字 中 alt 后");
        let links = doc.links();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].url, "https://x.test");
        assert_eq!(&doc.plain[links[0].range.clone()], "文字");
        assert!(!links[0].image);
        assert_eq!(links[1].url, "assets/a.png");
        assert_eq!(&doc.plain[links[1].range.clone()], "alt");
        assert!(links[1].image);

        // link_at 含两端
        let start = links[0].range.start;
        let end = links[0].range.end;
        assert_eq!(doc.link_at(start), Some(0));
        assert_eq!(doc.link_at(end), Some(0));
        assert_eq!(doc.link_at(start - 1), None);
        assert_eq!(doc.link_at(end + 1), None);

        // 展开第 0 个链接
        let expanded = InlineDoc::parse(source, Some(0));
        assert_cover(&expanded);
        assert_eq!(expanded.plain, "前 [文字](https://x.test) 中 alt 后");
        let expanded_links = expanded.links();
        assert_eq!(
            &expanded.plain[expanded_links[0].range.clone()],
            "[文字](https://x.test)"
        );
        // 展开标记的 url 样式
        let url_parts: Vec<&str> = expanded
            .segments
            .iter()
            .filter_map(|segment| match segment {
                Segment::Text { text, style, .. } if style.url => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(url_parts, vec!["[", "](https://x.test)"]);

        // 展开第 1 个图片
        let expanded_img = InlineDoc::parse(source, Some(1));
        assert_cover(&expanded_img);
        assert_eq!(expanded_img.plain, "前 文字 中 ![alt](assets/a.png) 后");
        assert_eq!(
            &expanded_img.plain[expanded_img.links()[1].range.clone()],
            "![alt](assets/a.png)"
        );
    }

    #[test]
    fn empty_alt_image_and_empty_link_placeholders() {
        let img = InlineDoc::parse("x ![](assets/a%20b.png) y", None);
        assert_cover(&img);
        assert_eq!(img.plain, "x a b.png y");
        let placeholder = texts(&img);
        assert!(placeholder.iter().any(|(text, style, atomic)| {
            *text == "a b.png" && style.image.as_deref() == Some("assets/a%20b.png") && *atomic
        }));

        let broken = InlineDoc::parse("![](assets/%FF.png)", None);
        assert_cover(&broken);
        assert_eq!(broken.plain, "图片");

        let link = InlineDoc::parse("x [](https://x.test) y", None);
        assert_cover(&link);
        assert_eq!(link.plain, "x https://x.test y");
        let links = link.links();
        assert_eq!(links.len(), 1);
        assert_eq!(&link.plain[links[0].range.clone()], "https://x.test");
        assert_eq!(link.link_at(links[0].range.end), Some(0));
    }

    #[test]
    fn code_spans_simple_editable_and_multiline_atomic() {
        let simple = InlineDoc::parse("前 `a * b` 后", None);
        assert_cover(&simple);
        assert_eq!(simple.plain, "前 a * b 后");
        let code = texts(&simple)
            .into_iter()
            .find(|(text, _, _)| *text == "a * b")
            .expect("code text");
        assert!(code.1.code && !code.1.italic);
        assert!(!code.2, "single-line code without space stripping is editable");

        let multi = InlineDoc::parse("`a\nb`", None);
        assert_cover(&multi);
        assert_eq!(multi.plain, "a b");
        assert!(texts(&multi)[0].2, "newline code span is atomic");

        let padded = InlineDoc::parse("` code `", None);
        assert_cover(&padded);
        assert_eq!(padded.plain, "code");
        assert!(texts(&padded)[0].2, "stripped-space code span is atomic");
    }

    #[test]
    fn source_and_plain_offset_mapping() {
        let doc = InlineDoc::parse("**a**b", None);
        assert_eq!(doc.plain, "ab");
        assert_eq!(doc.source_to_plain(0), 0);
        assert_eq!(doc.source_to_plain(2), 0);
        assert_eq!(doc.source_to_plain(3), 1);
        assert_eq!(doc.source_to_plain(5), 1);
        assert_eq!(doc.source_to_plain(6), 2);
        assert_eq!(doc.plain_to_source(0), 0..2);
        assert_eq!(doc.plain_to_source(1), 3..5);
        assert_eq!(doc.plain_to_source(2), 6..6);

        let plain = InlineDoc::parse("abc", None);
        assert_eq!(plain.plain_to_source(1), 1..1);
        assert_eq!(plain.plain_to_source(0), 0..0);
        assert_eq!(plain.plain_to_source(3), 3..3);

        let all_mark = InlineDoc::parse("<span></span>", None);
        assert_eq!(all_mark.plain_to_source(0), 0..all_mark.source.len());
    }

    #[test]
    fn text_segment_at_boundaries() {
        let doc = InlineDoc::parse("**ab**cd", None);
        // segments: Mark **, Text ab, Mark **, Text cd, Mark **
        let (index, strict) = doc.text_segment_at(1).expect("inside ab");
        assert!(strict);
        assert!(matches!(&doc.segments[index], Segment::Text { text, .. } if text == "ab"));
        // 边界优先右侧文字
        let (index, strict) = doc.text_segment_at(2).expect("boundary");
        assert!(!strict);
        assert!(matches!(&doc.segments[index], Segment::Text { text, .. } if text == "cd"));
        assert_eq!(doc.text_segment_at(4).map(|(_, strict)| strict), Some(false));
    }

    fn apply(source: &str, range: Range<usize>, text: &str) -> String {
        let doc = InlineDoc::parse(source, None);
        apply_plain_edit(&doc, &PlainEdit { range, text: text.to_string() })
    }

    fn assert_plain(source: &str, expected: &str) -> InlineDoc {
        let doc = InlineDoc::parse(source, None);
        assert_cover(&doc);
        assert_eq!(doc.plain, expected, "source {source:?}");
        doc
    }

    #[test]
    fn edit_plain_insert_and_delete() {
        assert_eq!(apply("abcdef", 3..3, "X"), "abcXdef");
        assert_eq!(apply("abcdef", 0..0, "X"), "Xabcdef");
        assert_eq!(apply("abcdef", 6..6, "X"), "abcdefX");
        assert_eq!(apply("abcdef", 1..4, ""), "aef");
        assert_eq!(apply("abcdef", 0..6, "X"), "X");
        assert_plain(&apply("abcdef", 3..3, "X"), "abcXdef");
        assert_plain(&apply("abcdef", 1..4, ""), "aef");
    }

    #[test]
    fn edit_inside_bold_and_boundaries() {
        let inside = apply("**粗体**", 3..3, "X");
        assert_eq!(inside, "**粗X体**");
        let doc = assert_plain(&inside, "粗X体");
        assert!(texts(&doc)[0].1.bold);

        let end = apply("**粗体**后缀", 6..6, "X");
        assert_eq!(end, "**粗体**X后缀");
        let doc = assert_plain(&end, "粗体X后缀");
        let x = texts(&doc)
            .into_iter()
            .find(|(text, _, _)| text.starts_with('X'))
            .expect("x");
        assert!(!x.1.bold);

        let start = apply("**粗体**", 0..0, "X");
        assert_eq!(start, "X**粗体**");
        let doc = assert_plain(&start, "X粗体");
        assert!(texts(&doc)[0].1.bold == false);
        assert!(texts(&doc)[1].1.bold);
    }

    #[test]
    fn edit_deletes_across_and_within_bold() {
        // 只删粗体最后一个字（粗体只剩一个字时整个标记消失）
        assert_eq!(apply("a**粗**", 1..4, ""), "a");
        // 粗体多字只删最后一个字：保留剩余粗体
        assert_eq!(apply("**粗体**", 3..6, ""), "**粗**");
        // 只删粗体第一个字
        assert_eq!(apply("a**粗体**", 1..4, ""), "a**体**");
        // 跨粗体与普通文字
        let out = apply("**粗体**普通", 3..9, "");
        assert_eq!(out, "**粗**通");
        assert_plain(&out, "粗通");
        // 删除整个链接文字，标记与 URL 一起消失
        assert_eq!(apply("前缀[链接](https://x.test)后缀", 6..12, ""), "前缀后缀");
        assert_eq!(apply("[链接](u)", 0..6, ""), "");
        // 从段起点开始 / 到段终点结束
        assert_eq!(apply("**ab**cd", 0..2, ""), "cd");
        assert_eq!(apply("ab**cd**", 2..4, ""), "ab");
    }

    #[test]
    fn edit_replace_across_styles() {
        let out = apply("**bold** tail", 2..6, "Z");
        assert_eq!(out, "**boZ**ail");
        let doc = assert_plain(&out, "boZail");
        let infos = texts(&doc);
        assert!(infos.iter().any(|(t, s, _)| *t == "boZ" && s.bold));
        assert!(infos.iter().any(|(t, s, _)| *t == "ail" && !s.bold));

        // X、Y 样式相同时的简化
        let same = apply("**ab** **cd**", 1..4, "X");
        assert_eq!(same, "**aXd**");
        let same_del = apply("**ab** **cd**", 1..4, "");
        assert_eq!(same_del, "**ad**");

        // 跨粗体删除到普通文字后缀
        let out = apply("**ab**cd", 1..3, "");
        assert_eq!(out, "**a**d");
    }

    #[test]
    fn edit_expanded_link() {
        let source = "[文字](https://x.test)";
        let doc = InlineDoc::parse(source, Some(0));
        assert_cover(&doc);
        assert_eq!(doc.plain, "[文字](https://x.test)");
        // 改链接文字
        let plain = "文字";
        let pos = doc.plain.find(plain).expect("label");
        let edit = PlainEdit {
            range: pos..pos + "文".len(),
            text: "新".to_string(),
        };
        let new_source = apply_plain_edit(&doc, &edit);
        assert_eq!(new_source, "[新字](https://x.test)");
        // 改 URL 文字（选区落在关闭标记内部）
        let url_pos = doc.plain.find("x.test").expect("url");
        let edit = PlainEdit {
            range: url_pos..url_pos + 1,
            text: "y".to_string(),
        };
        let new_source = apply_plain_edit(&doc, &edit);
        assert_eq!(new_source, "[文字](https://y.test)");
        // 删掉 `](` 让它退化成普通文字
        let close_pos = doc.plain.find("](").expect("close");
        let edit = PlainEdit {
            range: close_pos..close_pos + 2,
            text: String::new(),
        };
        let new_source = apply_plain_edit(&doc, &edit);
        let reparsed = assert_plain(&new_source, "[文字https://x.test)");
        assert!(reparsed.links().is_empty());
    }

    #[test]
    fn edit_nested_style_truncation() {
        let doc = InlineDoc::parse("***粗斜体普通***", None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "粗斜体普通");
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: 9..18,
                text: String::new(),
            },
        );
        assert_eq!(out, "***粗斜体***");
        let reparsed = assert_plain(&out, "粗斜体");
        assert!(texts(&reparsed)[0].1.bold && texts(&reparsed)[0].1.italic);
    }

    #[test]
    fn edit_trimmed_spaces_and_backticks_in_code() {
        // 插入首尾带空格的文字到粗体样式中：空白移到标记外
        let out = apply("**ab**cd", 2..2, " X ");
        assert_eq!(out, "**ab** X cd");
        assert_plain(&out, "ab X cd");

        // 跨样式替换时插入文字含反引号，插入样式为 code，生成安全反引号数
        let out = apply("`ab`cd", 1..3, "x`y");
        assert_plain(&out, "ax`yd");
        assert!(texts(&InlineDoc::parse(&out, None))
            .iter()
            .any(|(t, s, _)| t.contains("x`y") && s.code));
    }

    #[test]
    fn edit_atomic_segments() {
        // 删除软换行空格后两行接起来
        let doc = InlineDoc::parse("foo\nbar", None);
        assert_eq!(doc.plain, "foo bar");
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: 3..4,
                text: String::new(),
            },
        );
        assert_eq!(out, "foobar");
        assert_plain(&out, "foobar");

        // 删除硬换行
        assert_eq!(apply("a  \nb", 1..2, ""), "ab");
        // 硬换行部分选中也整体删除（原子吸附）
        let out = apply("a  \nb", 1..1, "");
        assert_eq!(out, "a  \nb");
        let out = apply("a  \nb", 1..2, "X");
        assert_eq!(out, "aXb");
        // 多字符原子段只被部分选中时整体替换
        let doc = InlineDoc::parse("`a\nb`", None);
        assert_eq!(doc.plain, "a b");
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: 1..2,
                text: "X".to_string(),
            },
        );
        assert_eq!(out, "X");
        assert_plain(&out, "X");
    }

    #[test]
    fn edit_utf8_and_emoji_boundaries() {
        let source = "你好😀世界";
        let doc = InlineDoc::parse(source, None);
        assert_eq!(doc.plain, source);
        let emoji_start = "你好".len();
        let emoji_end = emoji_start + "😀".len();
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: emoji_start..emoji_end,
                text: "🌏".to_string(),
            },
        );
        assert_eq!(out, "你好🌏世界");
        assert_cover(&InlineDoc::parse(&out, None));
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: emoji_start..emoji_start,
                text: "🌏".to_string(),
            },
        );
        assert_eq!(out, "你好🌏😀世界");
    }

    #[test]
    fn diff_plain_cases() {
        let edit = diff_plain("abc", "aXc");
        assert_eq!(edit, PlainEdit { range: 1..2, text: "X".into() });
        assert_eq!(diff_plain("abc", "abc"), PlainEdit { range: 3..3, text: String::new() });
        assert_eq!(diff_plain("abc", "xyz"), PlainEdit { range: 0..3, text: "xyz".into() });
        assert_eq!(diff_plain("", "x"), PlainEdit { range: 0..0, text: "x".into() });
        // 前后缀不重叠
        let edit = diff_plain("aaaa", "aa");
        assert_eq!(edit.range, 2..4);
        assert_eq!(edit.text, "");
        // 多字节边界
        let old = "你好😀世界";
        let new = "你好😁世界";
        let edit = diff_plain(old, new);
        assert_eq!(edit.range, 6..10);
        assert_eq!(edit.text, "😁");
        assert!(old.is_char_boundary(edit.range.start) && old.is_char_boundary(edit.range.end));
    }

    /// 替换落在行内代码跨度内部（含跨度开头）时，必须保持跨度与其余文字完整。
    /// 全部替换对 `` `苹果 = 1` `` 内的匹配曾吃掉开头反引号（回归用例）。
    #[test]
    fn apply_plain_edit_replaces_inside_code_span() {
        let doc = InlineDoc::parse("`苹果 = 1`", None);
        assert_eq!(doc.plain, "苹果 = 1");
        let out = apply_plain_edit(&doc, &PlainEdit { range: 0..6, text: "梨".into() });
        assert_eq!(out, "`梨 = 1`", "替换代码跨度开头的文字不得破坏反引号");
        let reparsed = InlineDoc::parse(&out, None);
        assert_eq!(reparsed.plain, "梨 = 1");
        // 跨度中段
        let out = apply_plain_edit(&doc, &PlainEdit { range: 3..6, text: "梨".into() });
        assert_eq!(out, "`苹梨 = 1`", "替换跨度中段文字不得破坏反引号");
    }

    fn restyle_source(source: &str, range: Range<usize>, toggle: StyleToggle) -> String {
        let doc = InlineDoc::parse(source, None);
        restyle(&doc, range, toggle)
    }

    #[test]
    fn restyle_add_and_remove_plain_selection() {
        let added = restyle_source("abcdef", 1..4, StyleToggle::Bold);
        assert_eq!(added, "a**bcd**ef");
        let doc = assert_plain(&added, "abcdef");
        assert!(texts(&doc).iter().any(|(t, s, _)| *t == "bcd" && s.bold));
        let doc = InlineDoc::parse(&added, None);
        let removed = restyle(&doc, 1..4, StyleToggle::Bold);
        assert_eq!(removed, "abcdef");

        let italic = restyle_source("abcdef", 1..4, StyleToggle::ToggleItalic);
        assert_eq!(italic, "a*bcd*ef");
        let strike = restyle_source("abcdef", 1..4, StyleToggle::Strike);
        assert_eq!(strike, "a~~bcd~~ef");
    }

    #[test]
    fn restyle_cross_bold_and_plain_unifies() {
        let added = restyle_source("**粗体**普通", 0..12, StyleToggle::Bold);
        assert_eq!(added, "**粗体普通**");
        let doc = InlineDoc::parse(&added, None);
        let removed = restyle(&doc, 0..12, StyleToggle::Bold);
        assert_eq!(removed, "粗体普通");

        // 只选普通文字加粗，与左边已有粗体合并
        let merged = restyle_source("**粗体**普通", 6..12, StyleToggle::Bold);
        assert_eq!(merged, "**粗体普通**");
    }

    #[test]
    fn restyle_half_of_bold_splits() {
        let first = restyle_source("**粗体**", 0..3, StyleToggle::Bold);
        assert_eq!(first, "粗**体**");
        let second = restyle_source("**粗体**", 3..6, StyleToggle::Bold);
        assert_eq!(second, "**粗**体");
        let all = restyle_source("**粗体**", 0..6, StyleToggle::Bold);
        assert_eq!(all, "粗体");
    }

    #[test]
    fn restyle_italic_and_strike_and_empty_selection() {
        let italic = restyle_source("abc", 0..3, StyleToggle::ToggleItalic);
        assert_eq!(italic, "*abc*");
        let strike = restyle_source("abc", 0..3, StyleToggle::Strike);
        assert_eq!(strike, "~~abc~~");
        // 空选区不改变源码
        assert_eq!(restyle_source("**粗体**", 3..3, StyleToggle::Bold), "**粗体**");
        let doc = InlineDoc::parse("**粗体**", None);
        assert_eq!(restyle(&doc, 2..2, StyleToggle::ToggleItalic), "**粗体**");
    }

    #[test]
    fn restyle_selection_with_code_and_atomic_segments() {
        let source = "a `c` b";
        let out = restyle_source(source, 0..source.len(), StyleToggle::Bold);
        assert_eq!(out, "**a** `c` **b**");
        let doc = assert_plain(&out, "a c b");
        assert!(texts(&doc).iter().any(|(t, s, _)| *t == "c" && s.code));

        // 只选代码段不改变源码
        assert_eq!(
            restyle_source("`c`", 0..3, StyleToggle::Bold),
            "`c`"
        );

        // 含硬换行原子段
        let hard = restyle_source("第一行  \n第二行", 0..19, StyleToggle::Bold);
        assert_eq!(hard, "**第一行**  \n**第二行**");
        assert_plain(&hard, "第一行\n第二行");

        // 含实体原子段
        let entity = restyle_source("a &amp; b", 0..9, StyleToggle::Bold);
        assert_eq!(entity, "**a** &amp; **b**");
        assert_plain(&entity, "a & b");
    }

    #[test]
    fn restyle_partial_link_text_keeps_single_link() {
        let out = restyle_source("[abcd](https://x.test)", 1..3, StyleToggle::Bold);
        assert_eq!(out, "[a**bc**d](https://x.test)");
        let doc = assert_plain(&out, "abcd");
        assert!(doc.links().len() == 1);
        let out = restyle_source("[abcd](https://x.test)", 0..4, StyleToggle::Bold);
        assert_eq!(out, "[**abcd**](https://x.test)");
        let doc = InlineDoc::parse(&out, None);
        assert_eq!(restyle(&doc, 0..4, StyleToggle::Bold), "[abcd](https://x.test)");
    }

    #[test]
    fn restyle_adjacent_same_style_merges() {
        let out = restyle_source("**a**b", 1..2, StyleToggle::Bold);
        assert_eq!(out, "**ab**");
        let out = restyle_source("**a**b", 0..2, StyleToggle::Bold);
        assert_eq!(out, "**ab**");
    }

    #[test]
    fn footnote_reference_and_inline_code_under_list() {
        let footnote = InlineDoc::parse("参见[^1]。", None);
        assert_cover(&footnote);
        assert_eq!(footnote.plain, "参见[^1]。");

        // 列表项正文（去掉 `- ` 后）里的行内代码包含 `*`，不应被当作斜体
        let doc = InlineDoc::parse("项 `a * b` 尾", None);
        assert_cover(&doc);
        assert_eq!(doc.plain, "项 a * b 尾");
        assert!(texts(&doc).iter().any(|(t, s, _)| *t == "a * b" && s.code && !s.italic));
    }

    #[test]
    fn edit_empty_source_inserts_text() {
        let doc = InlineDoc::parse("", None);
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: 0..0,
                text: "新".to_string(),
            },
        );
        assert_eq!(out, "新");
    }

    #[test]
    fn edit_code_insert_backtick_same_segment_rebuilds_span() {
        let doc = InlineDoc::parse("`ab`", None);
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: 1..1,
                text: "`".to_string(),
            },
        );
        let reparsed = assert_plain(&out, "a`b");
        assert!(texts(&reparsed)[0].1.code);
    }

    #[test]
    fn edit_cross_style_with_surrounding_spaces() {
        let out = apply("**bold** tail", 2..6, " X ");
        let doc = assert_plain(&out, "bo X ail");
        assert!(texts(&doc).iter().any(|(t, s, _)| *t == "bo X" && s.bold));
    }

    #[test]
    fn random_edits_cover_all_segments() {
        let samples = [
            "plain text",
            "**bold** and *italic* and ~~del~~",
            "前 `code` 后 [链接](https://x.test) 与 ![图](a.png)",
            "中文\n中文 与 foo\nbar",
            "第一行  \n第二行\\\n第三行",
            "a &amp; b <br> c <span>x</span> d",
            "***粗斜体*** **粗** *斜*",
            "[**粗体**](https://x.test \"标题\")",
        ];
        let seeds: [u64; 6] = [1, 7, 42, 99, 12345, 987654321];
        for source in samples {
            let doc = InlineDoc::parse(source, None);
            let plain_len = doc.plain.len();
            for &seed in &seeds {
                let mut state = seed;
                let mut next = || {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (state >> 33) as usize
                };
                let mut a = next() % (plain_len + 1);
                let mut b = next() % (plain_len + 1);
                while !doc.plain.is_char_boundary(a) {
                    a -= 1;
                }
                while !doc.plain.is_char_boundary(b) {
                    b -= 1;
                }
                if a > b {
                    std::mem::swap(&mut a, &mut b);
                }
                let replacement = ["", "X", "新", " a ", "`"][next() % 5];
                let new_source = apply_plain_edit(
                    &doc,
                    &PlainEdit {
                        range: a..b,
                        text: replacement.to_string(),
                    },
                );
                let reparsed = InlineDoc::parse(&new_source, None);
                assert_cover(&reparsed);
            }
        }
    }
    #[test]
    fn restyle_code_toggle_adds_and_removes() {
        let doc = InlineDoc::parse("前 ab 后", None);
        let out = restyle(&doc, 4..6, StyleToggle::Code);
        assert_eq!(out, "前 `ab` 后");
        let code_doc = InlineDoc::parse(&out, None);
        let inside = restyle(&code_doc, 4..6, StyleToggle::Code);
        assert_eq!(inside, "前 ab 后");
        // 混合选区：全部加上代码标记，再次全部去掉
        let mixed = restyle(&InlineDoc::parse("**ab** cd", None), 0..5, StyleToggle::Code);
        let reparsed = assert_plain(&mixed, "ab cd");
        assert!(texts(&reparsed).iter().filter(|(t, _, _)| !t.trim().is_empty()).all(|(_, style, _)| style.code));
        let cleared = restyle(&reparsed, 0..5, StyleToggle::Code);
        assert_plain(&cleared, "ab cd");
    }

    #[test]
    fn clear_styles_removes_all_inline_markup() {
        let doc = InlineDoc::parse("前 **粗** 与 `码` 和 [链](u)", None);
        let plain = &doc.plain;
        let find = |needle: &str| {
            let pos = plain.find(needle).unwrap();
            pos..pos + needle.len()
        };
        let out = clear_styles(&doc, find("粗"));
        let d = assert_plain(&out, plain);
        assert!(texts(&d).iter().all(|(_, style, _)| !style.bold));
        let out = clear_styles(&doc, find("码"));
        let d = assert_plain(&out, plain);
        assert!(texts(&d).iter().all(|(_, style, _)| !style.code));
        let out = clear_styles(&doc, find("链"));
        let d = assert_plain(&out, plain);
        assert!(d.links().is_empty());
        assert_eq!(out, "前 **粗** 与 `码` 和 链");
        // 跨样式全部清除
        let out = clear_styles(&doc, 0..plain.len());
        let d = assert_plain(&out, plain);
        assert!(texts(&d).iter().all(|(_, style, _)| **style == Style::default()));
        // 空选区返回原文
        assert_eq!(clear_styles(&doc, 3..3), doc.source);
    }

    #[test]
    fn wrap_link_and_unlink_preserve_label() {
        let doc = InlineDoc::parse("前 ab 后", None);
        let out = wrap_link(&doc, 4..6, "https://x.test");
        let d = assert_plain(&out, "前 ab 后");
        assert_eq!(d.links().len(), 1);
        assert_eq!(d.links()[0].url, "https://x.test");
        assert_eq!(&d.plain[d.links()[0].range.clone()], "ab");
        assert_eq!(unlink(&d, 4..6), "前 ab 后");

        // 选区是粗体文字：链接包在粗体外面，取消链接保留粗体
        let bold = InlineDoc::parse("**ab**", None);
        let out = wrap_link(&bold, 0..2, "u");
        let d = assert_plain(&out, "ab");
        let style = texts(&d)[0].1.clone();
        assert!(style.bold && style.link.as_deref() == Some("u"));
        assert_eq!(unlink(&d, 0..2), "**ab**");

        // 选区在粗体内部
        let inside = InlineDoc::parse("**abcd**", None);
        let out = wrap_link(&inside, 1..3, "u");
        let d = assert_plain(&out, "abcd");
        assert_eq!(d.links()[0].range, 1..3);
        assert_eq!(unlink(&d, 1..3), "**abcd**");

        // 空光标位于链接内：unlink 光标所在链接
        let link = InlineDoc::parse("前[链](u)后", None);
        assert_eq!(unlink(&link, 4..4), "前链后");
        // 展开状态下也可以取消
        let expanded = InlineDoc::parse("前[链](u)后", Some(0));
        let start = expanded.plain.find("链").unwrap();
        assert_eq!(unlink(&expanded, start..start + "链".len()), "前链后");
    }

    #[test]
    fn trailing_hard_break_is_visible_while_editing() {
        let doc = InlineDoc::parse("行一  \n", None);
        assert_eq!(doc.plain, "行一\n");
        assert_cover(&doc);
        let newline = doc.segments.iter().find_map(|segment| match segment {
            Segment::Text { text, atomic, .. } if text == "\n" => Some(*atomic),
            _ => None,
        });
        assert_eq!(newline, Some(true));
        let out = apply_plain_edit(
            &doc,
            &PlainEdit {
                range: doc.plain.len()..doc.plain.len(),
                text: "行二".to_string(),
            },
        );
        assert_eq!(out, "行一  \n行二");
        let repeated = InlineDoc::parse("行一  \n  \n", None);
        assert_eq!(repeated.plain, "行一\n\n");
        assert_cover(&repeated);
    }

    /// 回归钉住（引用/列表嵌套结构审计）：容器块内容里的嵌套块标记
    /// （`- `、`1. `、`# `、任务框、围栏、`> `）作为隐藏段保留——渲染态
    /// 不显示标记字符，块首/块尾输入不丢隐藏段，全选替换后标记仍在
    /// 源码里（保存无损）。此前曾把它们中性化成可见字面文字，属于可见退化。
    #[test]
    fn nested_container_markers_stay_hidden_and_lossless() {
        let cases = [
            ("- 列表项 A", "列表项 A", "- "),
            ("1. 有序项", "有序项", "1. "),
            ("# 引用内标题", "引用内标题", "# "),
            ("- [ ] 任务项", "任务项", "- [ ] "),
            ("> 内层", "内层", "> "),
            ("* 混合嵌套", "混合嵌套", "* "),
            (
                "```rust\nfn main() {}\n```",
                "fn main() {}",
                "```rust\n",
            ),
        ];
        for (source, plain, marker) in cases {
            let doc = InlineDoc::parse(source, None);
            assert_cover(&doc);
            assert_eq!(doc.plain, plain, "{source:?}: 嵌套标记应作为隐藏段");
            // 块首输入：插入落在隐藏标记之后，标记不丢、不泄漏
            let out = apply_plain_edit(&doc, &PlainEdit { range: 0..0, text: "X".into() });
            assert!(
                out.starts_with(marker),
                "{source:?}: 块首插入丢失前导标记：{out:?}"
            );
            let back = InlineDoc::parse(&out, None);
            assert_eq!(back.plain, format!("X{plain}"), "{source:?}: 块首插入可见文字");
            // 块尾输入：尾部标记保留、不泄漏
            let end = doc.plain.len();
            let out = apply_plain_edit(&doc, &PlainEdit { range: end..end, text: "Y".into() });
            let back = InlineDoc::parse(&out, None);
            assert_eq!(back.plain, format!("{plain}Y"), "{source:?}: 块尾插入可见文字");
            if source.ends_with("```") {
                assert!(out.ends_with("\n```"), "{source:?}: 块尾插入破坏围栏：{out:?}");
            }
            // 全选替换：隐藏标记保留在源码里（保存无损）
            let out = apply_plain_edit(&doc, &PlainEdit { range: 0..end, text: "新".into() });
            assert!(
                out.starts_with(marker),
                "{source:?}: 全选替换丢失前导标记：{out:?}"
            );
            if source.ends_with("```") {
                assert!(out.ends_with("\n```"), "{source:?}: 全选替换丢失围栏：{out:?}");
            }
            let back = InlineDoc::parse(&out, None);
            assert_eq!(back.plain, "新", "{source:?}: 全选替换可见文字");
        }
    }

    /// 字面标记行隐藏后会让内容完全不可见（`---` 分割线无文字、空围栏、
    /// 空标题），仍按可见文字处理（可见即可，不苛求空白/换行的精确形态）。
    /// 无文字的 HTML 块（`<div>`/`</div>`）历来显示为空，属既有限制不在
    /// 本轮回归范围。
    #[test]
    fn marker_only_content_stays_visible() {
        for source in ["---", "``` \n``` ", "```\n```", "## "] {
            let doc = InlineDoc::parse(source, None);
            assert!(
                !doc.plain.trim().is_empty(),
                "{source:?}: 纯标记内容不应隐藏成空白"
            );
            assert_cover(&doc);
        }
    }

    /// 回归钉住：块首/块尾的隐藏文字（缩进空白、HTML 标签）在边界编辑时
    /// 不得丢失（曾把 "  第二段" 插入 X 变成 "X第二段"、末尾插入丢 `</span>`）。
    #[test]
    fn boundary_edits_keep_hidden_leading_and_trailing_marks() {
        let doc = InlineDoc::parse("  第二段", None);
        let out = apply_plain_edit(&doc, &PlainEdit { range: 0..0, text: "X".into() });
        assert_eq!(out, "  X第二段");
        let doc = InlineDoc::parse("<span class=\"x\">属性标签</span>", None);
        let end = doc.plain.len();
        let out = apply_plain_edit(&doc, &PlainEdit { range: end..end, text: "X".into() });
        assert_eq!(out, "<span class=\"x\">属性标签X</span>");
        let back = apply_plain_edit(
            &InlineDoc::parse(&out, None),
            &PlainEdit { range: end..(end + 1), text: String::new() },
        );
        assert_eq!(back, "<span class=\"x\">属性标签</span>");
    }

    /// 回归钉住：wrap_link 对字面方括号/悬空反斜杠的转义，选区不出错位。
    #[test]
    fn wrap_link_escapes_ambiguous_label_chars() {
        // 悬空反斜杠被转义进标签，取消后重新解析可见文字不变
        let doc = InlineDoc::parse("Foo\\", None);
        let out = wrap_link(&doc, 0..doc.plain.len(), "u");
        let back = InlineDoc::parse(&out, None);
        assert_eq!(back.plain, "Foo\\");
    }

    /// 回归钉住：取消空链接保留 URL 占位文字；清样式保持代码段里的
    /// 实体字面（不解码）。
    #[test]
    fn unlink_keeps_placeholder_and_clear_keeps_code_entities() {
        let doc = InlineDoc::parse("[](./target.md)", None);
        let out = unlink(&doc, 0..doc.plain.len());
        assert_eq!(out, "./target.md");
        let doc = InlineDoc::parse("`f&ouml;`", None);
        let plain = doc.plain.clone();
        let out = clear_styles(&doc, 0..plain.len());
        let back = InlineDoc::parse(&out, None);
        assert_eq!(back.plain, plain, "清样式不得解码代码段里的实体：{out:?}");
    }

    #[test]
    fn lone_star_is_literal_visible_text() {
        let doc = InlineDoc::parse("*", None);
        assert_eq!(doc.plain, "*");
        assert_cover(&doc);
        let out = apply_plain_edit(&doc, &PlainEdit { range: 1..1, text: "a".into() });
        assert_eq!(out, "*a");
        let restored = InlineDoc::parse(&out, None);
        assert_eq!(restored.plain, "*a");
    }
}
