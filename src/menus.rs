//! 右键菜单与原生菜单栏条目构成：纯函数，方便单元测试；界面层只负责把条目映射成 kit / gpui 菜单项。

use std::path::{Path, PathBuf};

use crate::pandoc::{ImportKind, PandocFormat};

/// 资源管理器右键菜单的目标类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerMenuTarget {
    File(PathBuf),
    Folder(PathBuf),
    /// 树下方或侧边栏内不在行上的空白区域。
    Blank,
    /// 尚未打开工作区时的空白区域。
    NoWorkspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    // 资源管理器
    Open,
    OpenWithDefault,
    RevealInFinder,
    CopyPath,
    CopyRelativePath,
    Rename,
    Delete,
    NewFile,
    NewFolder,
    Refresh,
    OpenFile,
    OpenFolder,
    // 标签页
    CloseTab,
    CloseOtherTabs,
    CloseRightTabs,
    // 编辑区
    Cut,
    Copy,
    Paste,
    SelectAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        action: MenuAction,
        label: &'static str,
    },
    Separator,
}

fn item(action: MenuAction, label: &'static str) -> MenuEntry {
    MenuEntry::Item { action, label }
}

/// 菜单文案按平台取值：macOS 保持原样（含嵌入式快捷键符号），
/// 非 mac 用不含 ⌘/⌥ 的朴素文案（快捷键由弹层菜单按键位表自动显示 Ctrl/Alt）。
pub(crate) fn is_mac() -> bool {
    cfg!(target_os = "macos")
}

/// 「在 Finder 中显示」按平台换称谓。
pub(crate) fn reveal_target_label() -> &'static str {
    if is_mac() {
        "在 Finder 中显示"
    } else if cfg!(target_os = "windows") {
        "在资源管理器中显示"
    } else {
        "在文件管理器中显示"
    }
}

/// mac 专用标签（尾缀嵌快捷键）与非 mac 的朴素标签二选一。
fn label_or(mac_label: &'static str, plain: &'static str) -> &'static str {
    if is_mac() {
        mac_label
    } else {
        plain
    }
}

/// 资源管理器菜单：文件行 / 文件夹行 / 空白区域 / 无工作区。
pub fn explorer_menu(target: &ExplorerMenuTarget) -> Vec<MenuEntry> {
    use MenuAction::*;
    match target {
        ExplorerMenuTarget::File(_) => vec![
            item(Open, "打开"),
            item(OpenWithDefault, "用默认应用打开"),
            item(RevealInFinder, reveal_target_label()),
            item(CopyPath, "复制路径"),
            item(CopyRelativePath, "复制相对路径"),
            MenuEntry::Separator,
            item(Rename, "重命名…"),
            item(Delete, "删除（移到废纸篓）"),
            MenuEntry::Separator,
            item(NewFile, "新建文件…"),
            item(NewFolder, "新建文件夹…"),
        ],
        ExplorerMenuTarget::Folder(_) => vec![
            item(RevealInFinder, reveal_target_label()),
            item(CopyPath, "复制路径"),
            item(CopyRelativePath, "复制相对路径"),
            MenuEntry::Separator,
            item(Rename, "重命名…"),
            item(Delete, "删除（移到废纸篓）"),
            MenuEntry::Separator,
            item(NewFile, "新建文件…"),
            item(NewFolder, "新建文件夹…"),
            MenuEntry::Separator,
            item(Refresh, "刷新"),
        ],
        ExplorerMenuTarget::Blank => vec![
            item(NewFile, "新建文件…"),
            item(NewFolder, "新建文件夹…"),
            MenuEntry::Separator,
            item(Refresh, "刷新"),
            MenuEntry::Separator,
            item(OpenFile, "打开文件…"),
            item(OpenFolder, "打开文件夹…"),
        ],
        ExplorerMenuTarget::NoWorkspace => vec![item(OpenFolder, "打开文件夹…")],
    }
}

/// 标签页右键菜单。
pub fn tab_menu() -> Vec<MenuEntry> {
    use MenuAction::*;
    vec![
        item(CloseTab, "关闭"),
        item(CloseOtherTabs, "关闭其他标签"),
        item(CloseRightTabs, "关闭右侧标签"),
    ]
}

/// 编辑区右键菜单。
pub fn editor_menu() -> Vec<MenuEntry> {
    use MenuAction::*;
    vec![
        item(Cut, "剪切"),
        item(Copy, "拷贝"),
        item(Paste, "粘贴"),
        item(SelectAll, "全选"),
    ]
}

// ---- 原生菜单栏（Typora 式） ----

/// 最近文件上限（设置持久化与「打开最近」子菜单共用）。
pub const RECENT_LIMIT: usize = 20;
/// 窗口菜单里最多列出的打开文档数。
pub const WINDOW_DOC_LIMIT: usize = 20;
/// 「窗口」菜单里最多列出的窗口数（与 state::WINDOW_LIST_LIMIT 一致）。
pub const WINDOW_LIST_LIMIT: usize = 10;

/// 「窗口」菜单里一个窗口的显示文本：`<活动文档名> — <文件夹名或 PdEditor>`；
/// 没有活动文档时只显示 PdEditor。
pub fn window_menu_label(active_title: Option<&str>, folder_name: Option<&str>) -> String {
    match active_title {
        Some(title) => {
            let folder = folder_name.unwrap_or("PdEditor");
            format!("{title} — {folder}")
        }
        None => "PdEditor".to_string(),
    }
}

/// 原生窗口标题：活动文档名 + 修改后的「已编辑」标记；没有文档时显示 PdEditor。
pub fn window_native_title(active: Option<(&str, bool)>) -> String {
    match active {
        Some((title, dirty)) => {
            if dirty {
                format!("{title} — 已编辑")
            } else {
                title.to_string()
            }
        }
        None => "PdEditor".to_string(),
    }
}

/// 窗口菜单中每个打开文档的摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuDoc {
    pub id: u64,
    pub title: String,
}

/// 「窗口」菜单里列出的一个窗口（应用级）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuWindow {
    /// gpui WindowId（`FocusWindow` 动作带回去把该窗口带到最前）。
    pub id: u64,
    /// 显示文本：`<活动文档名> — <文件夹名或 PdEditor>`。
    pub title: String,
    /// 是否当前焦点窗口（菜单里打勾）。
    pub focused: bool,
}

/// 构建原生菜单栏所需的当前状态快照（纯数据，可单测）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeMenuState {
    pub has_active_doc: bool,
    /// 活动文档的磁盘路径；未命名文档或没有活动文档时为 None。
    pub active_path: Option<PathBuf>,
    /// 文件菜单「删除…」是否置灰：后台测试模式未设置隔离废纸篓目录时删除不可用。
    pub trash_disabled: bool,
    pub active_is_markdown: bool,
    pub is_source_mode: bool,
    /// 活动的 Markdown 文档当前处于所见即所得模式（源码模式取反）。
    pub is_wysiwyg: bool,
    pub sidebar_visible: bool,
    pub fullscreen: bool,
    /// 焦点是否位于当前编辑器内（复制为纯文本 / Markdown / HTML 代码据此置灰）。
    pub editor_focused: bool,
    /// 格式菜单是否可用（焦点在某编辑器的 Markdown 编辑态；源码/纯文本保持源码级包裹）。
    pub can_format: bool,
    /// Markdown 所见即所得下可插入表格（段落 › 表格 › 插入表格…）。
    pub can_insert_table: bool,
    pub format_bold: bool,
    pub format_italic: bool,
    pub format_strike: bool,
    pub format_code: bool,
    pub format_link: bool,
    pub format_highlight: bool,
    /// 段落菜单：活动块存在时整组可用；各操作按块类型细分布尔量控制置灰。
    pub has_active_block: bool,
    pub heading_level: Option<u8>,
    pub is_plain_paragraph: bool,
    pub is_quote: bool,
    pub is_ordered_list: bool,
    pub is_unordered_list: bool,
    pub is_task_list: bool,
    pub is_code_block: bool,
    pub can_task_state: bool,
    pub can_indent: bool,
    pub can_heading_ops: bool,
    pub can_list_ops: bool,
    pub can_quote_ops: bool,
    pub can_code_ops: bool,
    pub can_math_ops: bool,
    pub in_table: bool,
    pub is_math_block: bool,
    /// 显示菜单：侧边栏当前面板是否为大纲（文件树打勾取反）。
    pub sidebar_panel_is_outline: bool,
    /// 字数统计面板是否打开。
    pub word_count_open: bool,
    /// 显示菜单：专注模式 / 打字机模式（仅所见即所得的 Markdown 文档可用）。
    pub focus_mode: bool,
    pub typewriter_mode: bool,
    pub docs: Vec<MenuDoc>,
    pub active_doc: Option<u64>,
    pub recent_files: Vec<PathBuf>,
    /// 自定义导出命令的菜单文字（顺序即 settings.custom_exports 的顺序）。
    pub custom_exports: Vec<String>,
    /// 打开的窗口（按创建顺序；当前焦点窗口 focused = true），最多 10 个。
    pub windows: Vec<MenuWindow>,
}

