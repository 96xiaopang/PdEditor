//! 自定义主题文件：`<设置目录>/themes/<名字>.json` 的解析、校验与合并。
//!
//! 设计目标：易读、可只写想改的字段（其余继承内置默认值）；任何坏输入
//! （非法 JSON、字段类型不对、颜色格式非法、字体未安装）都按字段回退默认值
//! 并记入 warnings，绝不 panic、绝不让「半套生效」——解析失败的文件整体
//! 按默认值处理并在候选列表里显示警告。
//!
//! 文件格式（详见 docs/THEMES.md）：
//! ```json
//! {
//!   "name": "纸墨",
//!   "appearance": "light",
//!   "colors": { "surface": "#faf6ef", "accent": "#8a5a2b" },
//!   "fonts": { "mono_family": "Courier New", "base_size": 17 }
//! }
//! ```

use std::path::{Path, PathBuf};

use gpui_kit::{Hsla, Rgba};

use super::palette::{Palette, COLOR_FIELDS, set_palette_field};
use super::{DARK, LIGHT};

/// 内置主题在设置里的 id。
pub const BUILTIN_ID: &str = "builtin";

/// 主题适配的外观：`light` / `dark` / `both`（一份文件同时作为两套可选）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    Both,
}

impl Appearance {
    /// 是否能用于指定模式。
    pub fn matches(self, dark: bool) -> bool {
        match self {
            Appearance::Light => !dark,
            Appearance::Dark => dark,
            Appearance::Both => true,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Appearance::Light),
            "dark" => Some(Appearance::Dark),
            "both" => Some(Appearance::Both),
            _ => None,
        }
    }

}

/// `fonts` 段的原始值（全部可选；数值范围的合法区间见常量）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeFontsSpec {
    pub ui_family: Option<String>,
    pub mono_family: Option<String>,
    pub markdown_family: Option<String>,
    pub base_size: Option<f32>,
    pub line_height: Option<f32>,
    pub content_width: Option<f32>,
}

/// 正文字号的合法区间（px）。
pub const BASE_SIZE_RANGE: (f32, f32) = (12.0, 28.0);
/// 正文行高的合法区间（倍数）。
pub const LINE_HEIGHT_RANGE: (f32, f32) = (1.2, 2.5);
/// 正文列宽的合法区间（px）。
pub const CONTENT_WIDTH_RANGE: (f32, f32) = (480.0, 1200.0);

/// 一个已解析的主题文件。`colors` 只保留键名合法且颜色可解析的字段；
/// `palette_light` / `palette_dark` 是按内置默认值合并后的成品（leak 成
/// `'static`，便于 `palette(cx)` 返回 `&'static Palette`；外观不支持的模式为 None）。
#[derive(Clone, Debug)]
pub struct ThemeFile {
    /// 文件名去扩展名；设置项 `theme_light` / `theme_dark` 存这个。
    pub id: String,
    /// 显示名（`name` 字段；缺省用 id）。
    pub name: String,
    pub appearance: Appearance,
    /// 主题文件所在路径（「在 Finder 中显示」用）。
    pub file: PathBuf,
    /// 解析与字体校验的全部警告（按字段顺序）。
    pub warnings: Vec<String>,
    pub fonts: ThemeFontsSpec,
    /// 合并后的浅色调色板（appearance 为 Dark 时为 None）。
    pub palette_light: Option<&'static Palette>,
    /// 合并后的深色调色板（appearance 为 Light 时为 None）。
    pub palette_dark: Option<&'static Palette>,
}

impl ThemeFile {
    /// 指定模式是否有可用的合并调色板（builtin 与外观匹配的自定义主题返回 true）。
    pub fn supports(&self, dark: bool) -> bool {
        self.appearance.matches(dark)
    }
}

/// 解析 `#rgb`（6 / 8 位十六进制，可带 `#` 前缀）为 Hsla。
/// 换算走 gpui 的 `Rgba -> Hsla`，与内置调色板的 const 换算逐位一致。
pub fn parse_hex_color(raw: &str) -> Option<Hsla> {
    let text = raw.trim().trim_start_matches('#');
    if text.len() != 6 && text.len() != 8 {
        return None;
    }
    if !text.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(text, 16).ok()?;
    let rgba: Rgba = if text.len() == 6 {
        gpui_kit::rgb(value)
    } else {
        gpui_kit::rgba(value)
    };
    Some(rgba.into())
}

