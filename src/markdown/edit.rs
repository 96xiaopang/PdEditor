//! Markdown 文本级编辑事务（纯函数）。
//!
//! 所有结构操作都归结为：生成新的整篇文本 → `reparse`（稳定 id）→ 定位新光标。
//! 光标用 `(BlockId, 块内源文本字节偏移)` 表示；无法被解析器表示的空段落用
//! 零长度段落块补在对应全文偏移处。

use std::ops::Range;

use crate::markdown::model::{
    Block, BlockId, BlockKind, Editable, MarkdownText, apply_edit, content_to_source_offset,
    dequote_source, editable_parts, source_to_content_offset,
};

/// 光标：块 id 与块内源文本字节偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub block: BlockId,
    pub offset: usize,
}

/// 一次事务的输出：重解析后的文档与光标。
#[derive(Clone, Debug)]
pub struct EditOutcome {
    pub markdown: MarkdownText,
    pub cursor: Cursor,
}

impl EditOutcome {
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.markdown.to_text()
    }
}

fn splice(text: &str, range: Range<usize>, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len() - range.len() + replacement.len());
    out.push_str(&text[..range.start]);
    out.push_str(replacement);
    out.push_str(&text[range.end..]);
    out
}

fn reparse_from(old: &MarkdownText, text: &str) -> MarkdownText {
    let mut doc = old.clone();
    doc.reparse(text);
    doc
}