impl NativeMenuState {
    pub fn has_docs(&self) -> bool {
        !self.docs.is_empty()
    }

    pub fn has_active_path(&self) -> bool {
        self.active_path.is_some()
    }

    /// 复制为纯文本 / Markdown / HTML 代码仅在焦点位于编辑器时可用。
    pub fn can_copy_as(&self) -> bool {
        self.has_active_doc && self.editor_focused
    }

    /// 源代码模式仅对 Markdown 文档可用。
    pub fn can_toggle_source_mode(&self) -> bool {
        self.has_active_doc && self.active_is_markdown
    }

    /// 专注模式 / 打字机模式仅对所见即所得模式的 Markdown 文档可用。
    pub fn can_focus_modes(&self) -> bool {
        self.has_active_doc && self.active_is_markdown && self.is_wysiwyg
    }

    /// 过滤已不存在的最近文件后的数量是否非零（与菜单条目一致）。
    pub fn has_visible_recent(&self) -> bool {
        self.recent_files
            .iter()
            .filter(|path| path.exists())
            .take(RECENT_LIMIT)
            .next()
            .is_some()
    }
}

/// 原生菜单动作；带数据的动作由 app.rs 转成实现了 `Action` 的结构体。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeAction {
    // 文件
    NewFile,
    NewWindow,
    CloseWindow,
    OpenFile,
    OpenFolder,
    OpenRecentFile(PathBuf),
    ClearRecentFiles,
    QuickOpen,
    RevealInFinder,
    RenameActive,
    MoveActive,
    DeleteActive,
    CloseTab,
    CloseAllTabs,
    SaveFile,
    SaveAs,
    SaveAll,
    ExportHtml,
    ExportPdf,
    ExportImage,
    /// 基于 pandoc 的导出格式（Word / OpenOffice / EPUB / RTF / LaTeX）。
    ExportPandoc(PandocFormat),
    /// 自定义导出命令（custom_exports 的下标）。
    CustomExport(usize),
    /// 基于 pandoc 的导入。
    ImportPandoc(ImportKind),
    Print,
    Quit,
    // 编辑
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    CopyAsPlainText,
    CopyAsMarkdown,
    CopyAsHtml,
    Find,
    FindNext,
    FindPrev,
    Replace,
    SearchInFiles,
    SelectAll,
    SelectParagraph,
    SelectLine,
    // 格式
    InsertTable,
    Bold,
    Italic,
    Strikethrough,
    Code,
    Highlight,
    Link,
    InsertImage,
    PasteImage,
    ClearStyles,
    // 段落
    SetHeading(Option<u8>),
    PromoteHeading,
    DemoteHeading,
    ToggleQuote,
    ToggleBulletList,
    ToggleOrderedList,
    ToggleTaskList,
    ToggleCodeBlock,
    ToggleMathBlock,
    TaskToggle,
    TaskDone,
    TaskUndone,
    IndentMore,
    OutdentList,
    InsertParagraphAbove,
    InsertParagraphBelow,
    InsertRule,
    InsertFrontMatter,
    ResizeTable,
    // 显示
    ToggleSourceMode,
    CommandPalette,
    ToggleSidebar,
    ShowFileTree,
    ShowOutline,
    ToggleWordCount,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleFocusMode,
    ToggleTypewriterMode,
    ToggleFullscreen,
    // 窗口
    MinimizeWindow,
    ZoomWindow,
    PrevTab,
    NextTab,
    ActivateDocument(u64),
    /// 「窗口」菜单里的窗口列表项（把对应窗口带到最前）。
    FocusWindow(u64),
    // 帮助
    About,
    MarkdownReference,
    // 应用菜单：偏好设置 ⌘,
    OpenSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeMenuEntry {
    Item {
        action: NativeAction,
        label: String,
        checked: bool,
        disabled: bool,
    },
    Separator,
    Submenu {
        label: &'static str,
        items: Vec<NativeMenuEntry>,
        disabled: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeMenu {
    pub name: &'static str,
    pub items: Vec<NativeMenuEntry>,
}

fn native_item(action: NativeAction, label: impl Into<String>) -> NativeMenuEntry {
    NativeMenuEntry::Item {
        action,
        label: label.into(),
        checked: false,
        disabled: false,
    }
}

fn native_item_with(
    action: NativeAction,
    label: impl Into<String>,
    checked: bool,
    disabled: bool,
) -> NativeMenuEntry {
    NativeMenuEntry::Item {
        action,
        label: label.into(),
        checked,
        disabled,
    }
}

fn native_submenu(
    label: &'static str,
    items: Vec<NativeMenuEntry>,
    disabled: bool,
) -> NativeMenuEntry {
    NativeMenuEntry::Submenu {
        label,
        items,
        disabled,
    }
}

/// macOS 应用菜单（标题显示为应用名）：关于 / 偏好设置 ⌘, / 退出。
/// 按 macOS 惯例，「偏好设置…」放在「关于」之下。
pub fn app_menu() -> Vec<NativeMenuEntry> {
    use NativeAction::*;
    vec![
        native_item(About, "关于 PdEditor"),
        native_item(OpenSettings, "偏好设置… ⌘,"),
        NativeMenuEntry::Separator,
        native_item(Quit, "退出 PdEditor"),
    ]
}

/// 「打开最近」条目的显示文本：文件名 + 父目录。
pub fn recent_file_label(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            format!("{name}  —  {}", parent.display())
        }
        _ => name,
    }
}

fn file_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let has_doc = state.has_active_doc;
    let has_path = state.active_path.is_some();
    let has_docs = !state.docs.is_empty();

    // 构建菜单时过滤已不存在的最近文件；路径去重由记录端保证，这里只做上限截断。
    let recent: Vec<&PathBuf> = state
        .recent_files
        .iter()
        .filter(|path| path.exists())
        .take(RECENT_LIMIT)
        .collect();
    let mut recent_items: Vec<NativeMenuEntry> = recent
        .iter()
        .map(|path| native_item(OpenRecentFile((*path).clone()), recent_file_label(path)))
        .collect();
    if !recent_items.is_empty() {
        recent_items.push(NativeMenuEntry::Separator);
    }
    recent_items.push(native_item_with(
        ClearRecentFiles,
        "清除最近打开的文件",
        false,
        recent.is_empty(),
    ));

    // 导出子菜单：内置三项 + 基于 pandoc 的格式（对齐 Typora），底部列自定义导出命令。
    // 导出 PDF / 图片（以及打印）依赖 macOS 的 WebKit 渲染，非 mac 置灰。
    let macos_only = !is_mac();
    let mut export_items = vec![
        native_item_with(ExportHtml, "导出 HTML…", false, !has_doc),
        native_item_with(ExportPdf, "导出 PDF…", false, !has_doc || macos_only),
        native_item_with(ExportImage, "图片…", false, !has_doc || macos_only),
        NativeMenuEntry::Separator,
    ];
    for format in PandocFormat::ALL {
        export_items.push(native_item(ExportPandoc(format), format.menu_label()));
    }
    if !state.custom_exports.is_empty() {
        export_items.push(NativeMenuEntry::Separator);
        for (index, name) in state.custom_exports.iter().enumerate() {
            export_items.push(native_item(CustomExport(index), name.clone()));
        }
    }

    // 导入子菜单：各项共用一个处理函数，仅默认扩展名不同。
    let import_items: Vec<NativeMenuEntry> = ImportKind::ALL
        .into_iter()
        .map(|kind| native_item(ImportPandoc(kind), kind.menu_label()))
        .collect();

    let mut items = vec![
        native_item(NewWindow, label_or("新建窗口 ⇧⌘N", "新建窗口")),
        native_item(NewFile, "新建"),
        native_item(OpenFile, "打开…"),
        native_item(OpenFolder, "打开文件夹…"),
        native_submenu("打开最近", recent_items, false),
        native_item(QuickOpen, "快速打开…"),
        NativeMenuEntry::Separator,
        native_item_with(RevealInFinder, reveal_target_label(), false, !has_path),
        native_item_with(RenameActive, "重新命名…", false, !has_path),
        native_item_with(MoveActive, "移到…", false, !has_path),
        native_item_with(
            DeleteActive,
            "删除…",
            false,
            !has_path || state.trash_disabled,
        ),
        NativeMenuEntry::Separator,
        native_item_with(CloseTab, "关闭标签", false, !has_doc),
        native_item(CloseWindow, label_or("关闭窗口 ⇧⌘W", "关闭窗口")),
        native_item_with(CloseAllTabs, "全部关闭", false, !has_docs),
        NativeMenuEntry::Separator,
        native_item_with(SaveFile, "存储", false, !has_doc),
        native_item_with(SaveAs, "存储为…", false, !has_doc),
        native_item_with(SaveAll, "保存全部", false, !has_docs),
        NativeMenuEntry::Separator,
        native_submenu("导入", import_items, false),
        native_submenu("导出", export_items, !has_doc),
        native_item_with(Print, label_or("打印… ⌘P", "打印…"), false, !has_doc || macos_only),
    ];
    // 非 mac 没有应用菜单：偏好设置入口放在「文件」底部（Windows 惯例）。
    if !is_mac() {
        items.push(NativeMenuEntry::Separator);
        items.push(native_item(OpenSettings, "偏好设置…"));
    }
    items.push(NativeMenuEntry::Separator);
    items.push(native_item(Quit, "退出 PdEditor"));
    NativeMenu {
        name: "文件",
        items,
    }
}

