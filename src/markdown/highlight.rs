//! 代码块语法高亮。
//!
//! gpui-component 的 `highlight_code` 是 crate 私有 API，这里直接复用同一套
//! syntect + two-face 语法集与作用域→语义名的映射，再把语义名交给
//! `Theme::highlight_theme` 解析颜色，保证代码块配色与纯文本编辑器一致。

use std::ops::Range;
use std::sync::LazyLock;

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// 解析表反序列化要几十毫秒，首次高亮时惰性初始化，之后全局共享。
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

type Highlights = Vec<(Range<usize>, &'static str)>;

/// 返回有序、不重叠的语义高亮区间；未知语言返回空。
pub fn highlight_names(language: &str, code: &str) -> Highlights {
    let Some(syntax) = find_syntax(language) else {
        return Vec::new();
    };
    parse(syntax, code)
}

fn canonical_language_name(name: &str) -> String {
    let lower = name.to_lowercase();
    let canonical = match lower.as_str() {
        "plain" | "plaintext" => "text",
        "jsonc" => "json",
        "sh" => "bash",
        "c++" => "cpp",
        "cs" => "csharp",
        "scss" => "css",
        "ex" => "elixir",
        "js" => "javascript",
        "kt" | "kts" | "ktm" => "kotlin",
        "makefile" => "make",
        "md" | "mdx" => "markdown",
        "markdown-inline" => "markdown_inline",
        "php3" | "php4" | "php5" | "phtml" => "php",
        "protobuf" => "proto",
        "py" | "pyi" => "python",
        "rb" => "ruby",
        "rs" => "rust",
        "ts" => "typescript",
        "yml" => "yaml",
        _ => return lower,
    };
    canonical.to_string()
}

fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let syntaxes = &*SYNTAXES;
    let canonical = canonical_language_name(language);
    let alias = match canonical.as_str() {
        "text" => return None,
        "csharp" => "cs",
        "make" => "Makefile",
        "markdown_inline" => "md",
        "embedded_template" | "ejs" => "erb",
        other => other,
    };
    [language, canonical.as_str(), alias]
        .into_iter()
        .find_map(|token| syntaxes.find_syntax_by_token(token))
        .filter(|syntax| syntax.name != "Plain Text")
}

fn parse(syntax: &SyntaxReference, text: &str) -> Highlights {
    let syntaxes = &*SYNTAXES;
    let mut parser = ParseState::new(syntax);
    let mut scopes = ScopeStack::new();
    let mut names = std::collections::HashMap::<Scope, Option<&'static str>>::new();
    let mut highlights = Highlights::new();
    let mut offset = 0usize;

    for line in LinesWithEndings::from(text) {
        // 某行解析失败时保留行首作用域，下一行从这些作用域继续，避免整块丢失高亮。
        if let Ok(operations) = parser.parse_line(line, syntaxes) {
            let mut cursor = 0usize;
            let mut push = |range: Range<usize>, scopes: &ScopeStack, highlights: &mut Highlights| {
                if range.is_empty() {
                    return;
                }
                let name = scopes.scopes.iter().rev().find_map(|scope| {
                    *names.entry(*scope).or_insert_with(|| semantic_name(*scope))
                });
                if let Some(name) = name {
                    match highlights.last_mut() {
                        Some((last, last_name))
                            if last.end == range.start && *last_name == name =>
                        {
                            last.end = range.end;
                        }
                        _ => highlights.push((range, name)),
                    }
                }
            };
            for (index, operation) in operations {
                push(offset + cursor..offset + index, &scopes, &mut highlights);
                let _ = scopes.apply(&operation);
                cursor = index;
            }
            push(
                offset + cursor..offset + line.len(),
                &scopes,
                &mut highlights,
            );
        }
        offset += line.len();
    }
    highlights
}

