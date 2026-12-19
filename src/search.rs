//! 跨文件搜索：匹配器（子串 / 全词 / 正则）、工作区文件扫描与结果行裁剪（纯函数，可单测）。
//!
//! 文件枚举沿用 `quick_open` 的索引规则；这里只负责"对给定文件集合做匹配"。

use std::ops::Range;
use std::path::{Path, PathBuf};

/// 跳过大于 2MB 的文件。
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 每个文件的匹配行上限。
pub const MAX_PER_FILE: usize = 200;
/// 总匹配行上限。
pub const MAX_TOTAL: usize = 2000;
/// 结果行文本的最大字符数（以匹配处为中心截断）。
pub const LINE_CONTEXT_CHARS: usize = 80;
/// 二进制探测：开头若干字节里出现 NUL 视为二进制文件。
const BINARY_SNIFF_BYTES: usize = 8192;

/// 匹配选项；默认全部关闭（不区分大小写的子串匹配）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// 一条匹配：行号、行内字节偏移、匹配长度、匹配文本与展示切片。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// 0 起始行号。
    pub line: usize,
    /// 该行在全文中的字节起点。
    pub line_start: usize,
    /// 匹配起点（相对 `line_start` 的字节偏移）。
    pub start: usize,
    /// 匹配字节长度。
    pub len: usize,
    /// 匹配到的原文（定位回退用）。
    pub text: String,
    /// 结果行展示切片（扫描时算好，避免渲染期再访问文件）。
    pub display: LineSlice,
}

/// 单个文件的搜索结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileResult {
    pub path: PathBuf,
    /// 相对工作区根的路径。
    pub relative: String,
    /// 文件名。
    pub name: String,
    /// 该文件命中数超过每文件上限被截断。
    pub truncated: bool,
    pub hits: Vec<SearchHit>,
}

/// 一次搜索的完整结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchOutcome {
    pub files: Vec<FileResult>,
    /// 实际展示的匹配行总数。
    pub total_hits: usize,
    /// 命中文件数。
    pub total_files: usize,
    /// 总数超出上限被截断。
    pub truncated: bool,
    /// 正则编译失败等错误提示。
    pub error: Option<String>,
}

/// 预编译好的匹配器：子串走转义正则，正则选项直接编译用户表达式。
#[derive(Clone)]
pub struct Matcher {
    inner: regex::Regex,
}

impl Matcher {
    /// 编译匹配器；空查询或正则非法时返回 None（`error` 给出提示）。
    pub fn compile(query: &str, options: SearchOptions) -> Result<Option<Matcher>, String> {
        let pattern = if options.regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let inner = regex::RegexBuilder::new(&pattern)
            .case_insensitive(!options.case_sensitive)
            .size_limit(10 * 1024 * 1024)
            .build()
            .map_err(|err| {
                if options.regex {
                    format!("正则表达式无效：{err}")
                } else {
                    format!("{err}")
                }
            })?;
        Ok((!query.is_empty()).then_some(Matcher { inner }))
    }

    /// 在一段文本里找全部匹配（字节范围，字符边界对齐）。
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        self.inner
            .find_iter(text)
            .filter(|m| !m.as_str().is_empty() && text.is_char_boundary(m.start()) && text.is_char_boundary(m.end()))
            .map(|m| m.start()..m.end())
            .collect()
    }
}

/// 全词匹配的"文字字符"定义：字母、数字、下划线或 CJK 文字。
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || ch == '_'
        || matches!(ch,
            '\u{3040}'..='\u{30FF}'       // 平假名 / 片假名
            | '\u{3400}'..='\u{4DBF}'     // CJK 扩展 A
            | '\u{4E00}'..='\u{9FFF}'     // CJK 基本区
            | '\u{F900}'..='\u{FAFF}'     // CJK 兼容表意
            | '\u{20000}'..='\u{2FFFF}'   // CJK 扩展 B–F
        )
}

/// 字节偏移是否处于全词边界（前后相邻字符都不是文字字符或处于行首行尾）。
fn at_word_boundary(text: &str, range: &Range<usize>) -> bool {
    let before_ok = range.start == 0
        || text[..range.start]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_word_char(ch));
    let after_ok = range.end >= text.len()
        || text[range.end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_word_char(ch));
    before_ok && after_ok
}

