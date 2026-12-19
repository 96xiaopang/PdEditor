//! 文档模型：打开文档、文本读写、换行符处理与语言识别。

use std::path::{Path, PathBuf};

use crate::editor::EditorHandle;

/// 超过该大小的文件不打开。
pub const MAX_FILE_SIZE: u64 = 20 * 1024 * 1024;
/// 二进制探测只看文件开头这么多字节。
pub const BINARY_CHECK_LEN: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocKind {
    /// `.md` / `.markdown`；第三阶段改用 Markdown 所见即所得编辑器渲染。
    Markdown,
    PlainText,
}

impl DocKind {
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("md" | "markdown") => DocKind::Markdown,
            _ => DocKind::PlainText,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEndings {
    Lf,
    Crlf,
}

impl LineEndings {
    pub fn detect(raw: &str) -> Self {
        if raw.contains("\r\n") {
            LineEndings::Crlf
        } else {
            LineEndings::Lf
        }
    }

    /// 把读入的文本统一成 `\n`，同时记录原始换行符。
    pub fn normalize(raw: &str) -> (String, Self) {
        let endings = Self::detect(raw);
        let text = match endings {
            LineEndings::Lf => raw.to_string(),
            LineEndings::Crlf => raw.replace("\r\n", "\n"),
        };
        (text, endings)
    }

    pub fn encode(self, text: &str) -> String {
        match self {
            LineEndings::Lf => text.to_string(),
            LineEndings::Crlf => text.replace('\n', "\r\n"),
        }
    }
}

/// 编辑器语言：`id` 传给 gpui-kit 的 `EditorState::language`，`display` 给状态栏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    pub id: &'static str,
    pub display: &'static str,
}

const PLAIN_LANGUAGE: Language = Language {
    id: "text",
    display: "纯文本",
};

/// 按扩展名识别语言。未识别的按纯文本处理。
pub fn language_for_path(path: Option<&Path>) -> Language {
    let Some(ext) = path
        .and_then(|path| path.extension())
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
    else {
        // 未命名文档按 Markdown 处理（PdEditor 是 Markdown 编辑器）。
        return if path.is_none() {
            Language {
                id: "markdown",
                display: "Markdown",
            }
        } else {
            PLAIN_LANGUAGE
        };
    };

    let (id, display) = match ext.as_str() {
        "md" | "markdown" | "mdx" => ("markdown", "Markdown"),
        "rs" => ("rust", "Rust"),
        "json" | "jsonc" => ("json", "JSON"),
        "toml" => ("toml", "TOML"),
        "yaml" | "yml" => ("yaml", "YAML"),
        "js" | "mjs" | "cjs" => ("javascript", "JavaScript"),
        "jsx" => ("jsx", "JSX"),
        "ts" => ("typescript", "TypeScript"),
        "tsx" => ("tsx", "TSX"),
        "py" | "pyi" => ("python", "Python"),
        "go" => ("go", "Go"),
        "c" | "h" => ("c", "C"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => ("cpp", "C++"),
        "java" => ("java", "Java"),
        "kt" | "kts" => ("kotlin", "Kotlin"),
        "swift" => ("swift", "Swift"),
        "rb" => ("ruby", "Ruby"),
        "php" => ("php", "PHP"),
        "sh" | "bash" | "zsh" => ("bash", "Shell"),
        "css" | "scss" => ("css", "CSS"),
        "html" | "htm" => ("html", "HTML"),
        "xml" | "svg" => ("xml", "XML"),
        "sql" => ("sql", "SQL"),
        "diff" | "patch" => ("diff", "Diff"),
        "lua" => ("lua", "Lua"),
        "zig" => ("zig", "Zig"),
        "dockerfile" => ("dockerfile", "Dockerfile"),
        "mk" | "makefile" => ("make", "Makefile"),
        "ini" | "cfg" | "conf" => ("ini", "INI"),
        "dart" => ("dart", "Dart"),
        "scala" => ("scala", "Scala"),
        "ex" | "exs" => ("elixir", "Elixir"),
        "proto" => ("proto", "Proto"),
        "txt" | "text" | "log" => ("text", "纯文本"),
        _ => return PLAIN_LANGUAGE,
    };
    Language { id, display }
}

/// 文件图标分类，由界面层映射到具体图标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIconKind {
    Text,
    Code,
    Image,
    Generic,
}

