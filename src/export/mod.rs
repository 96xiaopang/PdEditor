//! 导出与复制：Markdown 纯文本、HTML 片段与带内嵌样式的完整 HTML 文档（纯函数，可单测）。

#[cfg(target_os = "macos")]
pub mod image;
#[cfg(target_os = "macos")]
pub mod pdf;

use gpui_kit::{Hsla, Rgba};
use pulldown_cmark::{Parser, html};

use crate::markdown::inline::parse_inline;
use crate::markdown::model::{MarkdownText, options};
use crate::markdown::render::block_plain_text;
use crate::theme::Palette;

/// 行内 Markdown 的可见纯文本（去掉标记，复用 `parse_inline` 的纯文本结果）。
pub fn inline_plain_text(source: &str) -> String {
    parse_inline(source).plain
}

/// 整篇 Markdown 的可见纯文本：逐块取渲染后的纯文本，块之间空一行。
pub fn plain_text(markdown: &str) -> String {
    let doc = MarkdownText::parse(markdown);
    doc.blocks
        .iter()
        .map(block_plain_text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Markdown → HTML 片段（不带样式），选项与所见即所得渲染一致。
/// 高亮 `==x==` 在解析前替换成 `<mark>…</mark>`（pulldown 不解析 `==`，
/// 行内 HTML 原样输出）；代码块与行内代码里的 `==` 保持字面。
pub fn html_fragment(markdown: &str) -> String {
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(&highlight_to_mark(markdown), options()));
    inline_math_spans_to_source(&out)
}

/// pulldown-cmark 把行内公式输出成 `<span class="math math-inline">…</span>`；
/// 按约定写回 `$…$` 源码形式（内容是转义后的纯文本，无嵌套标记）。
fn inline_math_spans_to_source(html: &str) -> String {
    const OPEN: &str = "<span class=\"math math-inline\">";
    if !html.contains(OPEN) {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        rest = &rest[start + OPEN.len()..];
        let Some(end) = rest.find("</span>") else {
            out.push_str(OPEN);
            break;
        };
        out.push('$');
        out.push_str(&rest[..end]);
        out.push('$');
        rest = &rest[end + "</span>".len()..];
    }
    out.push_str(rest);
    out
}

/// 把代码围栏与行内代码之外的 `==x==` 替换成 `<mark>x</mark>`（逐行扫描，
/// 跳过行内代码跨度与链接地址，内容保留 Markdown 以便继续解析行内样式）。
fn highlight_to_mark(markdown: &str) -> String {
    if !markdown.contains("==") {
        return markdown.to_string();
    }
    let mut out = String::with_capacity(markdown.len() + 16);
    let mut in_fence = false;
    let mut fence_marker = String::new();
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !in_fence {
            let marker: String = trimmed.chars().take_while(|ch| *ch == '`' || *ch == '~').collect();
            if marker.len() >= 3 {
                in_fence = true;
                fence_marker = marker;
                out.push_str(line);
                continue;
            }
            out.push_str(&highlight_line_to_mark(line));
            continue;
        }
        // 围栏内原样保留；遇到同级或更长的闭合围栏结束。
        let marker: String = trimmed.chars().take_while(|ch| *ch == fence_marker.chars().next().unwrap_or('`')).collect();
        if marker.len() >= fence_marker.len() && trimmed.len() > marker.len()
            && trimmed[marker.len()..].trim().is_empty()
        {
            in_fence = false;
        }
        out.push_str(line);
    }
    out
}