/// 在单行文本里找全部匹配（应用全词选项）。
pub fn find_in_line(line: &str, matcher: &Matcher, options: SearchOptions) -> Vec<Range<usize>> {
    let ranges = matcher.find_all(line);
    if options.whole_word {
        ranges
            .into_iter()
            .filter(|range| at_word_boundary(line, range))
            .collect()
    } else {
        ranges
    }
}

/// 扫描单个文件；文件过大或为二进制时返回 None。
pub fn scan_file(
    root: &Path,
    path: &Path,
    matcher: &Matcher,
    options: SearchOptions,
) -> Option<FileResult> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let sniff = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if sniff.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    let relative = relative_string(root, path);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| relative.clone());
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut offset = 0usize;
        let mut line = 0usize;
        for text_line in text.split('\n') {
            if hits.len() >= MAX_PER_FILE {
                truncated = true;
                break;
            }
            for range in find_in_line(text_line, matcher, options) {
                if hits.len() >= MAX_PER_FILE {
                    truncated = true;
                    break;
                }
                hits.push(SearchHit {
                    line,
                    line_start: offset,
                    start: range.start,
                    len: range.len(),
                    text: text_line[range.clone()].to_string(),
                    display: trim_line(text_line, range.start, range.len(), LINE_CONTEXT_CHARS),
                });
            }
            offset += text_line.len() + 1;
            line += 1;
        }
    Some(FileResult {
        path: path.to_path_buf(),
        relative,
        name,
        truncated,
        hits,
    })
}

/// 按工作区根的相对路径排序并合并文件结果（搜索完成后调用）。
pub fn finalize(files: Vec<FileResult>) -> SearchOutcome {
    let mut files: Vec<FileResult> = files
        .into_iter()
        .filter(|file| !file.hits.is_empty())
        .collect();
    files.sort_by(|a, b| {
        a.relative
            .to_lowercase()
            .cmp(&b.relative.to_lowercase())
            .then_with(|| a.relative.cmp(&b.relative))
    });
    let mut outcome = SearchOutcome {
        total_files: files.len(),
        ..SearchOutcome::default()
    };
    for file in files {
        let taken = outcome.total_hits.min(MAX_TOTAL);
        let remaining = MAX_TOTAL.saturating_sub(taken);
        if remaining == 0 {
            outcome.truncated = true;
            break;
        }
        let mut hits = file.hits;
        if hits.len() > remaining {
            hits.truncate(remaining);
            outcome.truncated = true;
        }
        outcome.total_hits += hits.len();
        outcome.files.push(FileResult { hits, ..file });
    }
    outcome
}

/// 结果行的展示切片：以匹配处为中心截断，给出高亮区间与截断标记。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineSlice {
    pub text: String,
    /// 高亮区间在 `text` 中的字节范围。
    pub highlight: Range<usize>,
    pub head_trimmed: bool,
    pub tail_trimmed: bool,
}

/// 把整行文本裁剪成可展示的切片（先去首尾空白，再以匹配处为中心保留最多 `max_chars` 个字符）。
pub fn trim_line(line: &str, hit_start: usize, hit_len: usize, max_chars: usize) -> LineSlice {
    let (line, trim_left) = match line.find(|ch: char| !ch.is_whitespace()) {
        Some(first) if first > 0 => (&line[first..], first),
        _ => (line, 0),
    };
    let line = line.trim_end();
    let start = hit_start.saturating_sub(trim_left).min(line.len());
    let end = (hit_start + hit_len).saturating_sub(trim_left).min(line.len());
    let (start, end) = (start.min(end), start.max(end));
    let total: usize = line.chars().count();
    if total <= max_chars {
        return LineSlice {
            text: line.to_string(),
            highlight: start..end,
            head_trimmed: false,
            tail_trimmed: false,
        };
    }
    // 以匹配处为中心：匹配本身 + 前后各一半上下文。
    let hit_chars = line[start..end].chars().count().max(1);
    let context = max_chars.saturating_sub(hit_chars);
    let before_chars = line[..start].chars().count();
    let after_chars = line[end..].chars().count();
    let keep_before = (context / 2).min(before_chars);
    let keep_after = (context - keep_before).min(after_chars);
    // 剩余预算补给另一侧。
    let spare = context - keep_before - keep_after;
    let (keep_before, keep_after) = if before_chars > keep_before {
        (keep_before + spare.min(before_chars - keep_before), keep_after)
    } else {
        (keep_before, keep_after + spare.min(after_chars - keep_after))
    };
    let head_byte = char_offset_to_byte(line, before_chars - keep_before);
    let tail_byte = char_offset_to_byte(line, before_chars + hit_chars + keep_after);
    let text = &line[head_byte..tail_byte];
    let highlight_start = start - head_byte;
    LineSlice {
        text: text.to_string(),
        highlight: highlight_start..highlight_start + (end - start),
        head_trimmed: head_byte > 0,
        tail_trimmed: tail_byte < line.len(),
    }
}