fn clamp_offset(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 在最前面补齐空行，保证空段落前后都至少隔一个空行（Markdown 段落/列表边界）。
fn normalize_empty_gaps(doc: &mut MarkdownText, id: BlockId) {
    let Some(index) = doc.block_index(id) else {
        return;
    };
    if index > 0 {
        let gap = &mut doc.blocks[index].gap;
        let newlines = gap.matches('\n').count();
        if newlines < 2 {
            gap.push_str(&"\n".repeat(2 - newlines));
        }
    }
    if index + 1 < doc.blocks.len() {
        let gap = &mut doc.blocks[index + 1].gap;
        let newlines = gap.matches('\n').count();
        if newlines < 2 {
            gap.push_str(&"\n".repeat(2 - newlines));
        }
    }
}

fn insert_empty(doc: &mut MarkdownText, offset: usize) -> BlockId {
    doc.insert_empty_paragraph_at(offset)
}

/// 在全文偏移处找按 `start <= offset <= end` 包含它的块。
fn locate_block(doc: &MarkdownText, offset: usize) -> Option<(usize, BlockId)> {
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

/// 完成事务：重解析后插入需要的空段落，定位光标，再规范空段落周围空行。
fn finish(
    mut doc: MarkdownText,
    cursor_full: usize,
    empty_offsets: &[usize],
) -> EditOutcome {
    let mut inserted: Vec<(usize, BlockId)> = Vec::new();
    for &offset in empty_offsets {
        let id = insert_empty(&mut doc, offset);
        inserted.push((offset, id));
    }
    let cursor = if let Some((_, id)) = inserted.iter().find(|(offset, _)| *offset == cursor_full) {
        Cursor {
            block: *id,
            offset: 0,
        }
    } else if let Some((_, id)) = locate_block(&doc, cursor_full) {
        let span = doc.block_span(id).expect("block span exists");
        Cursor {
            block: id,
            offset: cursor_full
                .saturating_sub(span.start)
                .min(span.len()),
        }
    } else {
        let id = insert_empty(&mut doc, cursor_full);
        inserted.push((cursor_full, id));
        Cursor { block: id, offset: 0 }
    };
    for (_, id) in inserted {
        normalize_empty_gaps(&mut doc, id);
    }
    EditOutcome {
        markdown: doc,
        cursor,
    }
}

/// 光标位于块首且 content 无内容时的“变成空段落”：删除源文本并在原位置留空段落。
fn replace_with_empty_paragraph(
    doc: &MarkdownText,
    index: usize,
    span: Range<usize>,
) -> EditOutcome {
    let text = doc.to_text();
    let new_text = splice(&text, span.clone(), "");
    let new_doc = reparse_from(doc, &new_text);
    let _ = index;
    finish(new_doc, span.start, &[span.start])
}

/// 把块改成普通段落时，前后至少留一个空行，避免被相邻块当成惰性续行。
fn convert_to_paragraph(
    doc: &MarkdownText,
    index: usize,
    span: Range<usize>,
    content: String,
) -> EditOutcome {
    if content.is_empty() {
        return replace_with_empty_paragraph(doc, index, span);
    }
    let text = doc.to_text();
    let before_missing = if index > 0 {
        2usize.saturating_sub(doc.blocks[index].gap.matches('\n').count())
    } else {
        0
    };
    let after_missing = if index + 1 < doc.blocks.len() {
        2usize.saturating_sub(doc.blocks[index + 1].gap.matches('\n').count())
    } else {
        0
    };
    let mut new_text =
        String::with_capacity(text.len() + before_missing + after_missing - span.len() + content.len());
    new_text.push_str(&text[..span.start]);
    for _ in 0..before_missing {
        new_text.push('\n');
    }
    new_text.push_str(&content);
    for _ in 0..after_missing {
        new_text.push('\n');
    }
    new_text.push_str(&text[span.end..]);
    let new_doc = reparse_from(doc, &new_text);
    finish(new_doc, span.start + before_missing, &[])
}

fn block_and_span<'a>(
    doc: &'a MarkdownText,
    block: BlockId,
) -> Option<(usize, &'a Block, Range<usize>)> {
    let index = doc.block_index(block)?;
    let block_ref = &doc.blocks[index];
    let span = doc.block_span(block)?;
    Some((index, block_ref, span))
}

/// 引用子块的组合事务：在去引用文本上执行内层结构操作，再把结果逐行
/// 加回引用前缀（空行补裸标记）。一次事务、一次重解析，字节无损。
fn quote_wrapped_op(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    op: impl FnOnce(&MarkdownText, BlockId, usize) -> Option<EditOutcome>,
) -> Option<EditOutcome> {
    let (_, block_ref, span) = block_and_span(doc, block)?;
    let BlockKind::Quote { quote_prefix, .. } = &block_ref.kind else {
        return None;
    };
    let dequoted = dequote_source(&block_ref.source, quote_prefix);
    let inner_doc = MarkdownText::parse(&dequoted);
    let inner_id = inner_doc.blocks.first()?.id;
    let content_off = source_to_content_offset(block_ref, cursor);
    let inner_src_off = content_to_source_offset(
        &inner_doc.blocks[0],
        content_off.min(inner_doc.blocks[0].source.len()),
    );
    let outcome = op(&inner_doc, inner_id, inner_src_off)?;
    let inner_text = outcome.markdown.to_text();
    let bare = &quote_prefix[..quote_prefix.len() - 1];
    let wrapped = inner_text
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                bare.to_string()
            } else {
                format!("{quote_prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let new_text = splice(&doc.to_text(), span.clone(), &wrapped);
    let new_doc = reparse_from(doc, &new_text);
    // 光标：内层全文偏移 → 逐行加前缀后的全文偏移。
    let inner_span = outcome.markdown.block_span(outcome.cursor.block)?;
    let inner_cursor_full = inner_span.start + outcome.cursor.offset.min(inner_span.len());
    let mut inner_pos = 0usize;
    let mut wrapped_pos = 0usize;
    let mut mapped = None;
    for (il, wl) in inner_text.split('\n').zip(wrapped.split('\n')) {
        let line_end = inner_pos + il.len();
        if inner_cursor_full <= line_end {
            mapped = Some((wrapped_pos + (inner_cursor_full - inner_pos)).min(wrapped.len()));
            break;
        }
        inner_pos = line_end + 1;
        wrapped_pos += wl.len() + 1;
    }
    let wrapped_cursor = mapped.unwrap_or(wrapped_pos.min(wrapped.len()));
    Some(finish(new_doc, span.start + wrapped_cursor, &[]))
}

/// 引用子块的内层是否支持 Enter 拆段（代码/表格等交给编辑器原生换行）。
fn quote_enterable(inner: &BlockKind) -> bool {
    matches!(
        inner,
        BlockKind::Paragraph { .. }
            | BlockKind::Heading { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Quote { .. }
            | BlockKind::Blockquote
    )
}

/// 只需整块替换、光标按新块内容偏移定位的通用事务。
fn replace_source_content_cursor(
    doc: &MarkdownText,
    index: usize,
    span: Range<usize>,
    new_source: String,
    new_content_offset: usize,
) -> EditOutcome {
    let text = doc.to_text();
    let new_text = splice(&text, span.clone(), &new_source);
    let mut new_doc = reparse_from(doc, &new_text);
    if new_source.is_empty() {
        let id = insert_empty(&mut new_doc, span.start);
        normalize_empty_gaps(&mut new_doc, id);
        return EditOutcome {
            markdown: new_doc,
            cursor: Cursor { block: id, offset: 0 },
        };
    }
    let temp = Block {
        id: 0,
        gap: String::new(),
        source: new_source.clone(),
        kind: BlockKind::parse(&new_source),
    };
    let source_off = content_to_source_offset(&temp, new_content_offset);
    let cursor_full = span.start + source_off;
    if let Some((_, id)) = locate_block(&new_doc, cursor_full) {
        let target_span = new_doc.block_span(id).expect("block span exists");
        EditOutcome {
            markdown: new_doc,
            cursor: Cursor {
                block: id,
                offset: cursor_full
                    .saturating_sub(target_span.start)
                    .min(target_span.len()),
            },
        }
    } else if let Some(block) = new_doc.blocks.get(index) {
        let block = block.clone();
        let off = clamp_offset(&block.source, source_off);
        EditOutcome {
            markdown: new_doc,
            cursor: Cursor {
                block: block.id,
                offset: off,
            },
        }
    } else {
        let id = insert_empty(&mut new_doc, cursor_full);
        normalize_empty_gaps(&mut new_doc, id);
        EditOutcome {
            markdown: new_doc,
            cursor: Cursor { block: id, offset: 0 },
        }
    }
}

/// Enter：块尾新块 / 中间拆分。代码、表格、图片、Raw 返回 None（交给编辑器原生换行）。
pub fn enter(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let parts = editable_parts(block_ref)?;
    let content = parts.content.clone();
    let content_off = source_to_content_offset(block_ref, cursor).min(content.len());
    let left = &content[..content_off];
    let right = &content[content_off..];
    let text = doc.to_text();

    match &block_ref.kind {
        BlockKind::Paragraph { .. } => {
            // 空段落里输入 `$$` 后按 Enter：创建公式块（光标进 TeX 区）。
            if left.trim_end() == "$$" && right.trim_start().is_empty() {
                let new_source = crate::markdown::model::canonical_math_source("");
                let new_text = splice(&text, span.clone(), &new_source);
                let new_doc = reparse_from(doc, &new_text);
                let temp = Block {
                    id: 0,
                    gap: String::new(),
                    source: new_source.clone(),
                    kind: BlockKind::parse(&new_source),
                };
                let content_off = editable_parts(&temp)
                    .map(|parts| parts.prefix.len())
                    .unwrap_or(0);
                let cursor_full = span.start + content_to_source_offset(&temp, content_off);
                return Some(finish(new_doc, cursor_full, &[]));
            }
            let new_source = format!("{left}\n\n{right}");
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            let cursor_full = span.start + left.len() + 2;
            let mut empties = Vec::new();
            if left.is_empty() {
                empties.push(span.start);
            }
            if right.is_empty() {
                empties.push(cursor_full);
            }
            Some(finish(new_doc, cursor_full, &empties))
        }
        BlockKind::Heading { .. } => {
            let left_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: parts.prefix.clone(),
                    content: left.to_string(),
                    suffix: parts.suffix.clone(),
                },
            );
            let new_source = format!("{left_source}\n{right}");
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            let cursor_full = span.start + left_source.len() + 1;
            let empties: Vec<usize> = if right.is_empty() {
                vec![cursor_full]
            } else {
                Vec::new()
            };
            Some(finish(new_doc, cursor_full, &empties))
        }
        BlockKind::ListItem { .. } => {
            if content.is_empty() {
                return Some(replace_with_empty_paragraph(doc, index, span));
            }
            let left_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: parts.prefix.clone(),
                    content: left.to_string(),
                    suffix: parts.suffix.clone(),
                },
            );
            let new_prefix = next_item_prefix(&parts, &block_ref.kind);
            let new_item_source = format!("{new_prefix}{right}");
            let new_source = format!("{left_source}\n{new_item_source}");
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            let cursor_full = span.start + left_source.len() + 1 + new_prefix.len();
            Some(finish(new_doc, cursor_full, &[]))
        }
        BlockKind::Blockquote => {
            let left_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: String::new(),
                    content: left.to_string(),
                    suffix: String::new(),
                },
            );
            let right_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: String::new(),
                    content: right.to_string(),
                    suffix: String::new(),
                },
            );
            let new_source = format!("{left_source}\n\n{right_source}");
            let temp_right = Block {
                id: 0,
                gap: String::new(),
                source: right_source.clone(),
                kind: BlockKind::Blockquote,
            };
            let right_start_off = content_to_source_offset(&temp_right, 0);
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            let cursor_full = span.start + left_source.len() + 2 + right_start_off;
            Some(finish(new_doc, cursor_full, &[]))
        }
        BlockKind::Quote { quote_prefix, inner, .. } if quote_enterable(inner) => {
            // 引用内拆段：新段落行带 `> `（段落之间用空引用行分隔）。
            let left_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: parts.prefix.clone(),
                    content: left.to_string(),
                    suffix: parts.suffix.clone(),
                },
            );
            let right_source = apply_edit(
                &block_ref.kind,
                &Editable {
                    prefix: parts.prefix.clone(),
                    content: right.to_string(),
                    suffix: String::new(),
                },
            );
            let bare = &quote_prefix[..quote_prefix.len() - 1];
            // 左侧为空时新空行就是左段；右侧为空时空引用行就是右段。
            let mut segments = vec![left_source.clone()];
            if !left.is_empty() {
                segments.push(bare.to_string());
            }
            if !right.is_empty() {
                segments.push(right_source.clone());
            }
            if left.is_empty() && right.is_empty() {
                segments.push(bare.to_string());
            }
            let new_source = segments.join("\n");
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            // 光标落在新段落行上：左侧为空时就在新空行行首，否则在下一行行首。
            let cursor_full = if left.is_empty() {
                span.start + left_source.len()
            } else {
                span.start + left_source.len() + 1
            };
            Some(finish(new_doc, cursor_full, &[]))
        }
        BlockKind::Math => {
            // 块尾 Enter：退出公式块到新的空段落；其余位置交给编辑器原生换行
            //（公式块内换行 = TeX 源码换行，不拆块）。
            if content_off == content.len() {
                insert_paragraph(doc, block, false)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn next_item_prefix(parts: &Editable, kind: &BlockKind) -> String {
    let BlockKind::ListItem {
        ordered,
        number,
        task,
        ..
    } = kind
    else {
        return parts.prefix.clone();
    };
    let prefix = &parts.prefix;
    let ws_len = prefix
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    let (ws, rest) = prefix.split_at(ws_len);
    if *ordered {
        let digits = rest.bytes().take_while(|byte| byte.is_ascii_digit()).count();
        let delim = rest
            .as_bytes()
            .get(digits)
            .copied()
            .filter(|byte| *byte == b')')
            .map(|byte| byte as char)
            .unwrap_or('.');
        let after_marker = &rest[digits.saturating_add(1)..];
        let spaces_len = after_marker
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        let sep = if spaces_len == 0 {
            " "
        } else {
            &after_marker[..spaces_len]
        };
        let number = number.unwrap_or(1) + 1;
        format!(
            "{ws}{number}{delim}{sep}{}",
            if task.is_some() { "[ ] " } else { "" }
        )
    } else {
        let marker = rest.chars().next().unwrap_or('-');
        let after = &rest[marker.len_utf8()..];
        let spaces_len = after
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        let sep = if spaces_len == 0 {
            " "
        } else {
            &after[..spaces_len]
        };
        format!(
            "{ws}{marker}{sep}{}",
            if task.is_some() { "[ ] " } else { "" }
        )
    }
}

/// Shift+Enter：块内插入硬换行（源码写成行尾两个空格 + 换行；列表项成为续行，
/// 引用逐行自动补 `> `）。
pub fn shift_enter(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (_, block_ref, span) = block_and_span(doc, block)?;
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    match &block_ref.kind {
        BlockKind::Paragraph { .. }
        | BlockKind::Heading { .. }
        | BlockKind::ListItem { .. }
        | BlockKind::Blockquote
        | BlockKind::Quote { .. } => {}
        _ => return None,
    }
    // Markdown 硬换行：行尾两个空格 + 换行（3 字节）。
    let new_content = format!(
        "{}  \n{}",
        &parts.content[..content_off],
        &parts.content[content_off..]
    );
    let new_source = apply_edit(
        &block_ref.kind,
        &Editable {
            prefix: parts.prefix.clone(),
            content: new_content,
            suffix: parts.suffix.clone(),
        },
    );
    let cursor_src = match &block_ref.kind {
        BlockKind::Heading { .. } => parts.prefix.len() + content_off + 3,
        _ => {
            let temp = Block {
                id: 0,
                gap: String::new(),
                source: new_source.clone(),
                kind: BlockKind::parse(&new_source),
            };
            content_to_source_offset(&temp, content_off + 3)
        }
    };
    match &block_ref.kind {
        BlockKind::Heading { .. } => {
            // 标题里换行会拆成标题 + 段落，走全文重解析定位新块。
            let text = doc.to_text();
            let new_text = splice(&text, span.clone(), &new_source);
            let new_doc = reparse_from(doc, &new_text);
            let cursor_full = span.start + cursor_src;
            Some(finish(new_doc, cursor_full, &[]))
        }
        _ => {
            // 行内换行不改变块结构；块末尾的换行在规范解析里会被并入 gap，
            // 这里直接改块源，保住“块内新行”。
            let mut out = doc.clone();
            out.replace_source(block, new_source);
            Some(EditOutcome {
                markdown: out,
                cursor: Cursor {
                    block,
                    offset: cursor_src,
                },
            })
        }
    }
}

/// Backspace：只在 content 开头处理；其余返回 None 交给编辑器原生删除。
pub fn backspace(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor);
    // 只有光标在 content 开头才处理；其余交给编辑器原生删除。
    if content_off != 0 {
        return None;
    }
    let text = doc.to_text();
    match &block_ref.kind {
        BlockKind::Heading { .. } => {
            if parts.content.is_empty() {
                return Some(replace_with_empty_paragraph(doc, index, span));
            }
            Some(convert_to_paragraph(doc, index, span, parts.content.clone()))
        }
        BlockKind::ListItem { indent, .. } => {
            if *indent > 0 {
                let step = indent_step(doc);
                let new_indent = indent.saturating_sub(step);
                let ws_len = parts
                    .prefix
                    .bytes()
                    .take_while(|byte| matches!(byte, b' ' | b'\t'))
                    .count();
                let rest = &parts.prefix[ws_len..];
                let new_prefix = format!("{}{rest}", " ".repeat(new_indent));
                let new_source = apply_edit(
                    &block_ref.kind,
                    &Editable {
                        prefix: new_prefix.clone(),
                        content: parts.content.clone(),
                        suffix: parts.suffix.clone(),
                    },
                );
                let new_text = splice(&text, span.clone(), &new_source);
                let new_doc = reparse_from(doc, &new_text);
                let cursor_full = span.start + new_prefix.len();
                Some(finish(new_doc, cursor_full, &[]))
            } else if parts.content.is_empty() {
                Some(replace_with_empty_paragraph(doc, index, span))
            } else {
                Some(convert_to_paragraph(doc, index, span, parts.content.clone()))
            }
        }
        BlockKind::Blockquote => {
            if parts.content.is_empty() {
                return Some(replace_with_empty_paragraph(doc, index, span));
            }
            Some(convert_to_paragraph(doc, index, span, parts.content.clone()))
        }
        BlockKind::Quote { quote_prefix, inner, .. }
            if matches!(&**inner, BlockKind::Code { .. }) =>
        {
            // 引用里的代码块：空块退回空段落，其余交给编辑器原生删除。
            if parts.content.trim().is_empty() {
                Some(replace_with_empty_paragraph(doc, index, span))
            } else {
                None
            }
        }
        BlockKind::Quote { quote_prefix, inner, .. } => {
            if parts.content.is_empty() {
                return Some(replace_with_empty_paragraph(doc, index, span));
            }
            match &**inner {
                // 引用里的列表项 → 引用段落（去掉列表标记，保留引用）。
                BlockKind::ListItem { .. } => {
                    let new_source = apply_edit(
                        &block_ref.kind,
                        &Editable {
                            prefix: quote_prefix.clone(),
                            content: parts.content.clone(),
                            suffix: String::new(),
                        },
                    );
                    Some(replace_source_content_cursor(
                        doc,
                        index,
                        span,
                        new_source,
                        0,
                    ))
                }
                // 引用里的段落/标题 → 普通段落（去掉引用前缀）。
                _ => Some(convert_to_paragraph(doc, index, span, parts.content.clone())),
            }
        }
        BlockKind::Paragraph { .. } => {
            let prev_index = index.checked_sub(1)?;
            let prev = &doc.blocks[prev_index];
            if !matches!(
                prev.kind,
                BlockKind::Paragraph { .. }
                    | BlockKind::Heading { .. }
                    | BlockKind::ListItem { .. }
                    | BlockKind::Blockquote
                    | BlockKind::Quote { .. }
                    | BlockKind::Code { .. }
            ) {
                return None;
            }
            let prev_parts = editable_parts(prev)?;
            let prev_span = doc.block_span(prev.id)?;
            let is_code = matches!(prev.kind, BlockKind::Code { .. });
            let merged_content = if is_code {
                format!("{}\n{}", prev_parts.content, parts.content)
            } else {
                format!("{}{}", prev_parts.content, parts.content)
            };
            let new_prev_source = apply_edit(
                &prev.kind,
                &Editable {
                    prefix: prev_parts.prefix.clone(),
                    content: merged_content,
                    suffix: prev_parts.suffix.clone(),
                },
            );
            let seam_content_off = if is_code {
                prev_parts.content.len() + 1
            } else {
                prev_parts.content.len()
            };
            let new_text = splice(&text, prev_span.start..span.end, &new_prev_source);
            let new_doc = reparse_from(doc, &new_text);
            if new_prev_source.is_empty() {
                let mut doc = new_doc;
                let id = insert_empty(&mut doc, prev_span.start);
                normalize_empty_gaps(&mut doc, id);
                return Some(EditOutcome {
                    markdown: doc,
                    cursor: Cursor { block: id, offset: 0 },
                });
            }
            let temp = Block {
                id: 0,
                gap: String::new(),
                source: new_prev_source.clone(),
                kind: BlockKind::parse(&new_prev_source),
            };
            let seam_src = content_to_source_offset(&temp, seam_content_off);
            let cursor_full = prev_span.start + seam_src;
            Some(finish(new_doc, cursor_full, &[]))
        }
        BlockKind::Code { fenced: true, .. } => {
            if parts.content.trim().is_empty() {
                Some(replace_with_empty_paragraph(doc, index, span))
            } else {
                None
            }
        }
        BlockKind::Math => {
            // 块首 Backspace：空公式块变回空段落；非空交给编辑器原生删除。
            if parts.content.trim().is_empty() {
                Some(replace_with_empty_paragraph(doc, index, span))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 文档里列表缩进的层级间隔：相邻不同缩进差的最小值，没有则退回 2。
pub fn indent_step(doc: &MarkdownText) -> usize {
    let mut indents: Vec<usize> = doc
        .blocks
        .iter()
        .filter_map(|block| match block.kind {
            BlockKind::ListItem { indent, .. } => Some(indent),
            _ => None,
        })
        .collect();
    indents.sort_unstable();
    indents.dedup();
    let mut prev = 0usize;
    let mut step: Option<usize> = None;
    for value in indents {
        if value > prev {
            let diff = value - prev;
            step = Some(step.map_or(diff, |current: usize| current.min(diff)));
            prev = value;
        }
    }
    step.unwrap_or(2).max(1)
}

/// Tab / Shift+Tab：列表项缩进 ± 一级；引用里的列表项对内层缩进后加回前缀。
pub fn indent(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    outdent: bool,
) -> Option<EditOutcome> {
    let (_, block_ref, span) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        return quote_wrapped_op(doc, block, cursor, |d, id, off| {
            indent(d, id, off, outdent)
        });
    }
    let BlockKind::ListItem { indent: current, .. } = &block_ref.kind else {
        return None;
    };
    let parts = editable_parts(block_ref)?;
    let step = indent_step(doc);
    let new_indent = if outdent {
        if *current == 0 {
            return None;
        }
        current.saturating_sub(step)
    } else {
        current + step
    };
    if new_indent == *current {
        return None;
    }
    let ws_len = parts
        .prefix
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    let rest = &parts.prefix[ws_len..];
    let new_prefix = format!("{}{rest}", " ".repeat(new_indent));
    let new_source = apply_edit(
        &block_ref.kind,
        &Editable {
            prefix: new_prefix.clone(),
            content: parts.content.clone(),
            suffix: parts.suffix.clone(),
        },
    );
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let cursor_src = new_prefix.len() + content_off;
    let text = doc.to_text();
    let new_text = splice(&text, span.clone(), &new_source);
    let new_doc = reparse_from(doc, &new_text);
    let cursor_full = span.start + cursor_src;
    Some(finish(new_doc, cursor_full, &[]))
}

/// ⌘1…⌘6 / ⌘0：把段落或标题改为指定级别标题 / 段落。
/// 引用子块：对内层执行同一操作后逐行加回引用前缀。
pub fn set_heading(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    level: Option<u8>,
) -> Option<EditOutcome> {
    let (_, block_ref, _) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        return quote_wrapped_op(doc, block, cursor, |d, id, off| {
            set_heading_plain(d, id, off, level)
        });
    }
    let (index, block_ref, span) = block_and_span(doc, block)?;
    if !matches!(
        block_ref.kind,
        BlockKind::Paragraph { .. } | BlockKind::Heading { .. }
    ) {
        return None;
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let indent = leading_whitespace(&parts.content);
    let body = &parts.content[indent.len()..];
    let new_source = match level {
        Some(level) => format!("{indent}{} {}", "#".repeat(level.clamp(1, 6) as usize), body),
        None => parts.content.clone(),
    };
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        content_off,
    ))
}

/// 段落/标题 → 指定级别标题 / 段落（不含引用包装）。
fn set_heading_plain(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    level: Option<u8>,
) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    if !matches!(
        block_ref.kind,
        BlockKind::Paragraph { .. } | BlockKind::Heading { .. }
    ) {
        return None;
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let indent = leading_whitespace(&parts.content);
    let body = &parts.content[indent.len()..];
    let new_source = match level {
        Some(level) => format!("{indent}{} {}", "#".repeat(level.clamp(1, 6) as usize), body),
        None => parts.content.clone(),
    };
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        content_off,
    ))
}