/// 解析一个主题文件文本。永不失败：JSON 坏掉时整体回退默认值并带警告。
pub fn parse_theme_file(id: &str, file: &Path, raw: &str) -> ThemeFile {
    let mut warnings = Vec::new();
    let parsed: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(err) => {
            warnings.push(format!("JSON 解析失败：{err}；全部字段按默认值"));
            return ThemeFile {
                id: id.to_string(),
                name: id.to_string(),
                appearance: Appearance::Both,
                file: file.to_path_buf(),
                warnings,
                fonts: ThemeFontsSpec::default(),
                palette_light: Some(leak_palette(*&LIGHT)),
                palette_dark: Some(leak_palette(*&DARK)),
            };
        }
    };
    let object = match parsed.as_object() {
        Some(object) => object,
        None => {
            warnings.push("顶层必须是 JSON 对象；全部字段按默认值".to_string());
            return ThemeFile {
                id: id.to_string(),
                name: id.to_string(),
                appearance: Appearance::Both,
                file: file.to_path_buf(),
                warnings,
                fonts: ThemeFontsSpec::default(),
                palette_light: Some(leak_palette(*&LIGHT)),
                palette_dark: Some(leak_palette(*&DARK)),
            };
        }
    };

    // name：缺省 / 非字符串 / 空白时用文件名。
    let name = match object.get("name") {
        None => id.to_string(),
        Some(value) => match value.as_str().map(str::trim) {
            Some(text) if !text.is_empty() => text.to_string(),
            _ => {
                warnings.push("name 为空或不是字符串，已用文件名代替".to_string());
                id.to_string()
            }
        },
    };

    // appearance：缺省 / 非法值回退 both（两种模式都可选）。
    let appearance = match object.get("appearance") {
        None => Appearance::Both,
        Some(value) => match value.as_str().and_then(Appearance::parse) {
            Some(value) => value,
            None => {
                warnings.push(format!(
                    "appearance 应为 \"light\" / \"dark\" / \"both\"，得到 {value}；已按 both 处理"
                ));
                Appearance::Both
            }
        },
    };

    // colors：逐字段解析；未知键与非法值记警告并忽略该字段。
    let mut colors: Vec<(&'static str, Hsla)> = Vec::new();
    match object.get("colors") {
        None => {}
        Some(value) => match value.as_object() {
            Some(entries) => {
                for (key, raw) in entries {
                    let Some(&field) = COLOR_FIELDS.iter().find(|(name, _)| *name == key).map(|(name, _)| name)
                    else {
                        warnings.push(format!("colors.{key} 不是有效的颜色字段，已忽略"));
                        continue;
                    };
                    match raw.as_str().and_then(parse_hex_color) {
                        Some(color) => colors.push((field, color)),
                        None => warnings.push(format!(
                            "colors.{key} 应为 \"#rrggbb\" 或 \"#rrggbbaa\" 颜色值，已忽略该字段"
                        )),
                    }
                }
            }
            None => warnings.push("colors 应为 JSON 对象；颜色全部按默认值".to_string()),
        },
    }

    let fonts = parse_fonts(object.get("fonts"), &mut warnings);

    let mut theme = ThemeFile {
        id: id.to_string(),
        name,
        appearance,
        file: file.to_path_buf(),
        warnings,
        fonts,
        palette_light: None,
        palette_dark: None,
    };
    resolve_palettes(&mut theme, &colors);
    theme
}