/// 单行的高亮替换（跳过反引号代码跨度与 `](…)` 链接地址）。
fn highlight_line_to_mark(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 12);
    let mut index = 0usize;
    let mut open: Option<usize> = None;
    while index < bytes.len() {
        match bytes[index] {
            b'`' => {
                // 行内代码跨度整体原样复制。
                let tick_len = bytes[index..].iter().take_while(|&&b| b == b'`').count();
                let Some(end) = line[index + tick_len..].find(&"`".repeat(tick_len)) else {
                    // 未闭合：原样复制剩余部分（含未写入的开标记）。
                    if let Some(open_index) = open.take() {
                        out.push_str(&line[open_index..index]);
                    }
                    out.push_str(&line[index..]);
                    return out;
                };
                if let Some(open_index) = open.take() {
                    out.push_str(&line[open_index..index]);
                }
                let span_end = index + tick_len + end + tick_len;
                out.push_str(&line[index..span_end]);
                index = span_end;
            }
            b']' if index + 1 < bytes.len() && bytes[index + 1] == b'(' => {
                // 链接地址到闭括号：原样复制。
                let Some(end) = line[index..].find(')') else {
                    if let Some(open_index) = open.take() {
                        out.push_str(&line[open_index..index]);
                    }
                    out.push_str(&line[index..]);
                    return out;
                };
                if let Some(open_index) = open.take() {
                    out.push_str(&line[open_index..index]);
                }
                out.push_str(&line[index..=index + end]);
                index += end + 1;
            }
            b'=' if index + 1 < bytes.len() && bytes[index + 1] == b'=' => {
                let escaped = index > 0 && bytes[index - 1] == b'\\';
                if escaped {
                    if open.is_none() {
                        out.push_str("==");
                    }
                    index += 2;
                    continue;
                }
                match open {
                    None => open = Some(index),
                    Some(open_index) => {
                        let inner = &line[open_index + 2..index];
                        if !inner.trim().is_empty() {
                            out.push_str("<mark>");
                            out.push_str(inner);
                            out.push_str("</mark>");
                        } else {
                            out.push_str(&line[open_index..index + 2]);
                        }
                        open = None;
                    }
                }
                index += 2;
            }
            _ => {
                // 非分隔符字符：有开标记时先挂起，凑齐内容再写。
                if open.is_none() {
                    out.push(line[index..].chars().next().unwrap_or('\0'));
                }
                index += line[index..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    if let Some(open_index) = open.take() {
        out.push_str(&line[open_index..]);
    }
    out
}

pub fn css_color(color: Hsla) -> String {
    let rgba: Rgba = color.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = rgba.a.clamp(0.0, 1.0);
    if a >= 0.999 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r}, {g}, {b}, {a:.2})")
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 内嵌 CSS：正文 16px / 1.7、内容最大宽 760px 居中、标题层级与细线、代码块底色、
/// 表格边框、引用竖条；颜色全部取自传入的调色板，字体族与正文排版跟随当前
/// 主题的 `fonts` 覆盖（无自定义主题时与历史输出逐字节一致）。
pub fn export_css(palette: &Palette) -> String {
    use crate::shell::{
        markdown_family_custom, markdown_scale, mono_family_custom, theme_content_width,
        theme_line_height,
    };

    let surface = css_color(palette.surface);
    let prose = css_color(palette.prose);
    let heading = css_color(palette.heading);
    let secondary = css_color(palette.fg_secondary);
    let muted = css_color(palette.fg_muted);
    let border = css_color(palette.border);
    let quote_border = css_color(palette.quote_border);
    let code_bg = css_color(palette.code_bg);
    let inline_code_bg = css_color(palette.inline_code_bg);
    let link = css_color(palette.link);
    let accent = css_color(palette.accent);
    let highlight = css_color(palette.highlight_bg);
    let scheme = if palette.is_dark { "dark" } else { "light" };

    // 字体族：主题未指定时保持历史字体栈（逐字节一致）；指定时输出带引号的字族。
    const PROSE_STACK: &str =
        r#"-apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif"#;
    const MONO_STACK: &str =
        r#"Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace"#;
    // 主题未指定字族时保持历史字体栈（逐字节一致）；指定时输出带引号的字族。
    let prose_family = match markdown_family_custom() {
        Some(family) => css_font_family(family, PROSE_STACK),
        None => PROSE_STACK.to_string(),
    };
    let mono_family_css = match mono_family_custom() {
        Some(family) => css_font_family(family, MONO_STACK),
        None => MONO_STACK.to_string(),
    };

    // 排版数值：随主题字号系数缩放（默认系数 1.0 时数值与历史输出一致）。
    let s = |value: f32| -> String {
        let scaled = value * markdown_scale();
        let rounded = (scaled * 10.0).round() / 10.0;
        if (rounded - rounded.trunc()).abs() < f32::EPSILON {
            format!("{}", rounded as i64)
        } else {
            format!("{rounded:.1}")
        }
    };
    // 正文基础字号已是主题值（markdown_base_size），不再乘字号系数。
    let base_px = {
        let base = crate::shell::markdown_base_size();
        if (base - base.trunc()).abs() < f32::EPSILON {
            format!("{}", base as i64)
        } else {
            format!("{base:.1}")
        }
    };
    let line_mult = format!("{}", theme_line_height());
    let content_width = format!("{}px", theme_content_width() as i64);
    let h1_size = s(30.0);
    let h1_line = s(40.0);
    let h1_mt = s(28.0);
    let h1_mb = s(12.0);
    let h2_size = s(24.0);
    let h2_line = s(32.0);
    let h2_mt = s(24.0);
    let h2_mb = s(10.0);
    let h3_size = s(20.0);
    let h3_line = s(27.0);
    let h4_size = s(17.0);
    let h4_line = s(24.0);
    let h5_size = s(16.0);
    let h5_line = s(22.0);
    let h6_size = s(14.0);
    let h6_line = s(20.0);
    let p_mb = s(14.0);
    let pre_size = s(13.5);
    let table_size = s(14.0);
    let table_line = s(21.0);
    let list_pl = s(26.0);

    format!(
        r#":root {{
  color-scheme: {scheme};
}}
* {{ box-sizing: border-box; }}
html, body {{ margin: 0; padding: 0; background: {surface}; }}
body {{
  color: {prose};
  font-family: {prose_family};
  font-size: {base_px}px;
  line-height: {line_mult};
  -webkit-font-smoothing: antialiased;
}}
.markdown-body {{
  max-width: {content_width};
  margin: 0 auto;
  padding: 48px 24px 96px;
  word-wrap: break-word;
}}
.markdown-body > :first-child {{ margin-top: 0; }}
h1, h2, h3, h4, h5, h6 {{
  color: {heading};
  line-height: 1.35;
  margin-top: 24px;
  margin-bottom: 10px;
}}
h1 {{
  font-size: {h1_size}px;
  font-weight: 700;
  line-height: {h1_line}px;
  margin-top: {h1_mt}px;
  margin-bottom: {h1_mb}px;
  padding-bottom: 8px;
  border-bottom: 1px solid {border};
}}
h2 {{
  font-size: {h2_size}px;
  font-weight: 650;
  line-height: {h2_line}px;
  margin-top: {h2_mt}px;
  margin-bottom: {h2_mb}px;
  padding-bottom: 6px;
  border-bottom: 1px solid {border};
}}
h3 {{ font-size: {h3_size}px; font-weight: 600; line-height: {h3_line}px; margin-top: 20px; margin-bottom: 8px; }}
h4 {{ font-size: {h4_size}px; font-weight: 600; line-height: {h4_line}px; margin-top: 16px; margin-bottom: 6px; }}
h5 {{ font-size: {h5_size}px; font-weight: 600; line-height: {h5_line}px; margin-top: 14px; margin-bottom: 4px; }}
h6 {{ font-size: {h6_size}px; font-weight: 600; line-height: {h6_line}px; margin-top: 12px; margin-bottom: 4px; color: {secondary}; }}
p {{ margin: 0 0 {p_mb}px; line-height: {line_mult}; }}
a {{ color: {link}; text-decoration: none; }}
a:hover {{ text-decoration: underline; }}
strong {{ font-weight: 650; }}
em {{ font-style: italic; }}
del {{ color: {muted}; }}
code {{
  font-family: {mono_family_css};
  font-size: 0.9em;
  background: {inline_code_bg};
  padding: 2px 5px;
  border-radius: 4px;
}}
pre {{
  background: {code_bg};
  border-radius: 6px;
  padding: 12px 14px;
  margin: 16px 0;
  overflow-x: auto;
  font-size: {pre_size}px;
  line-height: 1.6;
}}
pre code {{
  background: transparent;
  padding: 0;
  border-radius: 0;
  font-size: inherit;
}}
blockquote {{
  margin: 16px 0;
  padding: 2px 0 2px 16px;
  border-left: 3px solid {quote_border};
  color: {muted};
}}
blockquote > :last-child {{ margin-bottom: 0; }}
ul, ol {{ margin: 0 0 {p_mb}px; padding-left: {list_pl}px; }}
li {{ margin: 4px 0; }}
li > p {{ margin: 0 0 4px; }}
input[type="checkbox"] {{ margin: 0 6px 0 0; vertical-align: middle; }}
li:has(> input[type="checkbox"]) {{ list-style: none; margin-left: -20px; }}
table {{
  border-collapse: collapse;
  margin: 16px 0;
  font-size: {table_size}px;
  line-height: {table_line}px;
  display: block;
  overflow-x: auto;
}}
th, td {{
  border: 1px solid {border};
  padding: 6px 12px;
  vertical-align: top;
}}
th {{ background: {code_bg}; font-weight: 600; }}
hr {{ border: none; border-top: 1px solid {accent}; opacity: 0.35; margin: 20px 0; }}
img {{ max-width: 100%; height: auto; border-radius: 4px; }}
.math-display {{ text-align: center; margin: 16px 0; }}
.math-display svg {{ max-width: 100%; }}
mark {{ background: {highlight}; color: inherit; padding: 0 2px; border-radius: 3px; }}
figure {{ margin: 16px 0; }}
figcaption {{ color: {secondary}; font-size: 13px; line-height: 18px; margin-top: 6px; }}
@media print {{
  * {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }}
  .markdown-body {{ max-width: none; padding: 0; }}
  h1, h2, h3 {{ break-after: avoid; page-break-after: avoid; }}
  pre, table, blockquote, img, tr {{ break-inside: avoid; page-break-inside: avoid; }}
  pre {{ overflow-x: hidden; white-space: pre-wrap; word-wrap: break-word; overflow-wrap: anywhere; }}
  pre code {{ white-space: pre-wrap; }}
  table {{ display: table; width: 100%; overflow-x: visible; }}
  thead {{ display: table-header-group; }}
}}
"#
    )
}