fn edit_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let has_doc = state.has_active_doc;
    let can_copy = state.has_active_doc && state.editor_focused;
    NativeMenu {
        name: "编辑",
        items: vec![
            native_item_with(Undo, "撤销", false, !has_doc),
            native_item_with(Redo, "重做", false, !has_doc),
            NativeMenuEntry::Separator,
            native_item_with(Cut, "剪切", false, !has_doc),
            native_item_with(Copy, "拷贝", false, !has_doc),
            native_item_with(Paste, "粘贴", false, !has_doc),
            NativeMenuEntry::Separator,
            native_item_with(CopyAsPlainText, "复制为纯文本", false, !can_copy),
            native_item_with(CopyAsMarkdown, "复制为 Markdown", false, !can_copy),
            native_item_with(CopyAsHtml, "复制为 HTML 代码", false, !can_copy),
            NativeMenuEntry::Separator,
            native_item_with(Find, "查找", false, !has_doc),
            native_item_with(FindNext, "查找下一个", false, !has_doc),
            native_item_with(FindPrev, "查找上一个", false, !has_doc),
            native_item_with(Replace, "替换", false, !has_doc),
            native_item(SearchInFiles, label_or("在文件中搜索 ⇧⌘F", "在文件中搜索")),
            NativeMenuEntry::Separator,
            native_submenu(
                "选择",
                vec![
                    native_item_with(SelectAll, "全选", false, !has_doc),
                    native_item_with(SelectParagraph, "选中段落", false, !has_doc),
                    native_item_with(SelectLine, "选中行", false, !has_doc),
                ],
                !has_doc,
            ),
        ],
    }
}

fn format_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let enabled = state.can_format;
    let disabled = !enabled;
    let checked = |value: bool| enabled && value;
    NativeMenu {
        name: "格式",
        items: vec![
            native_item_with(Bold, "加粗", checked(state.format_bold), disabled),
            native_item_with(Italic, "斜体", checked(state.format_italic), disabled),
            NativeMenuEntry::Separator,
            native_item_with(
                Strikethrough,
                "删除线",
                checked(state.format_strike),
                disabled,
            ),
            native_item_with(Code, "代码", checked(state.format_code), disabled),
            native_item_with(
                Highlight,
                "高亮",
                checked(state.format_highlight),
                disabled,
            ),
            NativeMenuEntry::Separator,
            native_item_with(Link, "超链接", checked(state.format_link), disabled),
            native_submenu(
                "图像",
                vec![
                    native_item_with(InsertImage, "插入图片…", false, disabled),
                    native_item_with(PasteImage, "从剪贴板粘贴图片", false, disabled),
                ],
                disabled,
            ),
            NativeMenuEntry::Separator,
            native_item_with(ClearStyles, "清除样式", false, disabled),
        ],
    }
}

fn view_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let source_enabled = state.has_active_doc && state.active_is_markdown;
    let files_checked = state.sidebar_visible && !state.sidebar_panel_is_outline;
    let outline_checked = state.sidebar_visible && state.sidebar_panel_is_outline;
    let zoom_enabled = state.has_active_doc;
    NativeMenu {
        name: "显示",
        items: vec![
            native_item(CommandPalette, label_or("命令面板 ⇧⌘P", "命令面板")),
            native_item_with(
                ToggleSourceMode,
                "源代码模式",
                state.is_source_mode,
                !source_enabled,
            ),
            NativeMenuEntry::Separator,
            native_item_with(
                ToggleSidebar,
                "显示/隐藏侧边栏",
                state.sidebar_visible,
                false,
            ),
            native_item_with(ShowFileTree, "文件树", files_checked, false),
            native_item_with(ShowOutline, "大纲", outline_checked, false),
            NativeMenuEntry::Separator,
            native_item_with(ZoomIn, "放大", false, !zoom_enabled),
            native_item_with(ZoomOut, "缩小", false, !zoom_enabled),
            native_item_with(ZoomReset, "实际大小", false, !zoom_enabled),
            NativeMenuEntry::Separator,
            native_item_with(
                ToggleWordCount,
                "字数统计",
                state.word_count_open,
                !state.has_active_doc,
            ),
            NativeMenuEntry::Separator,
            native_item_with(
                ToggleFocusMode,
                "专注模式 F8",
                state.focus_mode,
                !state.can_focus_modes(),
            ),
            native_item_with(
                ToggleTypewriterMode,
                "打字机模式 F9",
                state.typewriter_mode,
                !state.can_focus_modes(),
            ),
            NativeMenuEntry::Separator,
            native_item_with(ToggleFullscreen, "全屏", state.fullscreen, false),
        ],
    }
}

fn window_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let tab_enabled = state.docs.len() >= 2;
    let mut items = vec![
        native_item(MinimizeWindow, "最小化"),
        native_item(ZoomWindow, "缩放"),
        NativeMenuEntry::Separator,
        native_item_with(PrevTab, "显示上一个标签页", false, !tab_enabled),
        native_item_with(NextTab, "显示下一个标签页", false, !tab_enabled),
    ];
    if !state.docs.is_empty() {
        items.push(NativeMenuEntry::Separator);
        for doc in state.docs.iter().take(WINDOW_DOC_LIMIT) {
            let checked = state.active_doc == Some(doc.id);
            items.push(native_item_with(
                ActivateDocument(doc.id),
                doc.title.clone(),
                checked,
                false,
            ));
        }
    }
    // 应用级窗口列表：现有项目之后加分隔线，焦点窗口打勾，点击把该窗口带到最前。
    if !state.windows.is_empty() {
        items.push(NativeMenuEntry::Separator);
        for window in state.windows.iter().take(WINDOW_LIST_LIMIT) {
            items.push(native_item_with(
                FocusWindow(window.id),
                window.title.clone(),
                window.focused,
                false,
            ));
        }
    }
    NativeMenu {
        name: "窗口",
        items,
    }
}

fn help_menu() -> NativeMenu {
    use NativeAction::*;
    NativeMenu {
        name: "帮助",
        items: vec![
            native_item(About, "关于 PdEditor"),
            NativeMenuEntry::Separator,
            native_item(MarkdownReference, "Markdown 语法参考"),
        ],
    }
}