/// `fonts` 段：逐字段解析，类型不对 / 数值越界回退默认并记警告。
fn parse_fonts(value: Option<&serde_json::Value>, warnings: &mut Vec<String>) -> ThemeFontsSpec {
    let Some(value) = value else {
        return ThemeFontsSpec::default();
    };
    let Some(entries) = value.as_object() else {
        warnings.push("fonts 应为 JSON 对象；字体与排版全部按默认值".to_string());
        return ThemeFontsSpec::default();
    };
    let mut fonts = ThemeFontsSpec::default();
    for (key, raw) in entries {
        match key.as_str() {
            "ui_family" | "mono_family" | "markdown_family" => {
                match raw.as_str().map(str::trim) {
                    Some(text) if !text.is_empty() => {
                        let slot = match key.as_str() {
                            "ui_family" => &mut fonts.ui_family,
                            "mono_family" => &mut fonts.mono_family,
                            _ => &mut fonts.markdown_family,
                        };
                        *slot = Some(text.to_string());
                    }
                    _ => warnings.push(format!("fonts.{key} 应为非空字符串，已忽略")),
                }
            }
            "base_size" | "line_height" | "content_width" => {
                let (range, label, unit) = match key.as_str() {
                    "base_size" => (BASE_SIZE_RANGE, "正文字号", "px"),
                    "line_height" => (LINE_HEIGHT_RANGE, "正文行高", "倍"),
                    _ => (CONTENT_WIDTH_RANGE, "正文列宽", "px"),
                };
                match raw.as_f64() {
                    Some(number) if number.is_finite() && number >= 0.0 => {
                        let value = number as f32;
                        if value < range.0 || value > range.1 {
                            warnings.push(format!(
                                "fonts.{key}（{label}）超出 {}–{} {unit}，已忽略",
                                range.0, range.1
                            ));
                        } else {
                            match key.as_str() {
                                "base_size" => fonts.base_size = Some(value),
                                "line_height" => fonts.line_height = Some(value),
                                _ => fonts.content_width = Some(value),
                            }
                        }
                    }
                    _ => warnings.push(format!("fonts.{key} 应为数字，已忽略")),
                }
            }
            _ => warnings.push(format!("fonts.{key} 不是有效的字体字段，已忽略")),
        }
    }
    fonts
}

/// 字体族校验：未安装的字段整体忽略并记警告（gpui 对缺失字族做文本布局会 panic，
/// 这里在校验阶段就剔除）。`is_installed` 由调用方用文本系统实现。
pub fn validate_fonts(theme: &mut ThemeFile, is_installed: &dyn Fn(&str) -> bool) {
    let mut drop = |slot: &mut Option<String>, label: &str| {
        if let Some(family) = slot
            && !is_installed(family)
        {
            warnings_push(&mut theme.warnings, format!("字体 {label} \"{family}\" 未安装，已忽略"));
            *slot = None;
        }
    };
    drop(&mut theme.fonts.ui_family, "ui_family");
    drop(&mut theme.fonts.mono_family, "mono_family");
    drop(&mut theme.fonts.markdown_family, "markdown_family");
}

fn warnings_push(warnings: &mut Vec<String>, message: String) {
    if !warnings.iter().any(|existing| *existing == message) {
        warnings.push(message);
    }
}

/// 把解析出的颜色合并到内置默认值上，按外观生成浅 / 深成品调色板（leak 成 `'static`）。
fn resolve_palettes(theme: &mut ThemeFile, colors: &[(&'static str, Hsla)]) {
    let merge = |base: &Palette| {
        let mut merged = *base;
        for (key, value) in colors {
            set_palette_field(&mut merged, key, *value);
        }
        merged
    };
    theme.palette_light = theme
        .appearance
        .matches(false)
        .then(|| leak_palette(merge(&super::LIGHT)));
    theme.palette_dark = theme
        .appearance
        .matches(true)
        .then(|| leak_palette(merge(&super::DARK)));
}

fn leak_palette(value: Palette) -> &'static Palette {
    Box::leak(Box::new(value))
}

/// 扫描主题目录（`<设置目录>/themes/*.json`），按文件名排序。
/// 字体校验走 `is_installed`（调用方提供文本系统探测）。
pub fn scan_theme_dir(dir: &Path, is_installed: &dyn Fn(&str) -> bool) -> Vec<ThemeFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let id = stem.to_string();
        let raw = std::fs::read_to_string(&path).unwrap_or_default();
        let mut theme = parse_theme_file(&id, &path, &raw);
        if raw.is_empty() {
            theme
                .warnings
                .insert(0, format!("无法读取 {}，全部字段按默认值", path.display()));
        }
        validate_fonts(&mut theme, is_installed);
        // 带警告但无可用外观的主题（理论上不会发生）：按 both 处理。
        if theme.palette_light.is_none() && theme.palette_dark.is_none() {
            theme.appearance = Appearance::Both;
            resolve_palettes(&mut theme, &[]);
        }
        out.push(theme);
    }
    out
}

/// 把 `fonts` 覆盖值应用为编号后的 `'static` 字符串（字体切换很少发生，leak 可接受）。
fn leak_str(value: &str) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

/// 主题字体应用到 shell 层的请求载荷。
pub struct FontApply {
    pub ui_family: Option<&'static str>,
    pub mono_family: Option<&'static str>,
    pub markdown_family: Option<&'static str>,
    pub base_size: Option<f32>,
    pub line_height: Option<f32>,
    pub content_width: Option<f32>,
}