/// 导出 CSS 的主题字族：带引号输出并按字体种类降级；含引号 / 反斜杠的
/// 非法字族回退默认栈（调用方在主题未指定字族时直接用历史字体栈）。
fn css_font_family(family: &str, default_stack: &str) -> String {
    if family.contains('"') || family.contains('\\') {
        return default_stack.to_string();
    }
    let fallback = if default_stack.ends_with("monospace") {
        "monospace"
    } else {
        "sans-serif"
    };
    format!("\"{family}\", {fallback}")
}

/// 生成完整 HTML 文档：标题 + 当前主题 CSS + 正文 HTML（图片保持相对路径）。
pub fn html_document(title: &str, markdown: &str, palette: &Palette) -> String {
    html_document_with_extra_css(title, markdown, palette, "")
}

/// 导出图片用：正文占满版面（去掉居中与内边距），内容宽度即 WebView 宽度；
/// 隐藏滚动条，避免长文档因滚动条挤压导致内容宽度变窄；
/// 其余样式与导出 HTML / PDF 完全一致（固定浅色调色板）。
pub fn html_document_for_image(title: &str, markdown: &str, palette: &Palette) -> String {
    html_document_with_extra_css(
        title,
        markdown,
        palette,
        "\n.markdown-body { max-width: none; padding: 0; }\n::-webkit-scrollbar { width: 0; height: 0; }",
    )
}