/// 把 TextMate 作用域归到主题的语义高亮名。
fn semantic_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let is = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };

    let name = if is("punctuation.definition.string")
        || is("punctuation.definition.comment")
        || is("invalid")
        || is("meta")
        || is("source")
        || is("text")
    {
        // 分隔符归属于它包裹的内容；其余只是无色的容器作用域。
        return None;
    } else if is("comment.block.documentation") || is("comment.line.documentation") {
        "comment.doc"
    } else if is("comment") {
        "comment"
    } else if is("constant.character.escape") {
        "string.escape"
    } else if is("string.regexp") {
        "string.regex"
    } else if is("string") {
        "string"
    } else if is("constant.numeric") {
        "number"
    } else if is("constant.language.boolean") {
        "boolean"
    } else if is("constant") || is("support.constant") || is("entity.name.constant") {
        "constant"
    } else if is("keyword.operator") {
        "operator"
    } else if is("keyword.control.import") || is("meta.preprocessor") {
        "preproc"
    } else if is("keyword") || is("storage.modifier") {
        "keyword"
    } else if is("storage.type") {
        // `fn`、`class`、`let` 是声明，`int`、`bool` 是类型。
        if [
            "class",
            "enum",
            "function",
            "impl",
            "interface",
            "module",
            "namespace",
            "struct",
            "trait",
            "type",
            "let",
            "var",
            "const",
        ]
        .iter()
        .any(|word| scope.contains(word))
        {
            "keyword"
        } else {
            "type"
        }
    } else if is("entity.name.function")
        || is("support.function")
        || is("variable.function")
        || is("meta.function-call")
    {
        "function"
    } else if is("entity.name.type")
        || is("entity.name.class")
        || is("entity.name.struct")
        || is("entity.name.enum")
        || is("entity.name.trait")
        || is("entity.name.interface")
        || is("entity.other.inherited-class")
        || is("support.type")
        || is("support.class")
    {
        "type"
    } else if is("entity.name.tag") {
        "tag"
    } else if is("entity.other.attribute-name") {
        "attribute"
    } else if is("entity.name.label") {
        "label"
    } else if is("entity.name.section") || is("markup.heading") {
        "title"
    } else if is("variable.language") {
        "variable.special"
    } else if is("variable.other.member")
        || is("variable.other.property")
        || is("support.variable.property")
        || is("meta.mapping.key")
    {
        "property"
    } else if is("variable") {
        "variable"
    } else if is("markup.bold") {
        "emphasis.strong"
    } else if is("markup.italic") {
        "emphasis"
    } else if is("markup.underline.link") {
        "link_uri"
    } else if is("markup.raw") {
        "text.literal"
    } else if is("markup.list") {
        "punctuation.list_marker"
    } else if is("punctuation.section") || is("punctuation.definition.block") {
        "punctuation.bracket"
    } else if is("punctuation.separator") || is("punctuation.terminator") {
        "punctuation.delimiter"
    } else if is("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_snippet_gets_highlight_names() {
        let code = "fn main() {\n    let x = \"hi\";\n    println!(\"{x}\");\n}";
        let spans = highlight_names("rust", code);
        assert!(!spans.is_empty());
        let mut cursor = 0usize;
        for (range, name) in &spans {
            assert!(range.start >= cursor, "spans must be ordered and disjoint");
            assert!(range.end > range.start);
            assert!(*name != "");
            assert!(code.is_char_boundary(range.start));
            assert!(code.is_char_boundary(range.end));
            cursor = range.end;
        }
        assert!(spans.iter().any(|(_, name)| *name == "keyword"));
        assert!(spans.iter().any(|(_, name)| *name == "string"));
    }

    #[test]
    fn unknown_and_empty_language_return_nothing() {
        assert!(highlight_names("text", "anything").is_empty());
        assert!(highlight_names("definitely-not-a-language", "fn main() {}").is_empty());
        assert!(highlight_names("rust", "").is_empty());
    }

    #[test]
    fn aliases_resolve() {
        assert!(!highlight_names("rs", "fn main() {}").is_empty());
        assert!(!highlight_names("py", "def f():\n    pass").is_empty());
        assert!(!highlight_names("js", "const a = 1;").is_empty());
    }
}
