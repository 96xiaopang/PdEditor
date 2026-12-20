//! 界面外壳的具名尺寸常量。
//!
//! 所有自绘界面的尺寸统一收在这里，颜色统一收在 `theme::palette`；
//! 调整视觉风格时只需要改这两处（个别由 gpui-kit 组件自身决定的尺寸除外）。

pub mod activity_bar;
pub mod editor_area;
pub mod side_bar;
pub mod status_bar;
pub mod title_bar;

// ---- 圆角与基础字体 ----

/// 小元件圆角：标签 / 小 chip。
pub const RADIUS_SM: f32 = 4.0;
/// 常规圆角：按钮 / 输入框 / 代码块。
pub const RADIUS: f32 = 6.0;
/// 大圆角：对话框。
pub const RADIUS_LG: f32 = 10.0;

pub const FONT_FAMILY_UI: &str = ".SystemUIFont";
pub const UI_FONT_SIZE: f32 = 13.0;

/// 等宽字体候选（按平台优先级排列）；缺失的字族会让 gpui 布局 panic，
/// 所以启动时在 `resolve_fonts` 里探测已安装字族并选定第一个可用的。
const MONO_FAMILY_CANDIDATES: &[&str] = if cfg!(target_os = "macos") {
    &["Menlo", "Monaco", "Courier New"]
} else if cfg!(target_os = "windows") {
    // Cascadia Mono 随 Windows Terminal 分发（Win11 内置），旧系统退到 Consolas。
    &["Cascadia Mono", "Consolas", "Courier New"]
} else {
    &["Noto Sans Mono", "DejaVu Sans Mono", "Liberation Mono"]
};

static MONO_FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

// ---- 自定义主题的字体与排版覆盖 ----
//
// 主题文件（docs/THEMES.md）可以指定界面 / 代码 / 正文字族与正文基础字号、
// 行高、列宽。覆盖值存这里，取值函数在未设置时与常量逐位一致——不装主题
// 文件时渲染结果与旧版逐像素相同。字体族在应用前已经过「已安装」校验。

/// 字体族探测的「必然缺失」哨兵字族。
const MISSING_FONT_SENTINEL: &str = "pd-editor-font-that-is-not-installed";

/// 当前等宽字族；`resolve_fonts` 之前（测试等场景）返回候选里的第一个。
pub fn mono_family() -> &'static str {
    if let Some(custom) = theme_fonts().mono_family {
        return custom;
    }
    MONO_FAMILY.get().copied().unwrap_or(MONO_FAMILY_CANDIDATES[0])
}

/// 界面字族（标题栏 / 侧边栏 / 偏好设置等自绘界面）。
pub fn ui_family() -> &'static str {
    theme_fonts().ui_family.unwrap_or(FONT_FAMILY_UI)
}

/// Markdown 正文字族（默认跟随界面字族）。
pub fn markdown_family() -> &'static str {
    theme_fonts().markdown_family.unwrap_or_else(ui_family)
}

/// 主题覆盖的正文字族（未设置时 None）。
pub fn markdown_family_custom() -> Option<&'static str> {
    theme_fonts().markdown_family
}

/// 主题覆盖的等宽字族（未设置时 None）。
pub fn mono_family_custom() -> Option<&'static str> {
    theme_fonts().mono_family
}

/// 字体族是否已安装：解析结果与「必然缺失的字族」不同即视为已安装
/// （与 `resolve_fonts` 的探测方式一致）。
pub fn font_family_installed(cx: &gpui_kit::App, family: &str) -> bool {
    let text_system = cx.text_system();
    let missing = text_system.resolve_font(&gpui_kit::font(MISSING_FONT_SENTINEL));
    text_system.resolve_font(&gpui_kit::font(family)) != missing
}

