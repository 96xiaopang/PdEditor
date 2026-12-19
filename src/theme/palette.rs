//! 亮/暗两套调色板。颜色值集中在这里，界面其余部分只认语义字段。
//!
//! 深色带一点冷蓝调；浅色为冷白。正文类颜色均已核对过对比度。

use gpui_kit::*;

/// 语法高亮颜色（深色 / 浅色分别对应一套）。
#[derive(Clone, Copy, Debug)]
pub struct SyntaxColors {
    pub comment: Hsla,
    pub keyword: Hsla,
    pub string: Hsla,
    pub constant: Hsla,
    pub function: Hsla,
    pub variable: Hsla,
    pub tag: Hsla,
    pub attribute: Hsla,
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_dark: bool,
    /// 标题栏 / 活动栏 / 标签栏 / 状态栏底色。
    pub chrome: Hsla,
    /// 侧边栏底色。
    pub panel: Hsla,
    /// 编辑区底色。
    pub surface: Hsla,
    /// 输入框 / 弹窗 / 菜单 / 通知等浮层底色。
    pub elevated: Hsla,
    /// 分割线 / 边框。
    pub border: Hsla,
    /// 强边框（焦点、hover 描边等）。
    #[allow(dead_code)]
    pub border_strong: Hsla,
    /// 主文字。
    pub fg: Hsla,
    /// 次要文字。
    pub fg_secondary: Hsla,
    /// 弱化文字 / 未激活图标。
    pub fg_muted: Hsla,
    /// 占位 / 禁用 / 装饰。
    #[allow(dead_code)]
    pub fg_faint: Hsla,
    /// 唯一强调色：下划线、链接、列表标记、焦点、光标。
    pub accent: Hsla,
    /// 强调色底上的深色文字。
    pub on_accent: Hsla,
    /// 行 / 按钮 hover 底色。
    pub hover_bg: Hsla,
    /// 列表 / 活动栏选中底色（中性灰）。
    pub selected_bg: Hsla,
    /// 编辑器文本选区底色。
    pub selection_bg: Hsla,
    /// 编辑器当前行高亮底色。
    pub current_line_bg: Hsla,
    /// 滚动条滑块（常态 / hover）。
    pub scrollbar_thumb: Hsla,
    pub scrollbar_thumb_hover: Hsla,
    /// Markdown 正文（第三阶段 Markdown 渲染使用）。
    #[allow(dead_code)]
    pub prose: Hsla,
    /// Markdown 标题（不染色，靠字号/字重分层）。
    #[allow(dead_code)]
    pub heading: Hsla,
    /// 链接。
    pub link: Hsla,
    /// 引用文字 / 弱化文字。
    #[allow(dead_code)]
    pub muted_text: Hsla,
    /// 引用块左边线、分割线。
    #[allow(dead_code)]
    pub quote_border: Hsla,
    /// 代码块底色。
    #[allow(dead_code)]
    pub code_bg: Hsla,
    /// 行内代码底色。
    #[allow(dead_code)]
    pub inline_code_bg: Hsla,
    /// 列表标记。
    #[allow(dead_code)]
    pub list_marker: Hsla,
    /// 强调色底上的白色对勾（任务列表已勾选）。
    pub check_mark: Hsla,
    /// 查找匹配底色 / 当前匹配底色。
    pub find_match_bg: Hsla,
    pub find_match_current_bg: Hsla,
    /// 高亮 `==x==` 的底色（荧光笔黄系，与强调色协调）。
    pub highlight_bg: Hsla,
    /// 错误文字（TeX 公式报错等）。
    pub error: Hsla,
    pub syntax: SyntaxColors,
}

/// 编译期把 0xRRGGBB 转成 Hsla，换算是 gpui `Rgba -> Hsla` 的 const 版本。
const fn hex(value: u32) -> Hsla {
    hex_a(value, 1.0)
}