pub fn file_icon_kind(path: &Path) -> FileIconKind {
    let Some(ext) = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
    else {
        return FileIconKind::Generic;
    };
    match ext.as_str() {
        "md" | "markdown" | "txt" | "text" | "log" | "rst" => FileIconKind::Text,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "tif" | "tiff"
        | "avif" => FileIconKind::Image,
        "rs" | "json" | "jsonc" | "toml" | "yaml" | "yml" | "js" | "mjs" | "cjs" | "jsx"
        | "ts" | "tsx" | "py" | "pyi" | "go" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh"
        | "java" | "kt" | "kts" | "swift" | "rb" | "php" | "sh" | "bash" | "zsh" | "css"
        | "scss" | "html" | "htm" | "xml" | "sql" | "diff" | "patch" | "lua" | "zig" | "dart"
        | "scala" | "ex" | "exs" | "proto" | "mk" | "ini" | "cfg" | "conf" => FileIconKind::Code,
        _ => FileIconKind::Generic,
    }
}

#[derive(Debug)]
pub enum OpenError {
    Binary,
    TooLarge,
    Io(String),
}

impl OpenError {
    pub fn message(&self, path: &Path) -> String {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        match self {
            OpenError::Binary => format!("无法打开二进制文件：{name}"),
            OpenError::TooLarge => format!("文件过大（超过 20MB）：{name}"),
            OpenError::Io(err) => format!("无法打开 {name}：{err}"),
        }
    }
}

pub struct LoadedText {
    pub text: String,
    pub line_endings: LineEndings,
}

/// 读取文本文件。必须在后台执行器里调用。
pub fn load_text_file(path: &Path) -> Result<LoadedText, OpenError> {
    let metadata = std::fs::metadata(path).map_err(|err| OpenError::Io(err.to_string()))?;
    if metadata.is_dir() {
        return Err(OpenError::Io("这是一个文件夹".to_string()));
    }
    if metadata.len() > MAX_FILE_SIZE {
        return Err(OpenError::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(|err| OpenError::Io(err.to_string()))?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(OpenError::TooLarge);
    }
    let probe_len = bytes.len().min(BINARY_CHECK_LEN);
    if bytes[..probe_len].contains(&0) {
        return Err(OpenError::Binary);
    }
    // 非 UTF-8 文本用替换字符容错，保证所有“看起来是文本”的文件都能打开。
    let raw = String::from_utf8_lossy(&bytes);
    let (text, line_endings) = LineEndings::normalize(&raw);
    Ok(LoadedText { text, line_endings })
}

/// 中文友好字数统计：每个汉字 / 假名 / 谚文 +1，每段连续拉丁字母数字 +1，
/// 标点与空白不计。
pub fn count_words(text: &str) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for ch in text.chars() {
        if is_cjk_char(ch) {
            count += 1;
            in_word = false;
        } else if ch.is_alphanumeric() {
            if !in_word {
                count += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    count
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
    )
}

/// 界面层不需要在这里判断缩进规则，编辑器使用 gpui-kit 的默认设置。
pub struct OpenDoc {
    pub id: u64,
    /// `None` 表示尚未保存的未命名文档。
    pub path: Option<PathBuf>,
    pub kind: DocKind,
    pub dirty: bool,
    pub line_endings: LineEndings,
    pub editor: EditorHandle,
    /// 最近一次加载/保存时的正文，用来和当前正文比较得出 dirty。
    pub saved_text: String,
    /// 按空白分词的字数，仅 Markdown 文档在状态栏显示。
    pub word_count: usize,
    pub untitled_name: Option<String>,
    /// 导入媒体目录（pandoc 导入解出的 `media/` 的父目录；文档里的相对引用以
    /// 它为基准目录预览）。首次另存为时把媒体移到 `<保存目录>/<文档名>.assets/`
    /// 并重写引用；None = 与导入媒体无关。
    pub import_media: Option<PathBuf>,
}

impl OpenDoc {
    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| self.untitled_name.clone())
            .unwrap_or_else(|| "未命名".to_string())
    }

    pub fn update_dirty_and_words(&mut self, text: &str) -> bool {
        let dirty = text != self.saved_text;
        self.word_count = count_words(text);
        let changed = dirty != self.dirty;
        self.dirty = dirty;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_words_cjk_and_latin() {
        assert_eq!(count_words("你好世界"), 4);
        assert_eq!(count_words("你好，世界！"), 4);
        assert_eq!(count_words("Hello world"), 2);
        assert_eq!(count_words("Hello你好 world32"), 4);
        assert_eq!(count_words("日本語のテスト"), 7);
        assert_eq!(count_words("한국어"), 3);
        assert_eq!(count_words("标点，不算！？——…"), 4);
        assert_eq!(count_words("123 456"), 2);
        assert_eq!(count_words("😀 emoji"), 1);
        assert_eq!(count_words("   \n\t "), 0);
    }
}