/// 点击列表项任务勾选框：在 `[ ]` / `[x]` 之间切换（引用里的任务项同样适用）。
pub fn toggle_task(doc: &MarkdownText, block: BlockId) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let BlockKind::ListItem { task: Some(checked), .. } = block_ref.kind.innermost_kind() else {
        return None;
    };
    let parts = editable_parts(block_ref)?;
    let prefix = &parts.prefix;
    let (pos, old_len, new_marker) = if let Some(pos) = prefix.find("[ ]") {
        (pos, 3, "[x]")
    } else if let Some(pos) = prefix.find("[x]") {
        (pos, 3, "[ ]")
    } else if let Some(pos) = prefix.find("[X]") {
        (pos, 3, "[ ]")
    } else {
        return None;
    };
    let _ = checked;
    let new_prefix = format!(
        "{}{}{}",
        &prefix[..pos],
        new_marker,
        &prefix[pos + old_len..]
    );
    let new_source = apply_edit(
        &block_ref.kind,
        &Editable {
            prefix: new_prefix,
            content: parts.content.clone(),
            suffix: parts.suffix.clone(),
        },
    );
    let text = doc.to_text();
    let new_text = splice(&text, span, &new_source);
    let new_doc = reparse_from(doc, &new_text);
    let cursor = new_doc
        .blocks
        .get(index)
        .map(|block| Cursor {
            block: block.id,
            offset: 0,
        })
        .unwrap_or(Cursor { block, offset: 0 });
    Some(EditOutcome {
        markdown: new_doc,
        cursor,
    })
}


// ---- 段落菜单：块级结构事务（全部作用于活动块，一次撤销事务） ----

/// 标题 / 引用 / 列表互转适用的"段落类"块：段落、标题、列表项、引用、引用子块。
fn prose_like(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph { .. }
            | BlockKind::Heading { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Blockquote
            | BlockKind::Quote { .. }
    )
}