/// 主题字体覆盖值（`None` / 0 = 未设置，取值函数回退常量默认值）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ThemeFontOverrides {
    pub ui_family: Option<&'static str>,
    pub mono_family: Option<&'static str>,
    pub markdown_family: Option<&'static str>,
    /// 正文基础字号 px（0 = 未设置；默认 MARKDOWN_PROSE_FONT_SIZE）。
    pub base_size: f32,
    /// 正文行高倍数（0 = 未设置；默认 MARKDOWN_PROSE_LINE_HEIGHT）。
    pub line_height: f32,
    /// 正文列宽 px（0 = 未设置；默认 MARKDOWN_CONTENT_MAX_WIDTH）。
    pub content_width: f32,
}

static THEME_FONTS: std::sync::RwLock<ThemeFontOverrides> = std::sync::RwLock::new({
    ThemeFontOverrides {
        ui_family: None,
        mono_family: None,
        markdown_family: None,
        base_size: 0.0,
        line_height: 0.0,
        content_width: 0.0,
    }
});

fn theme_fonts() -> ThemeFontOverrides {
    *THEME_FONTS.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 应用主题字体覆盖（`None` / 0 表示该字段用内置默认）。只在主题应用 / 切换时调用。
pub fn set_theme_fonts(overrides: ThemeFontOverrides) {
    *THEME_FONTS.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = overrides;
}

/// 主题正文字号：正文基础字号（px，未设置时为内置默认）。
pub fn markdown_base_size() -> f32 {
    let set = theme_fonts().base_size;
    if set > 0.0 {
        set
    } else {
        MARKDOWN_PROSE_FONT_SIZE
    }
}

/// 其余 Markdown 排版常量随正文字号等比缩放的系数（未设置主题字号时为 1.0）。
/// `/ 16` 对 f32 是精确的（2 的幂），默认路径不引入任何浮点误差。
pub fn markdown_scale() -> f32 {
    let scale = markdown_base_size() / MARKDOWN_PROSE_FONT_SIZE;
    if scale == 1.0 {
        1.0
    } else {
        scale
    }
}

/// 主题正文行高倍数（未设置时为内置默认 1.7）。
pub fn theme_line_height() -> f32 {
    let set = theme_fonts().line_height;
    if set > 0.0 {
        set
    } else {
        MARKDOWN_PROSE_LINE_HEIGHT
    }
}

/// 主题正文列宽 px（未设置时为内置默认；不含编辑器缩放）。
pub fn theme_content_width() -> f32 {
    let set = theme_fonts().content_width;
    if set > 0.0 {
        set
    } else {
        MARKDOWN_CONTENT_MAX_WIDTH
    }
}

/// 正文行高（px）：主题字号 × 主题行高倍数 × 编辑器缩放。
/// 默认值下与旧版 `z(MARKDOWN_PROSE_LINE_HEIGHT_PX)` 逐位一致。
pub fn prose_line_height_px() -> f32 {
    markdown_base_size() * theme_line_height() * editor_zoom()
}

/// 正文内容列宽（px，含编辑器缩放；默认与旧版 `z(MARKDOWN_CONTENT_MAX_WIDTH)` 一致）。
pub fn content_width_px() -> f32 {
    theme_content_width() * editor_zoom()
}

/// 启动时探测等宽字族：逐个候选向文本系统解析，解析结果与「必然缺失的字族」
/// 不同即视为已安装（与 gpui-component 的探测方式一致）。
pub fn resolve_fonts(cx: &gpui_kit::App) {
    MONO_FAMILY.get_or_init(|| {
        let text_system = cx.text_system();
        let missing = text_system.resolve_font(&gpui_kit::font(MISSING_FONT_SENTINEL));
        MONO_FAMILY_CANDIDATES
            .iter()
            .copied()
            .find(|family| text_system.resolve_font(&gpui_kit::font(*family)) != missing)
            .unwrap_or(FONT_FAMILY_UI)
    });
}

// ---- 窗口 ----

/// 初始窗口尺寸与最小尺寸。
pub const WINDOW_DEFAULT_WIDTH: f32 = 1280.0;
pub const WINDOW_DEFAULT_HEIGHT: f32 = 800.0;
pub const WINDOW_MIN_WIDTH: f32 = 960.0;
pub const WINDOW_MIN_HEIGHT: f32 = 640.0;

/// 分割线 / 边框宽度。
pub const DIVIDER: f32 = 1.0;
/// 细描边 / 下划线 / 删除线 / 分割线高度。
pub const STROKE_WIDTH: f32 = 1.0;

/// 正文字重。
pub const FONT_WEIGHT_REGULAR: f32 = 400.0;
/// 强调文字（表头等）字重。
pub const FONT_WEIGHT_SEMIBOLD: f32 = 600.0;
/// 行内粗体字重。
pub const FONT_WEIGHT_BOLD: f32 = 650.0;

/// 对话框遮罩的不透明度（与当前主题 chrome 色混合）。
pub const DIALOG_OVERLAY_OPACITY: f32 = 0.6;

/// 通用间距刻度，用于没有专属常量的局部间距。
pub const SPACE_SM: f32 = 6.0;

// ---- 偏好设置浮层 ----

/// 偏好设置面板宽度。
pub const PREFS_PANEL_WIDTH: f32 = 620.0;
/// 面板顶边距标题栏的距离（贴着标题栏下方滑出）。
pub const PREFS_PANEL_TOP: f32 = TITLE_BAR_HEIGHT + 6.0;
/// 面板滑出动画时长。
pub const PREFS_OPEN_MS: u64 = 180;
/// 面板最大高度占窗口高度的比例。
pub const PREFS_MAX_HEIGHT_RATIO: f32 = 0.8;
/// 图片目录输入防抖（毫秒）。
pub const PREFS_IMAGE_DEBOUNCE_MS: u64 = 400;

// ---- 标题栏 ----

/// 标题栏内容高度（不含底部 1px 边框）。
pub const TITLE_BAR_HEIGHT: f32 = 40.0;
/// macOS 红绿灯按钮位置（标题栏左上角逻辑坐标）。
pub const TRAFFIC_LIGHTS_X: f32 = 14.0;
pub const TRAFFIC_LIGHTS_Y: f32 = 14.0;
pub const TITLE_BAR_FONT_SIZE: f32 = 13.0;
pub const TITLE_BAR_LINE_HEIGHT: f32 = 18.0;

// ---- 活动栏 ----

/// 活动栏内容宽度（不含右侧 1px 边框）。
pub const ACTIVITY_BAR_WIDTH: f32 = 44.0;
pub const ACTIVITY_BUTTON_SIZE: f32 = 32.0;
pub const ACTIVITY_ICON_SIZE: f32 = 20.0;
pub const ACTIVITY_BAR_PADDING_Y: f32 = 6.0;

// ---- 侧边栏 / 资源管理器 ----

/// 侧边栏默认/最小/最大宽度（内容宽度，不含右侧 1px 边框）。
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 264.0;
pub const SIDEBAR_MIN_WIDTH: f32 = 200.0;
pub const SIDEBAR_MAX_WIDTH: f32 = 440.0;
/// 分隔线拖拽命中区宽度。
pub const SIDEBAR_RESIZE_HIT_WIDTH: f32 = 4.0;

/// 资源管理器区头（不含底部分割线）。
pub const SIDEBAR_HEADER_HEIGHT: f32 = 28.0;
pub const SIDEBAR_HEADER_FONT_SIZE: f32 = 12.0;
pub const SIDEBAR_HEADER_LINE_HEIGHT: f32 = 16.0;
pub const SIDEBAR_HEADER_LEFT_PADDING: f32 = 12.0;
pub const SIDEBAR_HEADER_ACTIONS_GAP: f32 = 2.0;
pub const SIDEBAR_HEADER_ACTIONS_RIGHT_PADDING: f32 = 8.0;
pub const SIDEBAR_ACTION_BUTTON_SIZE: f32 = 20.0;
pub const SIDEBAR_ACTION_ICON_SIZE: f32 = 16.0;

/// 大纲面板标题字号。
pub const OUTLINE_FONT_SIZE: f32 = 13.0;

/// 无工作区时的空状态。
pub const SIDEBAR_EMPTY_FONT_SIZE: f32 = 13.0;
pub const SIDEBAR_EMPTY_LINE_HEIGHT: f32 = 18.0;
pub const SIDEBAR_EMPTY_GAP: f32 = 8.0;

/// 文件树行高、缩进与图标尺寸。
pub const TREE_ROW_HEIGHT: f32 = 26.0;
pub const TREE_ROW_LEFT_PADDING: f32 = 12.0;
pub const TREE_ROW_RIGHT_PADDING: f32 = 8.0;
pub const TREE_INDENT_STEP: f32 = 12.0;
pub const TREE_ROW_GAP: f32 = 4.0;
pub const TREE_ICON_SIZE: f32 = 16.0;
pub const TREE_FONT_SIZE: f32 = 13.0;
pub const TREE_LINE_HEIGHT: f32 = 18.0;

// ---- 标签栏 ----

/// 标签栏内容高度（不含底部 1px 边框）。
pub const TAB_BAR_HEIGHT: f32 = 38.0;
/// 标签之间的水平间距。
pub const TAB_BAR_GAP: f32 = 4.0;
/// 单个标签的内边距、内部间距与最小/最大宽度。
pub const TAB_PADDING_X: f32 = 10.0;
pub const TAB_GAP: f32 = 6.0;
pub const TAB_MIN_WIDTH: f32 = 88.0;
pub const TAB_MAX_WIDTH: f32 = 240.0;
pub const TAB_ICON_SIZE: f32 = 16.0;
pub const TAB_FONT_SIZE: f32 = 13.0;
pub const TAB_LINE_HEIGHT: f32 = 18.0;
/// 激活标签底部下划线高度。
pub const TAB_UNDERLINE_HEIGHT: f32 = 2.0;
/// 未保存圆点与关闭按钮。
pub const TAB_DIRTY_DOT_SIZE: f32 = 6.0;
pub const TAB_CLOSE_BUTTON_SIZE: f32 = 16.0;
pub const TAB_CLOSE_ICON_SIZE: f32 = 12.0;
/// 溢出导航：底部滚动条高度、左右箭头按钮、全部标签按钮与端部留隙。
pub const TAB_SCROLLBAR_HEIGHT: f32 = 3.0;
pub const TAB_ARROW_SIZE: f32 = 16.0;
pub const TAB_ARROW_ICON_SIZE: f32 = 14.0;
pub const TAB_ALL_BUTTON_WIDTH: f32 = 22.0;
pub const TAB_ALL_BUTTON_HEIGHT: f32 = 22.0;
pub const TAB_NAV_GAP: f32 = 4.0;
/// 溢出时标签条两侧让出的导航区总宽（箭头×2 + 全部按钮 + 间距×3）。
pub const TAB_NAV_RESERVE: f32 =
    TAB_ARROW_SIZE * 2.0 + TAB_ALL_BUTTON_WIDTH + TAB_NAV_GAP * 3.0;
/// 箭头每次点击滚动的距离。
pub const TAB_ARROW_SCROLL_STEP: f32 = 160.0;
/// 全部标签下拉列表。
pub const TABS_DROPDOWN_WIDTH: f32 = 260.0;
pub const TABS_DROPDOWN_ROW_HEIGHT: f32 = 26.0;

// ---- 状态栏 ----

/// 状态栏内容高度（不含顶部 1px 边框）。
pub const STATUS_BAR_HEIGHT: f32 = 26.0;
pub const STATUS_BAR_FONT_SIZE: f32 = 12.0;
pub const STATUS_BAR_LINE_HEIGHT: f32 = 16.0;
pub const STATUS_BAR_ICON_SIZE: f32 = 12.0;
pub const STATUS_BAR_ICON_GAP: f32 = 4.0;
pub const STATUS_BAR_ITEM_PADDING_X: f32 = 8.0;

// ---- 编辑区空状态 ----

pub const EMPTY_STATE_FONT_SIZE: f32 = 14.0;
pub const EMPTY_STATE_LINE_HEIGHT: f32 = 20.0;
pub const EMPTY_STATE_GAP: f32 = 12.0;
pub const EMPTY_STATE_BUTTON_HEIGHT: f32 = 30.0;
pub const EMPTY_STATE_BUTTON_PADDING_X: f32 = 16.0;
pub const EMPTY_STATE_BUTTON_GAP: f32 = 8.0;
pub const EMPTY_STATE_BUTTON_FONT_SIZE: f32 = 13.0;
pub const EMPTY_STATE_BUTTON_LINE_HEIGHT: f32 = 18.0;
/// 主按钮 hover 时的不透明度。
pub const EMPTY_STATE_PRIMARY_HOVER_OPACITY: f32 = 0.9;

// ---- 纯文本编辑器（gpui-kit Editor） ----

pub const EDITOR_FONT_SIZE: f32 = 13.0;
pub const EDITOR_LINE_HEIGHT: f32 = 20.0;

// ---- Markdown 渲染 ----

/// 内容列最大宽度，超出时两侧留白居中。
pub const MARKDOWN_CONTENT_MAX_WIDTH: f32 = 760.0;
/// 内容列顶部 / 底部留白。
pub const MARKDOWN_TOP_PADDING: f32 = 32.0;
pub const MARKDOWN_BOTTOM_PADDING: f32 = 120.0;

/// 正文：16px / 行高 1.7。
pub const MARKDOWN_PROSE_FONT_SIZE: f32 = 16.0;
pub const MARKDOWN_PROSE_LINE_HEIGHT: f32 = 1.7;
/// 正文行高（px）由 `prose_line_height_px()` 计算（随主题字号 / 行高与缩放变化）。
pub const MARKDOWN_PARAGRAPH_BOTTOM_MARGIN: f32 = 14.0;

/// kit 编辑器软换行宽度固定减去的 RIGHT_MARGIN（gpui-base input element 常量 10px）。
/// 活动块编辑器元素加宽同样多的负右边距，换行宽度才与渲染态逐像素一致。
pub const MARKDOWN_EDITOR_WRAP_SLACK: f32 = 10.0;
/// 活动块编辑器元素比内容多出的高度：内容与元素等高（或差亚像素）时
/// kit 会认定“可滚动”并吞掉滚轮（stop_propagation），加少量冗余让它
/// 判定无溢出、把滚轮冒泡给整篇文档列表。
pub const MARKDOWN_EDITOR_SCROLL_SLACK: f32 = 2.0;

/// 标题：字号 / 字重 / 行高 / 上下边距。
pub const MARKDOWN_H1_FONT_SIZE: f32 = 30.0;
pub const MARKDOWN_H1_FONT_WEIGHT: f32 = 700.0;
pub const MARKDOWN_H1_LINE_HEIGHT: f32 = 40.0;
pub const MARKDOWN_H1_MARGIN_TOP: f32 = 28.0;
pub const MARKDOWN_H1_MARGIN_BOTTOM: f32 = 12.0;
pub const MARKDOWN_H1_RULE_GAP: f32 = 8.0;

pub const MARKDOWN_H2_FONT_SIZE: f32 = 24.0;
pub const MARKDOWN_H2_FONT_WEIGHT: f32 = 650.0;
pub const MARKDOWN_H2_LINE_HEIGHT: f32 = 32.0;
pub const MARKDOWN_H2_MARGIN_TOP: f32 = 24.0;
pub const MARKDOWN_H2_MARGIN_BOTTOM: f32 = 10.0;
pub const MARKDOWN_H2_RULE_GAP: f32 = 6.0;

pub const MARKDOWN_H3_FONT_SIZE: f32 = 20.0;
pub const MARKDOWN_H3_FONT_WEIGHT: f32 = 600.0;
pub const MARKDOWN_H3_LINE_HEIGHT: f32 = 27.0;
pub const MARKDOWN_H3_MARGIN_TOP: f32 = 20.0;
pub const MARKDOWN_H3_MARGIN_BOTTOM: f32 = 8.0;

pub const MARKDOWN_H4_FONT_SIZE: f32 = 17.0;
pub const MARKDOWN_H4_FONT_WEIGHT: f32 = 600.0;
pub const MARKDOWN_H4_LINE_HEIGHT: f32 = 24.0;
pub const MARKDOWN_H4_MARGIN_TOP: f32 = 16.0;
pub const MARKDOWN_H4_MARGIN_BOTTOM: f32 = 6.0;

pub const MARKDOWN_H5_FONT_SIZE: f32 = 16.0;
pub const MARKDOWN_H5_FONT_WEIGHT: f32 = 600.0;
pub const MARKDOWN_H5_LINE_HEIGHT: f32 = 22.0;
pub const MARKDOWN_H5_MARGIN_TOP: f32 = 14.0;
pub const MARKDOWN_H5_MARGIN_BOTTOM: f32 = 4.0;

pub const MARKDOWN_H6_FONT_SIZE: f32 = 14.0;
pub const MARKDOWN_H6_FONT_WEIGHT: f32 = 600.0;
pub const MARKDOWN_H6_LINE_HEIGHT: f32 = 20.0;
pub const MARKDOWN_H6_MARGIN_TOP: f32 = 12.0;
pub const MARKDOWN_H6_MARGIN_BOTTOM: f32 = 4.0;

/// 列表项：标记列宽 24 + 间距 8，每级缩进 24，项间距 4。
pub const MARKDOWN_LIST_MARKER_COLUMN: f32 = 24.0;
pub const MARKDOWN_LIST_MARKER_GAP: f32 = 8.0;
pub const MARKDOWN_LIST_INDENT_STEP: f32 = 24.0;
pub const MARKDOWN_LIST_ITEM_GAP: f32 = 4.0;
pub const MARKDOWN_TASK_BOX_SIZE: f32 = 14.0;
pub const MARKDOWN_TASK_BOX_RADIUS: f32 = 2.0;
pub const MARKDOWN_TASK_CHECK_ICON_SIZE: f32 = 12.0;

/// 引用：3px 竖条、左内边距 16、上下边距 6。
pub const MARKDOWN_QUOTE_BAR_WIDTH: f32 = 3.0;
pub const MARKDOWN_QUOTE_BAR_RADIUS: f32 = 1.5;
pub const MARKDOWN_QUOTE_PADDING_LEFT: f32 = 16.0;
pub const MARKDOWN_QUOTE_MARGIN: f32 = 6.0;

/// 代码块：Menlo 13.5px、行高 1.6、内边距 12/14、上下边距 16。
pub const MARKDOWN_CODE_FONT_SIZE: f32 = 13.5;
pub const MARKDOWN_CODE_LINE_HEIGHT: f32 = 1.6;
pub const MARKDOWN_CODE_LINE_HEIGHT_PX: f32 =
    MARKDOWN_CODE_FONT_SIZE * MARKDOWN_CODE_LINE_HEIGHT;
pub const MARKDOWN_CODE_PADDING_Y: f32 = 12.0;
pub const MARKDOWN_CODE_PADDING_X: f32 = 14.0;
pub const MARKDOWN_CODE_MARGIN: f32 = 16.0;
pub const MARKDOWN_CODE_LANG_FONT_SIZE: f32 = 11.0;
pub const MARKDOWN_CODE_LANG_LINE_HEIGHT: f32 = 14.0;
pub const MARKDOWN_CODE_LANG_GAP: f32 = 6.0;

/// 行内代码相对正文的缩放（gpui 的 TextRun 不支持按段字号，当前仅保留规格值）。
#[allow(dead_code)]
pub const MARKDOWN_INLINE_CODE_SCALE: f32 = 0.9;

/// 表格：字号 14、单元格内边距 6/12、上下边距 16。
pub const MARKDOWN_TABLE_FONT_SIZE: f32 = 14.0;
pub const MARKDOWN_TABLE_LINE_HEIGHT: f32 = 21.0;
pub const MARKDOWN_TABLE_CELL_PADDING_Y: f32 = 6.0;
pub const MARKDOWN_TABLE_CELL_PADDING_X: f32 = 12.0;
pub const MARKDOWN_TABLE_MARGIN: f32 = 16.0;

/// 表格网格选择器：最大 10×10、格子 14px、间距 3px。
pub const TABLE_GRID_MAX: usize = 10;
pub const TABLE_GRID_CELL: f32 = 14.0;
pub const TABLE_GRID_GAP: f32 = 3.0;

/// 表格原地编辑：列最小宽度（内容自适应但不超过此下限）。
pub const MARKDOWN_TABLE_MIN_COL_WIDTH: f32 = 72.0;
/// 表格浮动工具栏：按钮 24px、图标 15px、内边距 3/6、按钮间距 2。
pub const TABLE_TOOLBAR_BUTTON: f32 = 24.0;
pub const TABLE_TOOLBAR_ICON: f32 = 15.0;
pub const TABLE_TOOLBAR_PAD_Y: f32 = 3.0;
pub const TABLE_TOOLBAR_PAD_X: f32 = 6.0;
pub const TABLE_TOOLBAR_GAP: f32 = 2.0;
/// 浮动工具栏与表格顶边的间距。
pub const TABLE_TOOLBAR_OFFSET: f32 = 4.0;

/// 分割线上下边距。
pub const MARKDOWN_RULE_MARGIN: f32 = 20.0;

/// 图片块：上下边距、图注（13px、上 6）、加载失败占位框。
pub const MARKDOWN_IMAGE_MARGIN_TOP: f32 = 8.0;
pub const MARKDOWN_IMAGE_MARGIN_BOTTOM: f32 = 16.0;
pub const MARKDOWN_IMAGE_PLACEHOLDER_HEIGHT: f32 = 120.0;
pub const MARKDOWN_IMAGE_PLACEHOLDER_FONT_SIZE: f32 = 13.0;
pub const MARKDOWN_IMAGE_PLACEHOLDER_LINE_HEIGHT: f32 = 18.0;
pub const MARKDOWN_IMAGE_CAPTION_FONT_SIZE: f32 = 13.0;
pub const MARKDOWN_IMAGE_CAPTION_LINE_HEIGHT: f32 = 18.0;
pub const MARKDOWN_IMAGE_CAPTION_GAP: f32 = 6.0;

// ---- 编辑器缩放 ----

/// 编辑器缩放范围。
pub const EDITOR_ZOOM_MIN: f32 = 0.8;
pub const EDITOR_ZOOM_MAX: f32 = 2.0;
/// 每次放大 / 缩小的倍率。
pub const EDITOR_ZOOM_STEP: f32 = 1.1;

/// 当前编辑器缩放系数（f32 位模式存进 u32，保证无锁静态读取）。
static EDITOR_ZOOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 取当前编辑器缩放系数；从未设置时为 1.0。
pub fn editor_zoom() -> f32 {
    let bits = EDITOR_ZOOM.load(std::sync::atomic::Ordering::Relaxed);
    if bits == 0 {
        1.0
    } else {
        f32::from_bits(bits)
    }
}

/// 设置编辑器缩放系数（clamp 到范围内）。
pub fn set_editor_zoom(value: f32) {
    let value = value.clamp(EDITOR_ZOOM_MIN, EDITOR_ZOOM_MAX);
    EDITOR_ZOOM.store(value.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// 把 Markdown 排版常量乘上当前缩放系数与主题字号系数（⇧⌘= 的缩放叠加在
/// 主题 `base_size` 上）；两个系数都是 1.0 时与常量逐位一致。
/// 注意保持这里的小数原值：gpui 文本布局按小数行高逐行累积定位，
/// 活动块高度一侧已经用 `window.pixel_snap` 做了同一吸附
/// （见 `active_height_with_content`），两边度量才逐像素一致；
/// 在这里预先取整反而会让渲染态行距整体改变（27.2 → 27.5）。
pub fn z(value: f32) -> f32 {
    value * editor_zoom() * markdown_scale()
}
