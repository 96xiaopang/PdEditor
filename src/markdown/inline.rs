//! 行内 Markdown 解析的兼容封装：把 `InlineDoc` 的“可见文字 + 隐藏标记”结果
//! 映射为旧的 `Inline` / `InlineRun` 视图，供活动块源码高亮与布局命中继续使用。

use std::ops::Range;

use gpui_kit::{FontStyle, FontWeight, HighlightStyle, StrikethroughStyle, px};

use crate::markdown::inline_doc::{InlineDoc, Segment};
use crate::shell::{FONT_WEIGHT_BOLD, STROKE_WIDTH};
use crate::theme::Palette;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub highlight: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug)]
pub struct InlineRun {
    pub text: String,
    /// 在源文本中的字节范围（源码映射与兼容渲染使用）。
    #[allow(dead_code)]
    pub range: Range<usize>,
    pub style: InlineStyle,
}

#[derive(Clone, Debug, Default)]
pub struct Inline {
    /// 渲染用纯文本：与 `InlineDoc.plain` 完全一致。
    pub plain: String,
    pub runs: Vec<InlineRun>,
    /// `plain` 中的可点击范围与其 URL。
    #[allow(dead_code)]
    pub links: Vec<(Range<usize>, String)>,
}

pub fn parse_inline(source: &str) -> Inline {
    let doc = InlineDoc::parse(source, None);
    let runs = doc
        .segments
        .iter()
        .filter_map(|segment| match segment {
            Segment::Text {
                text, style, src, ..
            } => Some(InlineRun {
                text: text.clone(),
                range: src.clone(),
                style: InlineStyle {
                    bold: style.bold,
                    italic: style.italic,
                    strike: style.strike,
                    code: style.code,
                    highlight: style.highlight,
                    link: style.link.clone().or_else(|| style.image.clone()),
                },
            }),
            Segment::Mark { .. } => None,
        })
        .collect();
    let links = doc
        .links()
        .into_iter()
        .map(|link| (link.range, link.url))
        .collect();
    Inline {
        plain: doc.plain,
        runs,
        links,
    }
}

/// `plain` 中每个 run 的字节范围与原样式（兼容封装与诊断使用）。
#[allow(dead_code)]
pub fn plain_runs(inline: &Inline) -> Vec<(Range<usize>, &InlineStyle)> {
    let mut out = Vec::with_capacity(inline.runs.len());
    let mut offset = 0usize;
    for run in &inline.runs {
        let end = offset + run.text.len();
        out.push((offset..end, &run.style));
        offset = end;
    }
    out
}