/// 与 gpui 的 `From<Rgba> for Hsla` 保持同一套换算，保证写入截图的颜色与源码色值一致。
const fn hex_a(value: u32, a: f32) -> Hsla {
    let r = ((value >> 16) & 0xff) as f32 / 255.0;
    let g = ((value >> 8) & 0xff) as f32 / 255.0;
    let b = (value & 0xff) as f32 / 255.0;

    let max = if r > g {
        if r > b { r } else { b }
    } else if g > b {
        g
    } else {
        b
    };
    let min = if r < g {
        if r < b { r } else { b }
    } else if g < b {
        g
    } else {
        b
    };
    let delta = max - min;
    let l = (max + min) / 2.0;
    let s = if l == 0.0 || l == 1.0 {
        0.0
    } else if l < 0.5 {
        delta / (2.0 * l)
    } else {
        delta / (2.0 - 2.0 * l)
    };
    let h = if delta == 0.0 {
        0.0
    } else if max == r {
        let raw = (g - b) / delta;
        let wrapped = if raw < 0.0 { raw + 6.0 } else { raw };
        wrapped / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    hsla(h, s, l, a)
}

pub static LIGHT: Palette = Palette {
    is_dark: false,
    chrome: hex(0xeceef1),
    panel: hex(0xf4f5f7),
    surface: hex(0xffffff),
    elevated: hex(0xffffff),
    border: hex(0xdcdfe4),
    border_strong: hex(0xc5cad2),
    fg: hex(0x1f242c),
    fg_secondary: hex(0x515b6b),
    fg_muted: hex(0x6b7583),
    fg_faint: hex(0x9aa3af),
    accent: hex(0x1d6fb8),
    on_accent: hex(0x0f1419),
    hover_bg: hex_a(0x000000, 0.045),
    selected_bg: hex_a(0x000000, 0.07),
    selection_bg: hex_a(0x1d6fb8, 0.18),
    current_line_bg: hex_a(0x000000, 0.035),
    scrollbar_thumb: hex_a(0x000000, 0.18),
    scrollbar_thumb_hover: hex_a(0x000000, 0.3),
    prose: hex(0x262c35),
    heading: hex(0x11151b),
    link: hex(0x1d6fb8),
    muted_text: hex(0x515b6b),
    quote_border: hex(0xc5cad2),
    code_bg: hex(0xf3f4f6),
    inline_code_bg: hex_a(0x000000, 0.05),
    list_marker: hex(0x1d6fb8),
    check_mark: hex(0xffffff),
    find_match_bg: hex_a(0xffc400, 0.35),
    find_match_current_bg: hex_a(0xffaa00, 0.55),
    highlight_bg: hex_a(0xffe066, 0.55),
    error: hex(0xb12f3f),
    syntax: SyntaxColors {
        comment: hex(0x6f7885),
        keyword: hex(0xb12f3f),
        string: hex(0x2e7d43),
        constant: hex(0xa15c22),
        function: hex(0x2a6fb0),
        variable: hex(0x8a6a1f),
        tag: hex(0x2e7d43),
        attribute: hex(0xa15c22),
    },
};

pub static DARK: Palette = Palette {
    is_dark: true,
    chrome: hex(0x191b20),
    panel: hex(0x1e2127),
    surface: hex(0x22262d),
    elevated: hex(0x282c34),
    border: hex(0x2e333c),
    border_strong: hex(0x3b414c),
    fg: hex(0xdde2e8),
    fg_secondary: hex(0x9fa8b5),
    fg_muted: hex(0x818b99),
    fg_faint: hex(0x5b6472),
    accent: hex(0x4c9be8),
    on_accent: hex(0x0f1419),
    hover_bg: hex_a(0xffffff, 0.05),
    selected_bg: hex_a(0xffffff, 0.08),
    selection_bg: hex_a(0x4c9be8, 0.32),
    current_line_bg: hex_a(0xffffff, 0.03),
    scrollbar_thumb: hex_a(0xffffff, 0.14),
    scrollbar_thumb_hover: hex_a(0xffffff, 0.26),
    prose: hex(0xd6dce3),
    heading: hex(0xe8ecf1),
    link: hex(0x4c9be8),
    muted_text: hex(0x9fa8b5),
    quote_border: hex(0x3b414c),
    code_bg: hex(0x1b1e24),
    inline_code_bg: hex_a(0xffffff, 0.07),
    list_marker: hex(0x4c9be8),
    check_mark: hex(0xffffff),
    find_match_bg: hex_a(0xffc400, 0.22),
    find_match_current_bg: hex_a(0xffaa00, 0.40),
    highlight_bg: hex_a(0xd9a441, 0.30),
    error: hex(0xd86c74),
    syntax: SyntaxColors {
        comment: hex(0x76808f),
        keyword: hex(0xd86c74),
        string: hex(0x8fc772),
        constant: hex(0xd4976a),
        function: hex(0x5fa8e0),
        variable: hex(0xdcbf7a),
        tag: hex(0x8fc772),
        attribute: hex(0xd4976a),
    },
};
