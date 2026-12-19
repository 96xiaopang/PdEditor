//! 无损 Markdown 块模型。
//!
//! 把源文本切成以行为单位对齐的块（块之间只保留原始空白到 `gap`），任何块
//! 的 `gap + source` 依次拼接再补上 `trailing` 必须与原文逐字节一致。块类型
//! 一律由单块源文本独立解析得到，保证全文解析与独立解析结果一致。

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, MetadataBlockKind, Options, Parser, Tag, TagEnd};

pub type BlockId = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Heading { level: u8 },
    Paragraph { indent: usize },
    ListItem {
        ordered: bool,
        number: Option<u64>,
        indent: usize,
        task: Option<bool>,
    },
    Blockquote,
    /// 有把握按结构拆开编辑的引用子块：每行都带同一引用前缀，内层是支持
    /// 独立编辑的结构类别。`quote_prefix` 是每行的引用前缀（含列表项缩进
    /// 与标记后的一个空格），如 `"> "`、`"  > > "`。没有把握的形态退回
    /// `Blockquote`（隐藏标记的整块文字）。
    Quote {
        level: usize,
        quote_prefix: String,
        inner: Box<BlockKind>,
    },
    Code { lang: String, fenced: bool },
    /// 公式块：`$$…$$` 独占的段落（pulldown-cmark 的 `DisplayMath`），
    /// 源码字节原样保留在块里。
    Math,
    Table,
    Image { src: String, alt: String },
    Rule,
    /// YAML Front Matter（文档开头的 `---` 元数据块），渲染成代码块外观。
    FrontMatter,
    Raw,
}

impl BlockKind {
    /// 剥掉引用包装：返回 (每行引用前缀, 内层类别)。
    pub fn quote_info(&self) -> Option<(&str, &BlockKind)> {
        match self {
            BlockKind::Quote {
                quote_prefix,
                inner,
                ..
            } => Some((quote_prefix.as_str(), inner)),
            _ => None,
        }
    }

    /// 剥掉全部引用层级后的最内层类别。
    pub fn innermost_kind(&self) -> &BlockKind {
        let mut kind = self;
        while let BlockKind::Quote { inner, .. } = kind {
            kind = inner;
        }
        kind
    }

    /// 引用层级总数（嵌套引用逐层累加）。
    pub fn quote_levels(&self) -> usize {
        let mut levels = 0usize;
        let mut kind = self;
        while let BlockKind::Quote { level, inner, .. } = kind {
            levels += level;
            kind = inner;
        }
        levels
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    /// 编辑期间稳定的标识。
    pub id: BlockId,
    /// 上一块结束（或文档开头）到本块开始之间的原始文本。
    pub gap: String,
    /// 本块源文本（原始切片，不含块尾换行）。
    pub source: String,
    /// 由 `source` 独立解析得到。
    pub kind: BlockKind,
}

#[derive(Clone, Debug, Default)]
pub struct MarkdownText {
    pub blocks: Vec<Block>,
    /// 最后一块之后的原始文本。
    pub trailing: String,
}

pub(crate) fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_MATH
}

impl MarkdownText {
    pub fn parse(text: &str) -> Self {
        let spans = aligned_leaf_spans(text);
        let mut blocks = Vec::new();
        let mut next_id = 1u64;
        let mut cursor = 0usize;
        for (start, end) in spans {
            if start < cursor || end <= start {
                continue;
            }
            let gap = split_gap(&text[cursor..start], &mut blocks, &mut next_id);
            let source = &text[start..end];
            let id = next_id;
            next_id += 1;
            blocks.push(Block {
                id,
                gap,
                source: source.to_string(),
                kind: BlockKind::parse(source),
            });
            cursor = end;
        }
        let trailing = split_gap(&text[cursor..], &mut blocks, &mut next_id);
        Self { blocks, trailing }
    }

    /// 原样拼回源文本。
    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(self.trailing.len() + 64);
        for block in &self.blocks {
            out.push_str(&block.gap);
            out.push_str(&block.source);
        }
        out.push_str(&self.trailing);
        out
    }

    /// 替换单块源文本并重新判定类型，`id` 保持不变（块级编辑用）。
    pub fn replace_source(&mut self, id: BlockId, source: String) {
        if let Some(block) = self.blocks.iter_mut().find(|block| block.id == id) {
            block.kind = BlockKind::parse(&source);
            block.source = source;
        }
    }

    /// 用新文本重新解析；同下标且 source 相同的块保留原 id，让渲染缓存继续命中。
    pub fn reparse(&mut self, text: &str) {
        let old_blocks = std::mem::take(&mut self.blocks);
        let old_next = old_blocks
            .iter()
            .map(|block| block.id)
            .max()
            .unwrap_or(0)
            .max(old_blocks.len() as u64);
        let parsed = Self::parse(text);
        let mut next_id = old_next + 1;
        self.blocks = parsed
            .blocks
            .into_iter()
            .enumerate()
            .map(|(index, mut block)| {
                if let Some(old) = old_blocks.get(index)
                    && old.source == block.source
                {
                    block.id = old.id;
                } else {
                    block.id = next_id;
                    next_id += 1;
                }
                block
            })
            .collect();
        self.trailing = parsed.trailing;
    }

    /// 块源文本在全文中的字节范围。
    pub fn block_span(&self, id: BlockId) -> Option<Range<usize>> {
        let mut cursor = 0usize;
        for block in &self.blocks {
            cursor += block.gap.len();
            let start = cursor;
            let end = start + block.source.len();
            if block.id == id {
                return Some(start..end);
            }
            cursor = end;
        }
        None
    }

    pub fn block_index(&self, id: BlockId) -> Option<usize> {
        self.blocks.iter().position(|block| block.id == id)
    }

    /// 分配一个大于现有 id 的新块 id。
    pub fn next_id(&self) -> BlockId {
        self.blocks
            .iter()
            .map(|block| block.id)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// 在全文 `offset` 处插入一个零长度的空段落块（解析器无法表示空段落）。
    /// 只切分空白 gap/trailing，`to_text()` 保持逐字节不变。
    pub fn insert_empty_paragraph_at(&mut self, offset: usize) -> BlockId {
        let id = self.next_id();
        let mut pos = 0usize;
        for index in 0..self.blocks.len() {
            let gap_start = pos;
            let gap_end = gap_start + self.blocks[index].gap.len();
            if offset >= gap_start && offset <= gap_end {
                if self.blocks[index].source.is_empty()
                    && self.blocks[index].kind == (BlockKind::Paragraph { indent: 0 })
                    && offset == gap_end
                {
                    return self.blocks[index].id;
                }
                let k = offset - gap_start;
                let gap_before = self.blocks[index].gap[..k].to_string();
                let gap_after = self.blocks[index].gap[k..].to_string();
                self.blocks[index].gap = gap_after;
                self.blocks.insert(
                    index,
                    Block {
                        id,
                        gap: gap_before,
                        source: String::new(),
                        kind: BlockKind::Paragraph { indent: 0 },
                    },
                );
                return id;
            }
            pos = gap_end + self.blocks[index].source.len();
        }
        let k = offset.min(self.trailing.len());
        let before = self.trailing[..k].to_string();
        self.trailing = self.trailing[k..].to_string();
        self.blocks.push(Block {
            id,
            gap: before,
            source: String::new(),
            kind: BlockKind::Paragraph { indent: 0 },
        });
        id
    }
}

/// 可编辑块的源文本拆分：`prefix`、`content`（编辑器内容）、`suffix`。
///
/// 用 `apply_edit(kind, parts)` 组装回去；除了引用/缩进代码按行转换外，
/// 其余块都满足 `prefix + content + suffix == source`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editable {
    pub prefix: String,
    pub content: String,
    pub suffix: String,
}

/// 拆分可编辑块；分割线不可激活，返回 `None`。
pub fn editable_parts(block: &Block) -> Option<Editable> {
    match &block.kind {
        BlockKind::Rule => None,
        BlockKind::Paragraph { .. } => Some(Editable {
            prefix: String::new(),
            content: block.source.clone(),
            suffix: String::new(),
        }),
        BlockKind::Heading { level } => Some(heading_parts(&block.source, *level)),
        BlockKind::ListItem { .. } => Some(list_parts(&block.source)),
        BlockKind::Blockquote => {
            // 行首缩进（列表项里的 `  > 引用`）进 prefix，编辑重建时不得丢字。
            let indent = block.source.len() - block.source.trim_start_matches(' ').len();
            Some(Editable {
                prefix: block.source[..indent].to_string(),
                content: blockquote_content(&block.source),
                suffix: String::new(),
            })
        }
        BlockKind::Quote { quote_prefix, inner, .. } => {
            // 引用里的表格没有原地编辑（整块渲染保无损），不可激活。
            if matches!(block.kind.innermost_kind(), BlockKind::Table) {
                return None;
            }
            // 引用子块：去掉每行引用前缀后按内层类别拆分，前缀 = 引用前缀 + 内层前缀。
            let dequoted = dequote_source(&block.source, quote_prefix);
            let inner_block = Block {
                id: 0,
                gap: String::new(),
                source: dequoted,
                kind: (**inner).clone(),
            };
            let inner_parts = editable_parts(&inner_block)?;
            Some(Editable {
                prefix: format!("{quote_prefix}{}", inner_parts.prefix),
                content: inner_parts.content,
                suffix: inner_parts.suffix,
            })
        }
        BlockKind::Code { fenced: true, .. } => Some(fenced_code_parts(&block.source)),
        BlockKind::Math => Some(math_parts(&block.source)),
        BlockKind::Code { fenced: false, .. } => Some(Editable {
            prefix: String::new(),
            content: indented_code_content(&block.source),
            suffix: String::new(),
        }),
        BlockKind::Table | BlockKind::Image { .. } | BlockKind::Raw | BlockKind::FrontMatter => {
            Some(Editable {
                prefix: String::new(),
                content: block.source.clone(),
                suffix: String::new(),
            })
        }
    }
}