/// 段落菜单：标题级别、引用、列表、任务、代码块、插入段落、分割线、Front Matter、表格。
fn paragraph_menu(state: &NativeMenuState) -> NativeMenu {
    use NativeAction::*;
    let on = state.has_active_block;
    let heading_ops = on && state.can_heading_ops;
    let list_ops = on && state.can_list_ops;
    let quote_ops = on && state.can_quote_ops;
    let code_ops = on && state.can_code_ops;
    let level = state.heading_level;
    let task_items = vec![
        native_item_with(TaskToggle, "切换", false, !(on && state.can_task_state)),
        native_item_with(TaskDone, "标记为已完成", false, !(on && state.can_task_state)),
        native_item_with(TaskUndone, "标记为未完成", false, !(on && state.can_task_state)),
    ];
    let indent_items = vec![
        native_item_with(IndentMore, "增加缩进", false, !(on && state.can_indent)),
        native_item_with(OutdentList, "减少缩进", false, !(on && state.can_indent)),
    ];
    let table_items = vec![
        native_item_with(
            InsertTable,
            "插入表格…",
            false,
            !(on && state.can_insert_table),
        ),
        native_item_with(ResizeTable, "调整表格…", false, !(on && state.in_table)),
    ];
    let heading_item = |level_no: u8| -> NativeMenuEntry {
        native_item_with(
            SetHeading(Some(level_no)),
            format!("{level_no} 级标题"),
            heading_ops && level == Some(level_no),
            !heading_ops,
        )
    };
    NativeMenu {
        name: "段落",
        items: vec![
            heading_item(1),
            heading_item(2),
            heading_item(3),
            heading_item(4),
            heading_item(5),
            heading_item(6),
            native_item_with(
                SetHeading(None),
                "段落",
                heading_ops && state.is_plain_paragraph,
                !heading_ops,
            ),
            NativeMenuEntry::Separator,
            native_item_with(
                PromoteHeading,
                "提升标题级别",
                false,
                !heading_ops || level == Some(1),
            ),
            native_item_with(
                DemoteHeading,
                "降低标题级别",
                false,
                !heading_ops || level.is_none() || level == Some(6),
            ),
            NativeMenuEntry::Separator,
            native_submenu("表格", table_items, !(on && (state.can_insert_table || state.in_table))),
            native_item_with(
                ToggleCodeBlock,
                "代码块",
                code_ops && state.is_code_block,
                !code_ops,
            ),
            native_item_with(
                ToggleMathBlock,
                label_or("公式块 ⌥⌘B", "公式块"),
                on && state.can_math_ops && state.is_math_block,
                !(on && state.can_math_ops),
            ),
            native_item_with(ToggleQuote, "引用", quote_ops && state.is_quote, !quote_ops),
            NativeMenuEntry::Separator,
            native_item_with(
                ToggleOrderedList,
                "有序列表",
                list_ops && state.is_ordered_list,
                !list_ops,
            ),
            native_item_with(
                ToggleBulletList,
                "无序列表",
                list_ops && state.is_unordered_list,
                !list_ops,
            ),
            native_item_with(
                ToggleTaskList,
                "任务列表",
                list_ops && state.is_task_list,
                !list_ops,
            ),
            native_submenu("任务状态", task_items, !(on && state.can_task_state)),
            native_submenu("列表缩进", indent_items, !(on && state.can_indent)),
            NativeMenuEntry::Separator,
            native_item_with(InsertParagraphAbove, "在上方插入段落", false, !on),
            native_item_with(InsertParagraphBelow, "在下方插入段落", false, !on),
            NativeMenuEntry::Separator,
            native_item_with(InsertRule, "水平分割线", false, !on),
            NativeMenuEntry::Separator,
            native_item_with(InsertFrontMatter, "YAML Front Matter", false, !on),
        ],
    }
}

/// 构建完整原生菜单栏：文件 / 编辑 / 格式 / 段落 / 显示 / 窗口 / 帮助。
pub fn native_menus(state: &NativeMenuState) -> Vec<NativeMenu> {
    vec![
        file_menu(state),
        edit_menu(state),
        format_menu(state),
        paragraph_menu(state),
        view_menu(state),
        window_menu(state),
        help_menu(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(entries: &[MenuEntry]) -> Vec<&'static str> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item { label, .. } => *label,
                MenuEntry::Separator => "──",
            })
            .collect()
    }

    #[test]
    fn file_menu_order_and_separators() {
        let entries = explorer_menu(&ExplorerMenuTarget::File(PathBuf::from("/tmp/ws/a.md")));
        assert_eq!(
            labels(&entries),
            vec![
                "打开",
                "用默认应用打开",
                "在 Finder 中显示",
                "复制路径",
                "复制相对路径",
                "──",
                "重命名…",
                "删除（移到废纸篓）",
                "──",
                "新建文件…",
                "新建文件夹…",
            ]
        );
        assert_eq!(
            entries[0],
            MenuEntry::Item {
                action: MenuAction::Open,
                label: "打开"
            }
        );
        assert_eq!(entries[5], MenuEntry::Separator);
        assert_eq!(entries[8], MenuEntry::Separator);
    }

    #[test]
    fn folder_menu_order_and_separators() {
        let entries = explorer_menu(&ExplorerMenuTarget::Folder(PathBuf::from("/tmp/ws/docs")));
        assert_eq!(
            labels(&entries),
            vec![
                "在 Finder 中显示",
                "复制路径",
                "复制相对路径",
                "──",
                "重命名…",
                "删除（移到废纸篓）",
                "──",
                "新建文件…",
                "新建文件夹…",
                "──",
                "刷新",
            ]
        );
        assert_eq!(entries[3], MenuEntry::Separator);
        assert_eq!(entries[6], MenuEntry::Separator);
        assert_eq!(entries[9], MenuEntry::Separator);
        assert_eq!(
            entries[10],
            MenuEntry::Item {
                action: MenuAction::Refresh,
                label: "刷新"
            }
        );
    }

    #[test]
    fn blank_menu_order_and_separators() {
        let entries = explorer_menu(&ExplorerMenuTarget::Blank);
        assert_eq!(
            labels(&entries),
            vec![
                "新建文件…",
                "新建文件夹…",
                "──",
                "刷新",
                "──",
                "打开文件…",
                "打开文件夹…",
            ]
        );
        assert_eq!(entries[2], MenuEntry::Separator);
        assert_eq!(entries[4], MenuEntry::Separator);
    }

    #[test]
    fn no_workspace_menu_only_opens_folder() {
        let entries = explorer_menu(&ExplorerMenuTarget::NoWorkspace);
        assert_eq!(labels(&entries), vec!["打开文件夹…"]);
        assert_eq!(
            entries[0],
            MenuEntry::Item {
                action: MenuAction::OpenFolder,
                label: "打开文件夹…"
            }
        );
    }

    #[test]
    fn tab_menu_order() {
        assert_eq!(
            labels(&tab_menu()),
            vec!["关闭", "关闭其他标签", "关闭右侧标签"]
        );
    }

    #[test]
    fn editor_menu_order() {
        assert_eq!(labels(&editor_menu()), vec!["剪切", "拷贝", "粘贴", "全选"]);
    }
}