/// 旧块内容到新块内容的偏移映射：对内容原文字符串做公共前后缀吸附
/// （与 markdown_view::map_plain_offset 相同策略；列表/引用/代码互换时内容
/// 原样复制或仅加前缀，映射后光标保持在同一文字附近）。
fn remap_content_cursor(old_content: &str, new_content: &str, old_content_off: usize) -> usize {
    let from = old_content;
    let to = new_content;
    let offset = old_content_off.min(from.len());
    let from_b = from.as_bytes();
    let to_b = to.as_bytes();
    let max = from.len().min(to.len());
    let mut prefix = 0usize;
    while prefix < max && from_b[prefix] == to_b[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!from.is_char_boundary(prefix) || !to.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = max - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix
        && from_b[from.len() - 1 - suffix] == to_b[to.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!from.is_char_boundary(from.len() - suffix) || !to.is_char_boundary(to.len() - suffix))
    {
        suffix -= 1;
    }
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

/// 提升（promote）/ 降低（demote）标题级别：段落 → 六级 → … → 一级；
/// 六级降低为段落；一级提升保持不变。引用子块按最内层类别判断。光标保持同一可见文字位置。
pub fn shift_heading(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    promote: bool,
) -> Option<EditOutcome> {
    let (_, block_ref, _) = block_and_span(doc, block)?;
    let target = match block_ref.kind.innermost_kind() {
        BlockKind::Paragraph { .. } if promote => Some(Some(6)),
        BlockKind::Heading { level } => {
            if promote {
                (*level > 1).then(|| Some(level - 1))
            } else {
                (*level < 6).then(|| Some(level + 1)).or(Some(None))
            }
        }
        _ => None,
    }?;
    set_heading(doc, block, cursor, target)
}

/// 引用切换：段落类块每行加 `> ` 前缀；引用块/引用子块去掉前缀（子块只去
/// 一层，嵌套引用变为浅一层）。光标保持可见位置。
pub fn toggle_quote(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        // 引用子块：去掉一层引用标记（⌥⌘Q = 取消引用；嵌套引用变为浅一层）。
        let parts = editable_parts(block_ref)?;
        let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
        let new_source = block_ref
            .source
            .split('\n')
            .map(|line| {
                let ws_len = line.len() - line.trim_start_matches([' ', '\t']).len();
                let (ws, rest) = line.split_at(ws_len);
                if let Some(after) = rest.strip_prefix('>') {
                    let after = after.strip_prefix(' ').unwrap_or(after);
                    format!("{ws}{after}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let temp = Block {
            id: 0,
            gap: String::new(),
            source: new_source.clone(),
            kind: BlockKind::parse(&new_source),
        };
        let new_content = editable_parts(&temp)?.content;
        let new_content_off = remap_content_cursor(&parts.content, &new_content, content_off);
        return Some(replace_source_content_cursor(
            doc,
            index,
            span,
            new_source,
            new_content_off,
        ));
    }
    if !prose_like(&block_ref.kind) {
        return None;
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let old_content = parts.content.clone();
    let new_source = if matches!(block_ref.kind, BlockKind::Blockquote) {
        old_content.clone()
    } else {
        let indent = leading_whitespace(&block_ref.source);
        block_ref
            .source
            .split('\n')
            .map(|line| {
                let line = line.strip_prefix(indent).unwrap_or(line);
                if line.is_empty() {
                    format!("{indent}>")
                } else {
                    format!("{indent}> {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let temp = Block {
        id: 0,
        gap: String::new(),
        source: new_source.clone(),
        kind: BlockKind::parse(&new_source),
    };
    let new_content = editable_parts(&temp)?.content;
    let new_content_off = remap_content_cursor(&old_content, &new_content, content_off);
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        new_content_off,
    ))
}

/// 块首行的前导空白：列表项内的段落做结构转换时保留缩进，
/// 避免转换后的块逃出列表项层级。
fn leading_whitespace(source: &str) -> &str {
    let first = source.split('\n').next().unwrap_or("");
    let mut end = 0usize;
    for (offset, ch) in first.char_indices() {
        if matches!(ch, ' ' | '\t') {
            end = offset + ch.len_utf8();
        } else {
            break;
        }
    }
    &first[..end]
}

/// 列表项首行标记字符（`-` / `*` / `+`）。
fn marker_char(block: &Block) -> Option<char> {
    let first = block.source.split('\n').next().unwrap_or("");
    let trimmed = first.trim_start_matches([' ', '\t']);
    trimmed.chars().next().filter(|ch| matches!(ch, '-' | '*' | '+'))
}

/// 上方最近的有序列表项序号（用于有序列表接续编号）。
fn prev_ordered_number(doc: &MarkdownText, index: usize) -> u64 {
    (0..index)
        .rev()
        .find_map(|i| match &doc.blocks[i].kind {
            BlockKind::ListItem {
                ordered: true,
                number,
                ..
            } => Some(number.unwrap_or(1)),
            _ => None,
        })
        .map(|number| number + 1)
        .unwrap_or(1)
}

/// 上方最近的无序列表项标记（沿用文档已有的无序符号）。
fn prev_bullet_marker(doc: &MarkdownText, index: usize) -> char {
    (0..index)
        .rev()
        .find_map(|i| {
            let block = &doc.blocks[i];
            matches!(block.kind, BlockKind::ListItem { ordered: false, .. })
                .then(|| marker_char(block))
        })
        .flatten()
        .unwrap_or('-')
}

/// 列表切换（段落菜单 有序/无序/任务列表）：
/// 段落类块 → 对应列表项；同类型列表项 → 段落；其它列表类型 → 转换类型。
/// 光标保持可见位置；列表项内的行内格式保持不变。
pub fn toggle_list(
    doc: &MarkdownText,
    block: BlockId,
    cursor: usize,
    ordered: bool,
    task: bool,
) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        // 引用子块：对内层做列表互转后逐行加回引用前缀。
        return quote_wrapped_op(doc, block, cursor, |d, id, off| {
            toggle_list(d, id, off, ordered, task)
        });
    }
    if !prose_like(&block_ref.kind) {
        return None;
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let old_content = parts.content.clone();
    let indent = match &block_ref.kind {
        BlockKind::ListItem { indent, .. } => " ".repeat(*indent),
        _ => leading_whitespace(&block_ref.source).to_string(),
    };
    let same_kind = match &block_ref.kind {
        BlockKind::ListItem {
            ordered: current_ordered,
            task: current_task,
            ..
        } => *current_ordered == ordered && current_task.is_some() == task,
        _ => false,
    };
    let new_source = if same_kind {
        // 同类型列表项 → 变回段落。
        old_content.clone()
    } else if task {
        format!("{indent}- [ ] {old_content}")
    } else if ordered {
        let number = match &block_ref.kind {
            BlockKind::ListItem { ordered: true, number, .. } => number.unwrap_or(1),
            _ => prev_ordered_number(doc, index),
        };
        format!("{indent}{number}. {old_content}")
    } else {
        let marker = if matches!(
            block_ref.kind,
            BlockKind::ListItem {
                ordered: false,
                task: None,
                ..
            }
        ) {
            marker_char(block_ref).unwrap_or('-')
        } else {
            prev_bullet_marker(doc, index)
        };
        format!("{indent}{marker} {old_content}")
    };
    let temp = Block {
        id: 0,
        gap: String::new(),
        source: new_source.clone(),
        kind: BlockKind::parse(&new_source),
    };
    let new_content = editable_parts(&temp)?.content;
    let new_content_off = remap_content_cursor(&old_content, &new_content, content_off);
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        new_content_off,
    ))
}

/// 任务状态：切换 / 标记为已完成 / 标记为未完成（引用里的任务项同样适用）。
pub fn set_task_state(
    doc: &MarkdownText,
    block: BlockId,
    done: Option<bool>,
) -> Option<EditOutcome> {
    let (_, block_ref, _) = block_and_span(doc, block)?;
    let BlockKind::ListItem { task: Some(checked), .. } = block_ref.kind.innermost_kind() else {
        return None;
    };
    match done {
        Some(target) if target == *checked => return None,
        Some(_) | None => {}
    }
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let parts = editable_parts(block_ref)?;
    let prefix = &parts.prefix;
    let new_marker = match done {
        Some(true) => "[x]",
        Some(false) => "[ ]",
        None => {
            if *checked {
                "[ ]"
            } else {
                "[x]"
            }
        }
    };
    let pos = prefix
        .find("[ ]")
        .or_else(|| prefix.find("[x]"))
        .or_else(|| prefix.find("[X]"))?;
    let new_prefix = format!("{}{}{}", &prefix[..pos], new_marker, &prefix[pos + 3..]);
    let new_source = apply_edit(
        &block_ref.kind,
        &Editable {
            prefix: new_prefix,
            content: parts.content.clone(),
            suffix: parts.suffix.clone(),
        },
    );
    let text = doc.to_text();
    let new_text = splice(&text, span, &new_source);
    let new_doc = reparse_from(doc, &new_text);
    let cursor = new_doc
        .blocks
        .get(index)
        .map(|block| Cursor {
            block: block.id,
            offset: 0,
        })
        .unwrap_or(Cursor { block, offset: 0 });
    Some(EditOutcome {
        markdown: new_doc,
        cursor,
    })
}

/// 代码块切换：段落类块 → 围栏代码块（语言留空，内容 = 块的行内源码原文）；
/// 围栏/缩进代码块 → 段落。引用子块对内层操作后加回引用前缀。光标保持可见位置。
pub fn toggle_code_block(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let is_any_code = matches!(block_ref.kind, BlockKind::Code { .. });
    if !is_any_code && !prose_like(&block_ref.kind) {
        return None;
    }
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        return quote_wrapped_op(doc, block, cursor, |d, id, off| {
            toggle_code_block(d, id, off)
        });
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let old_content = parts.content.clone();
    let new_source = if is_any_code {
        old_content.clone()
    } else {
        let indent = leading_whitespace(&block_ref.source);
        let indented_content = old_content
            .split('\n')
            .map(|line| {
                let line = line.strip_prefix(indent).unwrap_or(line);
                format!("{indent}{line}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("{indent}```\n{indented_content}\n{indent}```")
    };
    if !is_any_code && blocks_beside_source(&new_source) {
        return None;
    }
    let temp = Block {
        id: 0,
        gap: String::new(),
        source: new_source.clone(),
        kind: BlockKind::parse(&new_source),
    };
    let new_content = editable_parts(&temp)?.content;
    let new_content_off = remap_content_cursor(&old_content, &new_content, content_off);
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        new_content_off,
    ))
}

/// 段落 ↔ 公式块（`$$…$$`）：段落整体转公式块（规范形式 `$$\n<tex>\n$$`），
/// 公式块退回段落。引用子块在去引用文本上执行后再加回引用前缀。
pub fn toggle_math_block(doc: &MarkdownText, block: BlockId, cursor: usize) -> Option<EditOutcome> {
    let (_, block_ref, _) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        return quote_wrapped_op(doc, block, cursor, |d, id, off| {
            toggle_math_block(d, id, off)
        });
    }
    let (index, block_ref, span) = block_and_span(doc, block)?;
    let is_math = matches!(block_ref.kind, BlockKind::Math);
    if !is_math && !prose_like(&block_ref.kind) {
        return None;
    }
    let parts = editable_parts(block_ref)?;
    let content_off = source_to_content_offset(block_ref, cursor).min(parts.content.len());
    let old_content = parts.content.clone();
    let new_source = if is_math {
        old_content.trim().to_string()
    } else {
        let tex = old_content.trim().to_string();
        if tex.is_empty() {
            return None;
        }
        crate::markdown::model::canonical_math_source(&tex)
    };
    let temp = Block {
        id: 0,
        gap: String::new(),
        source: new_source.clone(),
        kind: BlockKind::parse(&new_source),
    };
    let new_content = editable_parts(&temp)?.content;
    let new_content_off = remap_content_cursor(&old_content, &new_content, content_off);
    Some(replace_source_content_cursor(
        doc,
        index,
        span,
        new_source,
        new_content_off,
    ))
}

/// 单块源码是否会被解析成多个块（新段落内容含空行等），代码块切换时拒绝。
fn blocks_beside_source(source: &str) -> bool {
    let parsed = MarkdownText::parse(source);
    parsed.blocks.len() != 1
        || parsed.blocks.first().map(|block| block.source.as_str()) != Some(source)
}

/// 在活动块上方（above）/ 下方插入空段落，光标进入新段落。
/// 引用子块：在引用组内插入空引用行，不跳出引用。
pub fn insert_paragraph(doc: &MarkdownText, block: BlockId, above: bool) -> Option<EditOutcome> {
    let (_, block_ref, span) = block_and_span(doc, block)?;
    if let BlockKind::Quote { quote_prefix, .. } = &block_ref.kind {
        let bare = &quote_prefix[..quote_prefix.len() - 1];
        let text = doc.to_text();
        let new_text = if above {
            format!("{}{}\n{}", &text[..span.start], bare, &text[span.start..])
        } else {
            format!("{}\n{}{}", &text[..span.end], bare, &text[span.end..])
        };
        let new_doc = reparse_from(doc, &new_text);
        let cursor_full = if above {
            span.start
        } else {
            span.end + 1 + bare.len()
        };
        return Some(finish(new_doc, cursor_full, &[]));
    }
    let offset = if above { span.start } else { span.end };
    let new_doc = reparse_from(doc, &doc.to_text());
    Some(finish(new_doc, offset, &[offset]))
}

/// 在当前块之后插入水平分割线，光标移到分割线后面的块（没有则补一个空段落）。
/// 引用子块：分割线插在引用内（`> ---`）。
pub fn insert_rule(doc: &MarkdownText, block: BlockId) -> Option<EditOutcome> {
    let (_, block_ref, _) = block_and_span(doc, block)?;
    if matches!(block_ref.kind, BlockKind::Quote { .. }) {
        return quote_wrapped_op(doc, block, 0, |d, id, _off| insert_rule(d, id));
    }
    let (_, _, span) = block_and_span(doc, block)?;
    let text = doc.to_text();
    let head = &text[..span.end];
    let tail = &text[span.end..];
    // 前后各至少留一个空行；已有空行则不重复添加。
    let sep_before = if head.is_empty() || head.ends_with("\n\n") {
        ""
    } else {
        "\n\n"
    };
    let tail_newlines = tail.len() - tail.trim_start_matches('\n').len();
    let sep_after = if tail_newlines >= 2 {
        String::new()
    } else {
        "\n".repeat(2 - tail_newlines)
    };
    let mut new_text = String::with_capacity(text.len() + 8);
    new_text.push_str(head);
    new_text.push_str(sep_before);
    new_text.push_str("---");
    new_text.push_str(&sep_after);
    new_text.push_str(tail);
    let new_doc = reparse_from(doc, &new_text);
    // 光标跳过分割线后的空行，落在后面的块上（没有则补一个空段落）。
    let mut cursor_full = span.end + sep_before.len() + 3 + sep_after.len();
    let bytes = new_text.as_bytes();
    while cursor_full < new_text.len() && bytes[cursor_full] == b'\n' {
        cursor_full += 1;
    }
    Some(finish(new_doc, cursor_full, &[]))
}

/// YAML Front Matter：文档开头没有时插入 `---\ntitle: \n---`，
/// 光标落在 `title:` 行尾；已有则返回 None（调用方把光标移进去）。
pub fn insert_front_matter(doc: &MarkdownText) -> Option<EditOutcome> {
    if doc
        .blocks
        .iter()
        .any(|block| matches!(block.kind, BlockKind::FrontMatter))
    {
        return None;
    }
    let text = doc.to_text();
    let prefix = "---\ntitle: \n---\n\n";
    let new_doc = reparse_from(doc, &format!("{prefix}{text}"));
    let front = new_doc
        .blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::FrontMatter))?;
    Some(EditOutcome {
        cursor: Cursor {
            block: front.id,
            offset: "---\ntitle: ".len(),
        },
        markdown: new_doc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::model::MarkdownText;

    fn parse(text: &str) -> MarkdownText {
        let doc = MarkdownText::parse(text);
        assert_eq!(doc.to_text(), text);
        doc
    }

    fn id_at(doc: &MarkdownText, index: usize) -> BlockId {
        doc.blocks[index].id
    }

    fn src_cursor(doc: &MarkdownText, index: usize, content_offset: usize) -> usize {
        content_to_source_offset(&doc.blocks[index], content_offset)
    }

    fn content_cursor(doc: &MarkdownText, cursor: Cursor) -> usize {
        let index = doc.block_index(cursor.block).expect("cursor block exists");
        source_to_content_offset(&doc.blocks[index], cursor.offset)
    }

    fn floor_boundary(text: &str, mut offset: usize) -> usize {
        offset = offset.min(text.len());
        while offset > 0 && !text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn cursor_index(doc: &MarkdownText, cursor: Cursor) -> usize {
        doc.block_index(cursor.block).expect("cursor block exists")
    }

    #[test]
    fn enter_paragraph_tail_middle_start_and_empty() {
        // 块尾（中文 + emoji）
        let doc = parse("你好😀");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "你好😀".len())).unwrap();
        assert_eq!(out.text(), "你好😀\n\n");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[0].source, "你好😀");
        assert_eq!(out.markdown.blocks[1].source, "");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 块中（emoji 之后）
        let doc = parse("前面😀后面");
        let id = id_at(&doc, 0);
        let offset = "前面😀".len();
        let out = enter(&doc, id, src_cursor(&doc, 0, offset)).unwrap();
        assert_eq!(out.text(), "前面😀\n\n后面");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[1].source, "后面");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 块首
        let doc = parse("文字🌏");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, 0)).unwrap();
        assert_eq!(out.text(), "\n\n文字🌏");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[0].source, "");
        assert_eq!(out.markdown.blocks[1].source, "文字🌏");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 空段落（合成的零长度段落）
        let mut doc = parse("");
        let id = doc.insert_empty_paragraph_at(0);
        assert_eq!(doc.to_text(), "");
        let out = enter(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "\n\n");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks.iter().filter(|b| b.source.is_empty()).count(), 2);
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);
    }

    #[test]
    fn enter_heading_end_middle_start() {
        // ATX 块尾
        let doc = parse("## 标题");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "标题".len())).unwrap();
        assert_eq!(out.text(), "## 标题\n\n");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[0].kind, BlockKind::Heading { level: 2 });
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::Paragraph { .. }));
        assert_eq!(out.markdown.blocks[1].source, "");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 块中
        let doc = parse("# 标题😀内容");
        let id = id_at(&doc, 0);
        let offset = "标题😀".len();
        let out = enter(&doc, id, src_cursor(&doc, 0, offset)).unwrap();
        assert_eq!(out.text(), "# 标题😀\n内容");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[0].source, "# 标题😀");
        assert_eq!(out.markdown.blocks[1].source, "内容");
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::Paragraph { .. }));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // Setext 标题拆成新段落
        let doc = parse("标题\n---");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, 3)).unwrap();
        assert_eq!(out.text(), "标\n---\n题");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Heading { level: 2 }));
        assert_eq!(out.markdown.blocks[1].source, "题");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);
    }

    #[test]
    fn enter_list_items_unordered_ordered_task_and_empty() {
        // 无序块尾
        let doc = parse("- 第一项");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "第一项".len())).unwrap();
        assert_eq!(out.text(), "- 第一项\n- ");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::ListItem { ordered: false, .. }));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 无序块中
        let doc = parse("- 前半😀后半");
        let id = id_at(&doc, 0);
        let off = "前半😀".len();
        let out = enter(&doc, id, src_cursor(&doc, 0, off)).unwrap();
        assert_eq!(out.text(), "- 前半😀\n- 后半");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(out.markdown.blocks[0].source, "- 前半😀");
        assert_eq!(out.markdown.blocks[1].source, "- 后半");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 有序（序号 +1，保留分隔符）与缩进
        let doc = parse("  3) 项三");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "项三".len())).unwrap();
        assert_eq!(out.text(), "  3) 项三\n  4) ");
        assert!(matches!(
            out.markdown.blocks[1].kind,
            BlockKind::ListItem { ordered: true, number: Some(4), indent: 2, .. }
        ));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 任务列表：新项为未勾选
        let doc = parse("- [x] 完成");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "完成".len())).unwrap();
        assert_eq!(out.text(), "- [x] 完成\n- [ ] ");
        assert!(matches!(
            out.markdown.blocks[1].kind,
            BlockKind::ListItem { task: Some(false), .. }
        ));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 空列表项 Enter = 退出列表成空段落
        let doc = parse("- 前项\n-\n- 后项");
        let id = id_at(&doc, 1);
        let out = enter(&doc, id, 0).unwrap();
        assert_eq!(out.markdown.blocks.len(), 3);
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::Paragraph { .. }));
        assert_eq!(out.markdown.blocks[1].source, "");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);
        // 空段落前后都留出空行，确保输入后是独立段落
        assert!(out.text().contains("- 前项\n\n"));
        assert!(out.text().ends_with("\n\n- 后项"));
    }

    #[test]
    fn enter_blockquote_end_middle_and_empty() {
        // 块尾：新段落行带 `> `（引用内拆段，段落之间是空引用行）
        let doc = parse("> 引用");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, src_cursor(&doc, 0, "引用".len())).unwrap();
        assert_eq!(out.text(), "> 引用\n>");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::Quote { level: 1, .. }));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 块中：拆成两个引用段落，中间是空引用行
        let doc = parse("> 第一行😀第二行");
        let id = id_at(&doc, 0);
        let off = "第一行😀".len();
        let out = enter(&doc, id, src_cursor(&doc, 0, off)).unwrap();
        assert_eq!(out.text(), "> 第一行😀\n>\n> 第二行");
        assert_eq!(out.markdown.blocks.len(), 3);
        assert_eq!(out.markdown.blocks[1].source, ">");
        assert_eq!(out.markdown.blocks[2].source, "> 第二行");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 空引用行 Enter = 新的空引用段落
        let doc = parse(">");
        let id = id_at(&doc, 0);
        let out = enter(&doc, id, 0).unwrap();
        assert_eq!(out.text(), ">\n>");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert_eq!(cursor_index(&out.markdown, out.cursor), 0);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);
    }

    #[test]
    fn enter_code_table_image_raw_returns_none() {
        for text in [
            "```rust\nfn main() {}\n```",
            "    indented",
            "| a | b |\n|---|---|\n| 1 | 2 |",
            "![alt](a.png)",
            "<div>x</div>",
            "---",
        ] {
            let doc = parse(text);
            let id = id_at(&doc, 0);
            assert!(enter(&doc, id, 0).is_none(), "{text:?}");
            assert!(shift_enter(&doc, id, 0).is_none(), "{text:?}");
        }
    }

    #[test]
    fn shift_enter_paragraph_list_quote_and_heading() {
        // 段落中间：软换行，光标在下一行行首
        let doc = parse("第一行😀第二行");
        let id = id_at(&doc, 0);
        let off = "第一行😀".len();
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, off)).unwrap();
        assert_eq!(out.text(), "第一行😀  \n第二行");
        assert_eq!(out.cursor.block, id);
        assert_eq!(content_cursor(&out.markdown, out.cursor), off + 3);

        // 段落块尾：保住块内换行
        let doc = parse("段落尾部");
        let id = id_at(&doc, 0);
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, "段落尾部".len())).unwrap();
        assert_eq!(out.text(), "段落尾部  \n");
        assert_eq!(content_cursor(&out.markdown, out.cursor), "段落尾部  \n".len());

        // 列表项：成为续行
        let doc = parse("- 第一行");
        let id = id_at(&doc, 0);
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, "第一行".len())).unwrap();
        assert_eq!(out.text(), "- 第一行  \n");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::ListItem { .. }));
        assert_eq!(out.markdown.blocks[0].source, "- 第一行  \n");

        let doc = parse("- 第一行😀第二行");
        let id = id_at(&doc, 0);
        let off = "第一行😀".len();
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, off)).unwrap();
        assert_eq!(out.text(), "- 第一行😀  \n第二行");
        assert_eq!(out.markdown.blocks.len(), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), off + 3);

        // 标题中间：换行拆成标题 + 段落
        let doc = parse("## 标题😀尾");
        let id = id_at(&doc, 0);
        let off = "标题😀".len();
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, off)).unwrap();
        assert_eq!(out.text(), "## 标题😀  \n尾");
        assert_eq!(out.markdown.blocks.len(), 2);
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Heading { level: 2 }));
        assert_eq!(out.markdown.blocks[1].source, "尾");
        assert_eq!(cursor_index(&out.markdown, out.cursor), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 引用：写回时每行补 > 
        let doc = parse("> 第一行第二行");
        let id = id_at(&doc, 0);
        let out = shift_enter(&doc, id, src_cursor(&doc, 0, "第一行".len())).unwrap();
        assert_eq!(out.text(), "> 第一行  \n> 第二行");
        assert_eq!(out.markdown.blocks.len(), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), "第一行  \n".len());
    }

    #[test]
    fn backspace_heading_and_list_and_quote() {
        // 标题开头退化成段落
        let doc = parse("## 标题😀");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, src_cursor(&doc, 0, 0)).unwrap();
        assert_eq!(out.text(), "标题😀");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));
        assert_eq!(cursor_index(&out.markdown, out.cursor), 0);
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 列表项：缩进先退一级
        let doc = parse("- 一级\n  - 二级\n    - 三级");
        let id = id_at(&doc, 2);
        let out = backspace(&doc, id, src_cursor(&doc, 2, 0)).unwrap();
        assert_eq!(out.text(), "- 一级\n  - 二级\n  - 三级");
        assert!(matches!(
            out.markdown.blocks[2].kind,
            BlockKind::ListItem { indent: 2, .. }
        ));
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 继续退到顶级仍为列表项；顶级再 Backspace 变段落
        let id2 = id_at(&out.markdown, 2);
        let out2 = backspace(&out.markdown, id2, src_cursor(&out.markdown, 2, 0)).unwrap();
        assert_eq!(out2.text(), "- 一级\n  - 二级\n- 三级");
        let id3 = id_at(&out2.markdown, 2);
        let out3 = backspace(&out2.markdown, id3, src_cursor(&out2.markdown, 2, 0)).unwrap();
        assert_eq!(out3.text(), "- 一级\n  - 二级\n\n三级");
        assert!(matches!(out3.markdown.blocks[2].kind, BlockKind::Paragraph { .. }));
        assert_eq!(content_cursor(&out3.markdown, out3.cursor), 0);

        // 引用开头变段落
        let doc = parse("> 引用😀");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, src_cursor(&doc, 0, 0)).unwrap();
        assert_eq!(out.text(), "引用😀");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));

        // 非 content 开头不处理
        let doc = parse("## 标题");
        let id = id_at(&doc, 0);
        assert!(backspace(&doc, id, src_cursor(&doc, 0, 3)).is_none());
    }

    #[test]
    fn backspace_paragraph_merge_and_code_newline() {
        // 与上一段落合并：内容接在末尾，光标在接缝
        let doc = parse("上一段😀\n\n本段文字");
        let id = id_at(&doc, 1);
        let out = backspace(&doc, id, src_cursor(&doc, 1, 0)).unwrap();
        assert_eq!(out.text(), "上一段😀本段文字");
        assert_eq!(out.markdown.blocks.len(), 1);
        assert_eq!(content_cursor(&out.markdown, out.cursor), "上一段😀".len());

        // 上一块是代码：作为新行合并
        let doc = parse("```rust\nlet a = 1;\n```\n\n第二行😀");
        let id = id_at(&doc, 1);
        let out = backspace(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "```rust\nlet a = 1;\n第二行😀\n```");
        assert_eq!(out.markdown.blocks.len(), 1);
        assert_eq!(
            content_cursor(&out.markdown, out.cursor),
            "let a = 1;\n".len()
        );

        // 上一块是列表项
        let doc = parse("- 项一\n\n段落");
        let id = id_at(&doc, 1);
        let out = backspace(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "- 项一段落");
        assert_eq!(content_cursor(&out.markdown, out.cursor), "项一".len());

        // 上一块是不可合并的表格/图片/分割线：不动
        for prev in [
            "| a |\n|---|\n| 1 |",
            "![alt](a.png)",
            "---",
            "<div>raw</div>",
        ] {
            let text = format!("{prev}\n\n段落");
            let doc = parse(&text);
            let id = id_at(&doc, 1);
            assert!(backspace(&doc, id, 0).is_none(), "{prev:?}");
        }

        // 空围栏代码块 Backspace → 空段落
        let doc = parse("```rust\n```");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "");
        assert_eq!(out.markdown.blocks.len(), 1);
        assert!(out.markdown.blocks[0].source.is_empty());
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // 非空代码块不处理
        let doc = parse("```rust\nlet x = 1;\n```");
        let id = id_at(&doc, 0);
        assert!(backspace(&doc, id, 0).is_none());
    }

    #[test]
    fn tab_indent_and_outdent_with_existing_step() {
        let doc = parse("- 一\n  - 二");
        let id = id_at(&doc, 1);
        // Tab 再缩进一级（沿用 2 空格间隔）
        let out = indent(&doc, id, src_cursor(&doc, 1, 0), false).unwrap();
        assert_eq!(out.text(), "- 一\n    - 二");
        assert!(matches!(out.markdown.blocks[1].kind, BlockKind::ListItem { indent: 4, .. }));
        assert_eq!(content_cursor(&out.markdown, out.cursor), 0);

        // Shift+Tab 退一级（文档已有层级间隔 2）
        let doc_flat = parse("- 一\n  - 二\n  - 三");
        let id2 = id_at(&doc_flat, 1);
        let out2 = indent(&doc_flat, id2, src_cursor(&doc_flat, 1, 0), true).unwrap();
        assert_eq!(out2.text(), "- 一\n- 二\n  - 三");
        assert_eq!(content_cursor(&out2.markdown, out2.cursor), 0);

        // 顶级 Shift+Tab 不处理；非列表不处理
        let top = id_at(&out2.markdown, 0);
        assert!(indent(&out2.markdown, top, 0, true).is_none());
        let para = parse("普通段落");
        assert!(indent(&para, id_at(&para, 0), 0, false).is_none());
        let code = parse("```\nlet a = 1;\n```");
        assert!(indent(&code, id_at(&code, 0), 0, false).is_none());
    }

    #[test]
    fn heading_shortcuts_and_cursor_in_utf8() {
        let doc = parse("普通段落😀后");
        let id = id_at(&doc, 0);
        let off = "普通段落😀".len();
        let out = set_heading(&doc, id, src_cursor(&doc, 0, off), Some(2)).unwrap();
        assert_eq!(out.text(), "## 普通段落😀后");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Heading { level: 2 }));
        assert_eq!(content_cursor(&out.markdown, out.cursor), off);

        let id = id_at(&out.markdown, 0);
        let out2 = set_heading(&out.markdown, id, out.cursor.offset, Some(6)).unwrap();
        assert_eq!(out2.text(), "###### 普通段落😀后");
        let id = id_at(&out2.markdown, 0);
        let out3 = set_heading(&out2.markdown, id, out2.cursor.offset, None).unwrap();
        assert_eq!(out3.text(), "普通段落😀后");
        assert!(matches!(out3.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));
        assert_eq!(content_cursor(&out3.markdown, out3.cursor), off);

        // 列表项不参与标题快捷
        let list = parse("- 项");
        assert!(set_heading(&list, id_at(&list, 0), 0, Some(1)).is_none());
    }


    #[test]
    fn shift_heading_promote_demote_boundaries() {
        // 段落提升 → 六级；六级提升 → 五级；一级提升不变（None）
        let doc = parse("普通段落");
        let id = id_at(&doc, 0);
        let out = shift_heading(&doc, id, 0, true).unwrap();
        assert_eq!(out.text(), "###### 普通段落");
        // 六级提升 → 五级
        let id = id_at(&out.markdown, 0);
        let up = shift_heading(&out.markdown, id, 0, true).unwrap();
        assert_eq!(up.text(), "##### 普通段落");

        let doc = parse("# 一级标题");
        let id = id_at(&doc, 0);
        assert!(shift_heading(&doc, id, 0, true).is_none(), "一级提升应无操作");
        let out = shift_heading(&doc, id, 0, false).unwrap();
        assert_eq!(out.text(), "## 一级标题");
        let id = id_at(&out.markdown, 0);
        let out2 = shift_heading(&out.markdown, id, 0, false).unwrap();
        assert_eq!(out2.text(), "### 一级标题");
        let id = id_at(&out2.markdown, 0);
        let out3 = shift_heading(&out2.markdown, id, 0, false).unwrap();
        assert_eq!(out3.text(), "#### 一级标题");
        let id = id_at(&out3.markdown, 0);
        let out4 = shift_heading(&out3.markdown, id, 0, false).unwrap();
        assert_eq!(out4.text(), "##### 一级标题");
        let id = id_at(&out4.markdown, 0);
        let out5 = shift_heading(&out4.markdown, id, 0, false).unwrap();
        assert_eq!(out5.text(), "###### 一级标题");
        let id = id_at(&out5.markdown, 0);
        let out6 = shift_heading(&out5.markdown, id, 0, false).unwrap();
        assert_eq!(out6.text(), "一级标题");
        assert!(matches!(out6.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));
        // 非段落类块不处理
        let code = parse("```rust\nlet x = 1;\n```");
        assert!(shift_heading(&code, id_at(&code, 0), 0, true).is_none());
    }

    #[test]
    fn toggle_quote_adds_and_removes_prefix() {
        let doc = parse("第一行\n第二行");
        let id = id_at(&doc, 0);
        let out = toggle_quote(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "> 第一行\n> 第二行");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Quote { level: 1, .. }));
        let id2 = id_at(&out.markdown, 0);
        let out2 = toggle_quote(&out.markdown, id2, 0).unwrap();
        assert_eq!(out2.text(), "第一行\n第二行");
        assert!(matches!(out2.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));

        // 标题加引用；光标保持在标题内容里的可见位置
        let doc = parse("## 标题😀尾");
        let id = id_at(&doc, 0);
        let off = "## ".len() + "标题😀".len();
        let out = toggle_quote(&doc, id, off).unwrap();
        assert_eq!(out.text(), "> ## 标题😀尾");
        let cursor_content = {
            let block = &out.markdown.blocks[0];
            source_to_content_offset(block, out.cursor.offset)
        };
        // 引用子块的偏移按“编辑器内容坐标”（去引用且去标题标记）计。
        assert_eq!(cursor_content, "标题😀".len(), "光标应在标题内容中同一可见位置");
        // 代码块/表格不处理
        let table = parse("| a |\n|---|\n| 1 |");
        assert!(toggle_quote(&table, id_at(&table, 0), 0).is_none());
    }

    #[test]
    fn toggle_list_paragraph_to_all_three_types_and_back() {
        // 段落 → 无序（文档里沿用上一个无序标记）
        let doc = parse("* 已有项\n\n新段落");
        let id = id_at(&doc, 1);
        let out = toggle_list(&doc, id, 0, false, false).unwrap();
        assert_eq!(out.text(), "* 已有项\n\n* 新段落");
        // 无序 → 段落
        let id = id_at(&out.markdown, 1);
        let back = toggle_list(&out.markdown, id, 0, false, false).unwrap();
        assert_eq!(back.text(), "* 已有项\n\n新段落");

        // 段落 → 有序：接上一个有序项
        let doc = parse("2. 上一项\n\n新段落");
        let id = id_at(&doc, 1);
        let out = toggle_list(&doc, id, 0, true, false).unwrap();
        assert_eq!(out.text(), "2. 上一项\n\n3. 新段落");
        // 有序 → 段落
        let id = id_at(&out.markdown, 1);
        let back = toggle_list(&out.markdown, id, 0, true, false).unwrap();
        assert_eq!(back.text(), "2. 上一项\n\n新段落");

        // 段落 → 任务
        let doc = parse("新任务");
        let id = id_at(&doc, 0);
        let out = toggle_list(&doc, id, 0, false, true).unwrap();
        assert_eq!(out.text(), "- [ ] 新任务");
        // 任务 → 段落
        let id = id_at(&out.markdown, 0);
        let back = toggle_list(&out.markdown, id, 0, false, true).unwrap();
        assert_eq!(back.text(), "新任务");

        // 无序 → 有序：转换类型
        let doc = parse("- 项目");
        let id = id_at(&doc, 0);
        let out = toggle_list(&doc, id, 0, true, false).unwrap();
        assert_eq!(out.text(), "1. 项目");
        // 有序 → 任务：转换类型
        let id = id_at(&out.markdown, 0);
        let out2 = toggle_list(&out.markdown, id, 0, false, true).unwrap();
        assert_eq!(out2.text(), "- [ ] 项目");
        // 行内格式保持
        let doc = parse("有 **粗体** 的段落");
        let id = id_at(&doc, 0);
        let out = toggle_list(&doc, id, 0, false, false).unwrap();
        assert_eq!(out.text(), "- 有 **粗体** 的段落");
        // 标题 → 列表
        let doc = parse("## 标题项");
        let id = id_at(&doc, 0);
        let out = toggle_list(&doc, id, 0, false, false).unwrap();
        assert_eq!(out.text(), "- 标题项");
        // 表格不处理
        let table = parse("| a |\n|---|\n| 1 |");
        assert!(toggle_list(&table, id_at(&table, 0), 0, false, false).is_none());
    }

    #[test]
    fn set_task_state_toggle_done_undone() {
        let doc = parse("- [ ] 任务");
        let id = id_at(&doc, 0);
        let out = set_task_state(&doc, id, None).unwrap();
        assert_eq!(out.text(), "- [x] 任务");
        let id = id_at(&out.markdown, 0);
        let out2 = set_task_state(&out.markdown, id, Some(false)).unwrap();
        assert_eq!(out2.text(), "- [ ] 任务");
        // 状态相同：无操作
        let id = id_at(&out2.markdown, 0);
        assert!(set_task_state(&out2.markdown, id, Some(false)).is_none());
        let out3 = set_task_state(&out2.markdown, id, Some(true)).unwrap();
        assert_eq!(out3.text(), "- [x] 任务");
        // 非任务列表项不处理
        let plain = parse("- 普通 项");
        assert!(set_task_state(&plain, id_at(&plain, 0), None).is_none());
        let plain2 = parse("段落");
        assert!(set_task_state(&plain2, id_at(&plain2, 0), None).is_none());
    }

    #[test]
    fn enter_after_dollar_dollar_creates_math_block() {
        let doc = parse("前文\n\n$$\n");
        let block = id_at(&doc, 1);
        let cursor = doc.block_span(block).unwrap().end;
        let out = enter(&doc, block, cursor).expect("enter creates math block");
        let text = out.markdown.to_text();
        assert!(
            text.contains("$$\n\n$$") || text.contains("$$\n$$"),
            "应创建公式块: {text:?}"
        );
        let math_index = out
            .markdown
            .blocks
            .iter()
            .position(|block| matches!(block.kind, BlockKind::Math))
            .expect("math block exists");
        // 光标落在公式块内（TeX 区）
        let span = out.markdown.block_span(out.cursor.block).unwrap();
        assert_eq!(out.cursor.block, out.markdown.blocks[math_index].id);
        assert!(span.start <= text.len());
    }

    #[test]
    fn math_block_enter_tail_exits_and_backspace_empty_degenerates() {
        let doc = parse("$$\nx\n$$\n");
        let block = id_at(&doc, 0);
        let end = doc.block_span(block).unwrap().end;
        // 块尾 Enter：退出到新的空段落（光标落进新段落）
        let out = enter(&doc, block, end).expect("tail enter exits");
        assert_ne!(out.cursor.block, block, "光标应移到新段落");
        assert!(
            matches!(
                out.markdown.blocks.iter().find(|b| b.id == out.cursor.block).map(|b| b.source.is_empty()),
                Some(true)
            ),
            "新段落应为空: {:?}",
            out.markdown.to_text()
        );
        // 空公式块块首 Backspace：变回空段落（空公式是 `$$\n$$`）
        let doc = parse("$$\n$$\n");
        let block = id_at(&doc, 0);
        assert!(matches!(doc.blocks[0].kind, BlockKind::Math));
        let out = backspace(&doc, block, 3).expect("empty math degenerates");
        assert_eq!(out.markdown.to_text(), "\n");
    }

    #[test]
    fn toggle_math_block_both_directions() {
        // TeX 含 `$` 时 pulldown-cmark 无法识别 `$$…$$`（内层 `$` 打断扫描），
        // 这种内容退回普通段落（无损），换用不含 `$` 的内容钉住双向切换。
        let doc = parse("正文 a^2+b^2\n");
        let block = id_at(&doc, 0);
        let cursor = doc.block_span(block).unwrap().start + 3;
        let out = toggle_math_block(&doc, block, cursor).expect("to math");
        assert!(
            out.markdown
                .blocks
                .iter()
                .any(|b| matches!(b.kind, BlockKind::Math)),
            "段落应变公式块: {:?}",
            out.markdown.to_text()
        );
        let math_id = out
            .markdown
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Math))
            .map(|b| b.id)
            .expect("math id");
        assert_eq!(out.markdown.to_text(), "$$\n正文 a^2+b^2\n$$\n");
        // 公式块退回段落
        let text_out = toggle_math_block(&out.markdown, math_id, 0).expect("back to paragraph");
        assert_eq!(text_out.markdown.to_text(), "正文 a^2+b^2\n");
        // 表格上不可用
        let table = parse("| a | b |\n| - | - |\n| 1 | 2 |\n");
        assert!(toggle_math_block(&table, id_at(&table, 0), 0).is_none());
        // 引用里的公式块往返
        let quote = parse("> 段落\n");
        let qblock = id_at(&quote, 0);
        let out = toggle_math_block(&quote, qblock, 2).expect("quote math");
        assert_eq!(
            out.markdown.to_text(),
            "> $$\n> 段落\n> $$\n",
            "引用里的公式块"
        );
        // qblock 在重解析后 id 已变：按当前 Quote 块的 id 取。
        let qblock_now = out
            .markdown
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Quote { .. }))
            .map(|b| b.id)
            .expect("quote id");
        let back = toggle_math_block(&out.markdown, qblock_now, 5).expect("quote back");
        assert_eq!(back.markdown.to_text(), "> 段落\n");
    }

    #[test]
    fn toggle_code_block_both_directions() {
        // 段落 → 围栏代码块（内容为行内源码原文）
        let doc = parse("前 **粗体** 后");
        let id = id_at(&doc, 0);
        let off = "前 **粗体**".len();
        let out = toggle_code_block(&doc, id, off).unwrap();
        assert_eq!(out.text(), "```\n前 **粗体** 后\n```");
        assert!(matches!(
            out.markdown.blocks[0].kind,
            BlockKind::Code { ref lang, fenced: true, .. } if lang.is_empty()
        ));
        // 光标在代码内容同一位置（块内源码偏移，含 "```\n" 前缀）
        assert_eq!(out.cursor.offset, "```\n".len() + "前 **粗体**".len());
        // 代码块 → 段落
        let id = id_at(&out.markdown, 0);
        let back = toggle_code_block(&out.markdown, id, 0).unwrap();
        assert_eq!(back.text(), "前 **粗体** 后");
        assert!(matches!(back.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));
        // 表格不处理
        let table = parse("| a |\n|---|\n| 1 |");
        assert!(toggle_code_block(&table, id_at(&table, 0), 0).is_none());
    }

    #[test]
    fn insert_paragraph_above_below_and_rule() {
        let doc = parse("标题\n\n段落");
        let heading = id_at(&doc, 0);
        let out = insert_paragraph(&doc, heading, true).unwrap();
        assert_eq!(out.markdown.blocks[0].source, "");
        assert_eq!(out.cursor.block, out.markdown.blocks[0].id);
        assert_eq!(out.cursor.offset, 0);
        let para = id_at(&doc, 1);
        let out2 = insert_paragraph(&doc, para, false).unwrap();
        // 新空段落插在段落后面
        assert_eq!(out2.markdown.blocks[2].source, "");
        assert_eq!(out2.cursor.block, out2.markdown.blocks[2].id);

        // 分割线：插在当前块后，光标到后面的块
        let doc = parse("标题\n\n段落");
        let heading = id_at(&doc, 0);
        let out = insert_rule(&doc, heading).unwrap();
        println!("RULE TEXT = {:?}", out.text());
        assert!(out.text().contains("标题\n\n---\n\n段落"));
        let rule_index = out
            .markdown
            .blocks
            .iter()
            .position(|block| matches!(block.kind, BlockKind::Rule))
            .unwrap();
        assert_eq!(out.markdown.blocks[rule_index + 1].source, "段落");
        assert_eq!(out.cursor.block, out.markdown.blocks[rule_index + 1].id);
        // 分割线在最后一块后：补一个空段落
        let doc = parse("只有一段");
        let id = id_at(&doc, 0);
        let out = insert_rule(&doc, id).unwrap();
        assert_eq!(out.text(), "只有一段\n\n---\n\n");
        assert!(out.markdown.blocks.last().unwrap().source.is_empty());
        assert_eq!(out.cursor.block, out.markdown.blocks.last().unwrap().id);
        assert!(matches!(out.markdown.blocks.last().unwrap().kind, BlockKind::Paragraph { .. }));
    }

    #[test]
    fn front_matter_insert_and_parse() {
        let doc = parse("# 标题\n\n正文");
        let out = insert_front_matter(&doc).unwrap();
        assert!(out.text().starts_with("---\ntitle: \n---\n\n# 标题"));
        let front = &out.markdown.blocks[0];
        assert!(matches!(front.kind, BlockKind::FrontMatter));
        assert_eq!(out.cursor.block, front.id);
        assert_eq!(out.cursor.offset, "---\ntitle: ".len());
        // 再插入时已有 → None
        assert!(insert_front_matter(&out.markdown).is_none());
        // 独立解析与全文解析一致
        let reparsed = MarkdownText::parse(&out.text());
        assert!(matches!(reparsed.blocks[0].kind, BlockKind::FrontMatter));
        assert_eq!(reparsed.to_text(), out.text());
    }

    #[test]
    fn toggle_task_checks_and_unchecks() {
        let doc = parse("- [ ] 任务");
        let id = id_at(&doc, 0);
        let out = toggle_task(&doc, id).unwrap();
        assert_eq!(out.text(), "- [x] 任务");
        assert!(matches!(
            out.markdown.blocks[0].kind,
            BlockKind::ListItem { task: Some(true), .. }
        ));
        let out2 = toggle_task(&out.markdown, id_at(&out.markdown, 0)).unwrap();
        assert_eq!(out2.text(), "- [ ] 任务");
    }

    /// 回归钉住：列表项内的缩进段落做结构转换时保留缩进，不得逃出列表项；
    /// 非字符边界的光标偏移不得 panic（曾因 "  第二段" 转 3 级标题丢缩进、
    /// enter 用一半字节的光标直接崩）。
    #[test]
    fn structural_ops_keep_indent_and_tolerate_rough_cursors() {
        let text = "- 首项\n\n  第二段\n\n- 次项\n";
        let doc = MarkdownText::parse(text);
        let second = &doc.blocks[1];
        let out = set_heading(&doc, second.id, 0, Some(3)).unwrap();
        assert_eq!(
            out.markdown.blocks[1].source, "  ### 第二段",
            "标题必须保留列表项缩进"
        );
        // 非边界光标（字节中点）不 panic，结果仍 roundtrip
        let mid = second.source.len() / 2;
        let out = enter(&doc, second.id, mid).unwrap();
        assert_eq!(MarkdownText::parse(&out.text()).to_text(), out.text());
        let out = toggle_quote(&doc, second.id, mid).unwrap();
        assert_eq!(MarkdownText::parse(&out.text()).to_text(), out.text());
        let out = toggle_list(&doc, second.id, mid, true, false).unwrap();
        assert_eq!(MarkdownText::parse(&out.text()).to_text(), out.text());
        let out = toggle_code_block(&doc, second.id, mid).unwrap();
        assert_eq!(MarkdownText::parse(&out.text()).to_text(), out.text());
    }

    // ---- 引用子块的块级操作 ----

    /// 引用子块上的标题级别操作：内层加 `#`，引用前缀逐行保留，一次撤销事务。
    #[test]
    fn quote_set_heading_wraps_prefix() {
        let doc = parse("> 段落\n>\n> 另一段");
        let id = id_at(&doc, 0);
        let out = set_heading(&doc, id, 2, Some(2)).unwrap();
        assert_eq!(out.text(), "> ## 段落\n>\n> 另一段");
        assert!(matches!(
            &out.markdown.blocks[0].kind,
            BlockKind::Quote { inner, .. } if matches!(**inner, BlockKind::Heading { level: 2 })
        ));
        // 光标保持在同一段落内
        assert_eq!(cursor_index(&out.markdown, out.cursor), 0);
        // ⌘0 去掉引用内的标题
        let id = id_at(&out.markdown, 0);
        let back = set_heading(&out.markdown, id, out.cursor.offset, None).unwrap();
        assert_eq!(back.text(), "> 段落\n>\n> 另一段");
    }

    /// 引用子块上按 ⌥⌘Q = 取消引用（去掉该段落的 `> `），光标不跳。
    #[test]
    fn quote_toggle_quote_unquotes_subblock() {
        let doc = parse("> 第一段\n>\n> 第二段");
        let id = id_at(&doc, 2);
        let off = src_cursor(&doc, 2, "第二段".len());
        let out = toggle_quote(&doc, id, off).unwrap();
        assert_eq!(out.text(), "> 第一段\n>\n第二段");
        assert!(matches!(out.markdown.blocks[2].kind, BlockKind::Paragraph { .. }));
        // 嵌套引用去掉一层：Quote{2} → Quote{1}
        let doc = parse("> > 内层文字");
        let id = id_at(&doc, 0);
        let out = toggle_quote(&doc, id, src_cursor(&doc, 0, 4)).unwrap();
        assert_eq!(out.text(), "> 内层文字");
        assert!(matches!(
            out.markdown.blocks[0].kind,
            BlockKind::Quote { level: 1, .. }
        ));
    }

    /// 引用子块上的列表互转与代码块切换（组合事务逐行加回前缀）。
    #[test]
    fn quote_toggle_list_and_code() {
        // 段落 → 引用里的无序列表
        let doc = parse("> 段落文字");
        let id = id_at(&doc, 0);
        let out = toggle_list(&doc, id, 0, false, false).unwrap();
        assert_eq!(out.text(), "> - 段落文字");
        assert!(matches!(
            &out.markdown.blocks[0].kind,
            BlockKind::Quote { inner, .. } if matches!(**inner, BlockKind::ListItem { .. })
        ));
        // 引用里的列表 → 段落
        let id = id_at(&out.markdown, 0);
        let back = toggle_list(&out.markdown, id, 0, false, false).unwrap();
        assert_eq!(back.text(), "> 段落文字");
        // 段落 → 引用里的代码块 → 回来
        let doc = parse("> 代码文字");
        let id = id_at(&doc, 0);
        let out = toggle_code_block(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "> ```\n> 代码文字\n> ```");
        assert!(matches!(
            &out.markdown.blocks[0].kind,
            BlockKind::Quote { inner, .. } if matches!(**inner, BlockKind::Code { fenced: true, .. })
        ));
        let id = id_at(&out.markdown, 0);
        let back = toggle_code_block(&out.markdown, id, 0).unwrap();
        assert_eq!(back.text(), "> 代码文字");
    }

    /// Backspace：引用里的列表项开头退成引用段落；引用段落开头取消引用。
    #[test]
    fn quote_backspace_degrades_structure() {
        let doc = parse("> - 任务项");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, src_cursor(&doc, 0, 0)).unwrap();
        assert_eq!(out.text(), "> 任务项");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Quote { level: 1, .. }));

        let doc = parse("> 引用文字");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, src_cursor(&doc, 0, 0)).unwrap();
        assert_eq!(out.text(), "引用文字");
        assert!(matches!(out.markdown.blocks[0].kind, BlockKind::Paragraph { .. }));

        // 空引用行 Backspace = 空段落
        let doc = parse(">");
        let id = id_at(&doc, 0);
        let out = backspace(&doc, id, 0).unwrap();
        assert_eq!(out.text(), "");
    }

    /// 引用内插入空引用行（上下）；分割线插在引用内。
    #[test]
    fn quote_insert_paragraph_and_rule_inside() {
        let doc = parse("> 第一段\n>\n> 第二段");
        let id = id_at(&doc, 0);
        let out = insert_paragraph(&doc, id, false).unwrap();
        assert!(out.text().starts_with("> 第一段\n>\n>"));
        let doc = parse("> 只有段落");
        let id = id_at(&doc, 0);
        let out = insert_paragraph(&doc, id, true).unwrap();
        assert!(out.text().starts_with(">\n> 只有段落"));
        // 分割线在引用内
        let doc = parse("> 段落");
        let id = id_at(&doc, 0);
        let out = insert_rule(&doc, id).unwrap();
        assert!(out.text().contains("> 段落\n>\n> ---"), "got {:?}", out.text());
    }

    /// 引用里的任务项勾选切换。
    #[test]
    fn quote_task_toggle() {
        let doc = parse("> - [ ] 任务");
        let id = id_at(&doc, 0);
        let out = toggle_task(&doc, id).unwrap();
        assert_eq!(out.text(), "> - [x] 任务");
        let id = id_at(&out.markdown, 0);
        let back = toggle_task(&out.markdown, id).unwrap();
        assert_eq!(back.text(), "> - [ ] 任务");
    }

    /// 引用子块的 Tab 缩进作用于内层列表。
    #[test]
    fn quote_indent_list_inside() {
        let doc = parse("> - 项目");
        let id = id_at(&doc, 0);
        let out = indent(&doc, id, 0, false).unwrap();
        assert_eq!(out.text(), ">   - 项目");
        assert!(matches!(
            &out.markdown.blocks[0].kind,
            BlockKind::Quote { inner, .. } if matches!(**inner, BlockKind::ListItem { indent: 2, .. })
        ));
        let id = id_at(&out.markdown, 0);
        let back = indent(&out.markdown, id, 0, true).unwrap();
        assert_eq!(back.text(), "> - 项目");
    }

    /// 引用子块上的结构操作在任意光标（含非边界）下不 panic 且 roundtrip。
    #[test]
    fn quote_ops_tolerate_rough_cursors() {
        let text = "> 段落文字\n>\n> - 任务项\n> # 标题\n";
        let doc = MarkdownText::parse(text);
        assert_eq!(doc.to_text(), text);
        for block in doc.blocks.clone() {
            let mid = floor_boundary(&block.source, block.source.len() / 2);
            let run = |name: &str, op: &dyn Fn() -> Option<EditOutcome>| {
                if let Some(outcome) = op() {
                    let new_text = outcome.markdown.to_text();
                    assert_eq!(
                        MarkdownText::parse(&new_text).to_text(),
                        new_text,
                        "[{name}] on {:?} roundtrip 失败",
                        block.source
                    );
                }
            };
            run("set_h1", &|| set_heading(&doc, block.id, mid, Some(1)));
            run("quote", &|| toggle_quote(&doc, block.id, mid));
            run("list_u", &|| toggle_list(&doc, block.id, mid, false, false));
            run("list_o", &|| toggle_list(&doc, block.id, mid, true, false));
            run("code", &|| toggle_code_block(&doc, block.id, mid));
            run("enter", &|| enter(&doc, block.id, mid));
            run("backspace", &|| backspace(&doc, block.id, mid));
            run("indent+", &|| indent(&doc, block.id, mid, false));
            run("shift_h+", &|| shift_heading(&doc, block.id, mid, true));
            run("shift_h-", &|| shift_heading(&doc, block.id, mid, false));
            run("para_below", &|| insert_paragraph(&doc, block.id, false));
            run("rule_after", &|| insert_rule(&doc, block.id));
            run("task_toggle", &|| toggle_task(&doc, block.id));
            run("task_state", &|| set_task_state(&doc, block.id, Some(true)));
        }
    }
}
