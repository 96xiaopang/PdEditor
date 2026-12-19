//! 纯文本 / 源码模式下的逻辑行与段落范围计算（纯函数，可单测）。

/// 光标所在逻辑行的字节范围（不含换行符）。
pub(crate) fn line_range(text: &str, cursor: usize) -> std::ops::Range<usize> {
    let cursor = floor_char_boundary(text, cursor.min(text.len()));
    let start = text[..cursor].rfind('\n').map_or(0, |index| index + 1);
    let end = text[cursor..]
        .find('\n')
        .map_or(text.len(), |offset| cursor + offset);
    start..end
}

/// 光标所在段落的字节范围：向上下扩展到空行为止（不含首尾换行）。
pub(crate) fn paragraph_range(text: &str, cursor: usize) -> std::ops::Range<usize> {
    let cursor = floor_char_boundary(text, cursor.min(text.len()));
    let line = line_range(text, cursor);
    if text[line.clone()].trim().is_empty() {
        return line;
    }
    let mut start = line.start;
    while start > 0 {
        let previous_end = start - 1; // 上一行的换行符位置
        let previous_start = text[..previous_end]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        if text[previous_start..previous_end].trim().is_empty() {
            break;
        }
        start = previous_start;
    }
    let mut end = line.end;
    while end < text.len() {
        let next_start = end + 1; // 跳过当前行末尾换行
        let next_end = text[next_start..]
            .find('\n')
            .map_or(text.len(), |offset| next_start + offset);
        if text[next_start..next_end].trim().is_empty() {
            break;
        }
        end = next_end;
    }
    start..end
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_range_selects_current_line_without_newline() {
        let text = "第一行\n第二行\n第三行";
        assert_eq!(line_range(text, 0), 0..9);
        assert_eq!(line_range(text, 12), 10..19);
        assert_eq!(line_range(text, text.len()), 20..29);
    }

    #[test]
    fn paragraph_range_expands_to_blank_line_boundaries() {
        let text = "段一第一行\n段一第二行\n\n段二\n第二行\n\n段三";
        let first = paragraph_range(text, 3);
        assert_eq!(&text[first], "段一第一行\n段一第二行");
        let second = paragraph_range(text, text.find("段二").unwrap() + 3);
        assert_eq!(&text[second], "段二\n第二行");
        let third = paragraph_range(text, text.len());
        assert_eq!(&text[third], "段三");
    }

    #[test]
    fn paragraph_range_on_blank_line_selects_blank_line() {
        let text = "a\n\nb";
        let range = paragraph_range(text, 2);
        assert_eq!(&text[range], "");
    }

    #[test]
    fn ranges_round_trip_multibyte_text() {
        let text = "标题\n\n中文段落😀\n继续";
        let range = paragraph_range(text, text.find("😀").unwrap() + 1);
        assert_eq!(&text[range], "中文段落😀\n继续");
        let cursor = text.find("😀").unwrap() + 1; // 落在 emoji 中间
        let line = line_range(text, cursor);
        assert_eq!(&text[line], "中文段落😀");
    }
}