fn char_offset_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn relative_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// 第 `line` 行（0 起始）在文本中的字节起点；越界时返回文末。
pub fn line_start_of(text: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    let mut current = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\n' {
            current += 1;
            if current == line {
                return index + 1;
            }
        }
    }
    text.len()
}

/// 按缓冲区内容解析定位范围：磁盘偏移在脏缓冲里可能错位。
/// 1) 偏移处文本一致（忽略大小写）→ 原样；2) 行内就近找同文本；
/// 3) 向外按行距离就近找同文本；都找不到 → 原样返回（光标至少落在附近）。
pub fn resolve_buffer_range(buffer: &str, range: &Range<usize>, expected: &str) -> Range<usize> {
    let clamp = |offset: usize| -> usize {
        let mut offset = offset.min(buffer.len());
        while offset > 0 && !buffer.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    };
    let start = clamp(range.start);
    let end = clamp(range.end.max(start));
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    if same(&buffer[start..end], expected) {
        return start..end;
    }
    if expected.is_empty() {
        return start..start;
    }
    // 行内就近：目标行上第一个（或最近的）同文本匹配。
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(
            buffer
                .char_indices()
                .filter(|(_, ch)| *ch == '\n')
                .map(|(index, _)| index + 1),
        )
        .collect();
    let line_of = |offset: usize| -> usize {
        line_starts
            .binary_search(&offset)
            .unwrap_or_else(|next| next.saturating_sub(1))
    };
    let target_line = line_of(start);
    let line_range = |line: usize| -> Range<usize> {
        let from = line_starts
            .get(line)
            .copied()
            .unwrap_or(buffer.len());
        let to = line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(buffer.len());
        from..to
    };
    let fallback_matcher = Matcher::compile(expected, SearchOptions::default())
        .ok()
        .flatten();
    let find_in = |line: usize| -> Vec<Range<usize>> {
        let span = line_range(line);
        let lo = span.start.min(buffer.len());
        let hi = span.end.min(buffer.len()).max(lo);
        let text = &buffer[lo..hi];
        fallback_matcher
            .as_ref()
            .map(|matcher| {
                matcher
                    .find_all(text)
                    .into_iter()
                    .map(|range| lo + range.start..lo + range.end)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut candidates = find_in(target_line);
    if candidates.is_empty() {
        // 行内没有就按行距离向外扩展（先向下、再向上）。
        let max_line = line_starts.len().saturating_sub(1);
        for distance in 1..=max_line {
            let down = target_line.checked_add(distance).filter(|line| *line <= max_line);
            let up = target_line.checked_sub(distance).filter(|line| *line <= max_line);
            for line in [down, up].into_iter().flatten() {
                candidates = find_in(line);
                if !candidates.is_empty() {
                    break;
                }
            }
            if !candidates.is_empty() {
                break;
            }
        }
    }
    if candidates.is_empty() {
        return start..end;
    }
    candidates
        .into_iter()
        .min_by_key(|candidate| {
            let distance = candidate.start.abs_diff(start);
            (distance, candidate.start)
        })
        .unwrap_or_else(|| start..end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-search-test-{}-{}-{n}",
            std::process::id(),
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn opts(case: bool, word: bool, regex: bool) -> SearchOptions {
        SearchOptions {
            case_sensitive: case,
            whole_word: word,
            regex,
        }
    }

    fn hits_of(line: &str, query: &str, options: SearchOptions) -> Vec<Range<usize>> {
        Matcher::compile(query, options)
            .unwrap()
            .map(|m| find_in_line(line, &m, options))
            .unwrap_or_default()
    }

    #[test]
    fn substring_case_sensitivity() {
        let ranges = hits_of("Apple apple APPLE", "apple", SearchOptions::default());
        assert_eq!(ranges, vec![0..5, 6..11, 12..17]);
        let ranges = hits_of("Apple apple APPLE", "apple", opts(true, false, false));
        assert_eq!(ranges, vec![6..11]);
        // 区分大小写时大写 APPLE 不命中。
        let ranges = hits_of("Apple apple APPLE", "Apple", opts(true, false, false));
        assert_eq!(ranges, vec![0..5]);
        // 中文不区分大小写同样命中。
        let ranges = hits_of("查找苹果与苹果酱", "苹果", SearchOptions::default());
        assert_eq!(ranges, vec![6..12, 15..21]);
    }

    #[test]
    fn whole_word_boundaries_including_cjk() {
        // cat 不匹配 category，也不匹配 concat（前邻字符 n 是文字字符）。
        let ranges = hits_of("cat category concat", "cat", opts(false, true, false));
        assert_eq!(ranges, vec![0..3]);
        // CJK 相邻时不算边界：`苹果` 在 `苹果酱` 里不应命中（酱是文字字符）。
        let ranges = hits_of("苹果酱 苹果", "苹果", opts(false, true, false));
        assert_eq!(ranges, vec![10..16]);
        // 全角标点 / 空白是边界。
        let ranges = hits_of("苹果、苹果 苹果酱", "苹果", opts(false, true, false));
        assert_eq!(ranges, vec![0..6, 9..15]);
        // 下划线算文字字符。
        let ranges = hits_of("my_cat cat", "cat", opts(false, true, false));
        assert_eq!(ranges, vec![7..10]);
    }

    #[test]
    fn regex_mode_and_errors() {
        let ranges = hits_of("foo123bar", r"\d+", opts(false, false, true));
        assert_eq!(ranges, vec![3..6]);
        let ranges = hits_of("Foo foo", "foo", opts(false, false, true));
        assert_eq!(ranges, vec![0..3, 4..7]);
        let ranges = hits_of("Foo foo", "FOO", opts(true, false, true));
        assert_eq!(ranges, Vec::<Range<usize>>::new());
        // 非法正则返回错误，不留匹配。
        assert!(Matcher::compile("([", opts(false, false, true)).is_err());
        // 空查询没有匹配器。
        assert!(Matcher::compile("", SearchOptions::default()).unwrap().is_none());
    }

    #[test]
    fn trim_line_centering_and_highlight() {
        // 短行整行保留。
        let slice = trim_line("hello apple world", 6, 5, 80);
        assert_eq!(slice.text, "hello apple world");
        assert_eq!(slice.highlight, 6..11);
        assert!(!slice.head_trimmed && !slice.tail_trimmed);
        // 长行以匹配处为中心截断。
        let line = format!("{}MARK{}{}", "a".repeat(200), "x".repeat(3), "b".repeat(200));
        let hit_start = 200;
        let slice = trim_line(&line, hit_start, 3, 20);
        assert_eq!(slice.text.chars().count(), 20);
        let mark = slice.text.find("MARK").unwrap();
        assert_eq!(slice.highlight, mark..mark + 3);
        assert!(slice.head_trimmed && slice.tail_trimmed);
        // 首尾空白去掉，偏移同步修正。
        let slice = trim_line("    indented apple here", 15, 5, 80);
        assert_eq!(slice.text, "indented apple here");
        assert_eq!(slice.highlight, 11..16);
    }

    #[test]
    fn scan_file_skips_oversize_and_binary() {
        let root = temp_dir("scan");
        std::fs::write(root.join("ok.txt"), "line1 needle\nline2 needle needle\n").unwrap();
        let big = root.join("big.txt");
        std::fs::write(&big, format!("needle\n{}\n", "x".repeat(2 * 1024 * 1024))).unwrap();
        let binary = root.join("bin.txt");
        let mut payload = vec![0u8; 100];
        payload.extend_from_slice(b"needle");
        std::fs::write(&binary, &payload).unwrap();

        let matcher = Matcher::compile("needle", SearchOptions::default()).unwrap().unwrap();
        let result = scan_file(&root, &root.join("ok.txt"), &matcher, SearchOptions::default()).unwrap();
        assert_eq!(result.hits.len(), 3);
        assert_eq!(result.hits[0].line, 0);
        assert_eq!(result.hits[1].line_start, 13);
        assert_eq!(result.hits[1].text, "needle");
        assert_eq!(scan_file(&root, &big, &matcher, SearchOptions::default()), None);
        assert_eq!(scan_file(&root, &binary, &matcher, SearchOptions::default()), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn per_file_limit_truncates() {
        let root = temp_dir("limit");
        let content: String = (0..250).map(|_| "needle\n").collect();
        std::fs::write(root.join("many.txt"), &content).unwrap();
        let matcher = Matcher::compile("needle", SearchOptions::default()).unwrap().unwrap();
        let result = scan_file(&root, &root.join("many.txt"), &matcher, SearchOptions::default()).unwrap();
        assert_eq!(result.hits.len(), MAX_PER_FILE);
        assert!(result.truncated);
        assert_eq!(result.hits[199].line, 199);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finalize_limits_total_and_sorts() {
        let file = |relative: &str, hits: usize| FileResult {
            path: PathBuf::from("/tmp/ws").join(relative),
            relative: relative.to_string(),
            name: relative.to_string(),
            truncated: false,
            hits: (0..hits)
                .map(|i| SearchHit {
                    line: i,
                    line_start: 0,
                    start: 0,
                    len: 4,
                    text: "hit".into(),
                    display: LineSlice {
                        text: "hit".into(),
                        highlight: 0..4,
                        head_trimmed: false,
                        tail_trimmed: false,
                    },
                })
                .collect(),
        };
        let outcome = finalize(vec![file("b.md", 3), file("A/a.txt", 2), file("empty", 0)]);
        assert_eq!(outcome.total_files, 2);
        assert_eq!(
            outcome.files.iter().map(|f| f.relative.as_str()).collect::<Vec<_>>(),
            vec!["A/a.txt", "b.md"]
        );
        assert_eq!(outcome.total_hits, 5);
        assert!(!outcome.truncated);

        let many: Vec<FileResult> = (0..3).map(|i| file(&format!("f{i}.md"), 900)).collect();
        let outcome = finalize(many);
        assert_eq!(outcome.total_hits, MAX_TOTAL);
        assert!(outcome.truncated);
        assert_eq!(outcome.files.len(), 3);
        assert_eq!(outcome.files[2].hits.len(), 200);
    }

    #[test]
    fn resolve_buffer_range_validates_and_falls_back() {
        let buffer = "first needle here\nsecond line\nthird needle tail";
        // 偏移处文本一致：原样返回。
        let range = resolve_buffer_range(buffer, &(6..12), "needle");
        assert_eq!(&buffer[range.clone()], "needle");
        // 目标行没有匹配：先向下、再向上按行距离就近。
        let range = resolve_buffer_range(buffer, &(20..22), "needle");
        assert_eq!(&buffer[range.clone()], "needle");
        assert_eq!(range.start, 36); // 第 2 行（先向下）
        // 只有上方有匹配：向上回退。
        let buffer = "needle top\nplain line\nplain tail";
        let range = resolve_buffer_range(buffer, &(14..16), "needle");
        assert_eq!(&buffer[range.clone()], "needle");
        assert_eq!(range.start, 0);
    }

    #[test]
    fn workspace_exclusions_end_to_end() {
        let root = temp_dir("ws");
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("a.md"), "needle here\n").unwrap();
        std::fs::write(root.join("target/out.md"), "needle\n").unwrap();
        std::fs::write(root.join(".git/config"), "needle\n").unwrap();
        std::fs::write(root.join(".hidden/secret.md"), "needle\n").unwrap();
        std::fs::write(root.join("noext"), "needle\n").unwrap();
        let entries = crate::quick_open::collect_index(&root);
        let matcher = Matcher::compile("needle", SearchOptions::default()).unwrap().unwrap();
        let files: Vec<FileResult> = entries
            .iter()
            .filter_map(|entry| scan_file(&root, &entry.path, &matcher, SearchOptions::default()))
            .collect();
        let outcome = finalize(files);
        assert_eq!(outcome.total_files, 1);
        assert_eq!(outcome.files[0].relative, "a.md");
        let _ = std::fs::remove_dir_all(&root);
    }
}