/// 内部：`extra_css` 插在 `@media print` 之前的屏幕样式区（为空时输出与历史版本逐字节一致）。
fn html_document_with_extra_css(
    title: &str,
    markdown: &str,
    palette: &Palette,
    extra_css: &str,
) -> String {
    let body = html_fragment(markdown);
    let mut css = export_css(palette);
    if !extra_css.is_empty() {
        match css.find("@media print") {
            Some(ix) => css.insert_str(ix, &format!("{extra_css}\n")),
            None => css.push_str(extra_css),
        }
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>\n{}</style>\n</head>\n<body>\n<article class=\"markdown-body\">\n{}</article>\n</body>\n</html>\n",
        escape_html(title),
        css,
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT};

    const SAMPLE: &str = r#"# 标题

一段带 **加粗**、*斜体*、`行内代码` 和 [链接](https://example.com) 的正文。

- 第一项
- 第二项
  - 嵌套项

1. 有序一
2. 有序二

> 引用文字

```rust
fn main() {
    println!("hi");
}
```

| 名称 | 说明 |
| :--- | ---: |
| A | 第一行 |
| B | 第二行 |

---

![示意图](assets/pic.png)
"#;

    #[test]
    fn highlight_exports_as_mark_and_code_keeps_literal() {
        let html = html_fragment("正文 ==高亮== 尾\n\n`==代码==`\n\n```\n==块==\n```\n");
        assert!(html.contains("<mark>高亮</mark>"), "{html}");
        assert!(html.contains("==代码=="), "行内代码里的 == 保持字面: {html}");
        assert!(html.contains("==块=="), "代码块里的 == 保持字面: {html}");
        // 链接地址里的 == 不受影响
        let html = html_fragment("[链接](https://x.test/?a==b)\n");
        assert!(html.contains("https://x.test/?a==b"), "{html}");
        // 带样式的正文继续解析（<mark> 内的粗体）
        let html = html_fragment("==**加粗高亮**==\n");
        assert!(html.contains("<mark><strong>加粗高亮</strong></mark>"), "{html}");
    }

    #[test]
    fn inline_math_exports_as_source_form() {
        let html = html_fragment("质能方程 $E = mc^2$ 与价格 $5 and $10。\n");
        assert!(
            html.contains("质能方程 $E = mc^2$ 与价格 $5 and $10。"),
            "行内公式应输出 $…$ 源码形式、价格保持普通文字: {html}"
        );
    }

    #[test]
    fn plain_text_strips_markers_per_block() {
        let text = plain_text("# 标题\n\n一段带 **加粗**、`代码` 的正文。\n\n- 项目一\n- 项目二\n");
        assert!(text.contains("标题"));
        assert!(!text.contains('#'));
        assert!(text.contains("一段带 加粗、代码 的正文。"));
        assert!(text.contains("项目一"));
        assert!(!text.contains("- 项目"));
        assert_eq!(inline_plain_text("**粗体** 与 *斜体*"), "粗体 与 斜体");
    }

    #[test]
    fn html_fragment_contains_expected_markup_without_style() {
        let fragment = html_fragment("## 小标题\n\n- a\n- b\n\n| x | y |\n| - | - |\n| 1 | 2 |\n");
        assert!(fragment.contains("<h2>小标题</h2>"));
        assert!(fragment.contains("<ul>"));
        assert!(fragment.contains("<li>a</li>"));
        assert!(fragment.contains("<table>"));
        assert!(!fragment.contains("<style>"));
    }

    #[test]
    fn html_document_embeds_css_and_keeps_relative_images() {
        let html = html_document("测试 <标题>", SAMPLE, &LIGHT);
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<title>测试 &lt;标题&gt;</title>"));
        assert!(html.contains("max-width: 760px"));
        assert!(html.contains("font-size: 16px"));
        assert!(html.contains("line-height: 1.7"));
        assert!(html.contains("<h1>标题</h1>"));
        assert!(html.contains("<ul>"));
        assert!(html.contains("<ol>"));
        assert!(html.contains("<blockquote>"));
        assert!(html.contains("<pre><code class=\"language-rust\">"));
        assert!(html.contains("<table>"));
        assert!(html.contains("<th style=\"text-align: left\">名称</th>"));
        assert!(html.contains("<td style=\"text-align: right\">第二行</td>"));
        assert!(html.contains("<hr />"));
        assert!(html.contains("<img src=\"assets/pic.png\" alt=\"示意图\" />"));
        assert!(html.contains("border-left: 3px solid"));
        assert!(html.contains("background: #f3f4f6"), "代码块底色应取亮色主题 code_bg");
        assert!(html.contains("color-scheme: light"));
    }

    #[test]
    fn dark_palette_changes_export_colors() {
        let light = html_document("t", "正文", &LIGHT);
        let dark = html_document("t", "正文", &DARK);
        assert!(light != dark);
        assert!(dark.contains("color-scheme: dark"));
        assert!(dark.contains(&css_color(DARK.surface)));
        assert!(dark.contains(&css_color(DARK.code_bg)));
        assert!(!dark.contains("background: #f3f4f6"));
    }

    #[test]
    fn export_sample_file_for_manual_inspection() {
        // 生成一份供 Read 检查的样例文件（验证任务用，不影响其它测试）。
        let path = std::path::Path::new("/tmp/pd-editor-dev/export-unit-sample.html");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let html = html_document("PdEditor 导出样例", SAMPLE, &LIGHT);
        std::fs::write(path, html).unwrap();
    }

    #[test]
    fn export_long_sample_for_pdf_check() {
        // 若存在本地长文档（仅验证环境有），生成对应 HTML 供 PDF 诊断工具使用；否则跳过。
        let md_path = std::path::Path::new("/tmp/pd-editor-dev/pdf-ws/pdf-export-test.md");
        let Ok(markdown) = std::fs::read_to_string(md_path) else {
            return;
        };
        let html = html_document("PDF 导出测试文档", &markdown, &LIGHT);
        let out = "/tmp/pd-editor-dev/pdf-ws/pdf-export-test.html";
        std::fs::write(out, html).unwrap();
        println!("written {out}");
    }

    #[test]
    fn print_css_added_without_changing_screen_output() {
        let html = html_document("t", SAMPLE, &LIGHT);
        let (screen, print) = html
            .split_once("@media print")
            .expect("应包含 @media print 打印块");
        // 屏幕部分保持原样：关键排版规则仍在，且不出现打印专用属性。
        assert!(screen.contains("max-width: 760px"));
        assert!(screen.contains("padding: 48px 24px 96px"));
        assert!(screen.contains("overflow-x: auto"));
        assert!(screen.contains("background: #f3f4f6"));
        assert!(!screen.contains("break-after"));
        assert!(!screen.contains("print-color-adjust"));
        // 打印部分：强制背景色、标题不与后文断页、块不内部分页、代码换行、表格重复表头。
        assert!(print.contains("print-color-adjust: exact"));
        assert!(print.contains("break-after: avoid"));
        assert!(print.contains("break-inside: avoid"));
        assert!(print.contains("table-header-group"));
        assert!(print.contains("white-space: pre-wrap"));
        assert!(print.contains("max-width: none"));
        // @media print 只出现一次。
        assert_eq!(html.matches("@media print").count(), 1);
    }

    #[test]
    fn image_variant_adds_full_width_css_without_changing_base_output() {
        let base = html_document("t", SAMPLE, &LIGHT);
        let image = html_document_for_image("t", SAMPLE, &LIGHT);
        // 基础导出保持原样：正文居中与内边距仍在，全宽规则只出现在打印块里（1 次）。
        assert_eq!(base.matches("max-width: none").count(), 1);
        assert_eq!(base.matches("padding: 48px 24px 96px").count(), 1);
        // 图片变体：在屏幕样式区（@media print 之前）追加全宽与隐藏滚动条规则，其余内容一致。
        let image_screen = image.split_once("@media print").unwrap().0;
        assert!(image_screen.contains("max-width: none"));
        assert!(image_screen.contains(".markdown-body { max-width: none; padding: 0; }"));
        assert!(image_screen.contains("::-webkit-scrollbar"));
        assert_eq!(image.matches("max-width: none").count(), 2);
        assert_eq!(
            image.replace(
                "\n.markdown-body { max-width: none; padding: 0; }\n::-webkit-scrollbar { width: 0; height: 0; }\n",
                ""
            ),
            base
        );
    }
}