/// 把拆分后的内容组装回块源文本。
pub fn apply_edit(kind: &BlockKind, parts: &Editable) -> String {
    match kind {
        BlockKind::Blockquote => {
            // 缩进引用（列表项里的 `  > 引用`）逐行保留行首缩进，编辑不丢字。
            let mut out = String::with_capacity(parts.content.len() + 8);
            for (index, line) in parts.content.split('\n').enumerate() {
                if index > 0 {
                    out.push('\n');
                }
                out.push_str(&parts.prefix);
                if line.is_empty() {
                    out.push('>');
                } else {
                    out.push_str("> ");
                    out.push_str(line);
                }
            }
            out
        }
        BlockKind::Quote { quote_prefix, inner, .. } => {
            // 引用子块：先按内层类别组装出内层源码，再逐行加回引用前缀。
            let inner_prefix = parts
                .prefix
                .strip_prefix(quote_prefix.as_str())
                .unwrap_or(&parts.prefix);
            let inner_source = apply_edit(
                inner,
                &Editable {
                    prefix: inner_prefix.to_string(),
                    content: parts.content.clone(),
                    suffix: parts.suffix.clone(),
                },
            );
            let bare = quote_bare_prefix(quote_prefix);
            inner_source
                .split('\n')
                .map(|line| {
                    if line.is_empty() {
                        bare.to_string()
                    } else {
                        format!("{quote_prefix}{line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        BlockKind::Code { fenced: false, .. } => {
            if parts.content.is_empty() {
                return String::new();
            }
            parts
                .content
                .split('\n')
                .map(|line| {
                    if line.is_empty() {
                        String::new()
                    } else {
                        format!("    {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        BlockKind::Rule => String::new(),
        _ => {
            let mut out =
                String::with_capacity(parts.prefix.len() + parts.content.len() + parts.suffix.len());
            out.push_str(&parts.prefix);
            out.push_str(&parts.content);
            out.push_str(&parts.suffix);
            out
        }
    }
}

/// 编辑器内容偏移（content 字节偏移）换算为块内源文本字节偏移。
pub fn content_to_source_offset(block: &Block, content_offset: usize) -> usize {
    let Some(parts) = editable_parts(block) else {
        return 0;
    };
    let offset = clamp_char_offset(&parts.content, content_offset);
    match &block.kind {
        BlockKind::Blockquote => {
            map_stripped_content_to_source(&block.source, strip_quote_prefix, offset)
        }
        BlockKind::Quote { quote_prefix, inner, .. } => {
            // 两段映射：内容 → 内层源码（去引用文本）→ 块源码。
            let dequoted = dequote_source(&block.source, quote_prefix);
            let temp = Block {
                id: 0,
                gap: String::new(),
                source: dequoted,
                kind: (**inner).clone(),
            };
            let inner_off = content_to_source_offset(&temp, offset);
            map_stripped_content_to_source(
                &block.source,
                |line| quote_strip_line(line, quote_prefix),
                inner_off,
            )
        }
        BlockKind::Code { fenced: false, .. } => {
            map_stripped_content_to_source(&block.source, strip_indented, offset)
        }
        _ => parts.prefix.len() + offset,
    }
}

/// 块内源文本字节偏移换算为编辑器内容字节偏移。
pub fn source_to_content_offset(block: &Block, source_offset: usize) -> usize {
    let Some(parts) = editable_parts(block) else {
        return 0;
    };
    match &block.kind {
        BlockKind::Blockquote => {
            map_stripped_source_to_content(&block.source, strip_quote_prefix, source_offset)
        }
        BlockKind::Quote { quote_prefix, inner, .. } => {
            let dequoted_off = map_stripped_source_to_content(
                &block.source,
                |line| quote_strip_line(line, quote_prefix),
                source_offset,
            );
            let dequoted = dequote_source(&block.source, quote_prefix);
            let temp = Block {
                id: 0,
                gap: String::new(),
                source: dequoted,
                kind: (**inner).clone(),
            };
            source_to_content_offset(&temp, dequoted_off)
        }
        BlockKind::Code { fenced: false, .. } => {
            map_stripped_source_to_content(&block.source, strip_indented, source_offset)
        }
        _ => clamp_char_offset(
            &parts.content,
            source_offset.saturating_sub(parts.prefix.len()),
        ),
    }
}

fn clamp_char_offset(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn map_stripped_content_to_source(
    source: &str,
    strip: impl for<'a> Fn(&'a str) -> &'a str,
    content_offset: usize,
) -> usize {
    let mut source_pos = 0usize;
    let mut remaining = content_offset;
    for line in source.split('\n') {
        let stripped = strip(line);
        if remaining <= stripped.len() {
            let prefix_len = line.len() - stripped.len();
            return source_pos + prefix_len + remaining;
        }
        remaining -= stripped.len();
        if remaining == 0 {
            let prefix_len = line.len() - stripped.len();
            return source_pos + prefix_len + stripped.len();
        }
        remaining -= 1;
        source_pos += line.len() + 1;
    }
    source.len()
}

fn map_stripped_source_to_content(
    source: &str,
    strip: impl for<'a> Fn(&'a str) -> &'a str,
    source_offset: usize,
) -> usize {
    let mut content_pos = 0usize;
    let mut line_start = 0usize;
    for line in source.split('\n') {
        let line_end = line_start + line.len();
        if source_offset <= line_end {
            let within = source_offset.saturating_sub(line_start);
            let stripped = strip(line);
            let prefix_len = line.len() - stripped.len();
            // 调用方可能传任意字节偏移（如长度一半），夹到字符边界上。
            let col = floor_char_boundary(stripped, within.saturating_sub(prefix_len));
            return content_pos + col;
        }
        let stripped = strip(line);
        content_pos += stripped.len() + 1;
        line_start = line_end + 1;
    }
    content_pos.saturating_sub(1)
}

fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn indented_code_content(source: &str) -> String {
    source
        .split('\n')
        .map(strip_indented)
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_indented(line: &str) -> &str {
    strip_indent_columns(line, 4)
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

fn strip_quote_prefix(line: &str) -> &str {
    let trimmed = line.trim_start_matches(' ');
    if let Some(rest) = trimmed.strip_prefix('>') {
        rest.strip_prefix(' ').unwrap_or(rest)
    } else {
        line
    }
}

fn blockquote_content(source: &str) -> String {
    source
        .split('\n')
        .map(strip_quote_prefix)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 每行引用前缀去掉末尾一个空格后的裸标记形式（`"> "` → `">"`）。
fn quote_bare_prefix(quote_prefix: &str) -> &str {
    &quote_prefix[..quote_prefix.len().saturating_sub(1)]
}

/// 单行去引用前缀：带完整前缀时返回剩余部分，裸标记行（如 `">"`）返回空串。
/// 置信构造之外的不合格行按原文返回（只在映射兜底时出现）。
pub(crate) fn quote_strip_line<'a>(line: &'a str, quote_prefix: &str) -> &'a str {
    if let Some(rest) = line.strip_prefix(quote_prefix) {
        return rest;
    }
    let bare = quote_bare_prefix(quote_prefix);
    if let Some(rest) = line.strip_prefix(bare)
        && rest.chars().all(|ch| ch == ' ')
    {
        return "";
    }
    line
}

/// 去掉整块源文本的每行引用前缀（引用子块的“内层源码”）。
pub fn dequote_source(source: &str, quote_prefix: &str) -> String {
    source
        .split('\n')
        .map(|line| quote_strip_line(line, quote_prefix))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 引用子块置信判定：每行都带同一引用前缀（`ws + "> "` × 层级），空内容行
/// 必须是裸标记行（不得带尾随空格），去引用后的内容解析为单块且类别在支持
/// 列表里。任一条件不满足返回 `None`（退回单块引用处理）。
fn parse_quote_kind(source: &str) -> Option<BlockKind> {
    let first = source.split('\n').next()?;
    let ws_len = first
        .char_indices()
        .find(|(_, ch)| !matches!(ch, ' ' | '\t'))
        .map(|(index, _)| index)
        .unwrap_or(first.len());
    let ws = &first[..ws_len];
    let rest = &first[ws_len..];
    // 首行能提供的最大层级：`>` 标记之间只允许恰好一个空格。
    let bytes = rest.as_bytes();
    let mut max_level = 0usize;
    let mut index = 0usize;
    while index < bytes.len() && bytes[index] == b'>' {
        max_level += 1;
        index += 1;
        if index + 1 < bytes.len() && bytes[index] == b' ' && bytes[index + 1] == b'>' {
            index += 1;
        } else {
            break;
        }
    }
    if max_level == 0 {
        return None;
    }
    for level in (1..=max_level).rev() {
        let quote_prefix = format!("{ws}{}", "> ".repeat(level));
        let bare = quote_bare_prefix(&quote_prefix);
        let mut ok = true;
        let mut lines = Vec::new();
        for line in source.split('\n') {
            if let Some(content) = line.strip_prefix(quote_prefix.as_str()) {
                if content.is_empty() && line != bare {
                    // `> `（带尾随空格的空引用行）：重建会丢尾随空格，不拆。
                    ok = false;
                    break;
                }
                lines.push(content);
            } else if line == bare {
                lines.push("");
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        let dequoted = lines.join("\n");
        let inner = if dequoted.is_empty() {
            BlockKind::Paragraph { indent: 0 }
        } else {
            let parsed = MarkdownText::parse(&dequoted);
            if parsed.blocks.len() != 1 || parsed.blocks[0].source != dequoted {
                continue;
            }
            let kind = parsed.blocks[0].kind.clone();
            // 段落/列表/标题/代码/公式/表格/分割线按结构拆开；引用内层、HTML、
            // 图片、Front Matter 等没有把握，退回单块引用。
            if matches!(
                kind,
                BlockKind::Paragraph { .. }
                    | BlockKind::ListItem { .. }
                    | BlockKind::Heading { .. }
                    | BlockKind::Code { .. }
                    | BlockKind::Math
                    | BlockKind::Table
                    | BlockKind::Rule
            ) {
                kind
            } else {
                continue;
            }
        };
        return Some(BlockKind::Quote {
            level,
            quote_prefix,
            inner: Box::new(inner),
        });
    }
    None
}

fn heading_parts(source: &str, level: u8) -> Editable {
    if let Some(last_nl) = source.rfind('\n') {
        let last = &source[last_nl + 1..];
        let trimmed = last.trim();
        let setext = !trimmed.is_empty()
            && ((trimmed.chars().all(|ch| ch == '=') && level == 1)
                || (trimmed.chars().all(|ch| ch == '-') && level == 2));
        if setext {
            return Editable {
                prefix: String::new(),
                content: source[..last_nl].to_string(),
                suffix: source[last_nl..].to_string(),
            };
        }
    }
    let line_end = source.find('\n').unwrap_or(source.len());
    let line = &source[..line_end];
    let bytes = line.as_bytes();
    let mut after_indent = 0usize;
    while after_indent < bytes.len() && matches!(bytes[after_indent], b' ' | b'\t') {
        after_indent += 1;
    }
    let mut hash_end = after_indent;
    while hash_end < bytes.len() && bytes[hash_end] == b'#' {
        hash_end += 1;
    }
    let mut content_start = hash_end;
    if content_start < bytes.len() && matches!(bytes[content_start], b' ' | b'\t') {
        content_start += 1;
    }
    while content_start < bytes.len() && matches!(bytes[content_start], b' ' | b'\t') {
        content_start += 1;
    }
    let mut content_end = line.len();
    while content_end > content_start && matches!(bytes[content_end - 1], b' ' | b'\t') {
        content_end -= 1;
    }
    if content_end > content_start && bytes[content_end - 1] == b'#' {
        let mut rest = content_end;
        while rest > content_start && bytes[rest - 1] == b'#' {
            rest -= 1;
        }
        if rest == content_start || matches!(bytes[rest - 1], b' ' | b'\t') {
            content_end = rest;
            while content_end > content_start && matches!(bytes[content_end - 1], b' ' | b'\t') {
                content_end -= 1;
            }
        }
    }
    Editable {
        prefix: source[..content_start].to_string(),
        content: source[content_start..content_end].to_string(),
        suffix: source[content_end..].to_string(),
    }
}

fn list_parts(source: &str) -> Editable {
    let first_end = source.find('\n').unwrap_or(source.len());
    let first = &source[..first_end];
    let bytes = first.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index < bytes.len()
        && matches!(bytes[index], b'-' | b'*' | b'+')
        && (index + 1 == bytes.len() || matches!(bytes[index + 1], b' ' | b'\t'))
    {
        index += 1;
    } else {
        let digits_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index > digits_start
            && index < bytes.len()
            && matches!(bytes[index], b'.' | b')')
            && (index + 1 == bytes.len() || matches!(bytes[index + 1], b' ' | b'\t'))
        {
            index += 1;
        }
    }
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index + 2 < bytes.len()
        && bytes[index] == b'['
        && bytes[index + 2] == b']'
        && matches!(bytes[index + 1], b' ' | b'x' | b'X')
    {
        index += 3;
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
            index += 1;
        }
    }
    Editable {
        prefix: source[..index].to_string(),
        content: source[index..].to_string(),
        suffix: String::new(),
    }
}

fn fenced_code_parts(source: &str) -> Editable {
    let Some(first_nl) = source.find('\n') else {
        return Editable {
            prefix: source.to_string(),
            content: String::new(),
            suffix: String::new(),
        };
    };
    let opening = &source[..first_nl];
    let opening_indent = opening.chars().take_while(|ch| *ch == ' ').count();
    let trimmed_opening = &opening[opening_indent..];
    let fence_char = trimmed_opening.chars().next().unwrap_or('`');
    let fence_len = trimmed_opening
        .chars()
        .take_while(|ch| *ch == fence_char)
        .count();
    let prefix_end = first_nl + 1;
    let last_line_start = source.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let closing = if last_line_start >= prefix_end && fence_len > 0 {
        let last = &source[last_line_start..];
        let last_trimmed = last.trim_start_matches(' ');
        let closing_len = last_trimmed
            .chars()
            .take_while(|ch| *ch == fence_char)
            .count();
        closing_len >= fence_len && last_trimmed[closing_len..].chars().all(char::is_whitespace)
    } else {
        false
    };
    if closing {
        if last_line_start <= prefix_end {
            Editable {
                prefix: source[..prefix_end].to_string(),
                content: String::new(),
                suffix: source[last_line_start..].to_string(),
            }
        } else {
            Editable {
                prefix: source[..prefix_end].to_string(),
                content: source[prefix_end..last_line_start - 1].to_string(),
                suffix: source[last_line_start - 1..].to_string(),
            }
        }
    } else {
        Editable {
            prefix: source[..prefix_end].to_string(),
            content: source[prefix_end..].to_string(),
            suffix: String::new(),
        }
    }
}

/// 公式块的拆分：多行形式（首行与末行都是 `$$`，编辑器只装中间的 TeX）与
/// 单行形式（`$$…$$`，前缀/后缀各为 `$$`）。`apply_edit` 的通用分支按
/// `prefix + content + suffix` 拼回，因此未修改时逐字节还原；修改后的规范
/// 形式由编辑管线（`canonical_math_source`）统一写出。
fn math_parts(source: &str) -> Editable {
    let lines: Vec<&str> = source.split('\n').collect();
    if lines.len() >= 2
        && lines[0].trim() == "$$"
        && lines[lines.len() - 1].trim() == "$$"
    {
        let prefix_len = lines[0].len() + 1;
        let suffix_start = source.len() - lines[lines.len() - 1].len();
        if suffix_start >= prefix_len {
            return Editable {
                prefix: source[..prefix_len].to_string(),
                content: source[prefix_len..suffix_start].to_string(),
                suffix: source[suffix_start..].to_string(),
            };
        }
    }
    if !source.contains('\n')
        && source.len() >= 4
        && source.starts_with("$$")
        && source.ends_with("$$")
    {
        return Editable {
            prefix: "$$".to_string(),
            content: source[2..source.len() - 2].to_string(),
            suffix: "$$".to_string(),
        };
    }
    // 兜底：Math 块一定来自合法的 DisplayMath，到这里按整块内容处理。
    Editable {
        prefix: String::new(),
        content: source.to_string(),
        suffix: String::new(),
    }
}

/// 公式块的 TeX 源码（去掉 `$$` 定界符与首尾空白）。
pub fn math_tex(source: &str) -> String {
    math_parts(source).content.trim().to_string()
}

/// 公式块编辑后的规范形式：`$$\n<tex>\n$$`；空 TeX 写成 `$$\n$$`
///（带空行的 `$$\n\n$$` 不会被解析成公式块）。
pub fn canonical_math_source(content: &str) -> String {
    let tex = content.trim_matches('\n');
    if tex.is_empty() {
        return "$$\n$$".to_string();
    }
    format!("$$\n{tex}\n$$")
}

/// 段落是否只含一个 DisplayMath（允许首尾纯空白文字）。
fn sole_display_math(events: &[(Event<'_>, Range<usize>)]) -> bool {
    if !matches!(
        events.first().map(|(event, _)| event),
        Some(Event::Start(Tag::Paragraph))
    ) {
        return false;
    }
    let mut math = false;
    for (event, _) in events.iter().skip(1) {
        match event {
            Event::End(TagEnd::Paragraph) => break,
            Event::DisplayMath(_) => {
                if math {
                    return false;
                }
                math = true;
            }
            Event::Text(text) if text.trim().is_empty() => {}
            Event::SoftBreak => {}
            _ => return false,
        }
    }
    math
}

impl BlockKind {
    /// 单块独立解析：同一种 `source` 在全文解析与独立解析下结果一致。
    pub fn parse(source: &str) -> BlockKind {        let indent = leading_indent_width(source);
        let events: Vec<(Event<'_>, Range<usize>)> =
            Parser::new_ext(source, options()).into_offset_iter().collect();
        let Some((first, _)) = events.first() else {
            return BlockKind::Paragraph { indent };
        };
        // 4 空格及以上的嵌套列表项在独立解析时会落成缩进代码块；
        // 去掉首行缩进再解析一次就能和全文解析的列表项语义对齐。
        if indent >= 4 && !matches!(first, Event::Start(Tag::List(_))) {
            let rest = source.trim_start_matches([' ', '\t']);
            if rest.len() < source.len() && !rest.starts_with('\n') {
                let rest_events: Vec<(Event<'_>, Range<usize>)> =
                    Parser::new_ext(rest, options()).into_offset_iter().collect();
                if let Some((Event::Start(Tag::List(number)), _)) = rest_events.first() {
                    return list_item_kind(&rest_events, *number, indent);
                }
            }
        }
        match first {
            Event::Start(Tag::Heading { level, .. }) => BlockKind::Heading {
                level: *level as u8,
            },
            Event::Start(Tag::CodeBlock(kind)) => match kind {
                CodeBlockKind::Fenced(info) => BlockKind::Code {
                    lang: info.split_whitespace().next().unwrap_or("").to_string(),
                    fenced: true,
                },
                CodeBlockKind::Indented => BlockKind::Code {
                    lang: String::new(),
                    fenced: false,
                },
            },
            Event::Start(Tag::Table(_)) => BlockKind::Table,
            Event::Start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle)) => BlockKind::FrontMatter,
            Event::Start(Tag::HtmlBlock) | Event::Start(Tag::MetadataBlock(_)) => BlockKind::Raw,
            Event::Start(Tag::BlockQuote(_)) => {
                parse_quote_kind(source).unwrap_or(BlockKind::Blockquote)
            }
            Event::Start(Tag::List(first_number)) => {
                list_item_kind(&events, *first_number, indent)
            }
            Event::Rule => BlockKind::Rule,
            Event::Start(Tag::Paragraph) => {
                if sole_display_math(&events) {
                    BlockKind::Math
                } else {
                    match sole_image(&events) {
                        Some((src, alt)) => BlockKind::Image { src, alt },
                        None => BlockKind::Paragraph { indent },
                    }
                }
            }
            _ => BlockKind::Paragraph { indent },
        }
    }
}

fn list_item_kind(
    events: &[(Event<'_>, Range<usize>)],
    first_number: Option<u64>,
    indent: usize,
) -> BlockKind {
    // 任务标记只可能出现在本项的直接段落里；遇到嵌套列表就停止扫描，
    // 避免把子项的勾选状态误记到父项上。
    let mut task = None;
    for (event, _) in events.iter().skip(1) {
        match event {
            Event::TaskListMarker(checked) => {
                task = Some(*checked);
                break;
            }
            Event::Start(Tag::List(_)) | Event::End(TagEnd::Item) => break,
            _ => {}
        }
    }
    BlockKind::ListItem {
        ordered: first_number.is_some(),
        number: first_number,
        indent,
        task,
    }
}

/// 首个非空白行之前的缩进列数（tab 按 4 列对齐）。
pub(crate) fn leading_indent_width(source: &str) -> usize {
    let line = source.lines().next().unwrap_or("");
    let mut cols = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

/// 段落是否只包含一张图片（外层允许包一层链接）。
fn sole_image(events: &[(Event<'_>, Range<usize>)]) -> Option<(String, String)> {
    if !matches!(
        events.first().map(|(event, _)| event),
        Some(Event::Start(Tag::Paragraph))
    ) {
        return None;
    }
    let mut index = 1usize;
    let mut image: Option<(String, String)> = None;
    let mut link_open = false;
    let mut link_seen = false;
    while index < events.len() {
        match &events[index].0 {
            Event::End(TagEnd::Paragraph) => break,
            Event::Start(Tag::Link { .. }) if image.is_none() && !link_seen => {
                link_open = true;
                link_seen = true;
                index += 1;
            }
            Event::End(TagEnd::Link) if link_open => {
                link_open = false;
                index += 1;
            }
            Event::Start(Tag::Image { dest_url, .. }) if image.is_none() => {
                let src = dest_url.to_string();
                index += 1;
                let mut alt = String::new();
                let mut depth = 1usize;
                while index < events.len() {
                    match &events[index].0 {
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::End(TagEnd::Image) => {
                            depth -= 1;
                            if depth == 0 {
                                index += 1;
                                break;
                            }
                        }
                        Event::Text(text) | Event::Code(text) => {
                            if depth == 1 {
                                alt.push_str(text);
                            }
                        }
                        Event::SoftBreak | Event::HardBreak => {
                            if depth == 1 {
                                alt.push(' ');
                            }
                        }
                        _ => {}
                    }
                    index += 1;
                }
                image = Some((src, alt));
            }
            Event::Text(text) if text.trim().is_empty() => index += 1,
            Event::SoftBreak | Event::HardBreak => index += 1,
            _ => return None,
        }
    }
    if link_open {
        return None;
    }
    image
}

/// 用全文事件收集叶子块范围，再按行对齐、排序并合并重叠。
fn aligned_leaf_spans(text: &str) -> Vec<(usize, usize)> {
    enum Frame {
        Other,
        Item {
            start: usize,
            max_end: Option<usize>,
        },
    }

    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
        match &event {
            Event::Start(
                Tag::Heading { .. }
                | Tag::Paragraph
                | Tag::CodeBlock(_)
                | Tag::Table(_)
                | Tag::HtmlBlock
                | Tag::MetadataBlock(_),
            ) => {
                spans.push((range.start, range.end));
                stack.push(Frame::Other);
            }
            Event::Start(Tag::BlockQuote(_) | Tag::List(_)) => {
                stack.push(Frame::Other);
            }
            Event::Start(Tag::Item) => {
                stack.push(Frame::Item {
                    start: range.start,
                    max_end: None,
                });
            }
            Event::End(tag_end) => match tag_end {
                TagEnd::Item => {
                    if let Some(Frame::Item { start, max_end }) = stack.pop()
                        && let Some(end) = max_end
                    {
                        spans.push((start, end));
                    }
                }
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::CodeBlock
                | TagEnd::List(_)
                | TagEnd::HtmlBlock
                | TagEnd::Table
                | TagEnd::TableHead
                | TagEnd::TableRow
                | TagEnd::TableCell
                | TagEnd::FootnoteDefinition
                | TagEnd::MetadataBlock(_) => {
                    stack.pop();
                }
                _ => {}
            },
            Event::Rule => spans.push((range.start, range.end)),
            _ => {
                // 紧列表项没有 Paragraph 事件：直接记录该项内的行内内容范围。
                if let Some(Frame::Item { max_end, .. }) = stack.last_mut() {
                    *max_end = Some(max_end.map_or(range.end, |end| end.max(range.end)));
                }
            }
        }
    }

    let mut aligned: Vec<(usize, usize)> = spans
        .into_iter()
        .filter(|(start, end)| end > start)
        .map(|(start, end)| {
            let line_start = line_start_of(text, start);
            let line_end = line_end_of(text, start, end);
            (line_start, line_end)
        })
        .filter(|(start, end)| end > start)
        .collect();
    aligned.sort_by_key(|(start, _)| *start);

    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(aligned.len());
    for (start, end) in aligned {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }
    merged
}

fn line_start_of(text: &str, pos: usize) -> usize {
    text[..pos.min(text.len())]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0)
}

/// 范围末字节所在行的行尾（不含换行符）；范围以换行结束时先退掉行尾换行。
fn line_end_of(text: &str, start: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut content_end = end.min(text.len());
    while content_end > start && bytes[content_end - 1] == b'\n' {
        content_end -= 1;
        if content_end > start && bytes[content_end - 1] == b'\r' {
            content_end -= 1;
        }
    }
    next_line_end(text, content_end)
}

fn next_line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find('\n')
        .map(|index| from + index)
        .unwrap_or(text.len())
}

/// 把两块之间的原始文本切成“空白 gap”与“非空白杂项块”（链接引用定义、空
/// 列表项等不产生叶子事件的语法），返回末尾留给下一块的空白。每个非空白行
/// 单独成为一块，保证链接引用定义等连续多行逐行可见。
fn split_gap(gap: &str, blocks: &mut Vec<Block>, next_id: &mut u64) -> String {
    let mut leftover = String::new();
    let mut line_start = 0usize;
    while line_start < gap.len() {
        let line_end_incl_nl = match gap[line_start..].find('\n') {
            Some(offset) => line_start + offset + 1,
            None => gap.len(),
        };
        let content_end = if gap.as_bytes()[line_end_incl_nl - 1] == b'\n' {
            line_end_incl_nl - 1
        } else {
            line_end_incl_nl
        };
        let line = &gap[line_start..content_end];
        if line.chars().any(|ch| !ch.is_whitespace()) {
            push_stray(blocks, next_id, std::mem::take(&mut leftover), line);
        } else {
            leftover.push_str(&gap[line_start..line_end_incl_nl]);
            line_start = line_end_incl_nl;
            continue;
        }
        // 行尾换行属于下一块之前的空白，不能随 source 一起吞掉。
        leftover.push_str(&gap[content_end..line_end_incl_nl]);
        line_start = line_end_incl_nl;
    }
    leftover
}

fn push_stray(blocks: &mut Vec<Block>, next_id: &mut u64, gap: String, source: &str) {
    let id = *next_id;
    *next_id += 1;
    blocks.push(Block {
        id,
        gap,
        source: source.to_string(),
        kind: BlockKind::parse(source),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> MarkdownText {
        let parsed = MarkdownText::parse(text);
        assert_eq!(parsed.to_text(), text, "roundtrip failed for {text:?}");
        parsed
    }

    fn kinds(parsed: &MarkdownText) -> Vec<BlockKind> {
        parsed.blocks.iter().map(|block| block.kind.clone()).collect()
    }

    fn heading(level: u8) -> BlockKind {
        BlockKind::Heading { level }
    }

    fn paragraph(indent: usize) -> BlockKind {
        BlockKind::Paragraph { indent }
    }

    fn item(ordered: bool, number: Option<u64>, indent: usize, task: Option<bool>) -> BlockKind {
        BlockKind::ListItem {
            ordered,
            number,
            indent,
            task,
        }
    }

    fn quote(level: usize) -> BlockKind {
        BlockKind::Quote {
            level,
            quote_prefix: "> ".repeat(level),
            inner: Box::new(BlockKind::Paragraph { indent: 0 }),
        }
    }

    fn quote_with(level: usize, inner: BlockKind) -> BlockKind {
        BlockKind::Quote {
            level,
            quote_prefix: "> ".repeat(level),
            inner: Box::new(inner),
        }
    }

    #[test]
    fn roundtrip_edge_inputs() {
        for text in [
            "",
            "   ",
            "\n\n\t \n",
            "纯文本没有结尾换行",
            "段落第一行\n段落第二行",
            "a\n\n\n\n",
            "\n\n开头空行\n",
        ] {
            parse(text);
        }
    }

    #[test]
    fn empty_document_has_no_blocks() {
        let parsed = parse("");
        assert!(parsed.blocks.is_empty());
        assert_eq!(parsed.trailing, "");
        let whitespace = parse(" \n\n\t");
        assert!(whitespace.blocks.is_empty());
        assert_eq!(whitespace.trailing, " \n\n\t");
    }

    #[test]
    fn single_heading() {
        let parsed = parse("# 标题\n");
        assert_eq!(kinds(&parsed), vec![heading(1)]);
        assert_eq!(parsed.blocks[0].source, "# 标题");
        assert_eq!(parsed.trailing, "\n");
    }

    #[test]
    fn heading_levels_and_closing_hashes() {
        for level in 1..=6u8 {
            let source = format!("{} 标题\n", "#".repeat(level as usize));
            let parsed = parse(&source);
            assert_eq!(kinds(&parsed), vec![heading(level)]);
        }
        let parsed = parse("## 标题 ##\n");
        assert_eq!(kinds(&parsed), vec![heading(2)]);
    }

    #[test]
    fn paragraph_with_blank_line() {
        let parsed = parse("第一段\n\n第二段\n");
        assert_eq!(kinds(&parsed), vec![paragraph(0), paragraph(0)]);
        assert_eq!(parsed.blocks[0].source, "第一段");
        assert_eq!(parsed.blocks[1].gap, "\n\n");
        assert_eq!(parsed.blocks[1].source, "第二段");
        assert_eq!(parsed.trailing, "\n");
    }

    #[test]
    fn adjacent_heading_and_paragraph() {
        let parsed = parse("# 标题\n段落\n");
        assert_eq!(kinds(&parsed), vec![heading(1), paragraph(0)]);
        assert_eq!(parsed.blocks[0].source, "# 标题");
        assert_eq!(parsed.blocks[1].gap, "\n");
        assert_eq!(parsed.blocks[1].source, "段落");
    }

    #[test]
    fn nested_unordered_list() {
        let parsed = parse("- 一\n  - 二\n    - 三\n- 四\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                item(false, None, 0, None),
                item(false, None, 2, None),
                item(false, None, 4, None),
                item(false, None, 0, None),
            ]
        );
        let sources: Vec<&str> = parsed.blocks.iter().map(|b| b.source.as_str()).collect();
        assert_eq!(sources, vec!["- 一", "  - 二", "    - 三", "- 四"]);
    }

    #[test]
    fn list_item_with_lazy_continuation() {
        let parsed = parse("- 第一行\n  续行\n- 第二项\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                item(false, None, 0, None),
                item(false, None, 0, None),
            ]
        );
        assert_eq!(parsed.blocks[0].source, "- 第一行\n  续行");
        assert_eq!(parsed.blocks[1].source, "- 第二项");
    }

    #[test]
    fn nested_list_with_lazy_continuation() {
        let parsed = parse("- 一\n  续行\n  - 二\n    - 三\n- 四\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                item(false, None, 0, None),
                item(false, None, 2, None),
                item(false, None, 4, None),
                item(false, None, 0, None),
            ]
        );
        assert_eq!(parsed.blocks[0].source, "- 一\n  续行");
        assert_eq!(parsed.blocks[1].source, "  - 二");
        assert_eq!(parsed.blocks[2].source, "    - 三");
        assert_eq!(parsed.blocks[3].source, "- 四");
    }

    #[test]
    fn ordered_list_starting_after_one() {
        let parsed = parse("3. 三\n4. 四\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                item(true, Some(3), 0, None),
                item(true, Some(4), 0, None),
            ]
        );
    }

    #[test]
    fn task_list() {
        let parsed = parse("- [x] 完成\n- [ ] 未完成\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                item(false, None, 0, Some(true)),
                item(false, None, 0, Some(false)),
            ]
        );
    }

    #[test]
    fn blockquote_with_blank_line_and_lazy_line() {
        let parsed = parse("> 第一行\n> 第二行\n>\n> 第三行\n懒续行\n");
        // 前两段与空引用行是有把握的引用子块；带惰性续行的段落退回单块引用。
        assert_eq!(
            kinds(&parsed),
            vec![
                quote(1),
                quote(1),
                BlockKind::Blockquote,
            ]
        );
        assert_eq!(parsed.blocks[0].source, "> 第一行\n> 第二行");
        assert_eq!(parsed.blocks[1].source, ">");
        assert_eq!(parsed.blocks[1].gap, "\n");
        assert_eq!(parsed.blocks[2].source, "> 第三行\n懒续行");
        assert_eq!(parsed.blocks[2].gap, "\n");
    }

    #[test]
    fn fenced_code_with_blank_lines() {
        let text = "```rust\nfn main() {\n\n    println!(\"hi\");\n}\n```\n";
        let parsed = parse(text);
        assert_eq!(
            kinds(&parsed),
            vec![BlockKind::Code {
                lang: "rust".into(),
                fenced: true,
            }]
        );
        assert_eq!(parsed.blocks.len(), 1);
        assert!(parsed.blocks[0].source.ends_with("```"));
    }

    #[test]
    fn fenced_code_without_language() {
        let parsed = parse("```\nplain\n```\n");
        assert_eq!(
            kinds(&parsed),
            vec![BlockKind::Code {
                lang: String::new(),
                fenced: true,
            }]
        );
    }

    #[test]
    fn fenced_code_unclosed() {
        let parsed = parse("```\n未闭合\n");
        assert_eq!(
            kinds(&parsed),
            vec![BlockKind::Code {
                lang: String::new(),
                fenced: true,
            }]
        );
        assert_eq!(parsed.blocks[0].source, "```\n未闭合");
    }

    #[test]
    fn indented_code() {
        let parsed = parse("    let a = 1;\n    let b = 2;\n");
        assert_eq!(
            kinds(&parsed),
            vec![BlockKind::Code {
                lang: String::new(),
                fenced: false,
            }]
        );
        assert_eq!(parsed.blocks[0].source, "    let a = 1;\n    let b = 2;");
    }

    #[test]
    fn table_and_alignment_row() {
        let text = "| 左 | 中 | 右 |\n| :-- | :-: | --: |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n";
        let parsed = parse(text);
        assert_eq!(kinds(&parsed), vec![BlockKind::Table]);
        assert_eq!(parsed.blocks.len(), 1);
    }

    #[test]
    fn rule_variants() {
        for text in ["---\n", "***\n", "___\n", "- - -\n", "  ***  \n"] {
            let parsed = parse(text);
            assert_eq!(kinds(&parsed), vec![BlockKind::Rule], "input {text:?}");
        }
    }

    #[test]
    fn setext_headings() {
        let parsed = parse("一级标题\n=====\n\n二级标题\n---\n");
        assert_eq!(kinds(&parsed), vec![heading(1), heading(2)]);
        assert_eq!(parsed.blocks[0].source, "一级标题\n=====");
        assert_eq!(parsed.blocks[1].source, "二级标题\n---");
    }

    #[test]
    fn html_block() {
        let parsed = parse("<div>\n  <p>hi</p>\n</div>\n");
        assert_eq!(kinds(&parsed), vec![BlockKind::Raw]);
        assert_eq!(parsed.blocks[0].source, "<div>\n  <p>hi</p>\n</div>");
    }

    #[test]
    fn link_reference_definition_becomes_visible_block() {
        let text = "正文\n\n[链接]: https://example.com\n[另一个]:https://example.org\n";
        let parsed = parse(text);
        assert_eq!(
            kinds(&parsed),
            vec![paragraph(0), paragraph(0), paragraph(0)]
        );
        assert_eq!(parsed.blocks[1].source, "[链接]: https://example.com");
        assert_eq!(parsed.blocks[2].source, "[另一个]:https://example.org");
        assert_eq!(parsed.blocks[1].gap, "\n\n");
        assert_eq!(parsed.blocks[2].gap, "\n");
    }

    #[test]
    fn standalone_link_reference_definition() {
        let parsed = parse("[id]: https://example.com\n");
        assert_eq!(parsed.blocks.len(), 1);
        assert_eq!(parsed.blocks[0].source, "[id]: https://example.com");
        assert_eq!(parsed.blocks[0].kind, paragraph(0));
        assert_eq!(parsed.trailing, "\n");
    }

    #[test]
    fn empty_list_item_is_still_visible() {
        let parsed = parse("-\n- 第二项\n");
        assert_eq!(
            kinds(&parsed),
            vec![item(false, None, 0, None), item(false, None, 0, None)]
        );
        assert_eq!(parsed.blocks[0].source, "-");
        assert_eq!(parsed.blocks[1].gap, "\n");
    }

    #[test]
    fn crlf_normalized_text() {
        let text = "line1\nline2\n\n- item\n```rust\nfn x() {}\n```\n";
        let parsed = parse(text);
        assert_eq!(
            kinds(&parsed),
            vec![
                paragraph(0),
                item(false, None, 0, None),
                BlockKind::Code {
                    lang: "rust".into(),
                    fenced: true,
                },
            ]
        );
    }

    #[test]
    fn chinese_and_emoji_mixed() {
        let text = "# 你好 🌏\n\n这是一段包含 **粗体** 与 `code` 的文本 😀。\n";
        let parsed = parse(text);
        assert_eq!(kinds(&parsed), vec![heading(1), paragraph(0)]);
        assert_eq!(parsed.blocks[0].source, "# 你好 🌏");
    }

    #[test]
    fn image_block_and_linked_image() {
        let parsed =
            parse("![替代文字](assets/a.png)\n\n[![logo](assets/logo.svg)](https://example.com)\n");
        assert_eq!(
            kinds(&parsed),
            vec![
                BlockKind::Image {
                    src: "assets/a.png".into(),
                    alt: "替代文字".into(),
                },
                BlockKind::Image {
                    src: "assets/logo.svg".into(),
                    alt: "logo".into(),
                },
            ]
        );
    }

    #[test]
    fn inline_image_in_paragraph_is_not_image_block() {
        let parsed = parse("前缀 ![alt](a.png) 后缀\n");
        assert_eq!(kinds(&parsed), vec![paragraph(0)]);
    }

    #[test]
    fn replace_source_keeps_id_and_reparses_kind() {
        let mut parsed = MarkdownText::parse("段落\n\n另一段\n");
        let id = parsed.blocks[0].id;
        parsed.replace_source(id, "# 变成标题".into());
        assert_eq!(parsed.blocks[0].id, id);
        assert_eq!(parsed.blocks[0].kind, heading(1));
        assert_eq!(parsed.to_text(), "# 变成标题\n\n另一段\n");
    }

    #[test]
    fn blocks_are_disjoint_and_cover_non_whitespace() {
        let text = "# 标题\n段落\n\n> 引用\n\n- 项一\n  - 项二\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n[ref]: https://x.test\n\n<div>html</div>\n";
        let parsed = parse(text);
        let mut previous_end = 0usize;
        for block in &parsed.blocks {
            assert!(block.source.chars().any(|ch| !ch.is_whitespace()));
            let start = previous_end + block.gap.len();
            let end = start + block.source.len();
            assert!(start >= previous_end);
            assert_eq!(&text[start..end], block.source);
            previous_end = end;
        }
        assert_eq!(previous_end + parsed.trailing.len(), text.len());
    }

    #[test]
    fn block_kind_parse_table() {
        assert_eq!(BlockKind::parse("# 标题"), heading(1));
        assert_eq!(BlockKind::parse("###### 标题"), heading(6));
        assert_eq!(BlockKind::parse("标题\n====="), heading(1));
        assert_eq!(BlockKind::parse("标题\n---"), heading(2));
        assert_eq!(BlockKind::parse("普通段落"), paragraph(0));
        assert_eq!(BlockKind::parse(&format!("{}缩进段落", "   ")), paragraph(3));
        assert_eq!(BlockKind::parse("- 项目"), item(false, None, 0, None));
        assert_eq!(BlockKind::parse("  * 嵌套"), item(false, None, 2, None));
        assert_eq!(
            BlockKind::parse("    - 三级嵌套"),
            item(false, None, 4, None)
        );
        assert_eq!(BlockKind::parse("12. 序号"), item(true, Some(12), 0, None));
        assert_eq!(
            BlockKind::parse("- [x] 完成"),
            item(false, None, 0, Some(true))
        );
        assert_eq!(
            BlockKind::parse("- [ ] 未完成"),
            item(false, None, 0, Some(false))
        );
        assert_eq!(BlockKind::parse("> 引用"), quote(1));
        assert_eq!(
            BlockKind::parse("> 第一行\n> 第二行"),
            quote(1)
        );
        assert_eq!(
            BlockKind::parse("> - 列表项"),
            quote_with(1, item(false, None, 0, None))
        );
        assert_eq!(
            BlockKind::parse("> # 标题"),
            quote_with(1, heading(1))
        );
        assert_eq!(
            BlockKind::parse("> > 内层"),
            quote_with(2, BlockKind::Paragraph { indent: 0 })
        );
        assert_eq!(
            BlockKind::parse("> ```rust\n> fn x() {}\n> ```"),
            quote_with(1, BlockKind::Code { lang: "rust".into(), fenced: true })
        );
        assert_eq!(BlockKind::parse(">"), quote(1));
        // 没把握的形态退回单块引用：惰性续行、`>>` 无空格标记、内容多块
        assert_eq!(BlockKind::parse("> 懒续行\n没有前缀"), BlockKind::Blockquote);
        assert_eq!(BlockKind::parse(">> 引用"), BlockKind::Blockquote);
        assert_eq!(BlockKind::parse("> "), BlockKind::Blockquote);
        assert_eq!(BlockKind::parse("  > 缩进引用"), BlockKind::Quote {
            level: 1,
            quote_prefix: "  > ".into(),
            inner: Box::new(BlockKind::Paragraph { indent: 0 }),
        });
        assert_eq!(
            BlockKind::parse("```rust\nfn main() {}\n```"),
            BlockKind::Code {
                lang: "rust".into(),
                fenced: true,
            }
        );
        assert_eq!(
            BlockKind::parse("```\n纯文本\n```"),
            BlockKind::Code {
                lang: String::new(),
                fenced: true,
            }
        );
        assert_eq!(
            BlockKind::parse("    indented\n    code"),
            BlockKind::Code {
                lang: String::new(),
                fenced: false,
            }
        );
        assert_eq!(
            BlockKind::parse("| a | b |\n|---|---|\n| 1 | 2 |"),
            BlockKind::Table
        );
        assert_eq!(
            BlockKind::parse("![图片说明](assets/a.png)"),
            BlockKind::Image {
                src: "assets/a.png".into(),
                alt: "图片说明".into(),
            }
        );
        assert_eq!(BlockKind::parse("---"), BlockKind::Rule);
        assert_eq!(BlockKind::parse("***"), BlockKind::Rule);
        assert_eq!(BlockKind::parse("___"), BlockKind::Rule);
        assert_eq!(BlockKind::parse("<div>\nhtml\n</div>"), BlockKind::Raw);
        assert_eq!(
            BlockKind::parse("[id]: https://example.com"),
            paragraph(0)
        );
        assert_eq!(BlockKind::parse(""), paragraph(0));
    }

    #[test]
    fn editable_parts_roundtrip_all_kinds() {
        let samples = [
            "# 标题",
            "## 标题 ##",
            "###  带空格  ",
            "一级标题\n=====",
            "二级标题\n---",
            "普通段落",
            "123. 有序项",
            "- 无序项",
            "* 星号项",
            "+ 加号项",
            "  - 嵌套项",
            "- [x] 已完成",
            "- [ ] 未完成",
            "- 第一行\n  续行",
            "> 引用",
            "> 第一行\n> 第二行",
            ">",
            "  > 引用",
            "  > 第一行\n  > 第二行",
            "    > 引用",            "```rust\nfn main() {}\n```",
            "```\nplain\n```",
            "```\n```",
            "```\n未闭合",
            "```\ncode\n",
            "    let a = 1;\n    let b = 2;",
            "| a | b |\n|---|---|\n| 1 | 2 |",
            "![alt](assets/a.png)",
            "<div>html</div>",
        ];
        for source in samples {
            let block = Block {
                id: 1,
                gap: String::new(),
                source: source.to_string(),
                kind: BlockKind::parse(source),
            };
            let parts = editable_parts(&block).expect("editable");
            let rebuilt = apply_edit(&block.kind, &parts);
            assert_eq!(rebuilt, source, "roundtrip failed for {source:?}");
        }
        let rule = Block {
            id: 1,
            gap: String::new(),
            source: "---".into(),
            kind: BlockKind::Rule,
        };
        assert!(editable_parts(&rule).is_none());
    }

    #[test]
    fn editable_parts_split_examples() {
        let block = |source: &str| Block {
            id: 1,
            gap: String::new(),
            source: source.to_string(),
            kind: BlockKind::parse(source),
        };
        let heading = editable_parts(&block("## 标题 ##")).unwrap();
        assert_eq!(heading.prefix, "## ");
        assert_eq!(heading.content, "标题");
        assert_eq!(heading.suffix, " ##");

        let setext = editable_parts(&block("二级\n---")).unwrap();
        assert_eq!(setext.prefix, "");
        assert_eq!(setext.content, "二级");
        assert_eq!(setext.suffix, "\n---");

        let item = editable_parts(&block("  - [ ] 任务\n  续行")).unwrap();
        assert_eq!(item.prefix, "  - [ ] ");
        assert_eq!(item.content, "任务\n  续行");

        let quote = editable_parts(&block("> 第一行\n> 第二行")).unwrap();
        assert_eq!(quote.content, "第一行\n第二行");

        let fenced = editable_parts(&block("```rust\nfn main() {}\n```")).unwrap();
        assert_eq!(fenced.prefix, "```rust\n");
        assert_eq!(fenced.content, "fn main() {}");
        assert_eq!(fenced.suffix, "\n```");
    }

    #[test]
    fn content_source_offsets_roundtrip_with_utf8() {
        for source in [
            "## 标题😀",
            "- [x] 你好 🌏\n  续行",
            "> 第一行中文\n> 😀第二行",
            "```rust\nlet s = \"你好\";\n```",
            "    let 变量 = 1;\n    第二行",
            "| 表 | 格 |\n|---|---|\n| 一 | 二 |",
            "![😀](a.png)",
        ] {
            let block = Block {
                id: 1,
                gap: String::new(),
                source: source.to_string(),
                kind: BlockKind::parse(source),
            };
            let parts = editable_parts(&block).unwrap();
            let content = &parts.content;
            for offset in [0usize, content.len()] {
                let src = content_to_source_offset(&block, offset);
                let back = source_to_content_offset(&block, src);
                assert_eq!(back, offset, "boundary failed for {source:?}");
            }
            for (idx, ch) in content.char_indices() {
                if !ch.is_ascii() {
                    let src = content_to_source_offset(&block, idx);
                    assert!(block.source.is_char_boundary(src), "{source:?} {idx}");
                    assert_eq!(source_to_content_offset(&block, src), idx);
                    let after = idx + ch.len_utf8();
                    let src_after = content_to_source_offset(&block, after);
                    assert_eq!(source_to_content_offset(&block, src_after), after);
                }
            }
        }
    }

    #[test]
    fn reparse_preserves_ids_for_unchanged_blocks() {
        let mut doc = parse("# 标题\n\n段落一\n\n- 项\n");
        let ids: Vec<u64> = doc.blocks.iter().map(|b| b.id).collect();
        let text = doc.to_text().replace("段落一", "段落二");
        doc.reparse(&text);
        // 同下标且 source 相同的块保留 id，改变的那块拿新 id
        assert_eq!(doc.blocks[0].id, ids[0]);
        assert_eq!(doc.blocks[0].source, "# 标题");
        assert_eq!(doc.blocks[1].source, "段落二");
        assert_ne!(doc.blocks[1].id, ids[1]);
        assert!(doc.blocks[1].id > ids.iter().copied().max().unwrap());
        assert_eq!(doc.blocks[2].source, "- 项");
        assert_eq!(doc.blocks[2].id, ids[2]);
        assert_eq!(doc.to_text(), text);

        let unchanged_ids: Vec<u64> = doc.blocks.iter().map(|b| b.id).collect();
        doc.reparse(&text);
        assert_eq!(doc.blocks.iter().map(|b| b.id).collect::<Vec<_>>(), unchanged_ids);

        // 拆分出新块时，末尾同下标同内容的块仍保留 id，新增块拿新 id。
        let mut split = parse("# 标题\n\n段落\n");
        let old_ids: Vec<u64> = split.blocks.iter().map(|b| b.id).collect();
        split.reparse(&split.to_text().replace("段落", "段落\n\n第二段"));
        assert_eq!(split.blocks[0].id, old_ids[0]);
        assert_eq!(split.blocks[1].id, old_ids[1]);
        assert_eq!(split.blocks[1].source, "段落");
        assert_eq!(split.blocks[2].source, "第二段");
        assert!(split.blocks[2].id > old_ids[1]);
    }

    #[test]
    fn block_span_locations() {
        let text = "前文\n\n# 标题\n\n- 项\n";
        let doc = parse(text);
        for block in &doc.blocks {
            let span = doc.block_span(block.id).unwrap();
            assert_eq!(&text[span], block.source);
        }
        assert!(doc.block_span(999_999).is_none());
    }

    #[test]
    fn insert_empty_paragraph_keeps_text_and_position() {
        for (text, offset) in [("", 0usize), ("前文", 6), ("a\n\nb\n", 3), ("a\n\n", 3)] {
            let mut doc = parse(text);
            let id = doc.insert_empty_paragraph_at(offset);
            assert_eq!(doc.to_text(), text);
            let span = doc.block_span(id).unwrap();
            assert_eq!(span, offset..offset);
            let block = doc.blocks.iter().find(|b| b.id == id).unwrap();
            assert!(matches!(block.kind, BlockKind::Paragraph { .. }));
            assert_eq!(block.source, "");
        }
    }

    #[test]
    fn same_source_kind_is_stable_between_full_and_standalone_parse() {
        let text = "# 标题\n\n普通段落\n\n- [x] 项目\n  - 嵌套\n\n> 引用\n\n```rust\nfn x() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n![alt](a.png)\n\n<div>x</div>\n\n[ref]: https://x.test\n";
        let parsed = MarkdownText::parse(text);
        for block in &parsed.blocks {
            assert_eq!(block.kind, BlockKind::parse(&block.source));
        }
    }

    // ---- 引用子块（结构化引用） ----

    fn quote_block(source: &str) -> Block {
        Block {
            id: 1,
            gap: String::new(),
            source: source.to_string(),
            kind: BlockKind::parse(source),
        }
    }

    /// 引用子块：拆分判定 + 可编辑拆分 roundtrip（重建与原字节一致）。
    #[test]
    fn quote_subblock_kinds_and_editable_roundtrip() {
        let cases = [
            "> 段落",
            "> 多行\n> 段落",
            ">",
            "> - 列表项",
            "> 3. 有序",
            "> 2) 括号序号",
            "> - [x] 任务",
            ">   - 嵌套列表",
            "> # 一级",
            "> ###### 六级",
            "> ## 标题 ##",
            "> > 嵌套引用",
            "> > > 三层",
            "> ```rust\n> fn x() {}\n> ```",
            "> ```\n> 纯代码\n> ```",
            "> ~~~\n> 波浪围栏\n> ~~~",
            ">     缩进代码",
            "> ---",
            "  > 缩进引用",
            "> # 引用里的标题\n> 正文",
        ];
        for source in cases {
            let kind = BlockKind::parse(source);
            assert!(
                matches!(
                    kind,
                    BlockKind::Quote { .. } | BlockKind::Blockquote | BlockKind::Rule
                ),
                "{source:?} -> {kind:?}"
            );
            let block = Block {
                id: 1,
                gap: String::new(),
                source: source.to_string(),
                kind,
            };
            // 可编辑的子块必须 roundtrip；Rule/表格内层不可编辑，跳过。
            let Some(parts) = editable_parts(&block) else {
                continue;
            };
            let rebuilt = apply_edit(&block.kind, &parts);
            assert_eq!(rebuilt, source, "quote roundtrip failed for {source:?}");
            // 内容偏移在任意字符边界上往返一致。
            for (idx, ch) in parts.content.char_indices() {
                let src = content_to_source_offset(&block, idx);
                assert!(block.source.is_char_boundary(src), "{source:?} {idx}");
                assert_eq!(source_to_content_offset(&block, src), idx, "{source:?} {idx}");
                let after = idx + ch.len_utf8();
                let src_after = content_to_source_offset(&block, after);
                assert_eq!(source_to_content_offset(&block, src_after), after);
            }
            let end = content_to_source_offset(&block, parts.content.len());
            assert_eq!(source_to_content_offset(&block, end), parts.content.len());
        }
    }

    /// 引用里的多段落被块模型拆成独立子块（空引用行自成一块）。
    #[test]
    fn quote_paragraphs_split_into_subblocks() {
        let parsed = parse("> 第一段\n>\n> 第二段\n");
        let sources: Vec<&str> = parsed.blocks.iter().map(|b| b.source.as_str()).collect();
        assert_eq!(sources, vec!["> 第一段", ">", "> 第二段"]);
        assert!(parsed.blocks.iter().all(|b| matches!(b.kind, BlockKind::Quote { level: 1, .. })));
        assert_eq!(parsed.blocks[1].gap, "\n");
        assert_eq!(parsed.blocks[2].gap, "\n");
    }

    /// 引用里的列表/标题/代码按内层结构拆分。
    #[test]
    fn quote_nested_structure_kinds() {
        let parsed = parse("> - 第一项\n> - 第二项\n> # 标题\n> 正文\n");
        let sources: Vec<&str> = parsed.blocks.iter().map(|b| b.source.as_str()).collect();
        assert_eq!(sources, vec!["> - 第一项", "> - 第二项", "> # 标题", "> 正文"]);
        assert_eq!(parsed.blocks[0].kind, quote_with(1, item(false, None, 0, None)));
        assert_eq!(parsed.blocks[1].kind, quote_with(1, item(false, None, 0, None)));
        assert_eq!(parsed.blocks[2].kind, quote_with(1, heading(1)));
        assert_eq!(parsed.blocks[3].kind, quote(1));
    }

    /// 引用子块编辑不丢字：每个可见位置插入后重建，除插入字符外其余字节与原文一致。
    #[test]
    fn quote_subblock_edit_keeps_other_bytes() {
        for source in [
            "> 段落文字",
            "> - 任务项",
            "> # 标题",
            "> ```rust\n> let a = 1;\n> ```",
            "> > 内层",
            "  > 缩进引用",
        ] {
            let block = quote_block(source);
            assert!(matches!(block.kind, BlockKind::Quote { .. }), "{source:?}");
            let parts = editable_parts(&block).expect("editable");
            // 内容在源码中的起点 = 引用前缀 + 内层前缀（首行）。
            let start = parts.prefix.len();
            assert_eq!(&source[..start], &parts.prefix, "{source:?}");
            for pos in 0..=parts.content.len() {
                if !parts.content.is_char_boundary(pos) {
                    continue;
                }
                for inserted in ["X", "星"] {
                    let mut content = parts.content.clone();
                    content.insert_str(pos, inserted);
                    let rebuilt = apply_edit(
                        &block.kind,
                        &Editable {
                            prefix: parts.prefix.clone(),
                            content,
                            suffix: parts.suffix.clone(),
                        },
                    );
                    // 期望 = 原文在“内容偏移映射到的源码位置”插入同一字符。
                    let src_pos = content_to_source_offset(&block, pos);
                    let mut expect = String::new();
                    expect.push_str(&source[..src_pos]);
                    expect.push_str(inserted);
                    expect.push_str(&source[src_pos..]);
                    assert_eq!(rebuilt, expect, "{source:?} 插入 {inserted:?} 于 {pos}");
                }
            }
        }
    }

    // ---- 公式块（$$…$$）----

    fn math() -> BlockKind {
        BlockKind::Math
    }

    /// Pandoc 规则钉住：价格 / 转义 / 代码 / 不闭合 / Front Matter 里的 $
    /// 都按普通文字（普通段落），只有合法的 `$$…$$` 独占段落是公式块。
    #[test]
    fn math_block_parse_judgments() {
        // 公式块：多行与单行
        assert_eq!(BlockKind::parse("$$\nx = y\n$$"), math());
        assert_eq!(BlockKind::parse("$$x = y$$"), math());
        assert_eq!(BlockKind::parse("$$\n$$"), math());
        // 价格不构成公式
        assert_eq!(BlockKind::parse("$5 and $10"), paragraph(0));
        assert_eq!(BlockKind::parse("US$5"), paragraph(0));
        assert_eq!(BlockKind::parse("$ 5"), paragraph(0));
        // 转义 \\$ 与代码里的 $
        assert_eq!(BlockKind::parse("\\$5"), paragraph(0));
        assert_eq!(BlockKind::parse("`$x$`"), paragraph(0));
        assert_eq!(
            BlockKind::parse("```\n$a$\n```"),
            BlockKind::Code {
                lang: String::new(),
                fenced: true
            }
        );
        // $$ 不闭合（空行隔断后不再是公式）
        assert_eq!(BlockKind::parse("$$\nx = y"), paragraph(0));
        // Front Matter 里的 $
        assert_eq!(BlockKind::parse("---\ntitle: $x$\n---"), BlockKind::FrontMatter);
        // 中文紧贴与 a$b$c（行内公式，整块仍是普通段落）
        assert_eq!(BlockKind::parse("中文$紧贴$公式"), paragraph(0));
        assert_eq!(BlockKind::parse("a$b$c"), paragraph(0));
        // setext 标题下的 ===（与 == 无关，仍是标题）
        assert_eq!(BlockKind::parse("标题\n==="), heading(1));
    }

    /// 公式块 roundtrip：editable_parts / apply_edit 未修改逐字节还原，
    /// 规范形式写出，引用里 / 列表项里的公式块往返无损。
    #[test]
    fn math_block_parts_and_canonical_form() {
        for source in ["$$\nx = y\n$$", "$$x$$", "$$\n$$"] {
            let block = Block {
                id: 1,
                gap: String::new(),
                source: source.to_string(),
                kind: BlockKind::parse(source),
            };
            assert_eq!(block.kind, math(), "{source:?}");
            let parts = editable_parts(&block).expect("math editable");
            assert_eq!(apply_edit(&block.kind, &parts), source, "{source:?}");
        }
        // 拆分：多行形式编辑器只装 TeX；单行形式前缀/后缀各为 $$。
        let parts = editable_parts(&Block {
            id: 1,
            gap: String::new(),
            source: "$$\n\\frac{1}{2}\n$$".into(),
            kind: math(),
        })
        .unwrap();
        // 多行形式：prefix 吃掉首行换行，suffix 是末行 `$$`，content 含
        // 中间的换行（math_tex 取 trim 后的 TeX）。
        assert_eq!(parts.prefix, "$$\n");
        assert_eq!(parts.content, "\\frac{1}{2}\n");
        assert_eq!(parts.suffix, "$$");
        let parts = editable_parts(&Block {
            id: 1,
            gap: String::new(),
            source: "$$x$$".into(),
            kind: math(),
        })
        .unwrap();
        assert_eq!((parts.prefix.as_str(), parts.content.as_str(), parts.suffix.as_str()), ("$$", "x", "$$"));
        // 规范形式（空 TeX 写成 `$$\n$$`，带空行的写法不会被解析成公式块）
        assert_eq!(canonical_math_source("x = y"), "$$\nx = y\n$$");
        assert_eq!(canonical_math_source(""), "$$\n$$");
        // 引用里的公式块
        let parsed = parse("> $$\n> x\n> $$\n");
        assert_eq!(parsed.blocks[0].kind, quote_with(1, math()));
        assert_eq!(parsed.to_text(), "> $$\n> x\n> $$\n");
        // 列表项里的公式块（无损）
        let parsed = parse("- $$\n  x\n  $$\n");
        assert!(matches!(parsed.blocks[0].kind, BlockKind::ListItem { .. }));
        assert_eq!(parsed.to_text(), "- $$\n  x\n  $$\n");
        // 偏移映射：内容偏移在任意字符边界上往返一致
        let block = Block {
            id: 1,
            gap: String::new(),
            source: "$$\n\\frac{a}{b}+1\n$$".into(),
            kind: math(),
        };
        let parts = editable_parts(&block).unwrap();
        for (idx, ch) in parts.content.char_indices() {
            let src = content_to_source_offset(&block, idx);
            assert!(block.source.is_char_boundary(src));
            assert_eq!(source_to_content_offset(&block, src), idx);
            let after = idx + ch.len_utf8();
            assert_eq!(source_to_content_offset(&block, content_to_source_offset(&block, after)), after);
        }
    }

    /// 引用子块的偏移映射与独立解析一致性已在语料测试覆盖；
    /// 这里钉住嵌套引用与缩进引用的层级记录。
    #[test]
    fn quote_levels_and_prefixes() {
        let block = quote_block("> > 内层");
        assert_eq!(block.kind.quote_levels(), 2);
        let (prefix, inner) = block.kind.quote_info().unwrap();
        assert_eq!(prefix, "> > ");
        assert_eq!(*inner, BlockKind::Paragraph { indent: 0 });

        let block = quote_block("  > > 深层");
        assert_eq!(block.kind.quote_levels(), 2);
        let (prefix, _) = block.kind.quote_info().unwrap();
        assert_eq!(prefix, "  > > ");

        let block = quote_block("段落");
        assert_eq!(block.kind.quote_levels(), 0);
    }
}