/// 把行内样式换算成 gpui 的 `HighlightStyle`（颜色来自当前调色板）。
/// 行内代码的字号与字体族需要靠 `TextRun` 表达，这里只处理样式与颜色。
#[allow(dead_code)]
pub fn style_to_highlight(style: &InlineStyle, palette: &Palette) -> HighlightStyle {
    let mut highlight = HighlightStyle::default();
    if style.bold {
        highlight.font_weight = Some(FontWeight(FONT_WEIGHT_BOLD));
    }
    if style.italic {
        highlight.font_style = Some(FontStyle::Italic);
    }
    if style.strike {
        highlight.strikethrough = Some(StrikethroughStyle {
            thickness: px(STROKE_WIDTH),
            color: Some(palette.fg_muted),
        });
    }
    if style.code {
        highlight.color = Some(palette.prose);
        highlight.background_color = Some(palette.inline_code_bg);
    }
    if style.highlight {
        highlight.background_color = Some(palette.highlight_bg);
    }
    if style.link.is_some() {
        highlight.color = Some(palette.link);
    }
    highlight
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with<'a>(inline: &'a Inline, needle: &str) -> &'a InlineRun {
        inline
            .runs
            .iter()
            .find(|run| run.text.contains(needle))
            .unwrap_or_else(|| panic!("no run containing {needle:?} in {:?}", inline.plain))
    }

    fn assert_plain_matches_runs(inline: &Inline) {
        let joined: String = inline.runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(joined, inline.plain);
    }

    #[test]
    fn nested_styles() {
        let inline = parse_inline("**粗体与 *斜体* 和 ~~删除~~**");
        assert_eq!(inline.plain, "粗体与 斜体 和 删除");
        assert_plain_matches_runs(&inline);
        let bold = run_with(&inline, "粗体与");
        assert!(bold.style.bold && !bold.style.italic && !bold.style.strike);
        let italic = run_with(&inline, "斜体");
        assert!(italic.style.bold && italic.style.italic);
        let strike = run_with(&inline, "删除");
        assert!(strike.style.bold && strike.style.strike);
    }

    #[test]
    fn link_with_bold_text() {
        let inline = parse_inline("[**粗体链接**](https://example.com \"标题\")");
        assert_eq!(inline.plain, "粗体链接");
        assert_eq!(inline.links, vec![(0..12, "https://example.com".to_string())]);
        let run = run_with(&inline, "粗体链接");
        assert!(run.style.bold);
        assert_eq!(run.style.link.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn inline_code_with_stars() {
        let inline = parse_inline("前 `a * b * c` 后");
        assert_eq!(inline.plain, "前 a * b * c 后");
        let code = run_with(&inline, "a * b * c");
        assert!(code.style.code && !code.style.italic);
        let source = "前 `a * b * c` 后";
        // 代码段可见文字的源码范围是去掉反引号的内部内容。
        assert_eq!(source.get(code.range.clone()), Some("a * b * c"));
    }

    #[test]
    fn escapes_are_decoded_with_source_range() {
        let source = "\\*不是斜体\\* 与 \\[方括号\\]";
        let inline = parse_inline(source);
        assert_eq!(inline.plain, "*不是斜体* 与 [方括号]");
        assert_plain_matches_runs(&inline);
        for run in &inline.runs {
            assert!(!run.style.italic);
            assert!(run.style.link.is_none());
            assert!(source.is_char_boundary(run.range.start));
            assert!(source.is_char_boundary(run.range.end));
            assert!(run.range.end <= source.len());
        }
    }

    #[test]
    fn hard_and_soft_breaks() {
        let hard = parse_inline("第一行  \n第二行");
        assert_eq!(hard.plain, "第一行\n第二行");
        let newline = run_with(&hard, "\n");
        assert_eq!(hard.runs.iter().filter(|r| r.text == "\n").count(), 1);
        assert_eq!(hard.runs.iter().filter(|r| r.text == " ").count(), 0);
        assert_eq!(newline.text, "\n");

        // 中日韩之间的软换行完全隐藏
        let soft_cjk = parse_inline("第一行\n第二行");
        assert_eq!(soft_cjk.plain, "第一行第二行");
        assert_eq!(soft_cjk.runs.iter().filter(|r| r.text == " ").count(), 0);
        assert_plain_matches_runs(&soft_cjk);

        // 非中日韩之间的软换行显示为一个空格
        let soft = parse_inline("foo\nbar");
        assert_eq!(soft.plain, "foo bar");
        assert_eq!(soft.runs.iter().filter(|r| r.text == " ").count(), 1);
        assert_plain_matches_runs(&soft);
    }

    #[test]
    fn inline_image_renders_as_alt_text_link() {
        let inline = parse_inline("前 ![描述](assets/a.png) 后");
        assert_eq!(inline.plain, "前 描述 后");
        let image = run_with(&inline, "描述");
        assert_eq!(image.style.link.as_deref(), Some("assets/a.png"));
        assert_eq!(inline.links, vec![(4..10, "assets/a.png".to_string())]);
    }

    #[test]
    fn inline_html_tags_are_hidden() {
        let inline = parse_inline("a <span class=\"x\">文本</span> c");
        assert_eq!(inline.plain, "a 文本 c");
        assert_plain_matches_runs(&inline);
        assert!(inline.runs.iter().all(|run| run.style.bold == false && run.style.link.is_none()));
    }

    #[test]
    fn link_reference_definition_falls_back_to_source() {
        let source = "[id]: https://example.com";
        let inline = parse_inline(source);
        assert_eq!(inline.plain, source);
        assert_eq!(inline.runs.len(), 1);
        assert_eq!(inline.runs[0].range, 0..source.len());
    }

    #[test]
    fn footnote_definition_and_reference_stay_verbatim() {
        let definition = parse_inline("[^1]: 脚注定义");
        assert_eq!(definition.plain, "[^1]: 脚注定义");
        assert_plain_matches_runs(&definition);

        let reference = parse_inline("参见[^1]。");
        assert_eq!(reference.plain, "参见[^1]。");
        assert_plain_matches_runs(&reference);
    }

    #[test]
    fn strike_style() {
        let inline = parse_inline("~~删除~~");
        assert_eq!(inline.plain, "删除");
        assert!(run_with(&inline, "删除").style.strike);
    }

    #[test]
    fn style_to_highlight_maps_fields() {
        let palette = &crate::theme::LIGHT;
        let inline = parse_inline("**粗 *斜* ~~删~~ `码` [链](https://x.test)**");
        let bold = style_to_highlight(&run_with(&inline, "粗").style, palette);
        assert_eq!(bold.font_weight, Some(FontWeight(650.0)));
        let italic = style_to_highlight(&run_with(&inline, "斜").style, palette);
        assert_eq!(italic.font_style, Some(FontStyle::Italic));
        let strike = style_to_highlight(&run_with(&inline, "删").style, palette);
        assert_eq!(
            strike.strikethrough,
            Some(StrikethroughStyle {
                thickness: px(STROKE_WIDTH),
                color: Some(palette.fg_muted),
            })
        );
        let code = style_to_highlight(&run_with(&inline, "码").style, palette);
        assert_eq!(code.color, Some(palette.prose));
        assert_eq!(code.background_color, Some(palette.inline_code_bg));
        let link = style_to_highlight(&run_with(&inline, "链").style, palette);
        assert_eq!(link.color, Some(palette.link));
        assert_eq!(link.font_weight, Some(FontWeight(650.0)));
    }

    #[test]
    fn plain_is_concatenation_of_runs() {
        for source in [
            "普通文本",
            "**粗体** 与 *斜体*",
            "`code` 和 [链接](https://x.test)",
            "第一行\n第二行\n\n第三行",
            "",
        ] {
            let inline = parse_inline(source);
            assert_plain_matches_runs(&inline);
            let offsets = plain_runs(&inline);
            assert_eq!(offsets.len(), inline.runs.len());
            if let Some((last, _)) = offsets.last() {
                assert_eq!(last.end, inline.plain.len());
            }
        }
    }
}