impl FontApply {
    /// 从当前模式选中的主题提取字体覆盖（builtin 返回全 None）。
    pub fn from_theme(theme: Option<&ThemeFile>) -> Self {
        let Some(theme) = theme else {
            return Self {
                ui_family: None,
                mono_family: None,
                markdown_family: None,
                base_size: None,
                line_height: None,
                content_width: None,
            };
        };
        let fonts = &theme.fonts;
        Self {
            ui_family: fonts.ui_family.as_deref().map(leak_str),
            mono_family: fonts.mono_family.as_deref().map(leak_str),
            markdown_family: fonts.markdown_family.as_deref().map(leak_str),
            base_size: fonts.base_size,
            line_height: fonts.line_height,
            content_width: fonts.content_width,
        }
    }
}

// ---- 单测（不依赖 gpui App 上下文） ----

#[cfg(test)]
mod tests {
    // 注意：不要 use super::*（gpui 生成的巨型 IconName 枚举会让 rustc 递归溢出）。
    use super::{parse_hex_color, parse_theme_file, Appearance, ThemeFile};
    use crate::theme::palette::{palette_field, set_palette_field, COLOR_FIELDS};
    use crate::theme::{DARK, LIGHT};

    const VALID: &str = r##"{
        "name": "纸墨",
        "appearance": "light",
        "colors": {"surface": "#faf6ef", "accent": "#8a5a2b", "syntax_string": "#2e7d43"},
        "fonts": {"mono_family": "Courier New", "base_size": 17.5, "line_height": 1.9, "content_width": 880}
    }"##;

    #[test]
    fn parse_hex_color_accepts_six_and_eight_digits() {
        assert!(parse_hex_color("#1d6fb8").is_some());
        assert!(parse_hex_color("1D6FB8").is_some());
        assert!(parse_hex_color("#1d6fb8cc").is_some());
        assert!(parse_hex_color("").is_none());
        assert!(parse_hex_color("#12345").is_none());
        assert!(parse_hex_color("#12345g").is_none());
        assert!(parse_hex_color("#1234567").is_none());
        assert!(parse_hex_color("zzzzzz").is_none());
        // 与内置调色板的 const 换算逐位一致（浅色 accent）。
        assert_eq!(
            parse_hex_color("#1d6fb8").unwrap(),
            palette_field(&LIGHT, "accent").unwrap()
        );
    }

    #[test]
    fn full_file_parses_and_merges_over_defaults() {
        let theme = parse_theme_file("paper", std::path::Path::new("/tmp/paper.json"), VALID);
        assert_eq!(theme.name, "纸墨");
        assert_eq!(theme.appearance, Appearance::Light);
        assert!(theme.warnings.is_empty(), "{:?}", theme.warnings);
        // 浅色可用且覆盖生效；深色不可用。
        let light = theme.palette_light.expect("浅色调色板应存在");
        assert!(theme.palette_dark.is_none());
        assert_eq!(
            palette_field(light, "surface").unwrap(),
            parse_hex_color("#faf6ef").unwrap()
        );
        assert_eq!(
            palette_field(light, "accent").unwrap(),
            parse_hex_color("#8a5a2b").unwrap()
        );
        assert_eq!(
            palette_field(light, "syntax_string").unwrap(),
            palette_field(&LIGHT, "syntax_string").unwrap()
        );
        // 未指定的字段继承内置默认值。
        assert_eq!(palette_field(light, "chrome"), Some(LIGHT.chrome));
        assert_eq!(palette_field(light, "border"), Some(LIGHT.border));
        assert_eq!(light.is_dark, false);
        // 字体与排版。
        assert_eq!(theme.fonts.mono_family.as_deref(), Some("Courier New"));
        assert_eq!(theme.fonts.base_size, Some(17.5));
        assert_eq!(theme.fonts.line_height, Some(1.9));
        assert_eq!(theme.fonts.content_width, Some(880.0));
        assert_eq!(theme.fonts.ui_family, None);
    }

    #[test]
    fn partial_file_and_both_appearance_fill_both_palettes() {
        let raw = r##"{"name": "对比", "appearance": "both", "colors": {"fg": "#101010"}}"##;
        let theme = parse_theme_file("hi", std::path::Path::new("/tmp/hi.json"), raw);
        assert_eq!(theme.appearance, Appearance::Both);
        let light = theme.palette_light.expect("浅色");
        let dark = theme.palette_dark.expect("深色");
        assert_eq!(palette_field(light, "fg"), parse_hex_color("#101010"));
        assert_eq!(palette_field(dark, "fg"), parse_hex_color("#101010"));
        // 未指定的字段各自继承浅 / 深默认值。
        assert_eq!(palette_field(light, "surface"), Some(LIGHT.surface));
        assert_eq!(palette_field(dark, "surface"), Some(DARK.surface));
        assert_eq!(light.is_dark, false);
        assert_eq!(dark.is_dark, true);
    }

    #[test]
    fn broken_json_falls_back_to_defaults_with_warning() {
        for raw in ["{not json", "[]", "\"text\"", "42"] {
            let theme = parse_theme_file("bad", std::path::Path::new("/tmp/bad.json"), raw);
            assert!(!theme.warnings.is_empty(), "{raw} 应产生警告");
            assert_eq!(theme.name, "bad");
            assert_eq!(theme.appearance, Appearance::Both);
            let light = theme.palette_light.expect("浅色");
            let dark = theme.palette_dark.expect("深色");
            // 全部字段与内置默认值一致。
            for (key, _) in COLOR_FIELDS {
                assert_eq!(palette_field(light, key), palette_field(&LIGHT, key), "{key}");
                assert_eq!(palette_field(dark, key), palette_field(&DARK, key), "{key}");
            }
        }
    }

    #[test]
    fn field_errors_are_isolated_with_warnings() {
        let raw = r##"{
            "name": "",
            "appearance": "sideways",
            "colors": {"surface": "#faf6ef", "nope": "#123456", "accent": "not-a-color", "fg": 12},
            "fonts": {"base_size": 99, "line_height": "big", "mono_family": 7, "unknown_font": 1}
        }"##;
        let theme = parse_theme_file("mixed", std::path::Path::new("/tmp/mixed.json"), raw);
        let text = theme.warnings.join("\n");
        assert!(text.contains("name"), "空 name 应有警告: {text}");
        assert!(text.contains("appearance"), "非法 appearance 应有警告: {text}");
        assert!(text.contains("colors.nope"), "未知颜色键应有警告: {text}");
        assert!(text.contains("colors.accent"), "非法颜色应有警告: {text}");
        assert!(text.contains("colors.fg"), "非字符串颜色应有警告: {text}");
        assert!(text.contains("base_size"), "越界字号应有警告: {text}");
        assert!(text.contains("line_height"), "类型错误的行高应有警告: {text}");
        assert!(text.contains("mono_family"), "类型错误的字族应有警告: {text}");
        // 合法字段仍然生效。
        assert_eq!(
            palette_field(theme.palette_light.unwrap(), "surface"),
            parse_hex_color("#faf6ef")
        );
        // appearance 非法 → both。
        assert!(theme.palette_light.is_some() && theme.palette_dark.is_some());
        // 字体字段被忽略。
        assert_eq!(theme.fonts.mono_family, None);
        assert_eq!(theme.fonts.base_size, None);
    }

    #[test]
    fn appearance_filter_controls_palette_availability() {
        let light_only = parse_theme_file(
            "l",
            std::path::Path::new("/tmp/l.json"),
            r##"{"appearance": "light"}"##,
        );
        assert!(light_only.palette_light.is_some());
        assert!(light_only.palette_dark.is_none());
        assert!(light_only.supports(false));
        assert!(!light_only.supports(true));
        let dark_only = parse_theme_file(
            "d",
            std::path::Path::new("/tmp/d.json"),
            r##"{"appearance": "dark"}"##,
        );
        assert!(dark_only.palette_light.is_none());
        assert!(dark_only.palette_dark.is_some());
        assert!(dark_only.supports(true) && !dark_only.supports(false));
    }

    #[test]
    fn unknown_font_family_is_dropped_with_warning() {
        let mut theme = parse_theme_file(
            "fonts",
            std::path::Path::new("/tmp/fonts.json"),
            r##"{"fonts": {"ui_family": "确实不存在的字体", "mono_family": "Menlo"}}"##,
        );
        super::validate_fonts(&mut theme, &|family: &str| family == "Menlo");
        assert_eq!(theme.fonts.ui_family, None);
        assert_eq!(theme.fonts.mono_family.as_deref(), Some("Menlo"));
        let text = theme.warnings.join("\n");
        assert!(text.contains("ui_family"), "未安装字体应有警告: {text}");
    }

    // ---- 文档同步与示例主题 ----

    /// 把 Hsla 渲染成主题文件可写的 `#rrggbb` / `#rrggbbaa`。
    fn doc_hex(color: gpui_kit::Hsla) -> String {
        let rgba: gpui_kit::Rgba = color.into();
        let byte = |value: f32| ((value.clamp(0.0, 1.0)) * 255.0).round() as u32;
        let (r, g, b, a) = (byte(rgba.r), byte(rgba.g), byte(rgba.b), byte(rgba.a));
        if rgba.a >= 0.999 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
    }

    /// 从代码生成 docs/THEMES.md 的颜色字段表（键、含义、浅色 / 深色默认值）。
    fn generated_field_table() -> String {
        use crate::theme::palette::{palette_entries, COLOR_FIELDS};
        let light = palette_entries(&LIGHT);
        let dark = palette_entries(&DARK);
        let mut out = String::from("| 键名 | 含义 | 浅色默认 | 深色默认 |\n| --- | --- | --- | --- |\n");
        for (index, (key, desc)) in COLOR_FIELDS.iter().enumerate() {
            let light_value = light
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| doc_hex(*value))
                .unwrap_or_default();
            let dark_value = dark
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| doc_hex(*value))
                .unwrap_or_default();
            out.push_str(&format!("| `{key}` | {desc} | `{light_value}` | `{dark_value}` |\n"));
            let _ = index;
        }
        out
    }

    #[test]
    fn docs_field_table_is_in_sync_with_code() {
        let doc = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/THEMES.md");
        let raw = std::fs::read_to_string(&doc).unwrap_or_default();
        let (start, end) = ("<!-- 字段表:开始 -->", "<!-- 字段表:结束 -->");
        let Some(begin) = raw.find(start) else {
            panic!("docs/THEMES.md 缺少 {start} 标记（颜色字段表必须由本测试生成）");
        };
        let Some(stop) = raw.find(end) else {
            panic!("docs/THEMES.md 缺少 {end} 标记");
        };
        // 生成表写一份到 /tmp，便于重新生成文档（每次测试都会刷新）。
        let _ = std::fs::create_dir_all("/tmp/pd-editor-dev/themes");
        let _ = std::fs::write(
            "/tmp/pd-editor-dev/themes/field-table.md",
            generated_field_table(),
        );
        let table = &raw[begin + start.len()..stop];
        let expected = format!("\n{}", generated_field_table());
        assert_eq!(table, expected, "docs/THEMES.md 的颜色字段表与代码不同步");
    }

    #[test]
    fn example_themes_parse_and_merge_cleanly() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/theme-examples");
        let themes = super::scan_theme_dir(&dir, &|_| true);
        assert!(themes.len() >= 2, "至少两个示例主题，实际 {}", themes.len());
        for theme in &themes {
            assert!(
                theme.warnings.is_empty(),
                "示例主题 {} 不应有警告: {:?}",
                theme.name,
                theme.warnings
            );
        }
        let paper = themes.iter().find(|t| t.id == "paper-light").expect("paper-light");
        assert_eq!(paper.appearance, Appearance::Light);
        let paper_light = paper.palette_light.expect("paper-light 浅色调色板");
        assert_eq!(
            paper_light.surface,
            parse_hex_color("#faf6ef").unwrap()
        );
        assert_eq!(paper.fonts.base_size, Some(16.5));
        assert!(paper.palette_dark.is_none());
        let night = themes.iter().find(|t| t.id == "night-dark").expect("night-dark");
        assert_eq!(night.appearance, Appearance::Dark);
        let night_dark = night.palette_dark.expect("night-dark 深色调色板");
        assert_eq!(night_dark.surface, parse_hex_color("#101418").unwrap());
        assert_eq!(night.fonts.mono_family.as_deref(), Some("Courier New"));
        assert!(night.palette_light.is_none());
    }

    #[test]
    fn settings_override_merges_into_palette_fields() {
        // set_palette_field 与 palette_field 的一致性：全部键位可写回读。
        let mut base = LIGHT;
        for (key, _) in COLOR_FIELDS {
            let probe = parse_hex_color("#123456").unwrap();
            assert!(set_palette_field(&mut base, key, probe), "{key} 应可写");
            assert_eq!(palette_field(&base, key), Some(probe), "{key} 应回读一致");
        }
        assert!(!set_palette_field(&mut base, "nope", LIGHT.chrome));
    }
}