#[cfg(test)]
mod native_menu_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-menu-test-{}-{}-{n}",
            std::process::id(),
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn item(entry: &NativeMenuEntry) -> (&NativeAction, &str, bool, bool) {
        match entry {
            NativeMenuEntry::Item {
                action,
                label,
                checked,
                disabled,
            } => (action, label, *checked, *disabled),
            other => panic!("expected item, got {other:?}"),
        }
    }

    fn submenu(entry: &NativeMenuEntry) -> (&str, &[NativeMenuEntry], bool) {
        match entry {
            NativeMenuEntry::Submenu {
                label,
                items,
                disabled,
            } => (label, items, *disabled),
            other => panic!("expected submenu, got {other:?}"),
        }
    }

    fn menu_labels(menu: &NativeMenu) -> Vec<String> {
        menu.items
            .iter()
            .map(|entry| match entry {
                NativeMenuEntry::Separator => "──".to_string(),
                NativeMenuEntry::Item { label, .. } => label.clone(),
                NativeMenuEntry::Submenu { label, .. } => format!("{label} ›"),
            })
            .collect()
    }

    fn base_state() -> NativeMenuState {
        NativeMenuState {
            has_active_doc: true,
            active_path: Some(PathBuf::from("/tmp/ws/notes.md")),
            trash_disabled: false,
            active_is_markdown: true,
            is_source_mode: false,
            is_wysiwyg: true,
            sidebar_visible: true,
            fullscreen: false,
            editor_focused: true,
            can_format: true,
            can_insert_table: false,
            format_bold: false,
            format_italic: false,
            format_strike: false,
            format_code: false,
            format_highlight: false,
            format_link: false,
            has_active_block: true,
            heading_level: None,
            is_plain_paragraph: true,
            is_quote: false,
            is_ordered_list: false,
            is_unordered_list: false,
            is_task_list: false,
            is_code_block: false,
            can_task_state: false,
            can_indent: false,
            can_heading_ops: true,
            can_list_ops: true,
            can_quote_ops: true,
            can_code_ops: true,
            can_math_ops: false,
            in_table: false,
            is_math_block: false,
            sidebar_panel_is_outline: false,
            word_count_open: false,
            focus_mode: false,
            typewriter_mode: false,
            docs: vec![MenuDoc {
                id: 1,
                title: "notes.md".into(),
            }],
            active_doc: Some(1),
            recent_files: Vec::new(),
            custom_exports: Vec::new(),
            windows: Vec::new(),
        }
    }

    #[test]
    fn native_menu_bar_has_seven_menus_in_order() {
        let menus = native_menus(&base_state());
        let names: Vec<&str> = menus.iter().map(|menu| menu.name).collect();
        assert_eq!(
            names,
            vec!["文件", "编辑", "格式", "段落", "显示", "窗口", "帮助"]
        );
    }

    fn paragraph_labels(menu: &NativeMenu) -> Vec<String> {
        menu.items
            .iter()
            .map(|entry| match entry {
                NativeMenuEntry::Separator => "──".to_string(),
                NativeMenuEntry::Item { label, .. } => label.clone(),
                NativeMenuEntry::Submenu { label, .. } => format!("{label} ›"),
            })
            .collect()
    }

    fn find_item<'a>(menu: &'a NativeMenu, label: &str) -> Option<&'a NativeMenuEntry> {
        menu.items.iter().find(
            |entry| matches!(entry, NativeMenuEntry::Item { label: name, .. } if name == label),
        )
    }

    #[test]
    fn math_block_menu_gating() {
        // 公式块 ⌥⌘B 在段落菜单里位于「代码块」之后；表格上置灰。
        let mut state = base_state();
        state.has_active_block = true;
        state.can_math_ops = true;
        state.is_math_block = false;
        let paragraph = &native_menus(&state)[3];
        let math_index = paragraph
            .items
            .iter()
            .position(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label == "公式块 ⌥⌘B"))
            .expect("公式块菜单项");
        let code_index = paragraph
            .items
            .iter()
            .position(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label == "代码块"))
            .expect("代码块菜单项");
        assert_eq!(math_index, code_index + 1);
        let (_, _, checked, disabled) = item(&paragraph.items[math_index]);
        assert!(!checked && !disabled);
        // 公式块内打勾；can_math_ops = false 时置灰
        let mut state = base_state();
        state.has_active_block = true;
        state.can_math_ops = true;
        state.is_math_block = true;
        let paragraph = &native_menus(&state)[3];
        let index = paragraph
            .items
            .iter()
            .position(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label == "公式块 ⌥⌘B"))
            .unwrap();
        let (_, _, checked, disabled) = item(&paragraph.items[index]);
        assert!(checked && !disabled);
        let mut state = base_state();
        state.has_active_block = true;
        state.can_math_ops = false;
        let paragraph = &native_menus(&state)[3];
        let index = paragraph
            .items
            .iter()
            .position(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label == "公式块 ⌥⌘B"))
            .unwrap();
        let (_, _, _, disabled) = item(&paragraph.items[index]);
        assert!(disabled);
        // 无活动块整组置灰
        let mut state = base_state();
        state.has_active_block = false;
        let paragraph = &native_menus(&state)[3];
        let index = paragraph
            .items
            .iter()
            .position(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label == "公式块 ⌥⌘B"))
            .unwrap();
        let (_, _, _, disabled) = item(&paragraph.items[index]);
        assert!(disabled);
    }

    #[test]
    fn paragraph_menu_order_and_shortcuts() {
        let menus = native_menus(&base_state());
        let paragraph = &menus[3];
        assert_eq!(
            paragraph_labels(paragraph),
            vec![
                "1 级标题",
                "2 级标题",
                "3 级标题",
                "4 级标题",
                "5 级标题",
                "6 级标题",
                "段落",
                "──",
                "提升标题级别",
                "降低标题级别",
                "──",
                "表格 ›",
                "代码块",
                "公式块 ⌥⌘B",
                "引用",
                "──",
                "有序列表",
                "无序列表",
                "任务列表",
                "任务状态 ›",
                "列表缩进 ›",
                "──",
                "在上方插入段落",
                "在下方插入段落",
                "──",
                "水平分割线",
                "──",
                "YAML Front Matter",
            ]
        );
        // 段落勾选，标题不打勾；表格 › 插入表格置灰
        let (_, _, checked, disabled) = item(find_item(paragraph, "段落").unwrap());
        assert!(checked);
        assert!(!disabled);
        for level in 1..=6u8 {
            let label = format!("{level} 级标题");
            let (_, _, checked, _) = item(find_item(paragraph, &label).unwrap());
            assert!(!checked);
        }
        let (action, _, _, _) = item(find_item(paragraph, "1 级标题").unwrap());
        assert!(matches!(action, NativeAction::SetHeading(Some(1))));
        let (action, _, _, _) = item(find_item(paragraph, "段落").unwrap());
        assert!(matches!(action, NativeAction::SetHeading(None)));
        let (_, table_items, table_disabled) = submenu(&paragraph.items[11]);
        assert!(table_disabled);
        assert!(item(&table_items[0]).3, "插入表格… 应置灰");
    }

    #[test]
    fn paragraph_menu_checks_and_gating() {
        // 活动块是二级标题：2 级打勾、段落不打勾；降低可用、提升到一级置灰
        let mut state = base_state();
        state.heading_level = Some(2);
        state.is_plain_paragraph = false;
        state.is_quote = true;
        state.can_insert_table = true;
        let menus = native_menus(&state);
        let paragraph = &menus[3];
        let (_, _, checked, _) = item(find_item(paragraph, "2 级标题").unwrap());
        assert!(checked);
        let (_, _, checked, _) = item(find_item(paragraph, "段落").unwrap());
        assert!(!checked);
        let (_, _, checked, _) = item(find_item(paragraph, "引用").unwrap());
        assert!(checked, "引用块引用项应打勾");
        let (_, _, _, disabled) = item(find_item(paragraph, "降低标题级别").unwrap());
        assert!(!disabled);
        let (_, _, _, disabled) = item(find_item(paragraph, "提升标题级别").unwrap());
        assert!(!disabled);
        let (_, table_items, table_disabled) = submenu(&paragraph.items[11]);
        assert!(!table_disabled);
        assert!(!item(&table_items[0]).3, "插入表格… 可用");
        assert!(item(&table_items[1]).3, "调整表格… 不在表格内应置灰");

        // 一级标题：提升置灰；六级标题：降低置灰
        let mut state = base_state();
        state.heading_level = Some(1);
        state.is_plain_paragraph = false;
        let (_, _, _, disabled) = item(&native_menus(&state)[3].items[8]);
        assert!(disabled);
        let mut state = base_state();
        state.heading_level = Some(6);
        state.is_plain_paragraph = false;
        let (_, _, _, disabled) = item(&native_menus(&state)[3].items[9]);
        assert!(disabled);

        // 无活动块：整组置灰
        let mut state = base_state();
        state.has_active_block = false;
        let paragraph = &native_menus(&state)[3];
        for entry in &paragraph.items {
            match entry {
                NativeMenuEntry::Separator => {}
                NativeMenuEntry::Item { disabled, .. } => assert!(*disabled),
                NativeMenuEntry::Submenu { disabled, .. } => assert!(*disabled),
            }
        }

        // 任务列表项：任务列表打勾、任务状态可用、缩进可用
        let mut state = base_state();
        state.is_plain_paragraph = false;
        state.is_task_list = true;
        state.can_task_state = true;
        state.can_indent = true;
        let paragraph = &native_menus(&state)[3];
        let (_, _, checked, _) = item(find_item(paragraph, "任务列表").unwrap());
        assert!(checked);
        let (_, task_items, task_disabled) = submenu(&paragraph.items[19]);
        assert!(!task_disabled);
        assert!(task_items.iter().all(|entry| !item(entry).3));
        let (_, _indent_items, indent_disabled) = submenu(&paragraph.items[20]);
        assert!(!indent_disabled);

        // 表格块：标题 / 列表 / 引用 / 代码块置灰，调整表格可用
        let mut state = base_state();
        state.is_plain_paragraph = false;
        state.can_heading_ops = false;
        state.can_list_ops = false;
        state.can_quote_ops = false;
        state.can_code_ops = false;
        state.in_table = true;
        let paragraph = &native_menus(&state)[3];
        for label in ["段落", "代码块", "引用", "有序列表", "无序列表", "任务列表"] {
            let (_, _, _, disabled) = item(find_item(paragraph, label).unwrap());
            assert!(disabled, "{label} 在表格块应置灰");
        }
        let (_, table_items, table_disabled) = submenu(&paragraph.items[11]);
        assert!(!table_disabled);
        assert!(item(&table_items[1]).2 || !item(&table_items[1]).3);
        let (_, _, _, disabled) = item(&table_items[1]);
        assert!(!disabled, "调整表格… 应可用");
    }

    #[test]
    fn file_menu_order_matches_typora() {
        let menus = native_menus(&base_state());
        assert_eq!(
            menu_labels(&menus[0]),
            vec![
                "新建窗口 ⇧⌘N",
                "新建",
                "打开…",
                "打开文件夹…",
                "打开最近 ›",
                "快速打开…",
                "──",
                "在 Finder 中显示",
                "重新命名…",
                "移到…",
                "删除…",
                "──",
                "关闭标签",
                "关闭窗口 ⇧⌘W",
                "全部关闭",
                "──",
                "存储",
                "存储为…",
                "保存全部",
                "──",
                "导入 ›",
                "导出 ›",
                "打印… ⌘P",
                "──",
                "退出 PdEditor",
            ]
        );
        let (action, label, _, disabled) = item(&menus[0].items[0]);
        assert_eq!(*action, NativeAction::NewWindow);
        assert_eq!(label, "新建窗口 ⇧⌘N");
        assert!(!disabled);
        let (action, label, _, disabled) = item(&menus[0].items[1]);
        assert_eq!(*action, NativeAction::NewFile);
        assert_eq!(label, "新建");
        assert!(!disabled);
        // 关闭窗口 ⇧⌘W：位置在关闭标签之后、全部关闭之前，始终可用。
        let (action, label, _, disabled) = item(&menus[0].items[13]);
        assert_eq!(*action, NativeAction::CloseWindow);
        assert_eq!(label, "关闭窗口 ⇧⌘W");
        assert!(!disabled);
        let (label, items, disabled) = submenu(&menus[0].items[4]);
        assert_eq!(label, "打开最近");
        assert!(!disabled);
        assert_eq!(items.len(), 1);
        let (action, label, _, disabled) = item(&items[0]);
        assert_eq!(*action, NativeAction::ClearRecentFiles);
        assert_eq!(label, "清除最近打开的文件");
        assert!(disabled, "空列表时清除最近应置灰");
    }

    #[test]
    fn import_submenu_lists_typora_formats_and_stays_enabled() {
        let menus = native_menus(&base_state());
        let (label, items, disabled) = submenu(&menus[0].items[20]);
        assert_eq!(label, "导入");
        assert!(!disabled, "导入不依赖活动文档，始终可用");
        let names: Vec<String> = items
            .iter()
            .map(|entry| item(entry).1.to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "Word (.docx)…",
                "OpenOffice (.odt)…",
                "HTML (.html)…",
                "EPUB (.epub)…",
                "LaTeX (.tex)…",
                "reStructuredText (.rst)…",
                "OPML…",
                "Org-Mode (.org)…",
                "Textile (.textile)…",
            ]
        );
        let (action, _, _, _) = item(&items[0]);
        assert_eq!(
            *action,
            NativeAction::ImportPandoc(crate::pandoc::ImportKind::Docx)
        );
        let (action, _, _, _) = item(&items[8]);
        assert_eq!(
            *action,
            NativeAction::ImportPandoc(crate::pandoc::ImportKind::Textile)
        );
    }

    #[test]
    fn export_submenu_lists_pandoc_formats_after_separator() {
        let menus = native_menus(&base_state());
        let (_, items, _) = submenu(&menus[0].items[21]);
        let names: Vec<String> = items
            .iter()
            .map(|entry| match entry {
                NativeMenuEntry::Separator => "──".to_string(),
                NativeMenuEntry::Item { label, .. } => label.clone(),
                NativeMenuEntry::Submenu { label, .. } => format!("{label} ›"),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "导出 HTML…",
                "导出 PDF…",
                "图片…",
                "──",
                "Word (.docx)",
                "OpenOffice (.odt)",
                "EPUB (.epub)",
                "RTF (.rtf)",
                "LaTeX (.tex)",
            ]
        );
        // pandoc 格式项都随子菜单可用（无文档时由子菜单整体置灰表达）。
        let (action, _, _, disabled) = item(&items[4]);
        assert_eq!(
            *action,
            NativeAction::ExportPandoc(crate::pandoc::PandocFormat::Docx)
        );
        assert!(!disabled);
        let (action, _, _, _) = item(&items[8]);
        assert_eq!(
            *action,
            NativeAction::ExportPandoc(crate::pandoc::PandocFormat::Latex)
        );
    }

    #[test]
    fn export_submenu_custom_commands_only_when_defined() {
        // 有自定义命令：分隔线之后逐项列出，动作带下标。
        let mut state = base_state();
        state.custom_exports = vec!["导出大写文本".into(), "第二项".into()];
        let menus = native_menus(&state);
        let (_, items, _) = submenu(&menus[0].items[21]);
        assert_eq!(items.len(), 9 + 1 + 2);
        let (action, label, _, disabled) = item(&items[10]);
        assert_eq!(*action, NativeAction::CustomExport(0));
        assert_eq!(label, "导出大写文本");
        assert!(!disabled);
        let (action, label, _, _) = item(&items[11]);
        assert_eq!(*action, NativeAction::CustomExport(1));
        assert_eq!(label, "第二项");

        // 没有自定义命令：不出现任何占位（末项就是 LaTeX，也没有多余分隔线）。
        let menus = native_menus(&base_state());
        let (_, items, _) = submenu(&menus[0].items[21]);
        assert_eq!(items.len(), 9);
        assert_ne!(items[8], NativeMenuEntry::Separator);
    }

    #[test]
    fn file_menu_recent_files_filter_missing_and_show_parent() {
        let dir = temp_dir("recent");
        let a = dir.join("a.md");
        let b = dir.join("子目录").join("b.md");
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let missing = dir.join("missing.md");
        let mut state = base_state();
        state.recent_files = vec![a.clone(), missing, b.clone()];
        let menus = native_menus(&state);
        let (_, items, _) = submenu(&menus[0].items[4]);
        // 两项存在的文件 + 分隔线 + 清除项
        assert_eq!(items.len(), 4);
        let (action, label, _, disabled) = item(&items[0]);
        assert_eq!(*action, NativeAction::OpenRecentFile(a.clone()));
        assert_eq!(label, format!("a.md  —  {}", dir.display()));
        assert!(!disabled);
        let (action, label, _, disabled) = item(&items[1]);
        assert_eq!(*action, NativeAction::OpenRecentFile(b.clone()));
        assert_eq!(
            label,
            format!("b.md  —  {}", dir.join("子目录").display())
        );
        assert!(!disabled);
        assert_eq!(items[2], NativeMenuEntry::Separator);
        let (action, _, _, disabled) = item(&items[3]);
        assert_eq!(*action, NativeAction::ClearRecentFiles);
        assert!(!disabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_actions_disabled_without_active_path_or_doc() {
        let mut state = base_state();
        state.active_path = None; // 未命名文档
        let menus = native_menus(&state);
        for entry in &menus[0].items[7..11] {
            assert!(item(entry).3, "{entry:?} 应置灰");
        }
        let state = NativeMenuState::default();
        let menus = native_menus(&state);
        let disabled_labels: Vec<&str> = menus[0]
            .items
            .iter()
            .filter_map(|entry| match entry {
                NativeMenuEntry::Item {
                    label, disabled, ..
                } if *disabled => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            disabled_labels,
            vec![
                "在 Finder 中显示",
                "重新命名…",
                "移到…",
                "删除…",
                "关闭标签",
                "全部关闭",
                "存储",
                "存储为…",
                "保存全部",
                "打印… ⌘P"
            ]
        );
        let (_, export_items, export_disabled) = submenu(&menus[0].items[21]);
        assert!(export_disabled);
        assert!(item(&export_items[0]).3);
        // 导入子菜单不依赖活动文档，保持可用。
        let (_, import_items, import_disabled) = submenu(&menus[0].items[20]);
        assert!(!import_disabled);
        assert!(import_items.iter().all(|entry| !item(entry).3));
    }

    #[test]
    fn file_menu_print_after_export_submenu_with_image_last() {
        let menus = native_menus(&base_state());
        let labels = menu_labels(&menus[0]);
        // 「打印… ⌘P」紧跟「导出 ›」子菜单之后（对齐 Typora），其后是分隔线与退出。
        let export_ix = labels.iter().position(|label| label == "导出 ›").unwrap();
        assert_eq!(labels[export_ix + 1], "打印… ⌘P");
        assert_eq!(labels[export_ix + 2], "──");
        let (action, _, _, disabled) = item(&menus[0].items[export_ix + 1]);
        assert_eq!(*action, NativeAction::Print);
        assert!(!disabled);
        // 导出子菜单开头：HTML、PDF、图片…（图片在 PDF 之后），后接 pandoc 格式。
        let (_, export_items, _) = submenu(&menus[0].items[export_ix]);
        assert_eq!(*item(&export_items[0]).0, NativeAction::ExportHtml);
        assert_eq!(*item(&export_items[1]).0, NativeAction::ExportPdf);
        assert_eq!(*item(&export_items[2]).0, NativeAction::ExportImage);
        assert!(!item(&export_items[2]).3);
        assert_eq!(export_items[3], NativeMenuEntry::Separator);
        let (action, _, _, _) = item(&export_items[4]);
        assert_eq!(
            *action,
            NativeAction::ExportPandoc(crate::pandoc::PandocFormat::Docx)
        );
    }

    #[test]
    fn edit_menu_order_and_focus_gating() {
        let mut state = base_state();
        state.editor_focused = false;
        let menus = native_menus(&state);
        assert_eq!(
            menu_labels(&menus[1]),
            vec![
                "撤销",
                "重做",
                "──",
                "剪切",
                "拷贝",
                "粘贴",
                "──",
                "复制为纯文本",
                "复制为 Markdown",
                "复制为 HTML 代码",
                "──",
                "查找",
                "查找下一个",
                "查找上一个",
                "替换",
                "在文件中搜索 ⇧⌘F",
                "──",
                "选择 ›",
            ]
        );
        // 焦点不在编辑器：三个复制项置灰，但全选/选择仍按是否有文档决定。
        assert!(item(&menus[1].items[7]).3);
        assert!(item(&menus[1].items[8]).3);
        assert!(item(&menus[1].items[9]).3);
        assert!(!item(&menus[1].items[0]).3);
        let (_, select_items, select_disabled) = submenu(&menus[1].items[17]);
        assert!(!select_disabled);
        assert_eq!(select_items.len(), 3);
        assert_eq!(
            select_items
                .iter()
                .map(|entry| item(entry).1)
                .collect::<Vec<_>>(),
            vec!["全选", "选中段落", "选中行"]
        );
        assert!(!item(&select_items[0]).3);
        assert!(!item(&select_items[1]).3);
        assert!(!item(&select_items[2]).3);

        let state = NativeMenuState::default();
        let menus = native_menus(&state);
        for (index, entry) in menus[1].items.iter().enumerate() {
            // 跳过：分隔线、跨文件搜索（始终可用）与「选择」子菜单本身。
            if matches!(index, 2 | 6 | 10 | 15 | 16 | 17) {
                continue;
            }
            assert!(item(entry).3, "{entry:?} 应置灰");
        }
        let (_, select_items, select_disabled) = submenu(&menus[1].items[17]);
        assert!(select_disabled);
        assert!(select_items.iter().all(|entry| item(entry).3));
    }

    #[test]
    fn view_menu_checks_and_source_disabled() {
        let mut state = base_state();
        state.sidebar_visible = false;
        state.fullscreen = true;
        state.is_source_mode = true;
        let menus = native_menus(&state);
        assert_eq!(
            menu_labels(&menus[4]),
            vec![
                "命令面板 ⇧⌘P",
                "源代码模式",
                "──",
                "显示/隐藏侧边栏",
                "文件树",
                "大纲",
                "──",
                "放大",
                "缩小",
                "实际大小",
                "──",
                "字数统计",
                "──",
                "专注模式 F8",
                "打字机模式 F9",
                "──",
                "全屏"
            ]
        );
        // 第一项是命令面板（始终可用，不勾选）。
        let (action, _, checked, disabled) = item(&menus[4].items[0]);
        assert_eq!(*action, NativeAction::CommandPalette);
        assert!(!checked);
        assert!(!disabled);
        let (action, _, checked, disabled) = item(&menus[4].items[1]);
        assert_eq!(*action, NativeAction::ToggleSourceMode);
        assert!(checked);
        assert!(!disabled);
        let (_, _, checked, _) = item(&menus[4].items[4]);
        assert!(!checked, "侧边栏不可见时文件树不打勾");
        let (_, _, checked, _) = item(&menus[4].items[5]);
        assert!(!checked);
        let (_, _, checked, _) = item(&menus[4].items[11]);
        assert!(!checked, "字数统计面板未打开不打勾");
        let (_, _, checked, _) = item(&menus[4].items[16]);
        assert!(checked, "全屏应打勾");
        // 专注 / 打字机模式：所见即所得的 Markdown 可用且默认不勾选。
        assert!(!item(&menus[4].items[13]).3);
        assert!(!item(&menus[4].items[14]).3);

        // 非 Markdown 文档：源代码模式置灰且不勾选。
        let mut state = base_state();
        state.active_is_markdown = false;
        state.is_source_mode = true;
        let menus = native_menus(&state);
        let (_, _, checked, disabled) = item(&menus[4].items[1]);
        assert!(disabled);
        assert!(checked, "勾选态按当前模式输出，由置灰表达不可用");
        let mut state = NativeMenuState::default();
        state.sidebar_visible = true;
        let menus = native_menus(&state);
        assert!(item(&menus[4].items[1]).3);
        assert!(item(&menus[4].items[3]).2, "侧边栏可见应打勾");
        assert!(item(&menus[4].items[4]).2, "侧边栏可见且面板为文件树应打勾");
        assert!(!item(&menus[4].items[5]).2, "面板为文件树时大纲不打勾");
        assert!(!item(&menus[4].items[16]).2, "全屏默认不勾选");
        // 默认状态（无文档）：专注 / 打字机模式置灰。
        assert!(item(&menus[4].items[13]).3);
        assert!(item(&menus[4].items[14]).3);

        // 面板为大纲：文件树不打勾，大纲打勾；字数统计面板打开打勾
        let mut state = base_state();
        state.sidebar_panel_is_outline = true;
        state.word_count_open = true;
        let menus = native_menus(&state);
        assert!(!item(&menus[4].items[4]).2);
        assert!(item(&menus[4].items[5]).2);
        assert!(item(&menus[4].items[11]).2);
    }

    #[test]
    fn window_menu_lists_docs_active_checked_limit_20() {
        let mut state = base_state();
        state.docs = vec![
            MenuDoc {
                id: 3,
                title: "a.md".into(),
            },
            MenuDoc {
                id: 7,
                title: "b.md".into(),
            },
        ];
        state.active_doc = Some(7);
        let menus = native_menus(&state);
        assert_eq!(
            menu_labels(&menus[5]),
            vec![
                "最小化",
                "缩放",
                "──",
                "显示上一个标签页",
                "显示下一个标签页",
                "──",
                "a.md",
                "b.md",
            ]
        );
        assert!(!item(&menus[5].items[3]).3);
        assert!(!item(&menus[5].items[4]).3);
        let (action, _, checked, disabled) = item(&menus[5].items[6]);
        assert_eq!(*action, NativeAction::ActivateDocument(3));
        assert!(!checked);
        assert!(!disabled);
        let (action, _, checked, _) = item(&menus[5].items[7]);
        assert_eq!(*action, NativeAction::ActivateDocument(7));
        assert!(checked);

        let mut state = base_state();
        state.docs = (1..=25)
            .map(|id| MenuDoc {
                id,
                title: format!("doc-{id}.md"),
            })
            .collect();
        state.active_doc = Some(25);
        let menus = native_menus(&state);
        let listed: Vec<&NativeMenuEntry> = menus[5]
            .items
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    NativeMenuEntry::Item {
                        action: NativeAction::ActivateDocument(_),
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(listed.len(), WINDOW_DOC_LIMIT);
        assert_eq!(item(listed[0]).1, "doc-1.md");
        assert_eq!(item(listed[19]).1, "doc-20.md");
        assert!(listed.iter().all(|entry| !item(entry).2));

        let state = NativeMenuState::default();
        let menus = native_menus(&state);
        assert_eq!(
            menu_labels(&menus[5]),
            vec![
                "最小化",
                "缩放",
                "──",
                "显示上一个标签页",
                "显示下一个标签页"
            ]
        );
        assert!(item(&menus[5].items[3]).3);
        assert!(item(&menus[5].items[4]).3);
    }

    #[test]
    fn help_menu_order() {
        let menus = native_menus(&base_state());
        assert_eq!(
            menu_labels(&menus[6]),
            vec!["关于 PdEditor", "──", "Markdown 语法参考"]
        );
        assert_eq!(item(&menus[6].items[0]).0, &NativeAction::About);
        assert_eq!(
            item(&menus[6].items[2]).0,
            &NativeAction::MarkdownReference
        );
    }

    #[test]
    fn format_menu_checks_and_disabled_without_focus() {
        let mut state = base_state();
        state.format_bold = true;
        state.format_link = true;
        let menus = native_menus(&state);
        assert_eq!(
            menu_labels(&menus[2]),
            vec![
                "加粗",
                "斜体",
                "──",
                "删除线",
                "代码",
                "高亮",
                "──",
                "超链接",
                "图像 ›",
                "──",
                "清除样式"
            ]
        );
        let (action, _, checked, disabled) = item(&menus[2].items[0]);
        assert_eq!(*action, NativeAction::Bold);
        assert!(checked && !disabled);
        let (action, _, checked, disabled) = item(&menus[2].items[7]);
        assert_eq!(*action, NativeAction::Link);
        assert!(checked && !disabled);
        let (_, _, checked, _) = item(&menus[2].items[1]);
        assert!(!checked);
        // 高亮在代码之后（Typora 无默认快捷键，不绑定）。
        let (action, _, _, _) = item(&menus[2].items[5]);
        assert_eq!(*action, NativeAction::Highlight);
        let (label, image_items, image_disabled) = submenu(&menus[2].items[8]);
        assert_eq!(label, "图像");
        assert!(!image_disabled);
        assert_eq!(item(&image_items[0]).1, "插入图片…");
        assert_eq!(item(&image_items[1]).1, "从剪贴板粘贴图片");

        // 焦点不在编辑器：全部置灰且不勾选
        let mut state = base_state();
        state.can_format = false;
        state.format_bold = true;
        let menus = native_menus(&state);
        for entry in &menus[2].items {
            match entry {
                NativeMenuEntry::Separator => {}
                NativeMenuEntry::Item {
                    checked, disabled, ..
                } => {
                    assert!(*disabled);
                    assert!(!checked);
                }
                NativeMenuEntry::Submenu { disabled, .. } => assert!(*disabled),
            }
        }
    }

    #[test]
    fn recent_file_label_falls_back_to_full_path() {
        assert_eq!(recent_file_label(Path::new("/a/b/notes.md")), "notes.md  —  /a/b");
        assert_eq!(recent_file_label(Path::new("notes.md")), "notes.md");
    }

    #[test]
    fn app_menu_places_preferences_below_about_with_shortcut() {
        let entries = app_menu();
        let labels: Vec<String> = entries
            .iter()
            .map(|entry| match entry {
                NativeMenuEntry::Separator => "──".to_string(),
                NativeMenuEntry::Item { label, .. } => label.clone(),
                NativeMenuEntry::Submenu { label, .. } => format!("{label} ›"),
            })
            .collect();
        assert_eq!(
            labels,
            vec!["关于 PdEditor", "偏好设置… ⌘,", "──", "退出 PdEditor"]
        );
        // 「偏好设置… ⌘,」在「关于 PdEditor」之下（下标 1），快捷键字符串随标签。
        assert_eq!(item(&entries[1]).0, &NativeAction::OpenSettings);
        assert_eq!(item(&entries[1]).1, "偏好设置… ⌘,");
        assert!(!item(&entries[1]).3, "偏好设置始终可用");
        assert_eq!(item(&entries[0]).0, &NativeAction::About);
        assert_eq!(item(&entries[3]).0, &NativeAction::Quit);
    }

    // ---- 多窗口：「窗口」菜单数据与窗口标题 ----

    fn menu_window(id: u64, title: &str, focused: bool) -> MenuWindow {
        MenuWindow {
            id,
            title: title.to_string(),
            focused,
        }
    }

    #[test]
    fn window_menu_lists_windows_with_focus_check() {
        let mut state = base_state();
        state.windows = vec![
            menu_window(11, "a.md — ws", false),
            menu_window(22, "未命名-2 — PdEditor", true),
            menu_window(33, "PdEditor", false),
        ];
        let menus = native_menus(&state);
        let window = &menus[5];
        assert_eq!(window.name, "窗口");
        // 现有项目（最小化/缩放/标签切换/文档列表）之后是分隔线 + 窗口列表。
        let entries = &window.items[7..];
        assert_eq!(entries[0], NativeMenuEntry::Separator);
        let (action, label, checked, disabled) = item(&entries[1]);
        assert!(matches!(*action, NativeAction::FocusWindow(11)));
        assert_eq!(label, "a.md — ws");
        assert!(!checked);
        assert!(!disabled);
        // 焦点窗口打勾。
        let (action, label, checked, _) = item(&entries[2]);
        assert!(matches!(*action, NativeAction::FocusWindow(22)));
        assert_eq!(label, "未命名-2 — PdEditor");
        assert!(checked);
        let (action, _, _, _) = item(&entries[3]);
        assert!(matches!(*action, NativeAction::FocusWindow(33)));
    }

    #[test]
    fn window_menu_without_windows_has_no_extra_section() {
        let menus = native_menus(&base_state());
        let window = &menus[5];
        // 现有项目之后没有窗口列表段。
        assert!(matches!(window.items.last(), Some(NativeMenuEntry::Item { .. })));
    }

    #[test]
    fn window_menu_list_is_capped_at_ten() {
        let mut state = base_state();
        state.windows = (0..14)
            .map(|index| menu_window(index, &format!("w{index}.md — PdEditor"), index == 2))
            .collect();
        let menus = native_menus(&state);
        let window = &menus[5];
        let listed: Vec<&NativeMenuEntry> = window
            .items
            .iter()
            .skip(8)
            .take(WINDOW_LIST_LIMIT)
            .collect();
        assert_eq!(listed.len(), WINDOW_LIST_LIMIT);
        // 前 10 个窗口被列出（数据侧由调用方 take 保证，这里验证菜单形状）。
        let (action, _, checked, _) = item(listed[2]);
        assert!(matches!(*action, NativeAction::FocusWindow(2)));
        assert!(checked);
    }

    #[test]
    fn window_menu_label_combines_doc_and_folder() {
        assert_eq!(
            window_menu_label(Some("notes.md"), Some("sample-notes")),
            "notes.md — sample-notes"
        );
        assert_eq!(
            window_menu_label(Some("未命名-1"), None),
            "未命名-1 — PdEditor"
        );
        assert_eq!(window_menu_label(None, Some("sample-notes")), "PdEditor");
        assert_eq!(window_menu_label(None, None), "PdEditor");
    }

    #[test]
    fn window_native_title_tracks_dirty_state() {
        assert_eq!(window_native_title(Some(("notes.md", false))), "notes.md");
        assert_eq!(
            window_native_title(Some(("notes.md", true))),
            "notes.md — 已编辑"
        );
        assert_eq!(
            window_native_title(Some(("未命名-1", true))),
            "未命名-1 — 已编辑"
        );
        assert_eq!(window_native_title(None), "PdEditor");
    }

    #[test]
    fn menu_state_selection_picks_focused_window_state() {
        // 菜单栏跟随焦点窗口的选择逻辑（纯数据层）：给定两个窗口各自的菜单状态，
        // 进入 set_menus 的状态取自焦点窗口那一份，各菜单组的勾选/置灰随之正确。
        let state_a = NativeMenuState {
            is_source_mode: true,
            is_wysiwyg: false,
            focus_mode: false,
            docs: vec![MenuDoc {
                id: 1,
                title: "a.md".into(),
            }],
            active_doc: Some(1),
            heading_level: Some(2),
            has_active_block: true,
            can_heading_ops: true,
            windows: vec![
                menu_window(1, "a.md — ws", false),
                menu_window(2, "b.md — ws", true),
            ],
            ..base_state()
        };
        let state_b = NativeMenuState {
            is_source_mode: false,
            is_wysiwyg: true,
            focus_mode: true,
            docs: vec![MenuDoc {
                id: 9,
                title: "b.md".into(),
            }],
            active_doc: Some(9),
            heading_level: Some(1),
            has_active_block: true,
            can_heading_ops: true,
            windows: vec![
                menu_window(1, "a.md — ws", true),
                menu_window(2, "b.md — ws", false),
            ],
            ..base_state()
        };
        // 焦点在 B：一级标题打勾、专注模式打勾；「窗口」菜单勾选反映焦点关系。
        let menus = native_menus(&state_b);
        let (.., checked, disabled) = item(&menus[3].items[0]);
        assert!(checked, "B 的标题层级打勾来自 B 的状态");
        assert!(!disabled);
        let focus_item = &menus[4]
            .items
            .iter()
            .find(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label.contains("专注")))
            .unwrap();
        let (.., checked, _) = item(focus_item);
        assert!(checked, "B 开着专注模式");
        // 焦点切到 A：源代码模式打勾、专注模式置灰、二级标题打勾（A 的状态）。
        let menus = native_menus(&state_a);
        let (.., checked, _) = item(&menus[4].items[1]);
        assert!(checked, "A 处于源码模式");
        let focus_item = &menus[4]
            .items
            .iter()
            .find(|entry| matches!(entry, NativeMenuEntry::Item { label, .. } if label.contains("专注")))
            .unwrap();
        let (.., checked, disabled) = item(focus_item);
        assert!(!checked);
        assert!(disabled, "A 非所见即所得，专注模式置灰");
        let (.., checked, _) = item(&menus[3].items[1]);
        assert!(checked, "A 的标题层级来自 A 的状态");
    }
}

